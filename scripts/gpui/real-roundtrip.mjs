import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, fstatSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { fixtureEnv } from './fixture.mjs';

const projectRoot = fileURLToPath(new URL('../../', import.meta.url));
const serverEntry = join(projectRoot, 'dist', 'server', 'index.js');

const INITIAL_PARSER_TS = [
  'export interface Token {',
  '  kind: "ident" | "number" | "eof";',
  '  lexeme: string;',
  '}',
  '',
  'export function parseTokens(input: string): Token[] {',
  '  const trimmed = input.trim();',
  '  if (!trimmed) {',
  '    return [{ kind: "eof", lexeme: "" }];',
  '  }',
  '  return trimmed.split(/\\s+/).map(part => ({',
  '    kind: /^\\d+$/.test(part) ? "number" : "ident",',
  '    lexeme: part,',
  '  }));',
  '}',
  '',
].join('\n');

const UPDATED_PARSER_TS = [
  'export interface Token {',
  '  kind: "ident" | "number" | "keyword" | "eof";',
  '  lexeme: string;',
  '  line: number;',
  '}',
  '',
  'const KEYWORDS = new Set(["let", "fn", "return"]);',
  '',
  'export function parseTokens(input: string): Token[] {',
  '  const trimmed = input.trim();',
  '  if (!trimmed) {',
  '    return [];',
  '  }',
  '  return trimmed.split(/\\s+/).map((part, idx) => ({',
  '    kind: KEYWORDS.has(part) ? "keyword" : /^\\d+$/.test(part) ? "number" : "ident",',
  '    lexeme: part,',
  '    line: idx + 1,',
  '  }));',
  '}',
  '',
].join('\n');

const UNTRACKED_UTILS_TS = [
  'export function isBlank(value: string): boolean {',
  '  return value.trim().length === 0;',
  '}',
  '',
  'export function clampLine(line: number, max: number): number {',
  '  return Math.max(1, Math.min(line, max));',
  '}',
  '',
].join('\n');

const INITIAL_MAIN_RS = [
  'use std::env;',
  '',
  'fn summarize(args: &[String]) -> String {',
  '    let count = args.len();',
  '    format!("args={count}")',
  '}',
  '',
  'fn main() {',
  '    let args: Vec<String> = env::args().skip(1).collect();',
  '    println!("{}", summarize(&args));',
  '}',
  '',
].join('\n');

const UPDATED_MAIN_RS = [
  'use std::env;',
  'use std::process;',
  '',
  'fn summarize(args: &[String]) -> Result<String, &\'static str> {',
  '    if args.is_empty() {',
  '        return Err("missing input arguments");',
  '    }',
  '    Ok(format!("args={} first={}", args.len(), args[0]))',
  '}',
  '',
  'fn main() {',
  '    let args: Vec<String> = env::args().skip(1).collect();',
  '    match summarize(&args) {',
  '        Ok(line) => println!("{line}"),',
  '        Err(msg) => {',
  '            eprintln!("error: {msg}");',
  '            process::exit(1);',
  '        }',
  '    }',
  '}',
  '',
].join('\n');

function createTempRepo() {
  const rawDir = mkdtempSync(join(tmpdir(), 'diff-tool-real-roundtrip-'));
  const repo = realpathSync(rawDir);
  const env = fixtureEnv();
  const git = args => execFileSync('git', args, { cwd: repo, env, encoding: 'utf8' });

  try {
    mkdirSync(join(repo, 'src'), { recursive: true });
    git(['init', '--template=', '-b', 'main']);
    writeFileSync(join(repo, 'src', 'parser.ts'), INITIAL_PARSER_TS);
    writeFileSync(join(repo, 'src', 'main.rs'), INITIAL_MAIN_RS);
    git(['add', 'src/parser.ts', 'src/main.rs']);
    git([
      '-c', 'user.name=Diff Tool Roundtrip',
      '-c', 'user.email=roundtrip@example.invalid',
      'commit', '-m', 'Initial TypeScript and Rust sources',
    ]);

    writeFileSync(join(repo, 'src', 'parser.ts'), UPDATED_PARSER_TS);
    writeFileSync(join(repo, 'src', 'utils.ts'), UNTRACKED_UTILS_TS);
    writeFileSync(join(repo, 'src', 'main.rs'), UPDATED_MAIN_RS);
    return repo;
  } catch (error) {
    rmSync(repo, { recursive: true, force: true });
    throw error;
  }
}

async function startServer(repo, token) {
  if (!existsSync(serverEntry)) {
    throw new Error(`Built server missing at ${serverEntry}; run "npm run build" first`);
  }
  const child = spawn(process.execPath, [serverEntry], {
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
      } else {
        resolve(value);
      }
    };
    const onMessage = value => finish(null, value);
    const onError = error => finish(error);
    const onExit = (code, signal) =>
      finish(new Error(`Server exited during startup (${code ?? signal}): ${stderr}`));
    child.once('message', onMessage);
    child.once('error', onError);
    child.once('exit', onExit);
  });

  try { child.disconnect(); } catch { /* Startup IPC channel already closed. */ }
  if (typeof port !== 'number' || !Number.isInteger(port) || port <= 0) {
    child.kill();
    throw new Error(`Unexpected startup port: ${JSON.stringify(port)}`);
  }
  return { child, url: `http://127.0.0.1:${port}` };
}

