// Draft wire contracts: replay sanitized create, list, edit and delete
// examples from scripts/gpui/contracts/drafts/ against a disposable Node
// service. Fake Pi sessions connect through /api/pi/connect with throwaway
// secrets; the replay makes no delivery calls and every step path is checked.
//
// Regeneration command:
//   node --test scripts/gpui/draft-contract.test.mjs
//
// The JSON files are the captured examples. If a step fails, either the Node
// service regressed or the examples are stale: re-run the replay, compare the
// observed response with the recorded one, and update the JSON only when the
// new behavior is intended.

import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { fixtureEnv } from './fixture.mjs';

const exec = promisify(execFile);
const projectRoot = fileURLToPath(new URL('../../', import.meta.url));
const contractsDir = new URL('./contracts/drafts/', import.meta.url);

const token = 'contract-test-token';

// Fake sessions: real connect handshake, throwaway secrets. Each session keeps
// its own drafts; access is granted by the browser hash of its secret.
const sessionA = `pi:${'a'.repeat(32)}`;
const sessionB = `pi:${'b'.repeat(32)}`;
const secretA = 'aa'.repeat(32);
const secretB = 'bb'.repeat(32);
const browserA = createHash('sha256').update(secretA).digest('hex');
const browserB = createHash('sha256').update(secretB).digest('hex');
const unknownNoteId = '00000000-0000-4000-8000-000000000000';

async function createDraftFixture(parent) {
  const dir = join(parent, 'draft-repo');
  await mkdir(join(dir, 'src'), { recursive: true });
  const env = fixtureEnv();
  const git = args => exec('git', args, { cwd: dir, env });
  await git(['init', '--template=', '-b', 'main']);
  await writeFile(join(dir, 'src', 'greeting.ts'), [
    'export function greet(name: string): string {',
    '  return `Hello, ${name}.`;',
    '}',
    '',
  ].join('\n'));
  await git(['add', 'src/greeting.ts']);
  await git(['-c', 'user.name=Diff Tool Contract', '-c', 'user.email=contract@example.invalid',
    'commit', '-m', 'Contract fixture base']);
  await writeFile(join(dir, 'src', 'greeting.ts'), [
    'export function greet(name: string): string {',
    '  return `Hello, ${name.trim()}.`;',
    '}',
    '',
  ].join('\n'));
  return realpath(dir);
}

async function startDraftServer(repo) {
  const child = spawn(process.execPath, ['--import', 'tsx', 'server/index.ts'], {
    cwd: projectRoot,
    env: {
      ...fixtureEnv(),
      HOST: '127.0.0.1',
      PORT: '0',
      DIFF_TOOL_MANAGED: '1',
      DIFF_TOOL_REPO: repo,
      DIFF_TOOL_TOKEN: token,
      DIFF_TOOL_HC_COMMAND: join(repo, '.git', 'no-live-agent'),
      DIFF_TOOL_CLIENT_DIST: join(repo, '.git', 'no-client-dist'),
    },
    stdio: ['ignore', 'ignore', 'pipe', 'ipc'],
  });
  let stderr = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-4000); });
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish(new Error(`Server did not start within 30s: ${stderr}`)), 30_000);
    const finish = (error, value) => {
      clearTimeout(timer);
      child.off('message', onMessage);
      child.off('error', onError);
      child.off('exit', onExit);
      if (error) {
        child.kill();
        reject(error);
      } else resolve(value);
    };
    const onMessage = value => finish(null, value);
    const onError = error => finish(error);
    const onExit = (code, signal) =>
      finish(new Error(`Server exited during startup (${code ?? signal}): ${stderr}`));
    child.once('message', onMessage);
    child.once('error', onError);
    child.once('exit', onExit);
  });
  try { child.disconnect(); } catch { /* The startup IPC channel is already closed. */ }
  if (typeof port !== 'number' || !Number.isInteger(port) || port <= 0) {
    child.kill();
    throw new Error(`Unexpected startup port: ${JSON.stringify(port)}`);
  }
  return { child, url: `http://127.0.0.1:${port}` };
}

async function stopDraftServer(server) {
  if (!server) return;
  const { child } = server;
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.kill('SIGTERM');
  let timer;
  await Promise.race([
    once(child, 'exit'),
    new Promise(resolve => { timer = setTimeout(resolve, 5000); }),
  ]);
  clearTimeout(timer);
  if (child.exitCode === null && child.signalCode === null) {
    child.kill('SIGKILL');
    await once(child, 'exit').catch(() => {});
  }
  child.stderr?.destroy();
}

function substitute(value, vars) {
  if (typeof value === 'string') {
    return value.replace(/\$([A-Z][A-Z0-9_]*)/g, (match, name) => {
      if (!Object.hasOwn(vars, name)) throw new Error(`Missing contract variable ${match}`);
      return vars[name];
    });
  }
  if (Array.isArray(value)) return value.map(item => substitute(item, vars));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, substitute(item, vars)]));
  }
  return value;
}

