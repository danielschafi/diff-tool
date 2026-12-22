import { randomBytes } from 'node:crypto';
import { challengeFor, repoId } from '../shared/ssh-proof.ts';
import { homedir } from 'node:os';
import { execFileSync, fork, spawn } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, renameSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { installGeneration } from '../shared/install-generation.ts';
import { notifyDesktop } from './remote.ts';

const root = fileURLToPath(new URL('../', import.meta.url));

export function worktree(cwd = process.cwd()) {
  try {
    const [top, gitDir] = execFileSync('git', ['rev-parse', '--show-toplevel', '--absolute-git-dir'], {
      cwd, windowsHide: true, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'],
    }).trimEnd().split(/\r?\n/);
    return { repo: realpathSync(top), state: resolve(gitDir, 'diff-tool') };
  } catch {
    throw new Error('Run diff-tool inside a Git worktree');
  }
}

type Worktree = ReturnType<typeof worktree>;

const credentials = new Map<string, { token: string; repo: string }>();

export function remoteHeaders(origin: string): Record<string, string> {
  const token = credentials.get(origin)?.token;
  return token ? { 'x-diff-tool-token': token } : {};
}

// Only attach the managed credential on the private handoff, not to agent transcripts.
export function desktopLink(url: URL) {
  const link = new URL(url.href);
  const credential = credentials.get(url.origin);
  if (credential) {
    link.searchParams.set('token', credential.token);
    link.searchParams.set('sshRepo', repoId(credential.repo));
  }
  return link;
}

function remoteSession(repo: string) {
  const base = join(homedir(), '.local/share/diff-tool');
  if (process.platform === 'win32' || !(process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY ||
      process.env.DIFF_TOOL_SSH_DIRECT || existsSync(join(base, 'review.sock')) || root.startsWith(`${join(base, 'node_modules')}/`))) return;
  mkdirSync(base, { recursive: true, mode: 0o700 });
  const stat = lstatSync(base);
  if (!stat.isDirectory() || stat.uid !== process.getuid?.() || (stat.mode & 0o077)) throw new Error('Expected a private Diff Tool directory');
  return join(base, `${repoId(repo)}.session`);
}

function registeredPort(state: string) {
  try {
    const port = Number(readFileSync(join(state, 'port'), 'utf8'));
    if (Number.isInteger(port) && port > 0 && port <= 65535) return port;
  } catch { /* The worktree has no launcher state yet. */ }
}

export class PreviousInstall extends Error {
  readonly retiresAutomatically: boolean;

  constructor(retiresAutomatically: boolean) {
    super(retiresAutomatically
      ? 'Diff Tool was updated. The old server is still closing; retry shortly.'
      : 'Diff Tool was updated. Close reviews using the old server and stop it or wait for it to exit, then reopen the review.');
    this.retiresAutomatically = retiresAutomatically;
  }
}

/** Check the authenticated loopback service before attaching the next review. */
export async function probeManagedServer(origin: string, repo: string, token: string, generation?: string) {
  const { challenge, expected } = challengeFor(token, repoId(repo));
  const res = await fetch(`${origin}/api/health`, { method: 'HEAD', headers: { 'x-diff-tool-challenge': challenge }, signal: AbortSignal.timeout(1000), redirect: 'error' });
  if (res.status !== 204 || res.headers.get('x-diff-tool-proof') !== expected) return false;
  const running = res.headers.get('x-diff-tool-generation');
  if (generation && running !== generation) throw new PreviousInstall(!!running);
  return true;
}

const installedGeneration = () => !import.meta.url.endsWith('.ts')
  ? installGeneration(join(root, '..', '.authenticated')) : undefined;

export async function runningServer({ repo, state }: Worktree) {
  const session = remoteSession(repo);
  if (session) {
    try {
      const { port, token } = JSON.parse(readFileSync(session, 'utf8'));
      if (!Number.isInteger(port) || port < 1024 || port > 65535 || typeof token !== 'string' || !/^[a-f0-9]{64}$/.test(token)) return;
      const origin = `http://127.0.0.1:${port}`;
      if (!(await probeManagedServer(origin, repo, token, installedGeneration()))) return;
      credentials.set(origin, { token, repo });
      return origin;
    } catch (error) {
      if (error instanceof PreviousInstall) throw error;
      return;
    }
  }
  for (const port of new Set([registeredPort(state), 3000])) {
    if (!port) continue;
    const origin = `http://127.0.0.1:${port}`;
    try {
      const res = await fetch(`${origin}/api/health`, { signal: AbortSignal.timeout(1000), redirect: 'error' });
      if (!res.ok) continue;
      const health = await res.json() as { ok?: boolean; repo?: string };
      if (health.ok && health.repo && realpathSync(health.repo) === repo) return origin;
    } catch { /* A stale port or an unrelated application is not our server. */ }
  }
}

