import { useState, useEffect } from 'react'
import { api, errorMessage, fmtRelative } from '../api.ts'
import {
  Empty,
  ErrorBox,
  PageHead,
  SearchInput,
  Skeleton,
  Tile,
  useConfirm,
  useLoader,
  useToast,
} from '../components.tsx'
import type { BridgeSummary } from '../types.ts'

import type { Mode, Policy, Status, Preview } from '../networkGuard.ts'
const path = '/admin/network-guard'

export default function NetworkGuard() {
  const status = useLoader(() => api.get<Status>(path))
  const bridges = useLoader(() => api.get<BridgeSummary[]>('/admin/bridges'))
  const [draft, setDraft] = useState<Policy | null>(null)
  const [preview, setPreview] = useState<Preview | null>(null)
  const [busy, setBusy] = useState(false)
  const [problem, setProblem] = useState('')
  const [query, setQuery] = useState('')
  const [issuesOnly, setIssuesOnly] = useState(false)
  const [baseRevision, setBaseRevision] = useState<string>()
  const [clock, setClock] = useState(() => Date.now())
  const trialUntil = status.data?.trial_until
  useEffect(() => {
    if (!trialUntil) return
    const timer = setInterval(() => setClock(Date.now()), 1000)
    const refresh = setInterval(status.reload, 5000)
    return () => {
      clearInterval(timer)
      clearInterval(refresh)
    }
  }, [trialUntil, status.reload])
  const confirm = useConfirm()
  const toast = useToast()
  const data = status.data
  if (!data) return status.error ? <ErrorBox error={status.error} onRetry={status.reload} /> : <Skeleton />
  const currentRevision = data.revision
  const current = data.policy
  const editing = draft ?? current
  const names = new Set([...current.bridges, ...(bridges.data ?? []).filter((b) => b.present).map((b) => b.name)])
  const rows = preview?.ports ?? data.ports
  const remaining = Math.max(0, Math.ceil((trialUntil ?? 0) - clock / 1000))
  const outdated = (baseRevision ?? preview?.revision ?? data.revision) !== data.revision
  const warnings = preview?.changes.warnings ?? data.warnings
  const visible = rows.filter((p) => {
    if (issuesOnly && p.sources.length && !data.violations[p.port]) return false
    return [p.vmid, p.nic, p.bridge, p.port, p.mac, ...p.sources]
      .join(' ')
      .toLowerCase()
      .includes(query.trim().toLowerCase())
  })
  const canEnforce =
    !outdated &&
    !draft &&
    !data.error &&
    (current.mode === 'monitor' || (current.mode === 'trial' && remaining > 0)) &&
    rows.length > 0 &&
    rows.every((p) => p.sources.length > 0) &&
    current.bridges.every((b) => rows.some((p) => p.bridge === b))
  const edit = (next: Policy) => {
    setBaseRevision((r) => r ?? data.revision)
    setDraft(next)
    setPreview(null)
    setProblem('')
  }

  async function submit(action: Mode | 'preview') {
    const policy = { ...editing, mode: action === 'preview' ? ('monitor' as const) : action }
    if (action !== 'preview') {
      const message = {
        trial: 'Test filtering for 90 seconds. Check guest connectivity, then keep the rules or let the trial expire.',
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
        const updated = await api.put<Status>(
          path,
          action === 'disabled' ? { ...current, mode: action } : policy,
          action === 'disabled' ? currentRevision : (baseRevision ?? preview?.revision ?? currentRevision),
        )
        setClock(Date.now())
        setBaseRevision(undefined)
        status.setData(updated)
        setDraft(null)
        setPreview(null)
        toast('Network Guard updated')
      }
    } catch (e) {
      setProblem(errorMessage(e))
      await status.reload()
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
        {(current.mode !== 'disabled' || data.error) && (
          <button className="btn btn-outline-danger" disabled={busy} onClick={() => submit('disabled')}>
            Disable
          </button>
        )}
      </PageHead>
      <ErrorBox error={problem || data.error || status.error || bridges.error} />
      {outdated && (
        <div className="alert alert-warning">
          The active inventory or policy changed. Discard this draft and review the new state.
        </div>
      )}
      {current.mode === 'trial' && (
        <div className="alert alert-warning d-flex flex-wrap gap-3 align-items-center" role="status">
          <strong>{remaining ? 'Trial · ' + remaining + 's remaining' : 'Trial ended · refreshing status'}</strong>
          <span>Test guest connectivity now. Filtering expires unless you keep it.</span>
          <button disabled={busy || !canEnforce} className="btn btn-danger ms-auto" onClick={() => submit('enforce')}>
            Keep enforcement
          </button>
          <button disabled={busy} className="btn btn-outline-secondary" onClick={() => submit('monitor')}>
            Return to Monitor
          </button>
        </div>
      )}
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
            label={['enforce', 'trial'].includes(current.mode) ? 'Packets dropped' : 'Unmatched packets'}
            icon="activity"
            value={Object.values(data.violations)
              .reduce((a, b) => a + b, 0)
              .toLocaleString()}
            hint="Since the last rule replacement"
          />
        </div>
      </div>
      {warnings.length > 0 && (
        <div className="alert alert-warning">
          {warnings.map((w, i) => (
            <div key={i}>{w}</div>
          ))}
        </div>
      )}
      <fieldset disabled={busy || current.mode === 'trial'}>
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
                disabled={outdated || !editing.bridges.length}
                onClick={() => submit('preview')}
              >
                Preview
              </button>
              <button
                className="btn btn-primary"
                disabled={outdated || !editing.bridges.length}
                onClick={() => submit('monitor')}
              >
                Apply Monitor
              </button>
              {current.mode === 'monitor' && (
                <button className="btn btn-outline-danger" disabled={!canEnforce} onClick={() => submit('trial')}>
                  Test for 90 seconds
                </button>
              )}
              {(draft || preview) && (
                <button
                  className="btn btn-outline-secondary"
                  onClick={() => {
                    setPreview(null)
                    setBaseRevision(undefined)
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
          {preview && (
            <div className="card-body border-bottom">
              <strong>Policy changes</strong>
              <div className="d-flex flex-wrap gap-2 my-2">
                <span className="badge text-bg-success">{preview.changes.added.length} added</span>
                <span className="badge text-bg-danger">{preview.changes.removed.length} removed</span>
              </div>
              {preview.changes.removed.map((line) => (
                <div key={line} className="text-danger small font-monospace">
                  − {line}
                </div>
              ))}
              {preview.changes.added.map((line) => (
                <div key={line} className="text-success small font-monospace">
                  + {line}
                </div>
              ))}
            </div>
          )}
          <div className="card-header">{preview ? 'Preview · no changes applied' : 'Current guest ports'}</div>
          {rows.length > 0 && (
            <div className="d-flex align-items-center flex-wrap gap-3 p-3">
              <SearchInput value={query} onChange={setQuery} placeholder="Guest, bridge, IP or MAC" />
              <label>
                <input
                  type="checkbox"
                  className="form-check-input me-2"
                  checked={issuesOnly}
                  onChange={(e) => setIssuesOnly(e.target.checked)}
                />
                Missing IP or unmatched traffic
              </label>
              <span className="text-body-secondary ms-auto">
                {visible.length} of {rows.length} ports
              </span>
            </div>
          )}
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
                  {visible.map(({ vmid, nic, bridge, mac, port, sources, origins }) => (
                    <tr key={port}>
                      <td>
                        {vmid} · {nic}
                      </td>
                      <td>
                        {bridge}
                        <div className="small text-body-secondary">{port}</div>
                      </td>
                      <td className="font-monospace">{mac}</td>
                      <td>
                        {sources.length ? (
                          sources.map((ip) => (
                            <div key={ip} className="text-nowrap">
                              <span className="font-monospace">{ip}</span>{' '}
                              <small className="text-body-secondary">{origins[ip]?.join(' + ')}</small>
                            </div>
                          ))
                        ) : (
                          <span className="text-warning">No address</span>
                        )}
                      </td>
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
      {data.events.length > 0 && (
        <details className="card mt-3 p-3">
          <summary>Recent activity · {data.events.length}</summary>
          {data.events.map((e, i) => (
            <div className="mt-2 small" key={i}>
              <span className="text-body-secondary me-2">{new Date(e.time * 1000).toLocaleString()}</span>
              {e.message}
            </div>
          ))}
        </details>
      )}
    </>
  )
}
