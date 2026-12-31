use super::*;
use std::fmt::Write as _;
use std::io::Write;
use std::process::{Command, Stdio};

const TABLE: &str = "feathertail";
const MARKER: &str = "ft_guard_v1";

fn invoke(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new("/usr/sbin/nft")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot run nft: {e}"))?;
    if let Some(data) = input {
        let mut stdin = child.stdin.take().unwrap();
        let data = data.to_owned();
        // Drain diagnostics concurrently, even if a large batch fails early.
        let writer = std::thread::spawn(move || stdin.write_all(data.as_bytes()));
        let result = child.wait_with_output().map_err(err)?;
        let sent = writer.join().map_err(|_| "nft stdin failed")?;
        if result.status.success() {
            sent.map_err(err)?;
            return Ok(String::new());
        }
        return Err(String::from_utf8_lossy(&result.stderr)
            .chars()
            .take(700)
            .collect());
    }
    let out = child.wait_with_output().map_err(err)?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .chars()
            .take(700)
            .collect());
    }
    String::from_utf8(out.stdout).map_err(err)
}

pub(super) struct Snapshot {
    pub counters: Option<BTreeMap<String, u64>>,
    pub mayaip: bool,
    pub has_trial: bool,
}

pub(super) fn maya_warning() -> String {
    match invoke(&["list","set","bridge","mayaip","ok4"],None) {
        Ok(s) if !s.contains("elements =")=>"MayaIP's ok4 set appears empty. Its separate filter may drop ARP and IPv4 even for approved guests. Verify MayaIP before enforcing.".into(),
        _=>"The MayaIP bridge table is installed. Its rules can still block traffic allowed here.".into(),
    }
}

pub(super) fn inspect() -> Result<Snapshot, String> {
    let tables = invoke(&["list", "tables", "bridge"], None)?;
    let mayaip = tables.lines().any(|s| s.trim() == "table bridge mayaip");
    if !tables
        .lines()
        .any(|s| s.trim() == "table bridge feathertail")
    {
        return Ok(Snapshot {
            counters: None,
            mayaip,
            has_trial: false,
        });
    }
    let output = invoke(&["-j", "list", "table", "bridge", TABLE], None)?;
    let value: serde_json::Value = serde_json::from_str(&output).map_err(err)?;
    let items = value["nftables"].as_array().ok_or("Malformed nft reply")?;
    if !items.iter().any(|i| i["chain"]["name"] == MARKER) {
        return Err("Refusing to overwrite an unmanaged bridge feathertail table".into());
    }
    let mut stats = BTreeMap::new();
    for item in items {
        let r = &item["rule"];
        if let (Some(key), Some(expr)) = (r["comment"].as_str(), r["expr"].as_array()) {
            if let Some(count) = expr.iter().find_map(|e| e["counter"]["packets"].as_u64()) {
                stats.insert(key.to_owned(), count);
            }
        }
    }
    let has_trial = items.iter().any(|i| {
        i["set"]["name"] == "trial_ports"
            && i["set"]["elem"].as_array().is_some_and(|s| !s.is_empty())
    });
    Ok(Snapshot {
        counters: Some(stats),
        mayaip,
        has_trial,
    })
}

pub(super) fn apply(rules: &str) -> Result<(), String> {
    invoke(&["-c", "-f", "-"], Some(rules))?;
    invoke(&["-f", "-"], Some(rules)).map(|_| ())
}

pub(super) fn render(mode: Mode, ports: &[Port]) -> String {
    if mode == Mode::Disabled {
        return "delete table bridge feathertail\n".into();
    }
    let mut out = String::from(
        "table bridge feathertail\ndelete table bridge feathertail\ntable bridge feathertail {\n",
    );
    let mut dispatch = String::new();
    if mode == Mode::Trial {
        // Non-refreshing kernel timeouts keep a crashed agent from stranding guests.
        let ports = ports
            .iter()
            .map(|p| format!("\"{}\"", p.port))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out," set trial_ports {{ type ifname; flags timeout; timeout {TRIAL_SECONDS}s; elements = {{ {ports} }}; }}").unwrap();
    }
    let action = if matches!(mode, Mode::Enforce | Mode::Trial) {
        "drop"
    } else {
        "accept"
    };
    let condition = if mode == Mode::Trial {
        "iifname @trial_ports "
    } else {
        ""
    };
    for (i, p) in ports.iter().enumerate() {
        let mac = &p.mac;
        writeln!(
            dispatch,
            "  meta ibrname \"{}\" iifname \"{}\" jump guest_{i}",
            p.bridge, p.port
        )
        .unwrap();
        writeln!(out, " chain guest_{i} {{").unwrap();
        // Only this NIC may bootstrap DHCP or probe an IPv4 address.
        writeln!(
            out,
            "  ether saddr {mac} ip saddr 0.0.0.0 udp sport 68 udp dport 67 accept"
        )
        .unwrap();
        writeln!(out,"  ether saddr {mac} arp saddr ether {mac} arp operation request arp saddr ip 0.0.0.0 accept").unwrap();
        writeln!(
            out,
            "  ether saddr {mac} ip6 saddr :: icmpv6 type nd-neighbor-solicit accept"
        )
        .unwrap();
        writeln!(out,"  ether saddr {mac} ip6 saddr fe80::/10 icmpv6 type {{ nd-router-solicit, nd-neighbor-solicit, nd-neighbor-advert }} accept").unwrap();
        for src in &p.sources {
            let family = if src.contains(':') { "ip6" } else { "ip" };
            writeln!(out, "  ether saddr {mac} {family} saddr {src} accept").unwrap();
            // A routed prefix permits forwarded packets, not ARP ownership of the prefix.
            if family == "ip" && !src.contains('/') {
                writeln!(
                    out,
                    "  ether saddr {mac} arp saddr ether {mac} arp saddr ip {src} accept"
                )
                .unwrap();
            }
        }
        writeln!(
            out,
            "  {condition}limit rate 2/second burst 4 packets log prefix \"ft-guard {} {action} \"",
            p.port
        )
        .unwrap();
        writeln!(
            out,
            "  {condition}counter {action} comment \"{}\"\n }}",
            p.port
        )
        .unwrap();
    }
    writeln!(out," chain {MARKER} {{\n  type filter hook prerouting priority -210; policy accept;\n{dispatch} }}\n}}").unwrap();
    out
}
