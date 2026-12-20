import { common, createLowlight } from 'lowlight'
import type { DiffFile, DiffLine } from '../../shared/types'

const highlighter = createLowlight(common)
const specialNames = new Map([
  ['.bashrc', 'bash'], ['.zshrc', 'bash'], ['containerfile', 'dockerfile'],
  ['dockerfile', 'dockerfile'], ['gemfile', 'ruby'], ['gnumakefile', 'makefile'],
  ['makefile', 'makefile'], ['rakefile', 'ruby'],
])
const MAX_HUNK_LENGTH = 32_000
const MAX_LINE_LENGTH = 4_000

export type SyntaxToken = { text: string; className: string }
type HighlightedSide = Map<number, SyntaxToken[]>

function languageForPath(path: string) {
  const name = path.split('/').pop()?.toLowerCase() ?? ''
  const dot = name.lastIndexOf('.')
  return specialNames.get(name) ?? (dot > 0 ? name.slice(dot + 1) : '')
}

function highlightSide(lines: DiffLine[], language: string, side: 'old' | 'new'): HighlightedSide | undefined {
  if (!highlighter.registered(language)) return
  const excluded = side === 'old' ? 'add' : 'delete'
  const indices: number[] = []
  const source: string[] = []
  let length = 0
  for (const [index, { type, text }] of lines.entries()) {
    if (type === excluded || type === 'meta') continue
    length += text.length + 1
    if (length > MAX_HUNK_LENGTH || text.length > MAX_LINE_LENGTH) return
    indices.push(index)
    source.push(text)
  }
  if (source.length === 0) return

  // Tokenize each side as a block, then map tokens back to the original diff rows.
  const tree = highlighter.highlight(language, source.join('\n'))
  let currentRow: SyntaxToken[] = []
  const tokenRows = [currentRow]
  function collect(children: typeof tree.children, className = '') {
    for (const node of children) {
      if (node.type === 'element') {
        const classes = node.properties.className
        const nested = Array.isArray(classes) ? classes.join(' ') : ''
        collect(node.children, [className, nested].filter(Boolean).join(' '))
      } else if (node.type === 'text') {
        node.value.split('\n').forEach((text, index) => {
          if (index > 0) {
            currentRow = []
            tokenRows.push(currentRow)
          }
          if (text) currentRow.push({ text, className })
        })
      }
    }
  }
  collect(tree.children)

  const highlighted: HighlightedSide = new Map()
  for (const [row, tokens] of tokenRows.entries()) {
    if (tokens.some(({ className }) => className) && tokens.map(({ text }) => text).join('') === source[row]) {
      highlighted.set(indices[row], tokens)
    }
  }
  return highlighted
}

export function highlightFile(file: DiffFile) {
  const oldLanguage = languageForPath(file.oldPath)
  const newLanguage = languageForPath(file.newPath)
  return file.hunks.map(({ lines }) => ({
    old: highlightSide(lines, oldLanguage, 'old'),
    new: highlightSide(lines, newLanguage, 'new'),
  }))
}
