import assert from 'node:assert/strict';
import { execFile, fork } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { fixtureEnv } from './fixture.mjs';

const exec = promisify(execFile);
const project = fileURLToPath(new URL('../../', import.meta.url));
const token = 'range-parity-test-token';
const pathForGit = path => process.platform === 'win32' ? path.replaceAll('\\', '/') : path;

async function fixture(parent) {
  const repo = join(parent, 'review');
  const linked = join(parent, 'linked review');
  await mkdir(repo);
  const git = async (args, cwd = repo) =>
    (await exec('git', args, { cwd, env: fixtureEnv() })).stdout.trim();
  const put = (text, cwd = repo) => writeFile(join(cwd, 'file.txt'), `${text}\n`);
  async function commit(text) {
    await put(text);
    await git(['add', 'file.txt']);
    await git(['commit', '-qm', text]);
    return git(['rev-parse', 'HEAD']);
  }
  async function snapshot(text) {
    await put(text);
    await git(['add', 'file.txt']);
    return git(['write-tree']);
  }
  await git(['init', '--template=', '--object-format=sha1', '-b', 'main']);
  await git(['config', 'user.name', 'Range Fixture']);
  await git(['config', 'user.email', 'range@example.invalid']);
  await git(['config', 'core.autocrlf', 'false']);
  const root = await commit('root');
  const forkPoint = await commit('fork point');
  await git(['branch', 'feature']);
  const main = await commit('main tip');
  const mainTree = await git(['rev-parse', 'HEAD^{tree}']);
  await git(['worktree', 'add', linked, 'feature']);
  await put('feature tip', linked);
  await git(['add', 'file.txt'], linked);
  await git(['commit', '-qm', 'feature tip'], linked);
  const feature = await git(['rev-parse', 'HEAD'], linked);
  const featureTree = await git(['rev-parse', 'HEAD^{tree}'], linked);
  await put('linked dirty', linked);
  await git(['add', 'file.txt'], linked);
  const linkedTree = await git(['write-tree'], linked);
  await git(['reset', '-q', 'HEAD', '--', 'file.txt'], linked);
  const emptyFile = join(repo, '.git', 'empty-tree-fixture');
  await writeFile(emptyFile, '');
  const empty = await git(['hash-object', '-t', 'tree', '-w', emptyFile]);
  return { repo: pathForGit(repo), linked: pathForGit(linked), root, forkPoint, main, mainTree,
    feature, featureTree, linkedTree, empty, snapshot };
}

async function startServer(t, repo) {
  const child = fork(join(project, 'server/index.ts'), {
    cwd: project,
    execArgv: ['--import', 'tsx'],
    env: { ...fixtureEnv(), HOST: '127.0.0.1', PORT: '0', DIFF_TOOL_MANAGED: '1',
      DIFF_TOOL_REPO: repo, DIFF_TOOL_TOKEN: token,
      DIFF_TOOL_HC_COMMAND: join(repo, '.git', 'no-herdr'),
      DIFF_TOOL_CLIENT_DIST: join(repo, '.git', 'no-client') },
    stdio: ['ignore', 'ignore', 'inherit', 'ipc'],
  });
  const exited = once(child, 'close');
  // The startup race handles spawn errors even when no port was announced.
  t.after(async () => {
    child.kill();
    const timer = setTimeout(() => child.kill('SIGKILL'), 5000);
    try { await exited; } finally { clearTimeout(timer); }
  });
  const port = await Promise.race([
    once(child, 'message', { signal: AbortSignal.timeout(30_000) }).then(([value]) => value),
    exited.then(([code, signal]) => { throw new Error(`Server exited during startup: ${code ?? signal}`); }),
  ]);
  assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
  return `http://127.0.0.1:${port}/`;
}

async function request(origin, path, { review, agent, body, status = 200 } = {}) {
  const headers = { 'x-diff-tool-token': token };
  if (review) headers['x-diff-tool-review'] = review;
  if (agent) headers['x-diff-tool-agent'] = agent;
  if (body) headers['content-type'] = 'application/json';
  const response = await fetch(new URL(path, origin), {
    headers, method: body ? 'POST' : 'GET', body: JSON.stringify(body),
    redirect: 'error', signal: AbortSignal.timeout(15_000),
  });
  const result = await response.json();
  assert.equal(response.status, status, `${path.split('?')[0]}: ${JSON.stringify(result)}`);
  return result;
}

