import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { api, type Worktree, type Anchor, type Bootstrap, type DiffFile, type DiffHunk, type DiffLine, type DiffResponse, type Note, type NoteMode, type Source } from './api'
import { RefPicker } from './RefPicker'
import { highlightFile, type SyntaxToken } from './syntax'

type ViewMode = 'file' | 'stream'
type Layout = 'unified' | 'split'
type Composer = { key: string; anchor: Anchor; mode: NoteMode; body: string }
const MANUAL_TARGET = '__copy_prompt__'

const sourceLabels: Record<Source, string> = {
  turn: 'Agent turn',
  worktree: 'Worktree',
  commit: 'Commit',
  branch: 'Branch',
}

function Icon({ name, size = 18 }: { name: 'plus' | 'search' | 'check' | 'close' | 'copy' | 'menu' | 'chevron' | 'arrow' | 'layers' | 'refresh' | 'message' | 'file' | 'spark' | 'send'; size?: number }) {
  const paths: Record<typeof name, ReactNode> = {
    plus: <path d="M12 5v14M5 12h14" />,
    search: <><circle cx="10.8" cy="10.8" r="6.8" /><path d="m16 16 4.5 4.5" /></>,
    check: <path d="m5 12 4.5 4.5L19 7" />,
    close: <path d="M6 6 18 18M18 6 6 18" />,
    copy: <><rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" /></>,
    menu: <path d="M4 7h16M4 12h16M4 17h16" />,
    chevron: <path d="m9 18 6-6-6-6" />,
    arrow: <path d="M5 12h14m-6-6 6 6-6 6" />,
    layers: <><rect x="4" y="4" width="13" height="13" rx="2" /><path d="M8 20h10a2 2 0 0 0 2-2V8" /></>,
    refresh: <><path d="M20 11a8 8 0 1 0-2 6" /><path d="M20 4v7h-7" /></>,
    message: <path d="M20 11.5a7.5 7.5 0 0 1-7.5 7.5H5l1.4-3A7.5 7.5 0 1 1 20 11.5Z" />,
    file: <><path d="M6 3h8l4 4v14H6z" /><path d="M14 3v5h4" /></>,
    spark: <><path d="m12 2 1.8 6.2L20 10l-6.2 1.8L12 18l-1.8-6.2L4 10l6.2-1.8z" /><path d="m19 17 .5 1.5L21 19l-1.5.5L19 21l-.5-1.5L17 19l1.5-.5z" /></>,
    send: <><path d="m3 11 18-8-8 18-2-8z" /><path d="m11 13 10-10" /></>,
  }
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[name]}</svg>
}

function pathName(file: DiffFile) {
  return file.newPath || file.oldPath || 'Untitled file'
}

function shortName(path: string) {
  return path.split('/').pop() || path
}

function dirName(path: string) {
  const i = path.lastIndexOf('/')
  return i >= 0 ? path.slice(0, i + 1) : ''
}

function statusLabel(status: string) {
  const s = status.toLowerCase()
  if (s === 'added' || s === 'a') return 'A'
  if (s === 'deleted' || s === 'd') return 'D'
  if (s === 'renamed' || s === 'r') return 'R'
  return 'M'
}

function loadPreference<T>(key: string, fallback: T): T {
  try {
    const value = localStorage.getItem(key)
    return value ? JSON.parse(value) as T : fallback
  } catch {
    return fallback
  }
}

function lineKey(line: DiffLine, index: number) {
  return `${line.oldLine ?? '-'}:${line.newLine ?? '-'}:${index}`
}

function makeAnchor(file: DiffFile, line: DiffLine, revision: string | undefined): Anchor {
  return {
    path: pathName(file),
    oldLine: line.oldLine ?? undefined,
    newLine: line.newLine ?? undefined,
    side: line.type === 'delete' ? 'old' : 'new',
    revision,
    originalText: line.text,
  }
}

function anchorLabel(anchor: Anchor) {
  const start = anchor.newLine ?? anchor.oldLine
  const end = anchor.endNewLine ?? anchor.endOldLine
  return `${shortName(anchor.path)}:${start || '?'}${end && end !== start ? `–${end}` : ''}`
}

function matchingNotes(file: DiffFile, notes: Note[]) {
  const all = file.hunks.flatMap((hunk, hi) => hunk.lines.map((line, li) => ({ key: `${hi}:${li}`, line })))
  const mapping = new Map<string, Note[]>()
  const detached: Note[] = []
  for (const note of notes.filter((n) => n.anchor.path === pathName(file) || n.anchor.path === file.oldPath)) {
    const target = note.anchor.endNewLine ?? note.anchor.newLine ?? note.anchor.endOldLine ?? note.anchor.oldLine
    const lineKind = note.anchor.side === 'old' ? 'oldLine' : 'newLine'
    let winner = all.find(({ line }) => line[lineKind] === target && (!note.anchor.originalText || line.text === note.anchor.originalText))
    if (!winner && note.anchor.originalText) {
      const candidates = all.filter(({ line }) => line.text === note.anchor.originalText)
      candidates.sort((a, b) => Math.abs((a.line[lineKind] ?? 0) - (target ?? 0)) - Math.abs((b.line[lineKind] ?? 0) - (target ?? 0)))
      winner = candidates[0]
    }
    if (!winner && target != null) {
      const candidates = all.filter(({ line }) => line[lineKind] != null)
      candidates.sort((a, b) => Math.abs((a.line[lineKind] ?? 0) - target) - Math.abs((b.line[lineKind] ?? 0) - target))
      winner = candidates[0]
    }
    if (!winner) {
      detached.push(note)
      continue
    }
    mapping.set(winner.key, [...(mapping.get(winner.key) || []), note])
  }
  return { mapping, detached }
}

type IndexedLine = { line: DiffLine; index: number }
type SplitRow = { old?: IndexedLine; next?: IndexedLine; meta?: IndexedLine }

