//! One serialized reconciler owns the dedicated nftables bridge table.
//! Policy changes live separately from the DHCP wizard's TOML edits.
mod nft;
mod plan;
#[cfg(test)]
mod tests;
use crate::dhcp::DhcpService;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use utoipa::ToSchema;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Disabled,
    Monitor,
    Enforce,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    bridge: String,
    vmid: u32,
    nic: String,
    mac: String,
    /// Additional host IP or aligned routed prefix, e.g. 192.0.2.16/28.
    source: String,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    mode: Mode,
    #[serde(default)]
    bridges: Vec<String>,
    #[serde(default)]
    manual: Vec<Grant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Port {
    bridge: String,
    vmid: u32,
    nic: String,
    port: String,
    mac: String,
    sources: Vec<String>,
    dhcp: bool,
}

#[derive(Default, Clone, Serialize, ToSchema)]
pub struct Status {
    policy: Policy,
    ports: Vec<Port>,
    /// Unmatched packet counts by ingress port since the current rules were installed.
    violations: BTreeMap<String, u64>,
    /// Last successful reconciliation, in Unix seconds.
    last_sync: Option<i64>,
    error: Option<String>,
}

struct Runtime {
    status: Status,
    last_rules: String,
    load_error: Option<String>,
}
pub struct Guard {
    state: Mutex<Runtime>,
    path: PathBuf,
    store: Arc<DhcpService>,
    dev: bool,
}

fn transition(old: &Status, p: &Policy, ports: &[Port], edit: bool) -> Result<(), String> {
    if p.mode == Mode::Disabled {
        return Ok(());
    }
    if p.mode == Mode::Enforce {
        if edit
            && (old.policy.mode == Mode::Disabled
                || old.policy.bridges != p.bridges
                || old.policy.manual != p.manual
                || old.ports != ports
                || old.error.is_some()
                || old.last_sync.is_none())
        {
            return Err(
                "Apply Monitor and review the current ports and approvals before enforcing".into(),
            );
        }
        for b in &p.bridges {
            if !ports
                .iter()
                .any(|port| &port.bridge == b && !port.sources.is_empty())
            {
                return Err(format!(
                    "No approved sources on {b}. Current rules retained"
                ));
            }
        }
        if let Some(port) = ports
            .iter()
            .find(|port| port.sources.is_empty() && (!port.dhcp || edit))
        {
            return Err(format!(
                "{} has no approved address. Check guest config, leases or manual approvals",
                port.port
            ));
        }
    }
    Ok(())
}

