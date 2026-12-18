import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { api, type GitRefSuggestion, type Source } from './api'

type PickerRole = 'target' | 'base'
type Choice = { value: string; label: string; detail: string; kind: string }

function presets(source: Source, role: PickerRole, refs: GitRefSuggestion[]): Choice[] {
  const defaultChoice = role === 'target'
    ? { value: '', label: source === 'commit' ? 'Latest commit' : 'Current branch', detail: 'HEAD', kind: 'Preset' }
    : source === 'worktree'
      ? { value: '', label: 'Latest commit', detail: 'HEAD', kind: 'Preset' }
      : source === 'commit'
        ? { value: '', label: 'Parent commit', detail: 'Parent of the selected commit', kind: 'Preset' }
        : { value: '', label: 'Automatic merge base', detail: 'Upstream or main branch', kind: 'Preset' }
  const choices = [defaultChoice]
  if (role === 'base' && source !== 'worktree') choices.push({ value: 'HEAD', label: 'Latest commit', detail: 'HEAD', kind: 'Preset' })
  if (refs.filter((ref) => ref.kind === 'commit').length > 1) {
    choices.push({ value: 'HEAD~1', label: 'Previous commit', detail: 'HEAD~1', kind: 'Preset' })
  }
  const main = refs.find((ref) => ref.kind === 'branch' && ['main', 'master', 'origin/main', 'origin/master'].includes(ref.name))
  if (main) choices.push({ value: main.name, label: 'Main branch', detail: main.name, kind: 'Preset' })
  return choices
}

export function RefPicker({ source, role, value, onChange, onSelect, placeholder }: {
  source: Source
  role: PickerRole
  value: string
  onChange: (value: string) => void
  onSelect: (value: string) => void
  placeholder: string
}) {
  const id = useId().replace(/:/g, '')
  const root = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [refs, setRefs] = useState<GitRefSuggestion[]>([])
  const [allRefs, setAllRefs] = useState<GitRefSuggestion[]>([])
  const [loading, setLoading] = useState(false)
  const [active, setActive] = useState(-1)

  useEffect(() => {
    if (!open) return
    let live = true
    const timer = window.setTimeout(() => {
      setLoading(true)
      api.refs(query.trim()).then((result) => {
        if (!live) return
        setRefs(result.refs)
        if (!query.trim()) setAllRefs(result.refs)
      }).catch(() => {
        if (live) setRefs([])
      }).finally(() => { if (live) setLoading(false) })
    }, query ? 140 : 0)
    return () => { live = false; window.clearTimeout(timer) }
  }, [open, query])

  useEffect(() => {
    if (!open) return
    const close = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', close)
    return () => document.removeEventListener('pointerdown', close)
  }, [open])

  const choices = useMemo(() => {
    const fixed = presets(source, role, allRefs)
    const needle = query.trim().toLowerCase()
    const matchingFixed = needle ? fixed.filter((choice) => `${choice.label} ${choice.value} ${choice.detail}`.toLowerCase().includes(needle)) : fixed
    const seen = new Set(matchingFixed.map((choice) => choice.value))
    const found = refs.filter((ref) => !seen.has(ref.name) && (!needle || `${ref.name} ${ref.detail || ''}`.toLowerCase().includes(needle))).slice(0, 20).map((ref) => ({
      value: ref.name,
      label: ref.kind === 'commit' ? ref.name.slice(0, 9) : ref.name,
      detail: ref.detail || '',
      kind: ref.kind === 'commit' ? 'Commit' : ref.kind === 'branch' ? 'Branch' : 'Tag',
    }))
    return [...matchingFixed, ...found]
  }, [source, role, allRefs, refs, query])

  function choose(choice: Choice) {
    onChange(choice.value)
    onSelect(choice.value)
    setOpen(false)
    setQuery('')
    setActive(-1)
  }

  return <div className="ref-picker" ref={root}>
    <input
      role="combobox"
      aria-label={role === 'base' ? 'Compare to Git ref' : source === 'commit' ? 'Commit to review' : 'Branch to review'}
      aria-autocomplete="list"
      aria-expanded={open}
      aria-controls={`${id}-options`}
      aria-activedescendant={active >= 0 ? `${id}-option-${active}` : undefined}
      value={value}
      onFocus={() => { setQuery(''); setActive(-1); setOpen(true) }}
      onChange={(event) => { onChange(event.target.value); setQuery(event.target.value); setActive(-1); setOpen(true) }}
      onKeyDown={(event) => {
        if (event.key === 'Escape') { setOpen(false); return }
        if (event.key === 'ArrowDown' && open) { event.preventDefault(); setActive((index) => Math.min(index + 1, choices.length - 1)); return }
        if (event.key === 'ArrowUp' && open) { event.preventDefault(); setActive((index) => Math.max(index - 1, 0)); return }
        if (event.key === 'Enter' && open) {
          event.preventDefault()
          if (active >= 0 && choices[active]) choose(choices[active])
          else if (query.trim()) choose({ value: query.trim(), label: query.trim(), detail: '', kind: 'Ref' })
          else setOpen(false)
        }
      }}
      placeholder={placeholder}
      autoComplete="off"
    />
    <button className="ref-picker-toggle" type="button" aria-label={`Show ${role === 'base' ? 'comparison bases' : 'review targets'}`} onClick={() => { setQuery(''); setActive(-1); setOpen((current) => !current) }}>
      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
    </button>
    {open && <div className="ref-picker-menu" id={`${id}-options`} role="listbox" aria-label={role === 'base' ? 'Comparison bases' : 'Review targets'}>
      {!query && <div className="ref-picker-caption">QUICK CHOICES</div>}
      {choices.map((choice, index) => <button
        key={`${choice.kind}:${choice.value}:${index}`}
        type="button"
        role="option"
        id={`${id}-option-${index}`}
        aria-selected={active === index}
        className={`ref-picker-option ${active === index ? 'is-active' : ''}`}
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => choose(choice)}
      ><span><strong>{choice.label}</strong><small>{choice.detail}</small></span><em>{choice.kind}</em></button>)}
      {loading && <div className="ref-picker-empty">Searching refs…</div>}
      {!loading && choices.length === 0 && <div className="ref-picker-empty">No matching refs. Enter a commit hash or ref name.</div>}
      <div className="ref-picker-hint">Type to search branches, tags, and recent commits</div>
    </div>}
  </div>
}
