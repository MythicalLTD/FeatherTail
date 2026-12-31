// Standalone server-side client. The UI shares these types but uses a session cookie.
export type Mode = 'disabled' | 'monitor' | 'trial' | 'enforce'
export type Identity = { bridge: string; vmid: number; nic: string; mac: string }
export type Grant = Identity & { source: string }
export type Port = Identity & { port: string; sources: string[]; origins: Record<string, string[]> }
export type Policy = { mode: Mode; bridges: string[]; manual: Grant[] }
export type Review = { added: string[]; removed: string[]; warnings: string[] }
export type Status = {
  revision: string
  trial_until: number | null
  events: { time: number; message: string }[]
  warnings: string[]
  policy: Policy
  ports: Port[]
  violations: Record<string, number>
  last_sync: number | null
  error: string | null
}
export type Preview = { revision: string; changes: Review; ports: Port[]; blocked_reason: string | null; rules: string }
export class GuardApiError extends Error {
  readonly status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

/** For trusted server code only. Never put the administrator token in a frontend bundle. */
export function networkGuard(origin: string, token: string) {
  const base = new URL(origin)
  const loopback = ['localhost', '127.0.0.1', '[::1]'].includes(base.hostname)
  if (base.protocol !== 'https:' && !(base.protocol === 'http:' && loopback)) {
    throw new Error('Use HTTPS or loopback HTTP')
  }
  if (base.username || base.password || base.search || base.hash || !token.trim()) {
    throw new Error('Check the node URL and token')
  }
  const endpoint = base.href.replace(/\/$/, '') + '/api/v1/admin/network-guard'
  async function send<T>(method: 'GET' | 'POST' | 'PUT', policy?: Policy, revision?: string): Promise<T> {
    const response = await fetch(endpoint + (method === 'POST' ? '/preview' : ''), {
      method,
      signal: AbortSignal.timeout(15000),
      redirect: 'error',
      headers: {
        Authorization: 'Bearer ' + token,
        'Content-Type': 'application/json',
        ...(revision ? { 'If-Match': JSON.stringify(revision) } : {}),
      },
      body: policy ? JSON.stringify(policy) : undefined,
    })
    if (!response.ok) {
      const message = await response.text()
      throw new GuardApiError(response.status, message.slice(0, 2048))
    }
    return response.json() as Promise<T>
  }
  return {
    status: () => send<Status>('GET'),
    preview: (policy: Policy) => send<Preview>('POST', policy),
    apply: (policy: Policy, revision: string) => {
      if (!revision) throw new Error('A reviewed revision is required')
      return send<Status>('PUT', policy, revision)
    },
  }
}
