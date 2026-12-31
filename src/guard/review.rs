//! Produce a stable, machine-readable review for panel integrations.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Review {
    /// Each line names the bridge, guest, port, MAC and permitted source.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

fn bindings(ports: &[Port]) -> BTreeSet<String> {
    ports
        .iter()
        .flat_map(|p| {
            p.sources.iter().map(move |ip| {
                format!(
                    "{} · {}/{} · {} · {} · {ip}",
                    p.bridge, p.vmid, p.nic, p.port, p.mac
                )
            })
        })
        .collect()
}

pub fn compare(old: &[Port], next: &[Port], policy: &Policy) -> Review {
    let before = bindings(old);
    let after = bindings(next);
    let warnings = warnings(next, policy);
    Review {
        added: after.difference(&before).cloned().collect(),
        removed: before.difference(&after).cloned().collect(),
        warnings,
    }
}

pub fn warnings(next: &[Port], policy: &Policy) -> Vec<String> {
    let mut warnings = Vec::new();
    if policy.mode != Mode::Disabled {
        for b in &policy.bridges {
            if !next.iter().any(|p| &p.bridge == b) {
                warnings.push(format!("{b} has no attached Proxmox guest ports"));
            }
        }
        for p in next.iter().filter(|p| p.sources.is_empty()) {
            warnings.push(format!("{} / {} has no approved address", p.vmid, p.nic));
        }
        for g in &policy.manual {
            if !next.iter().any(|p| {
                p.bridge == g.bridge && p.vmid == g.vmid && p.nic == g.nic && p.mac == g.mac
            }) {
                warnings.push(format!(
                    "{} / {} on {} has no matching NIC for {} ({})",
                    g.vmid, g.nic, g.bridge, g.source, g.mac
                ));
            }
        }
    }
    warnings
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Event {
    pub time: i64,
    pub message: String,
}

impl Status {
    pub(super) fn record(&mut self, message: String) {
        self.events.insert(
            0,
            Event {
                time: now(),
                message,
            },
        );
        self.events.truncate(32);
    }
}