impl Guard {
    pub fn start(config: &str, store: Arc<DhcpService>, dev: bool) -> Arc<Self> {
        let path = PathBuf::from(format!("{config}.guard.json"));
        let loaded = match fs::read(&path) {
            Ok(raw) => serde_json::from_slice::<Policy>(&raw).map_err(err),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
            Err(e) => Err(err(e)),
        };
        let load_error = loaded.as_ref().err().cloned();
        if let Some(e) = &load_error {
            tracing::error!("Network Guard config unreadable: {e}")
        }
        let status = Status {
            policy: loaded.unwrap_or_default(),
            error: load_error.clone(),
            ..Default::default()
        };
        let this = Arc::new(Self {
            state: Mutex::new(Runtime {
                status,
                last_rules: String::new(),
                load_error,
            }),
            path,
            store,
            dev,
        });
        let worker = this.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = tick.tick() => {},
                    _ = worker.store.guard_changed.notified() => {
                        // Coalesce bursts of renewals.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
                let _ = worker.reconcile(None).await;
            }
        });
        this
    }

    async fn leases(&self) -> Result<Vec<plan::Lease>, String> {
        let rows = self.store.list_leases().await.map_err(err)?;
        let pools: BTreeMap<_, _> = self
            .store
            .list_pool()
            .await
            .map_err(err)?
            .into_iter()
            .map(|p| (p.ip, p.bridge))
            .collect();
        let activity = self.store.lease_activity().await.map_err(err)?;
        let mut leases = Vec::new();
        for row in rows {
            if row.state != "active" {
                continue;
            }
            let bridge = if row.static_lease {
                pools.get(&row.ip).cloned()
            } else {
                let Some(a) = activity.get(&row.mac) else {
                    continue;
                };
                if row.lease_end <= now()
                    || a.acked_ip.as_ref() != Some(&row.ip)
                    || a.last_ack_at.is_none_or(|t| t < row.lease_start)
                {
                    continue;
                }
                let Some(b) = self.store.range_bridge(&row.ip) else {
                    continue;
                };
                Some(b)
            };
            leases.push(plan::Lease { row, bridge });
        }
        Ok(leases)
    }

    async fn reconcile(&self, edit: Option<Policy>) -> Result<Status, String> {
        let mut rt = self.state.lock().await;
        if let Some(e) = &rt.load_error
            && !edit.as_ref().is_some_and(|p| p.mode == Mode::Disabled)
        {
            return Err(e.clone());
        }
        let p = edit.as_ref().unwrap_or(&rt.status.policy).clone();
        if edit.is_none() && p.mode == Mode::Disabled {
            return Ok(rt.status.clone());
        }
        let result = self.attempt(&rt, p, edit.is_some()).await;
        match result {
            Ok((status, rules)) => {
                if rules != rt.last_rules {
                    tracing::info!(mode=?status.policy.mode,ports=status.ports.len(),"Network Guard updated")
                }
                rt.load_error = None;
                rt.last_rules = rules;
                rt.status = status.clone();
                Ok(status)
            }
            Err(e) => {
                if edit.is_none() {
                    if rt.status.error.as_ref() != Some(&e) {
                        tracing::warn!("Network Guard: {e}")
                    }
                    rt.status.error = Some(e.clone());
                }
                Err(e)
            }
        }
    }

    async fn inventory(&self, p: &Policy) -> Result<Vec<Port>, String> {
        if self.dev {
            return Err("Network Guard is unavailable in dev mode".into());
        }
        plan::validate(p)?;
        if p.mode == Mode::Disabled {
            return Ok(Vec::new());
        }
        let leases = self.leases().await?;
        let p = p.clone();
        tokio::task::spawn_blocking(move || {
            plan::discover(
                &p,
                Path::new("/sys/class/net"),
                Path::new("/etc/pve/local"),
                &leases,
            )
        })
        .await
        .map_err(err)?
    }

    async fn attempt(
        &self,
        rt: &Runtime,
        p: Policy,
        edit: bool,
    ) -> Result<(Status, String), String> {
        let ports = self.inventory(&p).await?;
        let path = self.path.clone();
        let old = rt.status.clone();
        let last = rt.last_rules.clone();
        tokio::task::spawn_blocking(move || {
            transition(&old, &p, &ports, edit)?;
            let stats = nft::inspect()?;
            let rules = nft::render(p.mode, &ports);
            let update = if p.mode == Mode::Disabled {
                stats.is_some()
            } else {
                rules != last || stats.is_none()
            };
            let tmp = path.with_extension("json.tmp");
            if edit {
                let json = serde_json::to_vec_pretty(&p).map_err(err)?;
                fs::write(&tmp, json).map_err(err)?;
            }
            if update {
                nft::apply(&rules)?
            }
            if edit && let Err(e) = fs::rename(&tmp, &path) {
                if update {
                    let undo = if last.is_empty() {
                        nft::render(Mode::Disabled, &[])
                    } else {
                        last
                    };
                    nft::apply(&undo).map_err(|why| {
                        format!(
                            "Cannot persist ({e}) or roll back ({why}). Inspect nft immediately"
                        )
                    })?;
                }
                return Err(err(e));
            }
            Ok((
                Status {
                    policy: p,
                    ports,
                    violations: if update {
                        BTreeMap::new()
                    } else {
                        stats.unwrap_or_default()
                    },
                    last_sync: Some(now()),
                    error: None,
                },
                rules,
            ))
        })
        .await
        .map_err(err)?
    }
}

use crate::routes::AppState;
use axum::{Json, extract::State, http::StatusCode};

/// Read policy, resolved guest ports, last sync error and violation counters.
#[utoipa::path(get,path="/api/v1/admin/network-guard",tag="network-guard",responses((status=200,body=Status)))]
pub async fn get(State(state): State<AppState>) -> Json<Status> {
    Json(state.guard.state.lock().await.status.clone())
}
/// Replace the complete node policy. Apply monitor before enforcing a new configuration.
#[utoipa::path(put,path="/api/v1/admin/network-guard",tag="network-guard",request_body=Policy,responses((status=200,body=Status),(status=409,description="Unsafe policy or backend unavailable")))]
pub async fn update(
    State(state): State<AppState>,
    Json(policy): Json<Policy>,
) -> Result<Json<Status>, (StatusCode, Json<serde_json::Value>)> {
    // Finish the transaction even if the HTTP client disconnects.
    tokio::spawn(async move { state.guard.reconcile(Some(policy)).await })
        .await
        .map_err(err)
        .and_then(|r| r)
        .map(Json)
        .map_err(|e| (StatusCode::CONFLICT, Json(serde_json::json!({"error":e}))))
}

#[derive(Serialize, ToSchema)]
pub struct Preview {
    ports: Vec<Port>,
    /// Null if the current mode and inventory allow the proposed change.
    blocked_reason: Option<String>,
    /// Rendered nft batch for review. Preview never invokes nft.
    rules: String,
}

/// Resolve a proposed policy against live local inventory without changing the host.
#[utoipa::path(post,path="/api/v1/admin/network-guard/preview",tag="network-guard",request_body=Policy,responses((status=200,body=Preview),(status=409,description="Invalid inventory or policy")))]
pub async fn preview(
    State(state): State<AppState>,
    Json(policy): Json<Policy>,
) -> Result<Json<Preview>, (StatusCode, Json<serde_json::Value>)> {
    let ports = state
        .guard
        .inventory(&policy)
        .await
        .map_err(|e| (StatusCode::CONFLICT, Json(serde_json::json!({"error":e}))))?;
    let rt = state.guard.state.lock().await;
    let blocked_reason = transition(&rt.status, &policy, &ports, true).err();
    let rules = nft::render(policy.mode, &ports);
    Ok(Json(Preview {
        ports,
        blocked_reason,
        rules,
    }))
}
