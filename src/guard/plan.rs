use super::*;
use crate::dhcp::DhcpLease;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

fn source(s: &str) -> Result<String, String> {
    let (host, bits) = s.split_once('/').map_or((s, None), |(a, b)| (a, Some(b)));
    let ip: IpAddr = host
        .parse()
        .map_err(|_| format!("Invalid address {host}"))?;
    if ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() {
        return Err(format!("Invalid guest source {ip}"));
    }
    let width = if ip.is_ipv4() { 32 } else { 128 };
    if let Some(bits) = bits {
        let prefix: u32 = bits.parse().map_err(|_| "Invalid prefix")?;
        let n = match ip {
            IpAddr::V4(a) => u32::from(a) as u128,
            IpAddr::V6(a) => u128::from(a),
        };
        if prefix == 0 || prefix > width || n.trailing_zeros() < width - prefix {
            return Err(format!("Expected an aligned network in {s}"));
        }
        if prefix < width {
            return Ok(format!("{ip}/{prefix}"));
        }
    }
    Ok(ip.to_string())
}

pub(super) fn validate(p: &Policy) -> Result<(), String> {
    if p.mode == Mode::Disabled {
        return Ok(());
    }
    if p.bridges.is_empty() || p.bridges.len() > 64 || p.manual.len() > 4096 {
        return Err("Select 1–64 bridges and at most 4096 additional sources".into());
    }
    let mut seen = BTreeSet::new();
    for b in &p.bridges {
        if b.starts_with("fwbr")
            || b == "."
            || b == ".."
            || crate::dhcp::validate_bridge_name(b).is_err()
            || !seen.insert(b)
        {
            return Err(format!("Invalid or duplicate bridge {b}"));
        }
    }
    for g in &p.manual {
        if !seen.contains(&g.bridge)
            || g.vmid == 0
            || !g
                .nic
                .strip_prefix("net")
                .is_some_and(|s| s.parse::<u16>().is_ok() && s.bytes().all(|c| c.is_ascii_digit()))
            || crate::dhcp::normalize_mac(&g.mac).ok().as_deref() != Some(&g.mac)
        {
            return Err(
                "Approval must match the bridge, guest, net index and lowercase MAC".into(),
            );
        }
        source(&g.source)?;
    }
    Ok(())
}

pub(super) struct Lease {
    pub row: DhcpLease,
    pub bridge: Option<String>,
}

