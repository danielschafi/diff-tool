import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { DiffFile, DiffLine } from '../../shared/types'
import { highlightFile } from './syntax'

function diff(oldPath: string, newPath: string, entries: [DiffLine['type'], string][]): DiffFile {
  return {
    id: 'test', oldPath, newPath, status: 'modified', additions: 0, deletions: 0,
    hunks: [{ header: '', oldStart: 1, newStart: 1, lines: entries.map(([type, text]) => (
      { type, text, oldLine: null, newLine: null }
    )) }],
  }
}

test('highlights the old and new sides of a rename using their own languages', () => {
  const [syntax] = highlightFile(diff('src/sample.py', 'src/sample.TS', [
    ['delete', 'def example():'],
    ['add', 'const example = 42'],
  ]))
  assert.deepEqual(syntax.old?.get(0)?.[0], { text: 'def', className: 'hljs-keyword' })
  assert.deepEqual(syntax.new?.get(1)?.[0], { text: 'const', className: 'hljs-keyword' })
  assert.equal(syntax.old?.has(1), false)
  assert.equal(syntax.new?.has(0), false)
})

test('keeps multiline tokens on the right side and preserves the original text', () => {
  const text = '\tconst value = "<tag> & café"  '
  const [syntax] = highlightFile(diff('sample.js', 'sample.js', [
    ['delete', '/*'],
    ['add', '// replacement'],
    ['context', ''],
    ['context', text],
    ['meta', '\\ No newline at end of file'],
  ]))
  assert.deepEqual(syntax.old?.get(3), [{ text, className: 'hljs-comment' }])
  const tokens = syntax.new?.get(3)
  assert.equal(tokens?.map((token) => token.text).join(''), text)
  assert.ok(tokens?.some(({ className }) => className === 'hljs-string'))
  assert.equal(syntax.new?.has(2), false)
  assert.equal(syntax.new?.has(4), false)
})

test('leaves unknown files and oversized lines unhighlighted', () => {
  assert.equal(highlightFile(diff('', 'file.unknown', [['add', 'const value = 1']]))[0].new, undefined)
  assert.equal(highlightFile(diff('', 'file.js', [['add', 'a'.repeat(5_000)]]))[0].new, undefined)
})
