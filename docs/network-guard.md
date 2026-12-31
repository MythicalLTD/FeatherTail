# Network Guard

Network Guard checks traffic entering selected Linux bridges from local Proxmox guests. A rule binds the bridge, the attached guest port, the configured Ethernet source and the allowed source addresses. The feature starts **disabled**. Enable it separately on each node. A panel can use the same authenticated API as the web UI.

## First deployment

1. Install the Debian `nftables` package if `/usr/sbin/nft` is missing. The daemon needs permission to manage the host network namespace. The normal FeatherTail service runs as root. The development server rejects guard actions.
2. Open **Network Guard**, select one guest bridge and click **Preview**. Check each local VMID, NIC, MAC and address. The preview does not call nft or write a policy.
3. Add any secondary addresses or routed prefixes with **Add IP** on the matching NIC. Check the preview again. An interface configured as `192.0.2.10/24` permits only `192.0.2.10`. A manual `192.0.2.16/28` grants the entire routed range to that port.
4. Choose **Apply Monitor**. Generate normal traffic, including DNS, DHCP renewals, IPv6 and replies from secondary addresses. Review the unmatched count per port and the kernel log. Counters start over when a new batch replaces the old rules.
5. Keep console access available. Investigate unexpected matches, then click **Test for 90 seconds**. Check gateway, Internet, DNS and inbound connectivity for each guest. Choose **Keep enforcement** only if these checks pass. Otherwise click **Return to Monitor** or let the trial expire. **Apply Monitor** stops FeatherTail drops but keeps counting. **Disable** removes its own table.

Existing filters can still drop traffic. Status warns about a detected MayaIP table and an apparently empty `ok4` set. During a MayaIP migration, check `nft list table bridge mayaip` separately. Resolve any empty allowlist in its owning service. Check secondary IPs against your allocation records before granting them. FeatherTail never imports the addresses a guest claims for itself.

## Integration API

Use the node origin as `FT_URL`. Swagger UI is at `/docs` and the machine-readable specification is at `/openapi.json`. Use the **network-guard** group. The bearer token grants administrator access to FeatherTail. Keep it on your backend, use HTTPS for remote nodes and never send the token to tenants. The UI can also authenticate with a session cookie.

| Method | Path | Successful response |
| --- | --- | --- |
| GET | `/api/v1/admin/network-guard` | Current policy, revision, trial deadline, warnings, recent events, resolved ports, violation counts, Unix timestamp of the last successful sync and the current error |
| POST | `/api/v1/admin/network-guard/preview` | Revision, `changes` (added, removed, warnings), resolved ports, generated rules and a nullable `blocked_reason` |
| PUT | `/api/v1/admin/network-guard` | Status after applying the full replacement policy |
| GET | `/api/v1/admin/bridges` | Bridge inventory. Check `present` and select Linux bridges only. |

Send `If-Match` with the quoted `revision` from the status you reviewed. Starting and confirming a trial require it. Older clients can still apply ordinary updates, including direct Monitor to Enforce, without a revision. Coordinate those writers. A PUT replaces the whole policy, including manual approvals. Fetch the current policy before editing it. The bridge list shares one mode. Changes to the bridge list or manual approvals require a Monitor pass, which suspends FeatherTail enforcement on the selected node. Schedule that change accordingly.

### Read and preview

The commands below assume Bash, curl and jq. Run the initial policy example on a new node. On a configured node, edit the existing policy instead.

```bash
export FT_URL=https://node.example.com
read -rsp 'FeatherTail token ' FT_TOKEN
echo
export FT_TOKEN
guard="$FT_URL/api/v1/admin/network-guard"
ft_request() {
    curl --fail-with-body --silent --show-error \
        -H "Authorization: Bearer $FT_TOKEN" \
        -H 'Content-Type: application/json' "$@"
}
ft_request "$guard" >before.json
jq . before.json
ft_request "$FT_URL/api/v1/admin/bridges" | jq '.[] | select(.present)'
cat >policy.json <<'JSON'
{
  "mode": "monitor",
  "bridges": ["v164", "v217"],
  "manual": []
}
JSON
ft_request -X POST "$guard/preview" --data-binary @policy.json | jq .
```

