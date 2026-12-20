import { test } from 'node:test'
import assert from 'node:assert/strict'
import { claim, ready } from './claim-next.mjs'

const issue = (number, requires = 'None', label = 'gpui-agent') => ({
  number, labels: [{name: label}], body: `**Requires:** ${requires}`, state: 'open',
  title: `Example ${number}`, html_url: 'https://example.invalid',
})

test('exclude manual, held, reserved, malformed and incomplete dependencies', () => {
  const issues = [issue(1), issue(2, '#1'), issue(3, 'None', 'gpui-human'), issue(4, 'None', 'gpui-gate'), issue(5, '#1, #9'), issue(6, 'bad'), issue(7), issue(8)]
  issues[0].state = 'closed'
  issues[0].state_reason = 'not_planned'
  issues[7].labels.push({name: 'gpui-hold'})
  const refs = [{ref: 'refs/heads/gpui-task/7'}]
  assert.deepEqual(ready(issues, refs), [])
  issues[0].state_reason = 'completed'
  assert.deepEqual(ready(issues, refs), [issues[1]])
})

test('two agents with the same stale queue reserve different branches', () => {
  const refs = new Set()
  const request = (path, body) => {
    if (path !== 'git/refs') return
    if (refs.has(body.ref)) throw Object.assign(Error(), { stderr: 'gh: Reference already exists (HTTP 422)' })
    refs.add(body.ref)
  }
  const snapshot = [issue(4), issue(8)]
  assert.equal(claim(snapshot, 'one', 'abc', request), 4)
  assert.equal(claim(snapshot, 'two', 'abc', request), 8)
  assert.equal(refs.size, 2)
})

test('ambiguous network errors never reserve a second task', () => {
  let count = 0
  assert.throws(() => claim([issue(4), issue(8)], 'agent', 'abc', () => { count++; throw Error('timeout') }), /timeout/)
  assert.equal(count, 1)
})
