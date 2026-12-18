import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import extension from './index.ts';
import { connectPi } from '../../bin/pi-bridge.ts';

// Exercise the real launcher, Git, HTTP and SQLite. Only the Pi runtime is simulated.
test('Pi opens the latest task, delivers only authorized sends and accepts inline replies', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-pi-'));
  const cwd = join(dir, 'repo');
  const client = join(dir, 'ui');
  await mkdir(client);
  await writeFile(join(client, 'index.html'), 'review');
  execFileSync('git', ['init', '-q', cwd]);
  Object.assign(process.env, { DIFF_TOOL_CLIENT_DIST: client, DIFF_TOOL_URL: '', DIFF_TOOL_TOKEN: '',
    DIFF_TOOL_BROWSER_URL: '', DIFF_TOOL_NO_OPEN: '1', DIFF_TOOL_HC_COMMAND: 'no-hc-in-test' });
  const hooks = {}, messages = [], notifications = [];
  let command, tool, pid, busy = true;
  const other = connectPi(cwd, 'different-session');
  const ctx = { mode: 'tui', hasUI: true, cwd, sessionManager: { getSessionId: () => 'test-session' },
    isIdle: () => !busy, ui: { notify: text => notifications.push(text) } };
  extension({
    on(name, handler) { hooks[name] = handler; },
    registerCommand(name, spec) { assert.equal(name, 'diff-tool'); command = spec.handler; },
    registerTool(spec) { assert.equal(spec.name, 'diff_tool_reply'); tool = spec; },
    sendUserMessage(text) { messages.push(text); },
  });
  t.after(async () => {
    await hooks.session_shutdown();
    await other.close().catch(() => {});
    if (pid) process.kill(pid);
    await rm(dir, { recursive: true, force: true, maxRetries: 10 });
  });
  const file = join(cwd, 'test.txt');
  for (const content of ['first', 'second']) {
    await hooks.before_agent_start({ messageType: 'user' }, ctx);
    await writeFile(file, content);
    await hooks.agent_settled({}, ctx);
  }
  await command('', ctx);
  assert.match(notifications.at(-1), /^Diff Tool: http:/);
  const link = new URL(notifications.pop().slice('Diff Tool: '.length));
  const sessionId = link.searchParams.get('session');
  const token = new URLSearchParams(link.hash.slice(1)).get('review');
  const api = async (path, body, access = token, expected = 200) => {
    const response = await fetch(new URL(`/api/${path}`, link), {
      method: body ? 'POST' : 'GET', headers: { 'x-diff-tool-review': access, ...(body && { 'content-type': 'application/json' }) },
      body: body && JSON.stringify(body),
    });
    const result = await response.json();
    assert.equal(response.status, expected, JSON.stringify(result));
    return result;
  };
  pid = (await api('health')).pid;
  assert.equal(link.searchParams.get('source'), 'turn');
  assert.equal((await api('bootstrap')).sessions[0].id, sessionId);
  assert.deepEqual((await api('bootstrap', undefined, 'wrong')).turns, []);
  assert.deepEqual((await api('turns', undefined, 'wrong')).turns, []);
  await api(`diff${link.search}`, undefined, 'wrong', 404);
  await api(`turns/${link.searchParams.get('turnId')}/ready`, {}, 'wrong', 404);
  const diff = await api(`diff${link.search}`);
  assert.deepEqual(diff.files[0].hunks[0].lines.filter(l => l.type !== 'meta').map(l => l.text), ['first', 'second']);
  const create = async mode => (await api('notes', { mode, reviewId: diff.id, anchor: { path: 'test.txt', newLine: 1 }, body: `A ${mode}`, sessionId }, token, 201)).note.id;
  const ask = await create('ask');
  const change = await create('change');
  const draft = await create('ask');
  await api(`notes/${ask}/send`, {}, 'wrong', 404);
  await api(`notes/${ask}/send`, {});
  await api(`notes/${ask}/cancel`, {});
  await api('notes/send-batch', { ids: [ask, change] });
  await other.open();
  assert.equal(await other.poll(), null);
  assert.equal(messages.length, 0);
  busy = false;
  for (let i = 0; i < 100 && !messages.length; i++) await delay(100);
  assert.equal(messages.length, 1);
  assert.ok(messages[0].includes(ask) && messages[0].includes(change) && !messages[0].includes(draft));
  await hooks.message_start({ message: { role: 'user', content: 'Another prompt' } }, ctx);
  assert.equal((await api('notes')).notes.find(n => n.id === ask).status, 'queued');
  await hooks.message_start({ message: { role: 'user', content: [{ type: 'text', text: messages[0] }] } }, ctx);
  assert.equal((await api('notes')).notes.find(n => n.id === ask).status, 'sent');
  await assert.rejects(other.respond(ask, 'wrong agent'));
  await tool.execute('1', { noteId: ask, text: 'Answered inline' });
  await tool.execute('2', { noteId: change, text: 'Updated' });
  const { notes } = await api('notes');
  assert.equal(notes.find(n => n.id === ask).answer, 'Answered inline');
  assert.equal(notes.find(n => n.id === change).reply, 'Updated');
  assert.equal(notes.find(n => n.id === draft).status, 'draft');
  await command('all', ctx);
  assert.match(notifications.pop(), /source=worktree/);
});
