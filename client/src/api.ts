import type { Anchor, DiffFile, DiffHunk, DiffLine, DiffResponse, Note, RepoInfo, Turn, DiffSource } from '../../shared/types'

export type Source = DiffSource
export type NoteMode = Note['mode']
export type { Anchor, DiffFile, DiffHunk, DiffLine, DiffResponse, Note, Turn }

export interface Session {
  id: string
  name?: string
  status?: string
}

export interface Worktree {
  path: string
  name: string
  branch: string
  current: boolean
  changes: number | null
}

export interface Bootstrap {
  repo: RepoInfo
  turns: Turn[]
  sessions: Session[]
}

export interface GitRefSuggestion {
  name: string
  kind: 'branch' | 'tag' | 'commit'
  detail?: string
}

const pageParams = new URLSearchParams(window.location.search)
const session = pageParams.get('session')
const reviewKey = `diff-tool-review:${session}`
const fragment = new URLSearchParams(window.location.hash.slice(1))
const access = fragment.get('review')
if (access && session?.startsWith('pi:')) {
  sessionStorage.setItem(reviewKey, access)
  window.history.replaceState(null, '', window.location.pathname + window.location.search)
}
const reviewToken = session?.startsWith('pi:') ? sessionStorage.getItem(reviewKey) : null
const urlToken = pageParams.get('token')
if (urlToken) {
  sessionStorage.setItem('diff-tool-token', urlToken)
  pageParams.delete('token')
  const query = pageParams.toString()
  window.history.replaceState(null, '', `${window.location.pathname}${query ? `?${query}` : ''}${window.location.hash}`)
}

async function request<T>(url: string, init?: RequestInit): Promise<T> {
  const token = sessionStorage.getItem('diff-tool-token')
  const response = await fetch(url, {
    ...init,
    headers: { ...(init?.body ? { 'Content-Type': 'application/json' } : {}), ...(token ? { 'X-Diff-Tool-Token': token } : {}), ...(reviewToken ? { 'X-Diff-Tool-Review': reviewToken } : {}), ...init?.headers },
  })
  let value: unknown
  try {
    value = await response.json()
  } catch {
    throw new Error(`Request failed (${response.status})`)
  }
  if (!response.ok) {
    const error = value as { error?: string; message?: string }
    throw new Error(error.message || error.error || `Request failed (${response.status})`)
  }
  return value as T
}

export const api = {
  bootstrap: () => request<Bootstrap>('/api/bootstrap'),
  worktrees: () => request<{ worktrees: Worktree[] }>('/api/worktrees'),
  refs: (query = '') => request<{ refs: GitRefSuggestion[] }>(`/api/refs?q=${encodeURIComponent(query)}`),
  diff: (query: { source: Source; target?: string; base?: string; turnId?: string }) => {
    const params = new URLSearchParams()
    params.set('source', query.source)
    const worktree = pageParams.get('worktree')
    if (worktree) params.set('worktree', worktree)
    if (query.target) params.set('target', query.target)
    if (query.base) params.set('base', query.base)
    if (query.turnId) params.set('turnId', query.turnId)
    return request<DiffResponse>(`/api/diff?${params}`)
  },
  notes: (reviewId: string) => request<{ notes: Note[] }>(`/api/notes?reviewId=${encodeURIComponent(reviewId)}`),
  createNote: (body: { reviewId: string; mode: NoteMode; body: string; anchor: Anchor; sessionId?: string }) =>
    request<{ note: Note }>('/api/notes', { method: 'POST', body: JSON.stringify(body) }),
  sendNote: (id: string) =>
    request<{ note: Note; payload: string; delivered: boolean; error?: string }>(`/api/notes/${encodeURIComponent(id)}/send`, { method: 'POST', body: '{}' }),
  cancelNote: (id: string) =>
    request<{ notes: Note[] }>(`/api/notes/${encodeURIComponent(id)}/cancel`, { method: 'POST', body: '{}' }),
  updateNote: (id: string, body: { body: string; mode: NoteMode }) =>
    request<{ note: Note }>(`/api/notes/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify(body) }),
  deleteNote: (id: string) =>
    request<{ deleted: boolean }>(`/api/notes/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  sendBatch: (ids: string[]) =>
    request<{ notes: Note[]; payload: string; delivered: boolean; error?: string }>('/api/notes/send-batch', { method: 'POST', body: JSON.stringify({ ids }) }),
}
