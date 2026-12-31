use super::*;
fn policy(mode: Mode) -> Policy {
    Policy {
        mode,
        bridges: vec!["v164".into()],
        manual: vec![],
    }
}
fn guest() -> Port {
    Port {
        vmid: 100,
        nic: "net0".into(),
        port: "veth100i0".into(),
        bridge: "v164".into(),
        mac: "bc:24:11:2c:85:d8".into(),
        sources: vec![
            "164.37.203.2".into(),
            "192.0.2.0/28".into(),
            "2001:db8::2".into(),
        ],
        origins: BTreeMap::new(),
        dhcp: false,
    }
}

#[test]
fn never_enforce_empty_or_unreviewed_plans() {
    let enforce = policy(Mode::Enforce);
    let mut current = Status::default();
    assert!(transition(&current, &enforce, &[guest()], true).is_err());
    current.policy = policy(Mode::Monitor);
    current.ports = vec![guest()];
    current.last_sync = Some(now());
    assert!(transition(&current, &enforce, &[guest()], true).is_ok());
    let mut changed = guest();
    changed.mac = "bc:24:11:2c:85:11".into();
    assert!(transition(&current, &enforce, &[changed], true).is_err());
    assert!(transition(&current, &enforce, &[], false).is_err());
    let mut more = enforce.clone();
    more.bridges.push("v217".into());
    assert!(transition(&current, &more, &[guest()], false).is_err());
    assert!(transition(&current, &Policy::default(), &[], true).is_ok());
}

#[test]
fn nft_is_scoped_and_monitor_never_drops() {
    let monitor = nft::render(Mode::Monitor, &[guest()]);
    let enforce = nft::render(Mode::Enforce, &[guest()]);
    assert!(!monitor.contains("drop"));
    assert!(enforce.contains("counter drop"));
    assert!(enforce.contains("meta ibrname \"v164\" iifname \"veth100i0\""));
    assert!(enforce.contains("arp saddr ether bc:24:11:2c:85:d8 arp saddr ip 164.37.203.2"));
    assert!(enforce.contains("ip6 saddr 2001:db8::2"));
    assert!(enforce.contains("ip saddr 192.0.2.0/28 accept"));
    assert!(!enforce.contains("arp saddr ip 192.0.2.0"));
    assert_eq!(
        nft::render(Mode::Disabled, &[]),
        "delete table bridge feathertail\n"
    );
    if let Some(dir) = std::env::var_os("FT_TEST_RULES_DIR") {
        for (name, data) in [
            ("monitor", monitor),
            ("trial", nft::render(Mode::Trial, &[guest()])),
            ("enforce", enforce),
            ("disabled", nft::render(Mode::Disabled, &[])),
        ] {
            fs::write(Path::new(&dir).join(name), data).unwrap();
        }
    }
}

#[test]
fn validate_untrusted_inputs() {
    for b in ["../vmbr0", "fwbr108i0", "a\";drop", "*", "..", ""] {
        let mut p = policy(Mode::Monitor);
        p.bridges.push(b.into());
        assert!(plan::validate(&p).is_err());
    }
    let mut p = policy(Mode::Monitor);
    let g = guest();
    p.manual.push(Grant {
        bridge: g.bridge,
        vmid: g.vmid,
        nic: g.nic,
        mac: g.mac,
        source: "192.0.2.3/24".into(),
    });
    for s in [
        "192.0.2.3/24",
        "0.0.0.0/0",
        "::/0",
        "1.2.3.4; drop",
        "::1",
        "10.0.0.1/99",
    ] {
        p.manual[0].source = s.into();
        assert!(plan::validate(&p).is_err());
    }
}

