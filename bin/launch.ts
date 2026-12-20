import { execFileSync, fork, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { notifyDesktop } from './remote.ts';

const root = fileURLToPath(new URL('../', import.meta.url));

export function worktree(cwd = process.cwd()) {
  try {
    const [top, gitDir] = execFileSync('git', ['rev-parse', '--show-toplevel', '--absolute-git-dir'], {
      cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'],
    }).trimEnd().split(/\r?\n/);
    return { repo: realpathSync(top), state: resolve(gitDir, 'diff-tool') };
  } catch {
    throw new Error('Run diff-tool inside a Git worktree');
  }
}

type Worktree = ReturnType<typeof worktree>;

function registeredPort(state: string) {
  try {
    const port = Number(readFileSync(join(state, 'port'), 'utf8'));
    if (Number.isInteger(port) && port > 0 && port <= 65535) return port;
  } catch { /* The worktree has no launcher state yet. */ }
}

export async function runningServer({ repo, state }: Worktree) {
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

function start(repo: string): Promise<number> {
  if (!existsSync(join(process.env.DIFF_TOOL_CLIENT_DIST || join(root, 'client/dist'), 'index.html'))) {
    throw new Error(`Build Diff Tool first: run npm run build in ${root}`);
  }
  return new Promise((resolvePort, reject) => {
    const compiled = existsSync(join(root, 'server/index.js'));
    const child = fork(join(root, compiled ? 'server/index.js' : 'server/index.ts'), [], {
      cwd: root, detached: true, stdio: ['ignore', 'ignore', 'pipe', 'ipc'],
      execArgv: compiled ? [] : ['--import', 'tsx'],
      env: { ...process.env, DIFF_TOOL_REPO: repo, HOST: '127.0.0.1', PORT: '0', DIFF_TOOL_MANAGED: '1' },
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
      if (typeof port === 'number') resolvePort(port);
      else { child.kill(); reject(new Error('Unexpected Diff Tool startup response')); }
    });
  });
}

export function openBrowser(url: URL) {
  if (process.env.DIFF_TOOL_NO_OPEN === '1') return;
  if (process.platform === 'linux' && (process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY || existsSync(join(process.env.HOME || '/', '.local/share/diff-tool/review.sock')))) {
    notifyDesktop(url);
    return;
  }
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('Expected an HTTP browser URL');
  const native = process.env.DIFF_TOOL_NATIVE_BIN;
  if (native && url.protocol === 'http:' && ['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname)) {
    const fallback = () => {
      if (url.hash || url.searchParams.has('token') || url.username || url.password) {
        console.error('Native app unavailable. Unset DIFF_TOOL_NATIVE_BIN and reopen the review in your browser.');
      } else openSystemBrowser(url);
    };
    if (!isAbsolute(native) || !existsSync(native)) return fallback();
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^DIFF_TOOL_/i.test(key)));
    const app = spawn(native, ['--review-stdin'], { env, detached: true, stdio: ['pipe', 'ignore', 'ignore'] });
    app.once('error', fallback);
    app.stdin.on('error', () => { /* The app may close before reading. */ });
    app.stdin.end(url.href);
    app.unref();
    return;
  }
  openSystemBrowser(url);
}

function openSystemBrowser(url: URL) {
  let command: string;
  const args = [url.href];
  if (process.platform === 'win32') {
    command = 'rundll32.exe';
    args.unshift('url.dll,FileProtocolHandler');
  } else if (process.platform === 'darwin') command = 'open';
  else if (process.env.WSL_DISTRO_NAME) command = 'wslview';
  else if (process.env.DISPLAY || process.env.WAYLAND_DISPLAY) command = 'xdg-open';
  else return;
  const child = spawn(command, args, { detached: true, stdio: 'ignore' });
  child.on('error', () => { /* The printed URL remains usable. */ });
  child.unref();
}

export async function launch(tree: Worktree): Promise<string> {
  const running = await runningServer(tree);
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
    const existing = await runningServer(tree);
    if (existing) return existing;
    const port = await start(tree.repo);
    writeFileSync(join(tree.state, 'port'), String(port));
    return `http://127.0.0.1:${port}`;
  } finally {
    rmSync(lock, { force: true });
  }
}