// Enumerate *attached* ports. Cluster inventory alone includes remote, stopped and pending guests.
pub(super) fn discover(
    p: &Policy,
    net: &Path,
    local: &Path,
    leases: &[Lease],
) -> Result<Vec<Port>, String> {
    validate(p)?;
    let mut ports = Vec::new();
    let mut seen = BTreeSet::new();
    for bridge in &p.bridges {
        let path = net.join(bridge);
        if !path.join("bridge").is_dir() {
            return Err(format!("{bridge} is not a local Linux bridge"));
        }
        for entry in fs::read_dir(path.join("brif")).map_err(err)? {
            let name = entry
                .map_err(err)?
                .file_name()
                .into_string()
                .map_err(|_| "Invalid port name")?;
            let (id, index, kind) = if let Some(s) = name.strip_prefix("fwpr") {
                let (id, k) = s.split_once('p').ok_or("Unknown firewall port")?;
                (id, k, None)
            } else if let Some(s) = name.strip_prefix("veth") {
                let Some((id, k)) = s.split_once('i') else {
                    continue;
                };
                (id, k, Some("lxc"))
            } else if let Some(s) = name.strip_prefix("tap") {
                let Some((id, k)) = s.split_once('i') else {
                    continue;
                };
                (id, k, Some("qemu"))
            } else {
                continue;
            };
            if !id.bytes().chain(index.bytes()).all(|b| b.is_ascii_digit()) {
                continue;
            }
            let vmid: u32 = id.parse().map_err(err)?;
            let n: u16 = index.parse().map_err(err)?;
            let key = format!("net{n}");
            let ct = local.join(format!("lxc/{vmid}.conf"));
            let vm = local.join(format!("qemu-server/{vmid}.conf"));
            let kind = kind.unwrap_or(if ct.try_exists().map_err(err)? {
                "lxc"
            } else {
                "qemu"
            });
            let text = fs::read_to_string(if kind == "lxc" { ct } else { vm })
                .map_err(|e| format!("{name} config: {e}"))?;
            let guest = crate::inventory::parse_guest_config(vmid, kind, "local", &text);
            let nic = guest
                .nics
                .iter()
                .find(|x| x.key == key && x.bridge.as_ref() == Some(bridge))
                .ok_or_else(|| format!("{name}: no matching local {key} on {bridge}"))?;
            if !seen.insert(nic.mac.clone()) {
                return Err(format!("Duplicate guest MAC {}", nic.mac));
            }
            let mut origins: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut add = |value: &str, origin: &str| -> Result<(), String> {
                let labels = origins.entry(source(value)?).or_default();
                if !labels.iter().any(|s| s == origin) {
                    labels.push(origin.into());
                }
                Ok(())
            };
            let config_key = if kind == "lxc" {
                key.clone()
            } else {
                format!("ipconfig{n}")
            };
            let mut dhcp = false;
            for line in text
                .lines()
                .map(str::trim)
                .take_while(|l| !l.starts_with('['))
            {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                if k.trim() != config_key {
                    continue;
                }
                for item in v.trim().split(',') {
                    let Some((k, a)) = item.trim().split_once('=') else {
                        continue;
                    };
                    if !matches!(k, "ip" | "ip6") {
                        continue;
                    }
                    if a == "dhcp" && k == "ip" {
                        dhcp = true
                    }
                    if matches!(a, "dhcp" | "manual" | "auto") {
                        continue;
                    }
                    // Guest CIDR denotes an interface address, never authorization for the entire subnet.
                    add(
                        a.split('/').next().unwrap(),
                        if kind == "lxc" { "LXC" } else { "Cloud-init" },
                    )?;
                }
            }
            for lease in leases {
                let l = &lease.row;
                if l.mac != nic.mac
                    || l.vmid.is_some_and(|id| id != vmid)
                    || lease.bridge.as_ref().is_some_and(|b| b != bridge)
                {
                    continue;
                }
                if l.vmid.is_none() && lease.bridge.is_none() {
                    continue;
                }
                add(
                    &l.ip,
                    if l.static_lease {
                        "Reservation"
                    } else {
                        "DHCP"
                    },
                )?;
            }
            for g in &p.manual {
                if g.vmid == vmid && g.nic == key && g.bridge == *bridge && g.mac == nic.mac {
                    add(&g.source, "Manual")?;
                }
            }
            ports.push(Port {
                bridge: bridge.clone(),
                vmid,
                nic: key,
                mac: nic.mac.clone(),
                port: name,
                sources: origins.keys().cloned().collect(),
                origins,
                dhcp,
            });
        }
    }
    ports.sort_by(|a, b| a.port.cmp(&b.port));
    check_conflicts(&ports)?;
    Ok(ports)
}

fn check_conflicts(ports: &[Port]) -> Result<(), String> {
    let mut ranges = BTreeMap::new();
    for p in ports {
        for s in &p.sources {
            let mut parts = s.split('/');
            let a = parts.next().unwrap().parse::<IpAddr>().map_err(err)?;
            let (n, w) = match a {
                IpAddr::V4(v) => (u32::from(v) as u128, 32),
                IpAddr::V6(v) => (u128::from(v), 128),
            };
            let bits = parts
                .next()
                .map(str::parse::<u32>)
                .transpose()
                .map_err(err)?
                .unwrap_or(w);
            let end = n | ((1u128 << (w - bits)) - 1);
            ranges
                .entry((&p.bridge, w))
                .or_insert_with(Vec::new)
                .push((n, end, &p.port));
        }
    }
    for (_, mut r) in ranges {
        r.sort();
        let mut last = None;
        for (start, end, port) in r {
            if let Some((prev, owner)) = last {
                if start <= prev && port != owner {
                    return Err(format!("Overlapping sources on {owner} and {port}"));
                }
                if end <= prev {
                    continue;
                }
            }
            last = Some((end, port));
        }
    }
    Ok(())
}