A manual approval uses the exact guest identity from the preview. For example, to authorize a secondary address, append an object like this to `manual` after substituting your own values.

```json
{"bridge":"v164","vmid":100,"nic":"net0","mac":"bc:24:11:00:00:10","source":"192.0.2.12"}
```

Use a lowercase colon-separated MAC. The source can be an individual IPv4 or IPv6 address or a network-aligned routed prefix. Omit the subnet mask for a secondary host address. An approval for a disconnected NIC remains in the policy and takes effect when the same identity appears. Verify the resolved `ports[].sources`, not just the saved list.

### Monitor, review, then enforce

```bash
ft_request -X PUT "$guard" -H "If-Match: $(jq '.revision' before.json)" --data-binary @policy.json | jq .
ft_request "$guard" | jq '{ports,violations,last_sync,error}'
```

For example, a node with one active container can return the following status.

```json
{
  "revision":"18f65929f83280fd-1",
  "trial_until":null,
  "warnings":[],
  "events":[],
  "policy":{"mode":"monitor","bridges":["v164"],"manual":[]},
  "ports":[{"bridge":"v164","vmid":100,"nic":"net0","port":"veth100i0","mac":"bc:24:11:00:00:10","sources":["192.0.2.10"],"origins":{"192.0.2.10":["LXC"]},"dhcp":false}],
  "violations":{"veth100i0":0},
  "last_sync":1798721451,
  "error":null
}
```

Treat missing counters as zero for the current batch. Treat a null or stale timestamp or a non-null error as an unknown enforcement state. The saved mode alone is insufficient to confirm protection. Poll the node after migrations or lease updates.

`ports[].origins` records why each source is allowed. Look for unexpected manual grants and missing addresses. The latest 32 events are held in memory and reset on restart. A revision changes when the policy, resolved inventory or rules change, and on restart. Counter increments alone leave it unchanged.

### Timed trial

Start from Monitor. Review the current state and preview before sending the PUT. Stop if the revisions differ, `blocked_reason` is non-null, or the inventory is unexpected.

```bash
ft_request "$guard" >monitor-state.json
jq . monitor-state.json
jq '.policy | .mode = "trial"' monitor-state.json >trial.json
ft_request -X POST "$guard/preview" --data-binary @trial.json | jq .
```

```bash
ft_request -X PUT "$guard" -H "If-Match: $(jq '.revision' monitor-state.json)" --data-binary @trial.json >trial-state.json
jq . trial-state.json
```

The trial freezes the reviewed inventory. Avoid migrations and lease changes during this window. `trial_until` is a Unix timestamp in seconds. The kernel expires the trial port set after 90 seconds even if the agent stops. The saved policy stays in Monitor. Status returns to Monitor on the next successful reconciliation. Existing third-party filters still apply.

Only after testing connectivity, confirm with the **trial response revision** before expiry. The server checks the current inventory again.

```bash
jq '.policy | .mode = "enforce"' trial-state.json >enforce.json
ft_request -X PUT "$guard" -H "If-Match: $(jq '.revision' trial-state.json)" --data-binary @enforce.json | jq .
```

### Rollback

The following emergency commands unconditionally replace the policy. Check for concurrent edits first. Return to Monitor with the reviewed policy. For a full disable, the second example removes FeatherTail's table and clears the saved selections.

```bash
ft_request -X PUT "$guard" --data-binary @policy.json
```

```bash
ft_request -X PUT "$guard" --data '{"mode":"disabled"}'
```

If the API is unreachable, use the host console. Stop the agent before removing its dedicated table to prevent automatic reinstallation. Stopping FeatherTail also interrupts its DHCP and API services. Back up the sidecar, set its mode to disabled, verify the table contains the `ft_guard_v1` chain, then remove only `bridge feathertail` and restart the agent. Leave other tables intact.