function normalize(value, vars) {
  const replacements = Object.entries(vars)
    .filter(([, item]) => typeof item === 'string' && item.length > 0)
    .sort((a, b) => b[1].length - a[1].length);
  const walk = item => {
    if (typeof item === 'string') {
      let text = item;
      for (const [name, actual] of replacements) text = text.split(actual).join(`$${name}`);
      return text.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z/g, '$TIMESTAMP');
    }
    if (Array.isArray(item)) return item.map(walk);
    if (item && typeof item === 'object') {
      return Object.fromEntries(Object.entries(item).map(([key, entry]) => [key, walk(entry)]));
    }
    return item;
  };
  return walk(value);
}

function readPath(value, path) {
  return path.split('.').reduce((current, key) => current == null ? undefined : current[key], value);
}

async function sendRequest(baseUrl, request) {
  const headers = Object.fromEntries(Object.entries(request.headers || {})
    .map(([key, value]) => [key, String(value)]));
  const init = { method: request.method, headers, redirect: 'error', signal: AbortSignal.timeout(30_000) };
  if (request.body !== undefined) init.body = JSON.stringify(request.body);
  const response = await fetch(baseUrl + request.path, init);
  const text = await response.text();
  let body = null;
  if (text) {
    try { body = JSON.parse(text); } catch { body = text; }
  }
  return { status: response.status, headers: response.headers, body };
}

// Draft contracts never deliver: every step targets notes or the fake-session
// connect handshake, and no step may touch a send endpoint.
function assertDraftPath(file, step, request) {
  assert.doesNotMatch(request.path, /\/send/,
    `${file}:${step.name} must not call a delivery endpoint`);
  assert.match(request.path, /^(\/api\/notes($|\?|\/)|\/api\/pi\/connect$)/,
    `${file}:${step.name} is outside the draft contract scope`);
}

const contractFiles = (await readdir(contractsDir)).filter(file => file.endsWith('.json')).sort();
assert.ok(contractFiles.length > 0, 'Expected draft contract JSON files');

for (const file of contractFiles) {
  test(`draft contract: ${file}`, async t => {
    const contract = JSON.parse(await readFile(new URL(file, contractsDir), 'utf8'));
    assert.equal(typeof contract.name, 'string');
    assert.ok(Array.isArray(contract.steps) && contract.steps.length > 0, `${file} has steps`);

    const parent = await mkdtemp(join(tmpdir(), 'diff-tool-draft-contract-'));
    let server;
    t.after(async () => {
      await stopDraftServer(server);
      await rm(parent, { recursive: true, force: true, maxRetries: 10 });
    });
    const repo = await createDraftFixture(parent);
    server = await startDraftServer(repo);
    const vars = {
      // Git reports the worktree with forward slashes even on Windows.
      REPO: process.platform === 'win32' ? repo.replaceAll('\\', '/') : repo,
      TOKEN: token,
      SESSION_A: sessionA,
      SESSION_B: sessionB,
      SECRET_A: secretA,
      SECRET_B: secretB,
      BROWSER_A: browserA,
      BROWSER_B: browserB,
      UNKNOWN_NOTE_ID: unknownNoteId,
    };

    // The review id and diff revision include the disposable repository path,
    // so resolve both before replaying the examples.
    const setup = await sendRequest(server.url, {
      method: 'GET',
      path: '/api/diff?source=worktree',
      headers: { 'x-diff-tool-token': token },
    });
    assert.equal(setup.status, 200, `${file} setup diff status`);
    assert.equal(setup.body?.source, 'worktree');
    assert.match(setup.body.id, /^[0-9a-f]{24}$/);
    assert.match(setup.body.revision, /^[0-9a-f]{64}$/);
    vars.DIFF_ID = setup.body.id;
    vars.REVISION = setup.body.revision;

    for (const step of contract.steps) {
      const request = substitute(step.request, vars);
      assertDraftPath(file, step, request);
      const actual = await sendRequest(server.url, request);
      assert.equal(actual.status, step.response.status,
        `${file}:${step.name} status (${JSON.stringify(actual.body)})`);

      for (const [name, sensor] of Object.entries(step.capture || {})) {
        const captured = readPath(actual.body, sensor);
        assert.ok(typeof captured === 'string' && captured.length > 0,
          `${file}:${step.name} capture ${name} from ${sensor}`);
        if (name.endsWith('NOTE_ID')) assert.match(captured, /^[0-9a-f-]{36}$/i);
        vars[name] = captured;
      }

      for (const [name, expected] of Object.entries(step.response.headers || {})) {
        assert.equal(actual.headers.get(name), expected, `${file}:${step.name} header ${name}`);
      }
      assert.deepEqual(normalize(actual.body, vars), step.response.body,
        `${file}:${step.name} response body`);
    }
  });
}
