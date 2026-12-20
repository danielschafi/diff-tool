import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { feedbackPayload } from './delivery.js';
import type { Note } from '../shared/types.js';

let counter = 0;

function note(overrides: Partial<Note> & Pick<Note, 'mode' | 'body' | 'anchor'>): Note {
  counter += 1;
  return {
    id: `n${counter}`,
    reviewId: 'review',
    status: 'sent',
    answer: null,
    reply: null,
    createdAt: '2024-01-01T00:00:00Z',
    updatedAt: '2024-01-01T00:00:00Z',
    sessionId: 'local',
    ...overrides,
  } as Note;
}

test('payload tells the agent the exact lines, selected code, and how to answer', () => {
  const hash = createHash('sha256').update('first\nsecond', 'utf8').digest('hex').slice(0, 8);
  const payload = feedbackPayload([
    note({
      id: 'q1',
      mode: 'ask',
      body: 'Why is this line here?',
      anchor: {
        path: 'src/app.ts', newLine: 12, endNewLine: 13, side: 'new',
        revision: 'abc123', originalText: 'first\nsecond',
      },
    }),
    note({
      id: 'r1',
      mode: 'change',
      body: 'Rename this helper.',
      anchor: {
        path: 'lib/old.ts', oldLine: 5, endOldLine: 6, side: 'old',
        originalText: 'gone()\nnow()', worktree: '/tmp/review',
      },
    }),
  ]);

  assert.equal(payload.indexOf('Diff Tool review feedback. Each item names a file'), 0);
  assert.equal(payload.split('Diff Tool review feedback').length, 2);

  const [question, request] = payload.split('\n\n').slice(1);
  assert.ok(question.startsWith('[Question q1] src/app.ts, new lines 12-13'));
  assert.match(question, /Question: Why is this line here\?/);
  assert.match(question, /Selected code:\nfirst\nsecond/);
  assert.match(question, new RegExp(`Line check: 12#${hash} `));
  assert.match(question, /Diff revision: abc123/);
  assert.match(question, /Answer with question ID q1: call the diff_tool_answer MCP tool, or the answer hook command\.$/);

  assert.ok(request.startsWith('[Change request r1] lib/old.ts, old lines 5-6 (shown as deleted)'));
  assert.match(request, /Review worktree: \/tmp\/review\. Use this folder for this item\./);
  assert.match(request, /Report the result with request ID r1: call the diff_tool_reply MCP tool, or the reply hook command\.$/);
});

test('pi notes keep the short noteId instruction', () => {
  const payload = feedbackPayload([
    note({ mode: 'change', body: 'Fix it', sessionId: 'pi:abcd1234', anchor: { path: 'a.ts', newLine: 3, side: 'new' } }),
  ]);
  assert.match(payload, /\nUse diff_tool_reply with noteId n\d+\.$/);
  assert.doesNotMatch(payload, /MCP tool/);
});