async function stopServer(server) {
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

async function requestJson(baseUrl, token, method, path, body) {
  const headers = {};
  if (method !== 'GET' && method !== 'HEAD') {
    headers['x-diff-tool-token'] = token;
  }
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
  }
  const response = await fetch(`${baseUrl}${path}`, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await response.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    throw new Error(`${method} ${path} returned non-JSON (${response.status}): ${text.slice(0, 300)}`);
  }
  return { status: response.status, json };
}

async function runRoundtrip(baseUrl, repo, token) {
  const steps = [];
  const record = async (name, fn) => {
    try {
      const detail = await fn();
      steps.push({ step: name, pass: true, ...(detail ? { detail } : {}) });
      return detail;
    } catch (error) {
      steps.push({
        step: name,
        pass: false,
        error: error instanceof Error ? error.message : String(error),
      });
      throw error;
    }
  };

  let diff;
  let note1;
  let note2;
  let preview;
  const extraAnchor = {
    source: 'gpui-roundtrip',
    nested: { tags: ['ts', 'parser'], count: 2 },
  };
  const updatedBody = 'Return empty array only when input is whitespace; keep EOF token option documented.';
  const answerText = 'Yes, propagate parse errors with ? and return a descriptive message.';

  try {
    await record('GET /api/bootstrap', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'GET', '/api/bootstrap');
      assert.equal(status, 200);
      assert.equal(json.repo?.path, repo);
      assert.equal(json.repo?.branch, 'main');
      assert.ok(Array.isArray(json.sessions));
      assert.ok(Array.isArray(json.turns));
      return { branch: json.repo.branch, head: json.repo.head?.slice(0, 8) };
    });

    await record('GET /api/diff', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'GET', '/api/diff');
      assert.equal(status, 200);
      diff = json;
      assert.equal(diff.source, 'worktree');
      const paths = diff.files.map(f => f.newPath).sort();
      assert.deepEqual(paths, ['src/main.rs', 'src/parser.ts', 'src/utils.ts']);
      assert.ok(diff.summary.additions > 0, 'expected additions > 0');
      assert.ok(diff.summary.deletions > 0, 'expected deletions > 0');
      const lineTypes = new Set(
        diff.files.flatMap(f => f.hunks.flatMap(h => h.lines.map(l => l.type))),
      );
      assert.ok(lineTypes.has('context'), 'expected context diff lines');
      assert.ok(lineTypes.has('add'), 'expected add diff lines');
      assert.ok(lineTypes.has('delete'), 'expected delete diff lines');
      return {
        reviewId: diff.id,
        files: paths,
        additions: diff.summary.additions,
        deletions: diff.summary.deletions,
      };
    });

    await record('POST /api/notes (change + ask drafts)', async () => {
      const res1 = await requestJson(baseUrl, token, 'POST', '/api/notes', {
        reviewId: diff.id,
        mode: 'change',
        body: 'Keep EOF token or document breaking change.',
        anchor: {
          path: 'src/parser.ts',
          newLine: 12,
          side: 'new',
          revision: diff.revision,
          originalText: '    return [];',
          extra: extraAnchor,
        },
      });
      assert.equal(res1.status, 201);
      note1 = res1.json.note;
      assert.equal(note1.mode, 'change');
      assert.equal(note1.status, 'draft');
      assert.deepEqual(note1.anchor.extra, extraAnchor);

      const res2 = await requestJson(baseUrl, token, 'POST', '/api/notes', {
        reviewId: diff.id,
        mode: 'ask',
        body: 'Should summarize() propagate errors with ? instead of static str?',
        anchor: {
          path: 'src/main.rs',
          newLine: 6,
          side: 'new',
          revision: diff.revision,
          originalText: '        return Err("missing input arguments");',
        },
      });
      assert.equal(res2.status, 201);
      note2 = res2.json.note;
      assert.equal(note2.mode, 'ask');
      assert.equal(note2.status, 'draft');
      return { changeNoteId: note1.id, askNoteId: note2.id };
    });

    await record('GET /api/notes?reviewId=...', async () => {
      const query = encodeURIComponent(diff.id);
      const { status, json } = await requestJson(baseUrl, token, 'GET', `/api/notes?reviewId=${query}`);
      assert.equal(status, 200);
      assert.equal(json.notes.length, 2);
      const found1 = json.notes.find(n => n.id === note1.id);
      const found2 = json.notes.find(n => n.id === note2.id);
      assert.ok(found1, 'expected change draft in GET /api/notes');
      assert.ok(found2, 'expected ask draft in GET /api/notes');
      assert.deepEqual(found1.anchor.extra, extraAnchor);
      return { count: json.notes.length, extraPreserved: true };
    });

    await record('PATCH /api/notes/:id', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'PATCH', `/api/notes/${note1.id}`, {
        body: updatedBody,
      });
      assert.equal(status, 200);
      note1 = json.note;
      assert.equal(note1.body, updatedBody);
      assert.deepEqual(note1.anchor.extra, extraAnchor);
      return { id: note1.id, bodyLength: note1.body.length };
    });

    await record('POST /api/notes/preview', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'POST', '/api/notes/preview', {
        ids: [note1.id, note2.id],
      });
      assert.equal(status, 200);
      preview = json;
      assert.equal(preview.destination, 'copy');
      assert.equal(preview.canSend, false);
      assert.equal(preview.sessionId, null);
      assert.equal(typeof preview.versions?.[note1.id], 'string');
      assert.equal(typeof preview.versions?.[note2.id], 'string');
      assert.ok(preview.versions[note1.id].length > 0);
      assert.ok(preview.versions[note2.id].length > 0);
      assert.ok(preview.payload.includes(note1.id), 'payload missing note1 id');
      assert.ok(preview.payload.includes(note2.id), 'payload missing note2 id');
      assert.ok(preview.payload.includes(updatedBody), 'payload missing updated body');
      assert.ok(preview.payload.includes('src/parser.ts'), 'payload missing parser.ts');
      assert.ok(preview.payload.includes('src/main.rs'), 'payload missing main.rs');
      return {
        destination: preview.destination,
        canSend: preview.canSend,
        versions: preview.versions,
      };
    });

    await record('POST /api/notes/:id/send (stale expectedVersion -> 409)', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'POST', `/api/notes/${note1.id}/send`, {
        expectedVersion: 'deadbeef',
      });
      assert.equal(status, 409);
      assert.equal(json.stale, true);
      return { status, stale: json.stale };
    });

    await record('POST /api/notes/:id/send (matching expectedVersion -> copy fallback)', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'POST', `/api/notes/${note1.id}/send`, {
        expectedVersion: preview.versions[note1.id],
      });
      assert.equal(status, 200);
      assert.equal(json.delivered, false);
      assert.equal(json.note?.id, note1.id);
      assert.equal(json.note?.status, 'draft');
      assert.ok(typeof json.payload === 'string' && json.payload.includes(note1.id));
      assert.ok(json.payload.includes(updatedBody));
      return { status, delivered: json.delivered, noteStatus: json.note.status };
    });

    await record('POST /api/answers (non-Pi ask draft)', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'POST', '/api/answers', {
        noteId: note2.id,
        answer: answerText,
      });
      assert.equal(status, 200);
      assert.equal(json.note?.id, note2.id);
      assert.equal(json.note?.status, 'answered');
      assert.equal(json.note?.answer, answerText);
      return { id: note2.id, status: json.note.status };
    });

    await record('DELETE /api/notes/:id (draft cleanup)', async () => {
      const { status, json } = await requestJson(baseUrl, token, 'DELETE', `/api/notes/${note1.id}`);
      assert.equal(status, 200);
      assert.equal(json.deleted, true);

      const query = encodeURIComponent(diff.id);
      const list = await requestJson(baseUrl, token, 'GET', `/api/notes?reviewId=${query}`);
      assert.equal(list.status, 200);
      assert.deepEqual(list.json.notes.map(n => n.id), [note2.id]);
      return { deleted: true, remainingIds: list.json.notes.map(n => n.id) };
    });

    return { ok: true, steps };
  } catch (error) {
    return {
      ok: false,
      error: error instanceof Error ? error.message : String(error),
      steps,
    };
  }
}