function splitRows(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = []
  for (let index = 0; index < lines.length;) {
    const line = lines[index]
    if (line.type === 'context') {
      const entry = { line, index }
      rows.push({ old: entry, next: entry })
      index++
      continue
    }
    if (line.type === 'meta') {
      rows.push({ meta: { line, index } })
      index++
      continue
    }
    const removed: IndexedLine[] = []
    const added: IndexedLine[] = []
    while (index < lines.length && (lines[index].type === 'delete' || lines[index].type === 'add')) {
      const entry = { line: lines[index], index }
      if (entry.line.type === 'delete') removed.push(entry)
      else added.push(entry)
      index++
    }
    for (let offset = 0; offset < Math.max(removed.length, added.length); offset++) {
      rows.push({ old: removed[offset], next: added[offset] })
    }
  }
  return rows
}

function NoteCard({ note, onSend, onCancel }: { note: Note; onSend: (note: Note) => void; onCancel: (note: Note) => void }) {
  const draft = note.status === 'draft'
  return <article className={`note-card ${note.mode === 'ask' ? 'note-question' : 'note-change'}`}>
    <div className="note-topline">
      <div className="note-type"><Icon name={note.mode === 'ask' ? 'spark' : 'message'} size={15} />{note.mode === 'ask' ? 'Clarification' : 'Change request'}</div>
      <span className={`note-status ${draft ? 'note-status-draft' : ''}`}>{draft ? 'Draft' : note.answer ? 'Answered' : note.status === 'queued' ? 'Queued' : note.status}</span>
    </div>
    <div className="note-text">{note.body}</div>
    {(note.answer || note.reply) && <div className="note-answer"><div className="answer-label">Agent {note.mode === 'ask' ? 'answer' : 'reply'}</div><div>{note.answer || note.reply}</div></div>}
    {draft && <div className="note-actions"><button className="text-button" onClick={() => onSend(note)}>Send this {note.mode === 'ask' ? 'question' : 'request'} <Icon name="arrow" size={15} /></button></div>}
    {note.status === 'queued' && <div className="note-actions"><button className="text-button" onClick={() => onCancel(note)}>Cancel queued send</button></div>}
  </article>
}

function InlineComposer({ composer, onMode, onBody, onClose, onSave, busy, targetRequired }: {
  composer: Composer
  onMode: (mode: NoteMode) => void
  onBody: (body: string) => void
  onClose: () => void
  onSave: (send: boolean) => void
  busy: boolean
  targetRequired: boolean
}) {
  const textRef = useRef<HTMLTextAreaElement>(null)
  useEffect(() => { textRef.current?.focus() }, [composer.key])
  const ask = composer.mode === 'ask'
  return <div className="composer" onKeyDown={(event) => {
    if (event.key === 'Tab' && event.shiftKey) {
      event.preventDefault()
      onMode(ask ? 'change' : 'ask')
    }
  }}>
    <div className="composer-head">
      <div className="mode-switch" role="group" aria-label="Comment type">
        <button className={!ask ? 'active' : ''} onClick={() => onMode('change')} type="button">Request change</button>
        <button className={ask ? 'active' : ''} onClick={() => onMode('ask')} type="button">Ask clarification</button>
      </div>
      <button className="icon-button" title="Close composer" aria-label="Close composer" onClick={onClose}><Icon name="close" size={16} /></button>
    </div>
    <div className="composer-anchor"><span className="anchor-dot" /> {anchorLabel(composer.anchor)} <span className="shortcut-hint">Shift+Tab to switch mode</span></div>
    <textarea ref={textRef} value={composer.body} onChange={(e) => onBody(e.target.value)} placeholder={ask ? 'What would you like to understand about this code?' : 'What should the agent change here?'} rows={3} />
    <div className="composer-footer">
      <span>{targetRequired ? 'Choose an agent session above to save or send.' : ask ? 'One focused question, answered right here.' : 'Send this request now or collect it for later.'}</span>
      <div className="composer-buttons">
        <button className="button-secondary" disabled={!composer.body.trim() || busy || targetRequired} onClick={() => onSave(false)}>Add to batch</button>
        <button className="button-primary" disabled={!composer.body.trim() || busy || targetRequired} onClick={() => onSave(true)}><Icon name="send" size={15} />{ask ? 'Ask now' : 'Send now'}</button>
      </div>
    </div>
  </div>
}

function CodeLine({ text, tokens }: { text?: string; tokens?: SyntaxToken[] }) {
  return <code>{tokens ? tokens.map(({ text, className }, index) => (
    className ? <span key={index} className={className}>{text}</span> : text
  )) : text || ' '}</code>
}