### Error handling

| HTTP status | How to handle it |
| --- | --- |
| 200 | Inspect `blocked_reason` on preview or `error` and `last_sync` on status. |
| 401 | Check the bearer token. |
| 400, 415, 422 | Check JSON syntax, content type and field types. |
| 409 | Read the JSON `error`, correct inventory, permissions, policy or the transition, then preview again. |
| 412 | Missing required revision or stale edit. Fetch status and review again. Never retry automatically with a fresh revision. |

After a client timeout, read status before retrying. The daemon finishes an accepted update even if the HTTP client disconnects.

### TypeScript client

Copy [networkGuard.ts](../ui/src/networkGuard.ts) into a trusted backend with native `fetch` and `AbortSignal.timeout`. Keep the token server-side. This example only previews a trial.

```ts
import { networkGuard } from './networkGuard'
const guard = networkGuard(process.env.FT_URL!, process.env.FT_TOKEN!)
const current = await guard.status()
if (current.policy.mode !== 'monitor' || current.error) throw Error('Review Monitor first')
const policy = { ...current.policy, mode: 'trial' as const }
const plan = await guard.preview(policy)
if (plan.revision !== current.revision || plan.blocked_reason) {
  throw Error(plan.blocked_reason || 'Inventory changed')
}
console.log(plan.changes, plan.ports)
// After operator review, call guard.apply(policy, current.revision).
```

### Python client

[examples/network_guard.py](../examples/network_guard.py) uses the Python 3.10+ standard library. The default operations are read-only. Use the same environment variables as the curl examples.

```bash
python3 examples/network_guard.py
python3 examples/network_guard.py policy.json
python3 examples/network_guard.py policy.json --apply --revision "$(jq -r '.revision' before.json)"
```

The Python example requires `--revision` for both trial and enforcement. Use the revision from the trial response for confirmation.

## Source selection and limits

- The guard reads local `/etc/pve/local/lxc` and `qemu-server` configurations and the bridge membership in `/sys/class/net`. It matches `veth<ID>i<N>`, `tap<ID>i<N>` and Proxmox firewall ports `fwpr<ID>p<N>`. It ignores snapshots and pending sections. Physical uplinks, unrecognized ports and Open vSwitch are outside its scope.
- Static sources come from LXC `netN` and QEMU cloud-init `ipconfigN`, including IPv6. Guest-only configuration requires a manual grant. Active static DHCP reservations need the correct MAC and a matching VMID or pool bridge. Both must match when present. Dynamic addresses require an unexpired lease, a recorded ACK and one explicitly scoped DHCP range. DHCP offers alone grant no access.
- Rules check Ethernet and ARP sender addresses. Routed IPv4 prefixes permit source traffic but do not grant ARP ownership of the range. DHCPv4 bootstrap, ARP probes and basic IPv6 neighbor discovery have limited exceptions. This feature does not implement full IPv6 neighbor inspection, DHCPv6 assignment or VLAN trunk policy. Review these workloads in Monitor.
- The daemon polls every ten seconds and also reacts to lease changes. New ports may pass unfiltered until the next successful reconciliation. Missing or conflicting inventory can delay revocations. Inspect status after changes.
- Enforce activation requires reviewed ports with addresses and at least one approved source per selected bridge. A failed read, invalid batch or empty enforced bridge leaves the last installed rules in place. Old approvals may therefore remain active during a failure. A host reboot clears volatile rules until inventory is available and the daemon can rebuild them. Stopping the daemon alone leaves kernel rules in place.
- The policy lives beside the main config, normally `/etc/feathertail/feathertail.toml.guard.json`. It is written on policy updates. Network Guard manages only `table bridge feathertail`. Inspect with `nft list table bridge feathertail` and `journalctl -k -g ft-guard`. Kernel log messages are rate limited. A deployment needs a separate routing, gateway and DNS configuration.