async function runServe(url) {
  process.stdout.write(`READY ${url}\n`);
  await new Promise(resolve => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      process.off('SIGINT', finish);
      process.off('SIGTERM', finish);
      process.stdin.off('end', finish);
      process.stdin.off('close', finish);
      resolve();
    };
    process.once('SIGINT', finish);
    process.once('SIGTERM', finish);
    try {
      const stat = fstatSync(0);
      if (stat.isFIFO() || stat.isSocket()) {
        process.stdin.resume();
        process.stdin.once('end', finish);
        process.stdin.once('close', finish);
      }
    } catch {
      /* Ignore stdin stat failures when stdin is closed or unavailable. */
    }
  });
}

async function main() {
  const serve = process.argv.includes('--serve');
  const token = process.env.DIFF_TOOL_TOKEN || 'gpui-real-roundtrip-token';
  const repo = createTempRepo();
  let server;
  let exitCode = 0;

  try {
    server = await startServer(repo, token);
    if (serve) {
      await runServe(server.url);
    } else {
      const summary = await runRoundtrip(server.url, repo, token);
      if (!summary.ok) exitCode = 1;
      console.log(JSON.stringify({ url: server.url, repo, ...summary }, null, 2));
    }
  } finally {
    await stopServer(server);
    rmSync(repo, { recursive: true, force: true });
  }

  if (exitCode !== 0) process.exitCode = exitCode;
}

await main();