function FileDiff({ file, notes, composer, onOpenComposer, onComposerMode, onComposerBody, onComposerClose, onComposerSave, onSendNote, onCancelNote, busy, targetRequired, reviewed, onReviewed, layout }: {
  file: DiffFile
  notes: Note[]
  composer: Composer | null
  onOpenComposer: (file: DiffFile, line: DiffLine, key: string, extendRange: boolean) => void
  onComposerMode: (mode: NoteMode) => void
  onComposerBody: (body: string) => void
  onComposerClose: () => void
  onComposerSave: (send: boolean) => void
  onSendNote: (note: Note) => void
  onCancelNote: (note: Note) => void
  busy: boolean
  targetRequired: boolean
  reviewed: boolean
  onReviewed: () => void
  layout: Layout
}) {
  const { mapping, detached } = useMemo(() => matchingNotes(file, notes), [file, notes])
  const syntax = useMemo(() => highlightFile(file), [file])
  const path = pathName(file)
  function splitCell(entry: IndexedLine | undefined, side: 'old' | 'new', hunkIndex: number) {
    const line = entry?.line
    const canComment = line && !(side === 'old' && line.type === 'context')
    return <div className={`split-cell ${line ? `line-${line.type}` : 'is-empty'}`}>
      {canComment ? <button className="line-add" title="Add comment (Shift+click to select a range)" aria-label={`Add comment on ${path} line ${line.newLine ?? line.oldLine ?? ''}`} onClick={(event) => onOpenComposer(file, line, `${file.id}:${hunkIndex}:${entry.index}`, event.shiftKey)}><Icon name="plus" size={14} /></button> : <span className="split-gutter" />}
      <span className="line-number">{side === 'old' ? line?.oldLine ?? '' : line?.newLine ?? ''}</span>
      <span className="line-sign">{line?.type === 'add' ? '+' : line?.type === 'delete' ? '−' : ' '}</span>
      <CodeLine text={line?.text} tokens={entry && syntax[hunkIndex][side]?.get(entry.index)} />
    </div>
  }
  return <section className="file-section" id={`file-${CSS.escape(file.id)}`}>
    <div className="file-heading">
      <div className="file-heading-main">
        <span className={`file-status status-${statusLabel(file.status).toLowerCase()}`}>{statusLabel(file.status)}</span>
        <div className="file-heading-path" title={path}><span>{dirName(path)}</span><strong>{shortName(path)}</strong></div>
        <span className="file-change-count"><b>+{file.additions}</b> <em>−{file.deletions}</em></span>
      </div>
      <button className={`reviewed-button ${reviewed ? 'is-reviewed' : ''}`} onClick={onReviewed} aria-label={reviewed ? `Mark ${path} unreviewed` : `Mark ${path} reviewed`} title={reviewed ? 'Mark unreviewed' : 'Mark reviewed'}><Icon name="check" size={16} /><span>{reviewed ? 'Reviewed' : 'Mark reviewed'}</span></button>
    </div>
    {file.hunks.length === 0 && <div className="file-no-diff">No text diff is available for this file.</div>}
    <div className={`file-hunks ${layout === 'split' ? 'layout-split' : ''}`}>
      {file.hunks.map((hunk: DiffHunk, hi: number) => <div className="hunk" key={`${hunk.header}:${hi}`}>
        <div className="hunk-heading">{hunk.header}</div>
        {layout === 'split' ? splitRows(hunk.lines).map((row, rowIndex) => {
          const indices = [...new Set([row.old?.index, row.next?.index, row.meta?.index].filter((value): value is number => value !== undefined))]
          const rowNotes = indices.flatMap((index) => mapping.get(`${hi}:${index}`) || [])
          const active = indices.some((index) => composer?.key === `${file.id}:${hi}:${index}`)
          return <div className="split-row-wrap" key={`${hi}:${rowIndex}`}>
            {row.meta ? <div className="split-meta">{row.meta.line.text}</div> : <div className="split-row">{splitCell(row.old, 'old', hi)}{splitCell(row.next, 'new', hi)}</div>}
            {active && <InlineComposer composer={composer!} onMode={onComposerMode} onBody={onComposerBody} onClose={onComposerClose} onSave={onComposerSave} busy={busy} targetRequired={targetRequired} />}
            {rowNotes.map((note) => <NoteCard note={note} key={note.id} onSend={onSendNote} onCancel={onCancelNote} />)}
          </div>
        }) : hunk.lines.map((line, li) => {
          const key = `${hi}:${li}`
          const noteList = mapping.get(key) || []
          const active = composer?.key === `${file.id}:${key}`
          return <div className="diff-line-wrap" key={lineKey(line, li)}>
            <div className={`diff-line line-${line.type}`}>
              <button className="line-add" title="Add comment (Shift+click to select a range)" aria-label={`Add comment on ${path} line ${line.newLine ?? line.oldLine ?? ''}`} onClick={(event) => onOpenComposer(file, line, `${file.id}:${key}`, event.shiftKey)}><Icon name="plus" size={14} /></button>
              <span className="line-number old-number">{line.oldLine ?? ''}</span>
              <span className="line-number new-number">{line.newLine ?? ''}</span>
              <span className="line-sign">{line.type === 'add' ? '+' : line.type === 'delete' ? '−' : ' '}</span>
              <CodeLine text={line.text} tokens={syntax[hi][line.type === 'delete' ? 'old' : 'new']?.get(li)} />
            </div>
            {active && <InlineComposer composer={composer} onMode={onComposerMode} onBody={onComposerBody} onClose={onComposerClose} onSave={onComposerSave} busy={busy} targetRequired={targetRequired} />}
            {noteList.map((note) => <NoteCard note={note} key={note.id} onSend={onSendNote} onCancel={onCancelNote} />)}
          </div>
        })}
      </div>)}
    </div>
    {detached.length > 0 && <div className="detached-notes"><div className="detached-label">Notes on earlier code</div>{detached.map((note) => <NoteCard note={note} key={note.id} onSend={onSendNote} onCancel={onCancelNote} />)}</div>}
  </section>
}

