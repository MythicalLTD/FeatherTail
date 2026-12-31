import { useState } from 'react'
import { api, errorMessage, fmtRelative } from '../api.ts'
import { Empty, ErrorBox, PageHead, Skeleton, Tile, useConfirm, useLoader, useToast } from '../components.tsx'
import type { BridgeSummary } from '../types.ts'

type Mode = 'disabled' | 'monitor' | 'enforce'
type Identity = { bridge: string; vmid: number; nic: string; mac: string }
type Grant = Identity & { source: string }
type Port = Identity & { port: string; sources: string[] }
type Policy = { mode: Mode; bridges: string[]; manual: Grant[] }
type Status = {
  policy: Policy
  ports: Port[]
  violations: Record<string, number>
  last_sync: number | null
  error: string | null
}
type Preview = { ports: Port[]; blocked_reason: string | null; rules: string }
const path = '/admin/network-guard'

export default function NetworkGuard() {
  const status = useLoader(() => api.get<Status>(path))
  const bridges = useLoader(() => api.get<BridgeSummary[]>('/admin/bridges'))
  const [draft, setDraft] = useState<Policy | null>(null)
  const [preview, setPreview] = useState<Preview | null>(null)
  const [busy, setBusy] = useState(false)
  const [problem, setProblem] = useState('')
  const confirm = useConfirm()
  const toast = useToast()
  const data = status.data
  if (!data) return status.error ? <ErrorBox error={status.error} onRetry={status.reload} /> : <Skeleton />
  const current = data.policy
  const editing = draft ?? current
  const names = new Set([...current.bridges, ...(bridges.data ?? []).filter((b) => b.present).map((b) => b.name)])
  const rows = preview?.ports ?? data.ports
  const canEnforce =
    !draft &&
    !data.error &&
    current.mode === 'monitor' &&
    rows.length > 0 &&
    rows.every((p) => p.sources.length > 0) &&
    current.bridges.every((b) => rows.some((p) => p.bridge === b))
  const edit = (next: Policy) => {
    setDraft(next)
    setPreview(null)
    setProblem('')
  }

  async function submit(action: Mode | 'preview') {
    const policy = { ...editing, mode: action === 'preview' ? ('monitor' as const) : action }
    if (action !== 'preview') {
      const message = {
        enforce: 'Unapproved packets on the listed ports will be dropped. Check all secondary addresses first.',
        monitor:
          'Monitor counts unmatched packets and allows them through FeatherTail. This replaces any active enforcement.',
        disabled: 'Remove FeatherTail filtering on this node? Other firewall tables will stay in place.',
      }[action]
      if (!(await confirm(message, { title: 'Change network guard', confirmLabel: 'Apply' }))) return
    }
    setBusy(true)
    setProblem('')
    try {
      if (action === 'preview') {
        setPreview(await api.post<Preview>(path + '/preview', policy))
      } else {
        const updated = await api.put<Status>(path, action === 'disabled' ? { ...current, mode: action } : policy)
        status.setData(updated)
        setDraft(null)
        setPreview(null)
        toast('Network Guard updated')
      }
    } catch (e) {
      setProblem(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <PageHead
        title="Network Guard"
        meta={data.last_sync ? 'Last sync ' + fmtRelative(data.last_sync) : 'Guest source validation'}
      >
        <a className="btn btn-outline-secondary" href="/docs" target="_blank" rel="noreferrer">
          API docs
        </a>
        {current.mode !== 'disabled' && (
          <button className="btn btn-outline-danger" disabled={busy} onClick={() => submit('disabled')}>
            Disable
          </button>
        )}
      </PageHead>
      <ErrorBox error={problem || data.error || status.error || bridges.error} />
      <div className="row g-3 mb-4">
        <div className="col-md-4">
          <Tile
            label="Current mode"
            icon="shield-check"
            value={<span className="text-capitalize">{current.mode}</span>}
            hint={current.bridges.join(', ') || 'No bridges selected'}
          />
        </div>
        <div className="col-md-4">
          <Tile label="Guest ports" icon="diagram-3" value={data.ports.length} hint="Last successful sync" />
        </div>
        <div className="col-md-4">
          <Tile
            label={current.mode === 'enforce' ? 'Packets dropped' : 'Unmatched packets'}
            icon="activity"
            value={Object.values(data.violations)
              .reduce((a, b) => a + b, 0)
              .toLocaleString()}
            hint="Since the last rule replacement"
          />
        </div>
      </div>
      <fieldset disabled={busy}>
        <div className="card mb-3">
          <div className="card-body">
            <h5>Linux bridges</h5>
            <p className="text-body-secondary">
              Start in Monitor. Check guest addresses and unmatched traffic before enforcing. Existing firewalls still
              apply.
            </p>
            <div className="d-flex flex-wrap gap-3 mb-3">
              {[...names].map((b) => (
                <label className="form-check" key={b}>
                  <input
                    type="checkbox"
                    className="form-check-input"
                    checked={editing.bridges.includes(b)}
                    onChange={(e) =>
                      edit({
                        ...editing,
                        bridges: e.target.checked ? [...editing.bridges, b] : editing.bridges.filter((n) => n !== b),
                      })
                    }
                  />
                  <span className="font-monospace">{b}</span>
                </label>
              ))}
              {!names.size && <span>No local bridges detected</span>}
            </div>
            {editing.manual.map((g, i) => (
              <div key={i} className="d-flex align-items-center gap-2 mb-2 flex-wrap">
                <span className="small font-monospace">
                  {g.bridge} · {g.vmid}/{g.nic} · {g.mac}
                </span>
                <input
                  className="form-control form-control-sm w-auto"
                  aria-label="Additional address or routed prefix"
                  placeholder="IP or routed CIDR"
                  value={g.source}
                  onChange={(e) =>
                    edit({
                      ...editing,
                      manual: editing.manual.map((m, j) => (i === j ? { ...m, source: e.target.value.trim() } : m)),
                    })
                  }
                />
                <button
                  className="btn btn-sm btn-outline-danger"
                  onClick={() => edit({ ...editing, manual: editing.manual.filter((_, j) => j !== i) })}
                >
                  Remove
                </button>
              </div>
            ))}
            <div className="d-flex gap-2 flex-wrap">
              <button
                className="btn btn-outline-primary"
                disabled={!editing.bridges.length}
                onClick={() => submit('preview')}
              >
                Preview
              </button>
              <button className="btn btn-primary" disabled={!editing.bridges.length} onClick={() => submit('monitor')}>
                Apply Monitor
              </button>
              <button className="btn btn-danger" disabled={!canEnforce} onClick={() => submit('enforce')}>
                Enforce
              </button>
              {(draft || preview) && (
                <button
                  className="btn btn-outline-secondary"
                  onClick={() => {
                    setPreview(null)
                    setDraft(null)
                    setProblem('')
                  }}
                >
                  Discard
                </button>
              )}
            </div>
          </div>
        </div>
        <div className="card">
          <div className="card-header">{preview ? 'Preview · no changes applied' : 'Current guest ports'}</div>
          {!rows.length ? (
            <Empty icon="shield">Select a bridge and preview its attached guest ports.</Empty>
          ) : (
            <div className="table-responsive">
              <table className="table align-middle mb-0">
                <thead>
                  <tr>
                    <th>Guest</th>
                    <th>Bridge / port</th>
                    <th>MAC</th>
                    <th>Approved sources</th>
                    <th>Unmatched</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {rows.map(({ vmid, nic, bridge, mac, port, sources }) => (
                    <tr key={port}>
                      <td>
                        {vmid} · {nic}
                      </td>
                      <td>
                        {bridge}
                        <div className="small text-body-secondary">{port}</div>
                      </td>
                      <td className="font-monospace">{mac}</td>
                      <td>{sources.length ? sources.join(', ') : <span className="text-warning">No address</span>}</td>
                      <td>{preview ? '—' : (data.violations[port] ?? 0)}</td>
                      <td>
                        <button
                          className="btn btn-sm btn-outline-primary"
                          disabled={!editing.bridges.includes(bridge)}
                          onClick={() =>
                            edit({
                              ...editing,
                              manual: [...editing.manual, { vmid, nic, bridge, mac, source: '' }],
                            })
                          }
                        >
                          Add IP
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
        {preview && (
          <details className="mt-3">
            <summary>Generated nftables rules</summary>
            <pre className="mt-2">{preview.rules}</pre>
          </details>
        )}
      </fieldset>
    </>
  )
}