async function piCapture(origin, digit, before, after) {
  const session = `pi:${digit.repeat(32)}`;
  const agent = digit.repeat(64);
  const { browser: review } = await request(origin, 'api/pi/connect', { agent, body: { session } });
  const { id } = await request(origin, 'api/pi/capture', { agent, body: { session, before, after } });
  return { session, review, id };
}

async function buildNativeReplay() {
  const { stdout } = await exec('cargo', [
    'test', '--locked', '--test', 'range_parity', '--no-run', '--message-format=json',
  ], { cwd: join(project, 'native'), timeout: 600_000, maxBuffer: 32 * 1024 * 1024 });
  const binaries = stdout.trim().split('\n').map(line => JSON.parse(line)).filter(message =>
    message.reason === 'compiler-artifact' && message.target.name === 'range_parity' &&
    message.target.kind.includes('test') && message.executable);
  assert.equal(binaries.length, 1, 'Cargo must report one range replay executable');
  return binaries[0].executable;
}

test('Node range and turn selection on Git worktrees and fake sessions', async t => {
  // Compile before starting the service so a cold build cannot expire fake Pi sessions.
  const nativeReplay = process.env.DIFF_TOOL_RANGE_PARITY_NATIVE === '1' ? await buildNativeReplay() : null;
  const parent = await mkdtemp(join(await realpath(tmpdir()), 'diff-tool-range-'));
  const f = await fixture(parent).catch(async error => {
    await rm(parent, { recursive: true, force: true, maxRetries: 5 });
    throw error;
  });
  // Stop the server before removing the SQLite fixture (required on Windows).
  let origin;
  try { origin = await startServer(t, f.repo); } finally {
    t.after(() => rm(parent, { recursive: true, force: true, maxRetries: 5 }));
  }
  const nodes = (path, options) => request(origin, path, options);
  const { turn: local } = await nodes('api/turns/start', { body: { label: 'Manual' }, status: 201 });
  const manualTree = await f.snapshot('manual capture');
  const { turn: manual } = await nodes(`api/turns/${local.id}/ready`, { body: {} });
  const { turn: pending } = await nodes('api/turns/start', { body: { label: 'Pending' }, status: 201 });
  const piTree = await f.snapshot('pinned capture');
  const otherTree = await f.snapshot('other capture');
  const liveTree = await f.snapshot('current worktree');
  const pi = await piCapture(origin, '1', manual.afterTree, piTree);
  const other = await piCapture(origin, '2', piTree, otherTree);
  const noTurn = '00000000-0000-0000-0000-000000000000';
  assert.equal(manual.beforeTree, f.mainTree);
  assert.equal(manual.afterTree, manualTree);
  assert.equal(pending.beforeTree, manualTree);

  const { worktrees } = await nodes('api/worktrees');
  assert.deepEqual(worktrees.map(({ path, branch, current }) => ({ path, branch, current })), [
    { path: f.repo, branch: 'main', current: true },
    { path: f.linked, branch: 'feature', current: false },
  ]);

  const cases = [];
  const revisions = new Set();
  async function replay(name, query, expected, { link = query, picker, review, switchTo, distinct = true } = {}) {
    await t.test(name, async () => {
      const url = new URL(origin);
      url.search = new URLSearchParams({ token, ...link });
      if (review) url.hash = new URLSearchParams({ review });
      const bootstrap = await nodes('api/bootstrap', { review });
      assert.equal(bootstrap.repo.path, f.repo);
      assert.equal(bootstrap.repo.head, f.main);
      assert.deepEqual(bootstrap.sessions.map(s => s.id), review ? [pi.session] : []);
      assert.deepEqual(bootstrap.turns.map(turn => turn.id).sort(),
        [manual.id, pending.id, ...(review ? [pi.id] : [])].sort());
      const diff = await nodes(`api/diff?${new URLSearchParams(query)}`, { review, status: expected.status });
      if (expected.status) {
        assert.deepEqual(diff, { error: expected.error });
      } else {
        assert.deepEqual([diff.source, diff.base, diff.target], [query.source, expected.base, expected.target]);
        assert.match(diff.id, /^[a-f0-9]{24}$/);
        assert.deepEqual(diff.files.map(file => file.newPath), ['file.txt']);
        assert.deepEqual(diff.files.flatMap(file => file.hunks.flatMap(hunk =>
          hunk.lines.map(({ type, text }) => [type, text]))), expected.lines);
        assert.equal(diff.revision, createHash('sha256').update(JSON.stringify(diff.files)).digest('hex'));
        if (distinct) {
          assert.ok(!revisions.has(diff.revision), 'another comparison has the same revision');
          revisions.add(diff.revision);
        }
        if (query.turnId) {
          const turn = bootstrap.turns.find(turn => turn.id === query.turnId);
          assert.deepEqual([turn.sessionId, turn.status, turn.beforeTree, turn.afterTree],
            [expected.session, 'ready', diff.base, diff.target]);
          assert.equal(diff.label, `Agent turn ${turn.id.slice(0, 8)}`);
        }
      }
      cases.push({ name, url: url.href, repo: f.repo, worktree: query.worktree ?? f.repo,
        session: review ? pi.session : 'local', turnId: expected.status ? undefined : query.turnId,
        switchTo, picker, nativeError: expected.nativeError, diff: expected.status ? undefined : diff });
    });
  }

  const change = (base, target, from, to) => ({ base, target, lines: [['delete', from], ['add', to]] });
  await replay('explicit worktree base', { source: 'worktree', base: f.root },
    change(f.root, liveTree, 'root', 'current worktree'));
  await replay('explicit commit base in picker', { source: 'commit', target: f.main, base: f.root },
    change(f.root, f.main, 'root', 'main tip'),
    { link: { source: 'worktree' }, picker: { source: 'commit', target: f.main, base: f.root } });
  await replay('root commit in picker', { source: 'commit', target: f.root },
    { base: f.empty, target: f.root, lines: [['add', 'root']] },
    { link: { source: 'worktree' }, picker: { source: 'commit', target: f.root } });
  await replay('divergent branch uses merge-base', { source: 'branch', target: 'feature', base: 'main' },
    change(f.forkPoint, f.feature, 'fork point', 'feature tip'),
    { link: { source: 'worktree' }, picker: { source: 'branch', target: 'feature', base: 'main' } });
  await replay('linked switch resets a pinned turn to the worktree', { source: 'worktree', worktree: f.linked },
    change(f.featureTree, f.linkedTree, 'feature tip', 'linked dirty'),
    { link: { session: pi.session, turnId: pi.id }, review: pi.review, switchTo: f.linked });
  await replay('original worktree stays distinct', { source: 'worktree' },
    change(f.mainTree, liveTree, 'main tip', 'current worktree'));
  await replay('manual selects only the ready local capture', { source: 'turn', turnId: manual.id },
    { ...change(manual.beforeTree, manual.afterTree, 'main tip', 'manual capture'), session: 'local' },
    { link: { session: 'local' } });
  await replay('pinned Pi selects its own capture', { source: 'turn', turnId: pi.id },
    { ...change(manual.afterTree, piTree, 'manual capture', 'pinned capture'), session: pi.session },
    { link: { session: pi.session, turnId: pi.id }, review: pi.review });
  await replay('pinned Pi auto-selects its own capture', { source: 'turn', turnId: pi.id },
    { ...change(manual.afterTree, piTree, 'manual capture', 'pinned capture'), session: pi.session },
    { link: { session: pi.session }, review: pi.review, distinct: false });
  await replay('missing explicit capture', { source: 'turn', turnId: noTurn },
    { status: 400, error: 'Turn is not ready', nativeError: 'The requested turn is unavailable' });
  await replay('capture still in progress', { source: 'turn', turnId: pending.id },
    { status: 400, error: 'Turn is not ready', nativeError: 'The requested turn is not ready' });
  await replay('wrong Pi session capture', { source: 'turn', turnId: other.id },
    { status: 404, error: 'Turn not found', nativeError: 'The requested turn is unavailable' },
    { link: { session: pi.session, turnId: other.id }, review: pi.review });
  await replay('linked worktree refuses exact capture', { source: 'turn', turnId: pi.id, worktree: f.linked },
    { status: 400, error: 'Agent turns belong to the original worktree',
      nativeError: 'Agent turns belong to the original worktree' },
    { link: { session: pi.session, turnId: pi.id, worktree: f.linked }, review: pi.review });

  if (nativeReplay) {
    const corpus = join(parent, 'replay.json');
    await writeFile(corpus, JSON.stringify(cases));
    const { stdout } = await exec(nativeReplay, ['--ignored', '--nocapture'], {
      cwd: join(project, 'native'), env: { ...process.env, DIFF_TOOL_RANGE_PARITY_CORPUS: corpus }, timeout: 60_000,
    });
    t.diagnostic(stdout.trim());
  }
});