export default function App() {
  const worktree = new URLSearchParams(window.location.search).get('worktree') || ''
  const [trees, setTrees] = useState<Worktree[]>([])
  const currentTree = trees.find(tree => worktree ? tree.path === worktree : tree.current)
  const [bootstrap, setBootstrap] = useState<Bootstrap | null>(null)
  const [source, setSource] = useState<Source>('worktree')
  const [targetInput, setTargetInput] = useState('')
  const [baseInput, setBaseInput] = useState('')
  const [target, setTarget] = useState('')
  const [base, setBase] = useState('')
  const [turnId, setTurnId] = useState('')
  const [diff, setDiff] = useState<DiffResponse | null>(null)
  const [notes, setNotes] = useState<Note[]>([])
  const [selectedFileId, setSelectedFileId] = useState('')
  const [fileSearch, setFileSearch] = useState('')
  const [viewMode, setViewMode] = useState<ViewMode>(() => loadPreference('diff-tool-view', 'file'))
  const [layout, setLayout] = useState<Layout>(() => loadPreference('diff-tool-layout', 'unified'))
  const [reviewed, setReviewed] = useState<string[]>([])
  const [composer, setComposer] = useState<Composer | null>(null)
  const [trayOpen, setTrayOpen] = useState(false)
  const [selectedDraftIds, setSelectedDraftIds] = useState<string[]>([])
  const [editingNoteId, setEditingNoteId] = useState('')
  const [editingBody, setEditingBody] = useState('')
  const [editingMode, setEditingMode] = useState<NoteMode>('change')
  const [sidebarOpen, setSidebarOpen] = useState(false)
  const [payload, setPayload] = useState('')
  const [deliveryReason, setDeliveryReason] = useState('')
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [updated, setUpdated] = useState(false)
  const [sessionId, setSessionId] = useState('')
  const [theme, setTheme] = useState<'dark' | 'light'>(() => loadPreference('diff-tool-theme', 'dark'))
  useEffect(() => {
    document.documentElement.dataset.theme = theme
    localStorage.setItem('diff-tool-theme', JSON.stringify(theme))
  }, [theme])
  const diffRevisionRef = useRef('')

  useEffect(() => {
    api.bootstrap().then((data) => {
      setBootstrap(data)
      const savedSession = loadPreference<string>(`diff-tool-session:${data.repo.path}`, '')
      let initialSession = savedSession === MANUAL_TARGET || data.sessions.some((session) => session.id === savedSession)
        ? savedSession : data.sessions.length === 1 ? data.sessions[0].id : data.sessions.length === 0 ? MANUAL_TARGET : ''
      const params = new URLSearchParams(window.location.search)
      const requestedTurnId = params.get('turnId')
      const requested = data.turns.find((turn) => turn.id === requestedTurnId && turn.status === 'ready')
      if (requested && data.sessions.some((session) => session.id === requested.sessionId)) initialSession = requested.sessionId
      else if (requested && requested.sessionId !== 'local') initialSession = ''
      const pinned = params.get('session')
      if (pinned) {
        const connected = data.sessions.some(session => session.id === pinned)
        initialSession = connected ? pinned : MANUAL_TARGET
        if (!connected && pinned !== 'local') setMessage('Agent unavailable. Copy feedback or choose a session.')
      }
      setSessionId(initialSession)
      const requestedSource = params.get('source')
      if (requestedSource === 'worktree' || requestedSource === 'branch') {
        const ref = params.get('base') || ''
        setSource(requestedSource)
        setBaseInput(ref)
        setBase(ref)
        return
      }
      const latest = requested || (data.sessions.length > 1 && !initialSession ? undefined
        : data.turns.find((turn) => turn.status === 'ready' && (data.sessions.length === 0 || !initialSession || turn.sessionId === initialSession || turn.sessionId === 'local')))
      if (latest) {
        setSource('turn')
        setTurnId(latest.id)
      }
    }).catch((e) => setError(e.message))
  }, [])

  useEffect(() => {
    let active = true
    const refresh = () => api.worktrees().then(data => {
      if (active) setTrees(data.worktrees)
    }).catch(() => { /* Keep the current review available if discovery fails. */ })
    void refresh()
    window.addEventListener('focus', refresh)
    return () => { active = false; window.removeEventListener('focus', refresh) }
  }, [])

  async function switchTree(path: string) {
    if (saving || !(await stashComposer())) return
    const url = new URL(window.location.href)
    if (path) url.searchParams.set('worktree', path)
    else url.searchParams.delete('worktree')
    url.searchParams.set('source', 'worktree')
    url.searchParams.delete('turnId')
    url.searchParams.delete('base')
    if (sessionId) url.searchParams.set('session', sessionId === MANUAL_TARGET ? 'local' : sessionId)
    window.location.assign(url)
  }

  const loadDiff = useCallback(async (silent = false) => {
    if (!bootstrap) return
    if (!silent) setLoading(true)
    try {
      const data = await api.diff({ source, target: target || undefined, base: base || undefined, turnId: turnId || undefined })
      if (silent && diffRevisionRef.current && diffRevisionRef.current !== data.revision) setUpdated(true)
      diffRevisionRef.current = data.revision
      setDiff(data)
      setSelectedFileId((current) => data.files.some((file) => file.id === current) ? current : (data.files[0]?.id || ''))
      if (!silent) setError('')
    } catch (e) {
      if (!silent) setError((e as Error).message)
    } finally {
      if (!silent) setLoading(false)
    }
  }, [bootstrap, source, target, base, turnId])

  useEffect(() => { void loadDiff() }, [loadDiff])
  useEffect(() => {
    if (!diff?.id) return
    let active = true
    api.notes(diff.id).then(({ notes }) => { if (active) setNotes(notes) }).catch((e) => setError(e.message))
    return () => { active = false }
  }, [diff?.id])
  useEffect(() => {
    if (!diff?.id) return
    const timer = window.setInterval(() => {
      void api.notes(diff.id).then(({ notes }) => setNotes(notes)).catch(() => undefined)
    }, 4000)
    return () => window.clearInterval(timer)
  }, [diff?.id])
  useEffect(() => {
    if (source !== 'worktree' && source !== 'turn') return
    const timer = window.setInterval(() => { void loadDiff(true) }, 5000)
    return () => window.clearInterval(timer)
  }, [source, loadDiff])
  useEffect(() => { localStorage.setItem('diff-tool-view', JSON.stringify(viewMode)) }, [viewMode])
  useEffect(() => { localStorage.setItem('diff-tool-layout', JSON.stringify(layout)) }, [layout])
  useEffect(() => {
    if (!diff) return
    setReviewed(loadPreference<string[]>(`diff-tool-reviewed:${diff.id}`, []))
  }, [diff?.id])

  const fileGroups = useMemo(() => {
    const groups = new Map<string, DiffFile[]>()
    const query = fileSearch.toLowerCase()
    for (const file of diff?.files || []) {
      if (!pathName(file).toLowerCase().includes(query)) continue
      const key = file.submodulePath ?? ''
      const group = groups.get(key) ?? []
      group.push(file)
      groups.set(key, group)
    }
    return groups
  }, [diff?.files, fileSearch])
  const selectedFile = diff?.files.find((file) => file.id === selectedFileId) || diff?.files[0]
  const draftNotes = notes.filter((note) => note.status === 'draft')
  const targetRequired = !!bootstrap?.sessions.length && !sessionId
  const noteSessionId = sessionId === MANUAL_TARGET ? null : sessionId || null
  const readyTurns = (bootstrap?.turns || []).filter((turn) => turn.status === 'ready' && (!bootstrap?.sessions.length || !sessionId || turn.sessionId === sessionId || turn.sessionId === 'local'))
  const eligibleDrafts = targetRequired ? [] : draftNotes.filter((note) => note.sessionId === noteSessionId)
  const selectedDrafts = eligibleDrafts.filter((note) => selectedDraftIds.includes(note.id))

  async function selectSource(next: Source) {
    if (next === source || saving) return
    if (next === 'turn' && !sessionId && (bootstrap?.sessions.length || 0) > 1) {
      setMessage('Select an agent session to view its turns.')
      return
    }
    if (!(await stashComposer())) return
    if (next === 'turn' && !readyTurns.length) {
      setMessage('No captured turn for this session. Showing the worktree.')
      next = 'worktree'
    }
    setSource(next)
    setDiff(null)
    setNotes([])
    setUpdated(false)
    setTargetInput('')
    setBaseInput('')
    setTarget('')
    setBase('')
    if (next === 'turn' && !readyTurns.some((turn) => turn.id === turnId)) setTurnId(readyTurns[0].id)
  }

  function chooseFile(file: DiffFile) {
    setSelectedFileId(file.id)
    setSidebarOpen(false)
    if (viewMode === 'stream') {
      requestAnimationFrame(() => document.getElementById(`file-${CSS.escape(file.id)}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' }))
    } else {
      document.querySelector('.review-scroll')?.scrollTo({ top: 0, behavior: 'auto' })
    }
  }

  function toggleReviewed(file: DiffFile) {
    if (!diff) return
    const next = reviewed.includes(file.id) ? reviewed.filter((id) => id !== file.id) : [...reviewed, file.id]
    setReviewed(next)
    localStorage.setItem(`diff-tool-reviewed:${diff.id}`, JSON.stringify(next))
  }

  async function openComposer(file: DiffFile, line: DiffLine, key: string, extendRange: boolean) {
    if (saving) return
    if (composer?.key === key && !extendRange) return
    if (extendRange && composer?.key.startsWith(`${file.id}:`)) {
      const start = composer.key.slice(file.id.length + 1).split(':').map(Number)
      const end = key.slice(file.id.length + 1).split(':').map(Number)
      if (start[0] === end[0]) {
        const hunkLines = file.hunks[start[0]]?.lines
        if (hunkLines) {
          const first = Math.min(start[1], end[1])
          const last = Math.max(start[1], end[1])
          const firstLine = hunkLines[first]
          const lastLine = hunkLines[last]
          setComposer({
            ...composer,
            key,
            anchor: {
              ...makeAnchor(file, firstLine, diff?.revision),
              endOldLine: lastLine.oldLine,
              endNewLine: lastLine.newLine,
              originalText: hunkLines.slice(first, last + 1).map((selected) => selected.text).join('\n'),
            },
          })
          return
        }
      }
    }
    if (composer?.key !== key && !(await stashComposer())) return
    setComposer({ key, anchor: makeAnchor(file, line, diff?.revision), mode: 'change', body: '' })
  }

  async function stashComposer(): Promise<boolean> {
    if (!composer?.body.trim()) { setComposer(null); return true }
    if (targetRequired) { setMessage('Choose an agent session or Copy prompt above to save this comment.'); return false }
    return saveComposer(false)
  }

  async function selectSession(next: string) {
    if (saving || next === sessionId || (sessionId && sessionId !== MANUAL_TARGET && !(await stashComposer()))) return
    setSessionId(next)
    if (bootstrap) localStorage.setItem(`diff-tool-session:${bootstrap.repo.path}`, JSON.stringify(next))
    if (source === 'turn') {
      const turns = (bootstrap?.turns || []).filter((turn) => turn.status === 'ready' && (!bootstrap?.sessions.length || !next || turn.sessionId === next || turn.sessionId === 'local'))
      if (turns.length) {
        setTurnId(turns[0].id)
        setDiff(null)
        setNotes([])
      } else {
        setSource('worktree')
        setDiff(null)
        setNotes([])
        setMessage('No captured turn for this session. Showing the worktree.')
      }
    }
  }

  async function selectTurn(next: string) {
    if (saving || next === turnId || !(await stashComposer())) return
    setTurnId(next)
    setDiff(null)
    setNotes([])
  }

  async function applyComparison(nextTarget = targetInput.trim(), nextBase = baseInput.trim()) {
    if (saving) return
    if (nextTarget === target && nextBase === base) { void loadDiff(); return }
    if (!(await stashComposer())) return
    setTarget(nextTarget)
    setBase(nextBase)
    setDiff(null)
    setNotes([])
  }

  function openBatch() {
    setSelectedDraftIds(eligibleDrafts.map((note) => note.id))
    setTrayOpen(true)
  }

  function editDraft(note: Note) {
    setEditingNoteId(note.id)
    setEditingBody(note.body)
    setEditingMode(note.mode)
  }

  async function saveDraftEdit() {
    if (!editingNoteId || !editingBody.trim()) return
    setSaving(true)
    try {
      await api.updateNote(editingNoteId, { body: editingBody.trim(), mode: editingMode })
      if (diff) await reloadNotes(diff.id)
      setEditingNoteId('')
      setMessage('Draft updated')
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }

  async function removeDraft(note: Note) {
    setSaving(true)
    try {
      await api.deleteNote(note.id)
      await reloadNotes(note.reviewId)
      setSelectedDraftIds((current) => current.filter((id) => id !== note.id))
      if (editingNoteId === note.id) setEditingNoteId('')
      setMessage('Draft removed')
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }

  async function reloadNotes(reviewId: string) {
    const response = await api.notes(reviewId)
    setNotes(response.notes)
  }

  async function sendExisting(note: Note) {
    if (targetRequired) { setMessage('Choose an agent session or Copy prompt first.'); return }
    if (bootstrap?.sessions.length && note.sessionId !== noteSessionId) {
      setMessage('Select this draft’s original target in the agent menu to send it.')
      return
    }
    setSaving(true)
    try {
      const result = await api.sendNote(note.id)
      await reloadNotes(note.reviewId)
      if (!result.delivered && result.note.status === 'queued') setMessage('Queued until the agent is idle')
      else if (!result.delivered) { setDeliveryReason(result.error || 'Direct delivery is unavailable.'); setPayload(result.payload) }
      else setMessage('Sent to agent')
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }

  async function cancelQueued(note: Note) {
    setSaving(true)
    try {
      await api.cancelNote(note.id)
      await reloadNotes(note.reviewId)
      setMessage('Queued send cancelled')
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }

  async function saveComposer(send: boolean): Promise<boolean> {
    if (!diff || !composer?.body.trim()) return false
    if (targetRequired) { setMessage('Choose an agent session or Copy prompt first.'); return false }
    setSaving(true)
    try {
      const result = await api.createNote({ reviewId: diff.id, mode: composer.mode, body: composer.body.trim(), anchor: worktree ? { ...composer.anchor, worktree } : composer.anchor, sessionId: noteSessionId || undefined })
      setComposer(null)
      await reloadNotes(diff.id)
      if (send) await sendExisting(result.note)
      else setMessage('Added to batch')
      return true
    } catch (e) {
      setError((e as Error).message)
      return false
    } finally {
      setSaving(false)
    }
  }

  async function sendBatch() {
    if (!selectedDrafts.length) return
    setSaving(true)
    try {
      const result = await api.sendBatch(selectedDrafts.map((note) => note.id))
      await reloadNotes(diff!.id)
      setTrayOpen(false)
      setSelectedDraftIds([])
      if (!result.delivered && result.notes.every((note) => note.status === 'queued')) setMessage('Queued until the agent is idle')
      else if (!result.delivered) { setDeliveryReason(result.error || 'Direct delivery is unavailable.'); setPayload(result.payload) }
      else setMessage('Batch sent to agent')
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSaving(false)
    }
  }

  async function copyPayload() {
    try {
      await navigator.clipboard.writeText(payload)
      setMessage('Copied. Paste this into your agent session.')
    } catch {
      setMessage('Select and copy the text below.')
    }
  }

  useEffect(() => {
    if (!message) return
    const timer = window.setTimeout(() => setMessage(''), 4000)
    return () => window.clearTimeout(timer)
  }, [message])

  return <div className="app-shell">
    <header className="topbar">
      <div className="brand"><div className="brand-symbol"><span /><span /><span /><span /></div><strong>diff tool</strong></div>
      <div className="topbar-divider" />
      <div className="repo-identity"><strong>{bootstrap?.repo.name || 'Repository'}</strong>{trees.length > 1 || worktree ? <select className="tree-picker" aria-label="Review worktree" title={currentTree?.path || worktree} value={worktree} onChange={event => void switchTree(event.target.value)}>
        {worktree && !currentTree && <option value={worktree}>{worktree}</option>}
        {!trees.length && <option value="">Original worktree</option>}
        {trees.map(tree => <option key={tree.path} value={tree.current ? '' : tree.path}>{tree.changes === null ? '?' : tree.changes || 'Clean'} · {tree.branch} · {tree.name}{tree.current ? ' (chat)' : ''}</option>)}
      </select> : <span>{bootstrap?.repo.branch || 'Loading…'}</span>}</div>
      <div className="topbar-spacer" />
      <div className="session-control"><span className="connection-dot" /><select aria-label="Agent session" value={sessionId} onChange={(e) => { void selectSession(e.target.value) }}>
        {bootstrap?.sessions.length ? <><option value="">Select agent session</option>{bootstrap.sessions.map((session) => <option key={session.id} value={session.id}>{session.name || session.id}</option>)}<option value={MANUAL_TARGET}>Copy prompt manually</option></> : <option value={MANUAL_TARGET}>Copy prompt manually</option>}
      </select><Icon name="chevron" size={13} /></div>
      <button className="theme-toggle" type="button" onClick={() => setTheme(theme === 'dark' ? 'light' : 'dark')} aria-label={`Switch to ${theme === 'dark' ? 'light' : 'dark'} mode`} title={`Switch to ${theme === 'dark' ? 'light' : 'dark'} mode`}>{theme === 'dark' ? '☼' : '☾'}<span>{theme === 'dark' ? 'Light' : 'Dark'}</span></button>
      <button className="batch-trigger" onClick={openBatch}><Icon name="layers" size={17} /><span>Batch</span><b>{draftNotes.length}</b></button>
    </header>

    <div className="workspace">
      <aside className={`sidebar ${sidebarOpen ? 'mobile-open' : ''}`}>
        <div className="sidebar-top"><div className="sidebar-title"><span>CHANGED FILES</span><b>{diff?.summary.files ?? 0}</b></div><button className="mobile-close icon-button" onClick={() => setSidebarOpen(false)} aria-label="Close files"><Icon name="close" /></button></div>
        <label className="file-search"><Icon name="search" size={15} /><input value={fileSearch} onChange={(e) => setFileSearch(e.target.value)} placeholder="Find a file…" aria-label="Find a file" /><span>/</span></label>
        <nav className="file-nav" aria-label="Changed files">
          {Array.from(fileGroups, ([module, files]) => {
            const rows = files.map(file => {
            const path = pathName(file)
            const relative = module ? path.slice(module.length + 1) : path
            return <button key={file.id} className={`file-item ${selectedFile?.id === file.id ? 'selected' : ''}`} onClick={() => chooseFile(file)} title={path}>
              <span className={`file-status status-${statusLabel(file.status).toLowerCase()}`}>{statusLabel(file.status)}</span>
              <span className="file-item-name"><strong>{relative ? shortName(relative) : 'Commit pointer'}</strong><small>{dirName(relative) || './'}</small></span>
              {reviewed.includes(file.id) ? <span className="file-reviewed"><Icon name="check" size={14} /></span> : <span className="file-item-count"><b>+{file.additions}</b><em>−{file.deletions}</em></span>}
            </button>
            })
            return module ? <details className="submodule-group" key={module} open><summary title={module}><small>Submodule</small> {module}</summary>{rows}</details> : rows
          })}
          {diff && !fileGroups.size && <div className="file-list-empty">{fileSearch ? 'No matching files' : 'No changed files in this diff'}</div>}
        </nav>
        <div className="sidebar-bottom"><span className="sidebar-progress"><span style={{ width: `${diff?.files.length ? (reviewed.length / diff.files.length) * 100 : 0}%` }} /></span><small>{reviewed.length} of {diff?.files.length || 0} reviewed</small></div>
      </aside>

      <main className="main-pane">
        <div className="review-toolbar">
          <div className="toolbar-row">
            <button className="mobile-files icon-button" aria-label="Show changed files" onClick={() => setSidebarOpen(true)}><Icon name="menu" size={19} /></button>
            <div className="source-tabs" role="tablist" aria-label="Review source">{(['turn', 'worktree', 'commit', 'branch'] as Source[]).map((item) => <button type="button" key={item} role="tab" disabled={item === 'turn' && !!worktree} title={item === 'turn' && worktree ? 'Return to the original worktree for captured turns' : undefined} aria-selected={source === item} className={source === item ? 'active' : ''} onClick={() => { void selectSource(item) }}>{sourceLabels[item]}</button>)}</div>
            <div className="toolbar-spacer" />
            <button className={`toolbar-button updated-button ${updated ? 'has-update' : ''}`} onClick={() => { void loadDiff(); setUpdated(false) }} title="Refresh diff"><Icon name="refresh" size={16} /><span>{updated ? 'Updated' : 'Refresh'}</span></button>
          </div>
          <div className="toolbar-row toolbar-subrow">
            {source === 'turn' ? <div className="scope-select"><span>Reviewing</span><select value={turnId} onChange={(e) => { void selectTurn(e.target.value) }} aria-label="Agent turn">{readyTurns.map((turn, index) => <option key={turn.id} value={turn.id}>{turn.label || `Turn ${index + 1}`}{turn.sessionId === 'local' ? ' · Local capture' : ''}</option>)}</select></div> : <form className="compare-form" onSubmit={(e) => { e.preventDefault(); void applyComparison() }}>
              {source !== 'worktree' && <div className="compare-field"><span>{source === 'commit' ? 'Commit' : 'Branch'}</span><RefPicker source={source} role="target" value={targetInput} onChange={setTargetInput} onSelect={(value) => { void applyComparison(value, baseInput.trim()) }} placeholder={source === 'commit' ? 'HEAD' : currentTree?.branch || bootstrap?.repo.branch || 'current'} /></div>}
              <div className="compare-field"><span>Compare to</span><RefPicker source={source} role="base" value={baseInput} onChange={setBaseInput} onSelect={(value) => { void applyComparison(targetInput.trim(), value) }} placeholder={source === 'worktree' ? 'HEAD' : source === 'commit' ? 'Parent' : 'Merge base'} /></div>
              <button className="compare-go" type="submit" title="Apply comparison"><Icon name="arrow" size={16} /></button>
            </form>}
            <div className="toolbar-spacer" />
            <div className="view-switch" role="group" aria-label="File navigation"><button title="One file at a time" className={viewMode === 'file' ? 'active' : ''} onClick={() => setViewMode('file')}>File</button><button title="Continuous scroll" className={viewMode === 'stream' ? 'active' : ''} onClick={() => setViewMode('stream')}>Stream</button></div>
            <div className="view-switch layout-switch" role="group" aria-label="Diff layout"><button className={layout === 'unified' ? 'active' : ''} onClick={() => setLayout('unified')}>Unified</button><button className={layout === 'split' ? 'active' : ''} onClick={() => setLayout('split')}>Split</button></div>
          </div>
        </div>

        <div className="review-scroll">
          <div className="review-intro"><div className="eyebrow">REVIEW WORKSPACE <span className="eyebrow-line" /></div><div className="review-title-row"><div><h1>{source === 'turn' ? 'Latest changes' : source === 'worktree' ? 'Working tree' : `${sourceLabels[source]} comparison`}</h1><p>{diff?.label || (loading ? 'Loading changes…' : 'Choose a source to begin reviewing.')}</p></div>{diff && <div className="review-totals"><span>{diff.summary.files} files</span><b>+{diff.summary.additions}</b><em>−{diff.summary.deletions}</em></div>}</div></div>
          {error && <div className="error-banner"><strong>Couldn’t load review</strong><span>{error}</span><button onClick={() => setError('')} aria-label="Dismiss error"><Icon name="close" size={16} /></button></div>}
          {loading && !diff && <div className="loading-state"><div className="loading-ring" /><p>Preparing the review…</p></div>}
          {!loading && diff && !diff.files.length && <div className="empty-state"><div className="empty-icon"><Icon name="file" size={28} /></div><h2>Nothing to review here</h2><p>This comparison has no changed files.</p>{trees.filter(tree => tree !== currentTree && tree.changes).map(tree => <button type="button" key={tree.path} className="tree-link" title={tree.path} onClick={() => void switchTree(tree.current ? '' : tree.path)}>{tree.branch} · {tree.changes} changed</button>)}</div>}
          {diff && (viewMode === 'stream' ? diff.files : selectedFile ? [selectedFile] : []).map((file) => <FileDiff key={file.id} file={file} notes={notes} composer={composer} onOpenComposer={(nextFile, line, key, extendRange) => { void openComposer(nextFile, line, key, extendRange) }} onComposerMode={(mode) => setComposer((previous) => previous && ({ ...previous, mode }))} onComposerBody={(body) => setComposer((previous) => previous && ({ ...previous, body }))} onComposerClose={() => { void stashComposer() }} onComposerSave={(send) => { void saveComposer(send) }} onSendNote={(note) => void sendExisting(note)} onCancelNote={(note) => void cancelQueued(note)} busy={saving} targetRequired={targetRequired} reviewed={reviewed.includes(file.id)} onReviewed={() => toggleReviewed(file)} layout={layout} />)}
          {diff && diff.files.length > 0 && <div className="end-of-review"><Icon name="check" size={17} /> End of changes <span>·</span> {diff.summary.files} files reviewed at your pace</div>}
        </div>
      </main>
    </div>

    {sidebarOpen && <div className="mobile-scrim" onClick={() => setSidebarOpen(false)} />}
    {trayOpen && <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) setTrayOpen(false) }}>
      <div className="batch-sheet" role="dialog" aria-modal="true" aria-label="Review batch">
        <div className="sheet-header">
          <div><div className="eyebrow">REVIEW BATCH</div><h2>Ready when you are</h2><p>{selectedDrafts.length} selected of {draftNotes.length} saved for this review</p></div>
          <button className="icon-button" onClick={() => setTrayOpen(false)} aria-label="Close batch"><Icon name="close" /></button>
        </div>
        <div className="sheet-body">
          {draftNotes.length ? draftNotes.map((note) => {
            const eligible = !targetRequired && note.sessionId === noteSessionId
            const editing = editingNoteId === note.id
            return <div className={`batch-item batch-selectable ${eligible ? '' : 'batch-other-target'}`} key={note.id}>
              <input type="checkbox" aria-label={`Include ${anchorLabel(note.anchor)} in batch`} checked={selectedDraftIds.includes(note.id) && eligible} disabled={!eligible || saving} onChange={(event) => setSelectedDraftIds((current) => event.target.checked ? [...current, note.id] : current.filter((id) => id !== note.id))} />
              <div className="batch-content">
                <div className="batch-item-line">
                  <span className={`batch-type ${note.mode}`}>{note.mode === 'ask' ? 'Question' : 'Change request'}</span>
                  <span className="batch-anchor">{anchorLabel(note.anchor)}</span>
                  <span className="batch-item-actions"><button type="button" disabled={saving} onClick={() => editDraft(note)}>Edit</button><button type="button" disabled={saving} onClick={() => { void removeDraft(note) }}>Remove</button></span>
                </div>
                {editing ? <>
                  <div className="mode-switch" role="group" aria-label="Edit comment type"><button className={editingMode === 'change' ? 'active' : ''} onClick={() => setEditingMode('change')}>Request change</button><button className={editingMode === 'ask' ? 'active' : ''} onClick={() => setEditingMode('ask')}>Ask clarification</button></div>
                  <textarea className="batch-edit-text" value={editingBody} onChange={(event) => setEditingBody(event.target.value)} rows={3} aria-label="Edit draft" />
                  <div className="batch-edit-actions"><button className="button-secondary" type="button" onClick={() => setEditingNoteId('')}>Cancel</button><button className="button-primary" type="button" disabled={!editingBody.trim() || saving} onClick={() => { void saveDraftEdit() }}>Save draft</button></div>
                </> : <><span className="batch-target">{note.sessionId ? bootstrap?.sessions.find((session) => session.id === note.sessionId)?.name || note.sessionId : 'Copy to agent'}{!eligible && ' · choose this target to include'}</span><span className="batch-body">{note.body}</span></>}
              </div>
            </div>
          }) : <div className="batch-empty"><Icon name="layers" size={26} /><strong>No items in your batch yet</strong><p>Use the + button beside a line to add a question or change request.</p></div>}
        </div>
        <div className="sheet-footer"><span>Target: {targetRequired ? 'Choose agent session' : bootstrap?.sessions.find((session) => session.id === sessionId)?.name || 'Copy to agent'}</span><button className="button-primary" disabled={!selectedDrafts.length || saving || targetRequired || !!editingNoteId} onClick={() => void sendBatch()}><Icon name="send" size={16} />Send selected ({selectedDrafts.length})</button></div>
      </div>
    </div>}
    {payload && <div className="modal-backdrop" onMouseDown={(e) => { if (e.target === e.currentTarget) setPayload('') }}><div className="copy-dialog" role="dialog" aria-modal="true" aria-label="Copy feedback to agent"><div className="sheet-header"><div><div className="eyebrow">READY TO SEND</div><h2>Copy to your agent</h2><p>{deliveryReason} Your review is saved; paste this into the working session.</p></div><button className="icon-button" onClick={() => setPayload('')} aria-label="Close"><Icon name="close" /></button></div><textarea readOnly value={payload} onFocus={(e) => e.target.select()} /><div className="copy-actions"><button className="button-secondary" onClick={() => setPayload('')}>Close</button><button className="button-primary" onClick={() => void copyPayload()}><Icon name="copy" size={16} />Copy prompt</button></div></div></div>}
    {message && <div className="toast"><Icon name="check" size={15} />{message}</div>}
  </div>
}