function start(repo: string, token?: string, generation?: string): Promise<{ port: number; stop: () => void }> {
  return new Promise((resolvePort, reject) => {
    const compiled = existsSync(join(root, 'server/index.js'));
    const child = fork(join(root, compiled ? 'server/index.js' : 'server/index.ts'), [], {
      cwd: root, detached: true, windowsHide: true, stdio: ['ignore', 'ignore', 'pipe', 'ipc'],
      execArgv: compiled ? [] : ['--import', 'tsx'],
      env: { ...process.env, ...(token && { DIFF_TOOL_REMOTE_TOKEN: token, DIFF_TOOL_INSTALL_GENERATION: generation }), DIFF_TOOL_REPO: repo, HOST: '127.0.0.1', PORT: '0', DIFF_TOOL_MANAGED: '1' },
    });
    let errors = '';
    child.stderr?.on('data', chunk => { errors = (errors + chunk).slice(-2000); });
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error('Diff Tool did not start within 20 seconds'));
    }, 20_000);
    child.once('error', error => { clearTimeout(timer); reject(error); });
    child.once('exit', () => { clearTimeout(timer); reject(new Error(errors || 'Diff Tool exited during startup')); });
    child.once('message', port => {
      clearTimeout(timer);
      child.disconnect();
      child.stderr?.destroy();
      child.unref();
      if (typeof port === 'number') resolvePort({ port, stop: () => { child.kill(); } });
      else { child.kill(); reject(new Error('Unexpected Diff Tool startup response')); }
    });
  });
}

const NATIVE_UNAVAILABLE_MESSAGE = 'Native app unavailable. Run "npm run build" or set DIFF_TOOL_NATIVE_BIN.\n';

export function resolveNativeBin(): string | null {
  const exe = process.platform === 'win32' ? 'diff-tool-native.exe' : 'diff-tool-native';
  const configured = process.env.DIFF_TOOL_NATIVE_BIN;
  if (configured !== undefined && configured !== '') {
    return isAbsolute(configured) && existsSync(configured) ? configured : null;
  }
  const candidates = [
    ...(process.platform === 'darwin'
      ? [
          join(root, 'native', 'Diff Tool.app', 'Contents', 'MacOS', exe),
          join(root, 'dist', 'native', 'Diff Tool.app', 'Contents', 'MacOS', exe),
        ]
      : []),
    join(root, 'native', exe),
    join(root, 'dist', 'native', exe),
    join(root, 'native', 'target', 'release', exe),
    join(root, '..', 'native', 'target', 'release', exe),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

export function openBrowser(url: URL) {
  if (process.env.DIFF_TOOL_NO_OPEN === '1') return;
  if (process.platform !== 'win32' && (process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY || existsSync(join(process.env.HOME || '/', '.local/share/diff-tool/review.sock')))) {
    notifyDesktop(desktopLink(url));
    return;
  }
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('Expected an HTTP browser URL');
  if (url.protocol !== 'http:' || !['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname)) {
    process.stderr.write(NATIVE_UNAVAILABLE_MESSAGE);
    return;
  }
  const native = resolveNativeBin();
  if (!native) {
    process.stderr.write(NATIVE_UNAVAILABLE_MESSAGE);
    return;
  }
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^DIFF_TOOL_/i.test(key)));
  env.DIFF_TOOL_SETUP_NODE = process.execPath;
  env.DIFF_TOOL_SETUP_CLI = join(root, ...(import.meta.url.endsWith('.ts') ? ['dist'] : []), 'bin', 'diff-tool.js');
  const app = spawn(native, ['--review-stdin'], { env, detached: true, stdio: ['pipe', 'ignore', 'ignore'] });
  app.once('error', () => { process.stderr.write(NATIVE_UNAVAILABLE_MESSAGE); });
  app.stdin.on('error', () => { /* The app may close before reading. */ });
  app.stdin.end(url.href);
  app.unref();
}

async function waitForRunningServer(tree: Worktree) {
  const deadline = Date.now() + 8000;
  for (;;) {
    try { return await runningServer(tree); }
    catch (error) {
      if (!(error instanceof PreviousInstall) || !error.retiresAutomatically || Date.now() >= deadline) throw error;
      await delay(250);
    }
  }
}

export async function launch(tree: Worktree): Promise<string> {
  const running = await waitForRunningServer(tree);
  if (running) return running;
  mkdirSync(tree.state, { recursive: true });
  // Serialize simultaneous launches before either process opens the dispatch database.
  const lock = join(tree.state, 'launch.lock');
  const deadline = Date.now() + 30_000;
  while (true) {
    try {
      writeFileSync(lock, String(process.pid), { flag: 'wx' });
      break;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
      const stat = statSync(lock, { throwIfNoEntry: false });
      if (stat && Date.now() - stat.mtimeMs > 30_000) rmSync(lock, { force: true });
      if (Date.now() > deadline) throw new Error('Another Diff Tool launch is still in progress');
      await delay(100);
    }
  }
  try {
    const existing = await waitForRunningServer(tree);
    if (existing) return existing;
    const session = remoteSession(tree.repo);
    const token = session && randomBytes(32).toString('hex');
    const { port, stop } = await start(tree.repo, token, session ? installedGeneration() : undefined);
    const origin = `http://127.0.0.1:${port}`;
    try {
      if (session && token) {
        const temp = `${session}.${randomBytes(16).toString('hex')}`;
        try {
          writeFileSync(temp, JSON.stringify({ port, token }), { mode: 0o600, flag: 'wx' });
          renameSync(temp, session);
        } finally { rmSync(temp, { force: true }); }
        credentials.set(origin, { token, repo: tree.repo });
      } else writeFileSync(join(tree.state, 'port'), String(port));
      return origin;
    } catch (error) {
      stop();
      throw error;
    }
  } finally {
    rmSync(lock, { force: true });
  }
}