#[test]
fn discovers_direct_and_firewalled_ports_without_snapshots_or_subnet_expansion() {
    let root = std::env::temp_dir().join(format!("guard-test-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for dir in [
        "v164/bridge",
        "v164/brif/veth100i0",
        "v164/brif/enp1s0",
        "v164/brif/fwpr108p0",
        "v217/bridge",
        "v217/brif/tap110i1",
        "lxc",
        "qemu-server",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("lxc/100.conf"),"net0: name=eth0,bridge=v164,hwaddr=BC:24:11:2C:85:D8,ip=164.37.203.2/24\n[snap]\nnet0: ip=164.37.203.88").unwrap();
    fs::write(
        root.join("lxc/108.conf"),
        "net0: bridge=v164,hwaddr=BC:24:11:95:54:19,ip=dhcp",
    )
    .unwrap();
    fs::write(root.join("qemu-server/110.conf"),"net1: virtio=BC:24:11:00:00:21,bridge=v217\nipconfig1: ip=217.216.193.5/24,ip6=2001:db8::3/64").unwrap();
    let mut p = policy(Mode::Monitor);
    p.bridges.push("v217".into());
    let mut l = plan::Lease {
        bridge: Some("v164".into()),
        row: crate::dhcp::DhcpLease {
            mac: "bc:24:11:95:54:19".into(),
            ip: "164.37.203.19".into(),
            vmid: Some(108),
            node: None,
            hostname: None,
            gateway: String::new(),
            cidr: 24,
            dns_servers: vec![],
            lease_start: 0,
            lease_end: 0,
            state: "active".into(),
            static_lease: true,
        },
    };
    let discover =
        |p: &Policy, l: &plan::Lease| plan::discover(p, &root, &root, std::slice::from_ref(l));
    let ports = discover(&p, &l).unwrap();
    assert_eq!(ports.len(), 3);
    assert_eq!(ports[0].origins["164.37.203.19"], ["Reservation"]);
    assert_eq!(ports[1].origins["2001:db8::3"], ["Cloud-init"]);
    assert_eq!(ports[2].origins["164.37.203.2"], ["LXC"]);
    assert_eq!(ports[0].sources, ["164.37.203.19"]);
    assert_eq!(ports[1].sources, ["2001:db8::3", "217.216.193.5"]);
    assert_eq!(ports[2].sources, ["164.37.203.2"]);
    l.row.vmid = Some(101);
    assert!(discover(&p, &l).unwrap()[0].sources.is_empty());
    l.row.vmid = Some(108);
    l.bridge = Some("v217".into());
    assert!(discover(&p, &l).unwrap()[0].sources.is_empty());
    l.bridge = Some("v164".into());
    p.manual.push(Grant {
        bridge: "v164".into(),
        vmid: 100,
        nic: "net0".into(),
        mac: guest().mac,
        source: "164.37.203.16/28".into(),
    });
    assert!(discover(&p, &l).is_err());
    p.manual[0].source = "164.37.203.6".into();
    assert_eq!(discover(&p, &l).unwrap()[2].sources.len(), 2);
    fs::remove_dir_all(&root).unwrap();
    assert!(discover(&p, &l).is_err());
}

#[test]
fn public_api_contract_includes_authenticated_guard_operations() {
    use utoipa::OpenApi;
    let doc = serde_json::to_value(crate::openapi::ApiDoc::openapi()).unwrap();
    let base = "/api/v1/admin/network-guard";
    for (path, verb) in [
        (base, "get"),
        (base, "put"),
        ("/api/v1/admin/network-guard/preview", "post"),
    ] {
        assert!(doc["paths"][path][verb]["responses"]["200"].is_object());
    }
    assert!(doc["security"][0]["bearerAuth"].is_array());
    assert_eq!(
        doc["components"]["schemas"]["Mode"]["enum"],
        serde_json::json!(["disabled", "monitor", "trial", "enforce"])
    );
    assert!(serde_json::from_str::<Policy>(r#"{"mode":"enforce","bridge":"vmbr0"}"#).is_err());
    assert_eq!(Policy::default().mode, Mode::Disabled);
}

#[test]
fn trials_require_monitor_and_never_renew_on_refresh() {
    let trial = policy(Mode::Trial);
    let mut state = Status {
        policy: policy(Mode::Monitor),
        ports: vec![guest()],
        last_sync: Some(now()),
        ..Default::default()
    };
    assert!(transition(&state, &trial, &state.ports, true).is_ok());
    assert!(transition(&state, &trial, &state.ports, false).is_err());
    state.policy = trial.clone();
    assert!(transition(&state, &trial, &state.ports, true).is_err());
    assert!(transition(&state, &policy(Mode::Enforce), &state.ports, true).is_ok());
    let batch = nft::render(Mode::Trial, &state.ports);
    assert!(batch.contains("timeout 90s"));
    assert!(
        batch
            .lines()
            .filter(|l| l.contains("drop"))
            .all(|l| l.contains("iifname @trial_ports"))
    );
    assert!(!nft::render(Mode::Enforce, &state.ports).contains("trial_ports"));
}

#[test]
fn revisions_guard_against_lost_updates_and_unconfirmed_trials() {
    let mut status = Status {
        revision: "r1".into(),
        ..Default::default()
    };
    assert!(check_version(&status, Some("\"r1\""), Mode::Monitor).is_ok());
    assert!(check_version(&status, Some("\"r2\""), Mode::Monitor).is_err());
    assert!(check_version(&status, None, Mode::Trial).is_err());
    status.policy.mode = Mode::Trial;
    assert!(check_version(&status, None, Mode::Enforce).is_err());
    assert!(check_version(&status, Some("\"r1\""), Mode::Enforce).is_ok());
    assert!(check_version(&status, None, Mode::Disabled).is_ok());
}

#[test]
fn preview_reports_reassignment_and_dormant_approvals() {
    let mut p = policy(Mode::Monitor);
    let mut next = guest();
    next.mac = "bc:24:11:2c:85:ff".into();
    p.manual.push(Grant {
        bridge: next.bridge.clone(),
        vmid: 100,
        nic: next.nic.clone(),
        mac: guest().mac,
        source: "192.0.2.17".into(),
    });
    let change = review::compare(&[guest()], &[next], &p);
    assert_eq!(change.added.len(), 3);
    assert_eq!(change.removed.len(), 3);
    assert_eq!(change.warnings.len(), 1);
    assert!(change.warnings[0].contains("192.0.2.17"));
}

#[test]
fn activity_is_bounded_and_newest_first() {
    let mut status = Status::default();
    for n in 0..50 {
        status.record(n.to_string())
    }
    assert_eq!(status.events.len(), 32);
    assert_eq!(status.events[0].message, "49");
}
