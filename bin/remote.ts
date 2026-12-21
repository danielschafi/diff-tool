import { spawn } from 'node:child_process';
import { createConnection, createServer } from 'node:net';
import { mkdirSync, rmSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { once } from 'node:events';

const dir = join(homedir(), '.local/share/diff-tool');
const socket = join(dir, 'review.sock');

export function notifyDesktop(url: URL) {
  const client = createConnection(socket, () => client.end(`${url.href}\n`));
  client.on('error', () => {
    client.destroy();
    console.error('Start diff-tool watch HOST on your desktop to open remote reviews.');
  });
  client.setTimeout(1500, () => client.destroy());
}

// Runs under the remote account. No port or browser token is written to disk.
export async function listenForReviews() {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  if ((statSync(dir).mode & 0o077) !== 0) throw new Error('Expected a private Diff Tool directory');
  if (statSync(socket, { throwIfNoEntry: false })?.isSocket()) {
    const probe = createConnection(socket);
    try {
      await once(probe, 'connect');
      throw new Error('Another desktop is already watching this account. Stop that watcher first.');
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ECONNREFUSED') throw error;
      rmSync(socket, { force: true });
    } finally { probe.destroy(); }
  }
  const listener = createServer(client => {
    client.on('error', () => client.destroy());
    client.setTimeout(3000, () => client.destroy());
    createInterface({ input: client }).once('line', line => process.stdout.write(`${line}\n`));
  });
  listener.listen(socket);
  await once(listener, 'listening');
  process.stdout.write('ready\n');
  process.stdin.resume();
  process.stdin.once('end', () => listener.close());
}

export const remotePath = 'export PATH="$HOME/.local/share/diff-tool/runtime/bin:$HOME/.local/bin:$PATH"';
const options = ['-T', '-o', 'BatchMode=yes', '-o', 'ServerAliveInterval=20', '-o', 'ServerAliveCountMax=3'];

export function assertHost(host: string) {
  if (!/^[a-zA-Z0-9_][a-zA-Z0-9_.@-]*$/.test(host)) throw new Error('Use an SSH host alias or user@host');
}

function reviewUrl(line: string) {
  if (!/^http:\/\/127\.0\.0\.1:\d+\/\?/.test(line)) return;
  const url = URL.parse(line);
  if (url && Number(url.port) >= 1024 && url.searchParams.has('source')) return url;
}

async function localPort() {
  const server = createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const address = server.address();
  server.close();
  if (!address || typeof address === 'string') throw new Error('Could not allocate a local SSH port');
  return address.port;
}

type Tunnel = { process: ReturnType<typeof spawn>; port: number };

async function forward(host: string, url: URL, tunnels: Map<string, Tunnel>, signal: AbortSignal) {
  const remote = url.port;
  let tunnel = tunnels.get(remote);
  if (!tunnel) {
    const port = await localPort();
    signal.throwIfAborted();
    const child = spawn('ssh', [...options, '-N', '-o', 'ExitOnForwardFailure=yes', '-L', `127.0.0.1:${port}:127.0.0.1:${remote}`, host], { windowsHide: true, stdio: ['ignore', 'ignore', 'inherit'] });
    tunnel = { process: child, port };
    tunnels.set(remote, tunnel);
    child.once('error', error => console.error(error.message));
    child.once('close', () => tunnels.delete(remote));
  }
  url.port = String(tunnel.port);
  for (let i = 0; i < 25 && tunnels.get(remote) === tunnel && !signal.aborted; i++) {
    await delay(300);
    try {
      const token = url.searchParams.get('token');
      const response = await fetch(`${url.origin}/api/health`, {
        headers: token ? { 'x-diff-tool-token': token } : {}, redirect: 'error', signal: AbortSignal.timeout(1500),
      });
      const health = await response.json() as { ok?: boolean; pi?: number };
      if (health.ok && health.pi === 1 && tunnels.get(remote) === tunnel && !signal.aborted) {
        console.log(`Forwarding ${host}:${remote} to ${url.origin}. Keep this terminal open. Press Ctrl+C to stop.`);
        return true;
      }
    } catch { /* SSH may still be connecting. */ }
  }
  tunnel.process.kill();
  return false;
}

export async function watchHost(host: string, open: (url: URL) => void, direct?: string) {
  assertHost(host);
  const tunnels = new Map<string, Tunnel>();
  const controller = new AbortController();
  const { signal } = controller;
  let watcher: ReturnType<typeof spawn> | undefined;
  function stop() {
    controller.abort();
    watcher?.kill();
    for (const tunnel of tunnels.values()) tunnel.process.kill();
  }
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    if (direct !== undefined) {
      const url = reviewUrl(direct);
      if (!url || !await forward(host, url, tunnels, signal)) throw new Error(`Could not forward the review from ${host}`);
      open(url);
      const tunnel = [...tunnels.values()][0];
      if (tunnel && tunnel.process.exitCode === null && tunnel.process.signalCode === null) await once(tunnel.process, 'close');
      return;
    }
    let reconnecting = false;
    while (!signal.aborted) {
      let connected = false;
      const child = spawn('ssh', [...options, host, `sh -c '${remotePath}; exec node ~/.local/share/diff-tool/node_modules/diff-tool/dist/bin/diff-tool.js listen'`], { windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
      watcher = child;
      child.on('error', error => { console.error(error.message); process.exitCode = 1; stop(); });
      for await (const line of createInterface({ input: child.stdout })) {
        if (line === 'ready') {
          connected = true;
          console.log(`Listening for Diff Tool reviews on ${host}`);
          continue;
        }
        const url = reviewUrl(line);
        if (!url || signal.aborted) continue;
        if (await forward(host, url, tunnels, signal)) open(url);
        else if (!signal.aborted) console.error(`Could not forward the review from ${host}`);
      }
      if (!connected && !signal.aborted) {
        const hint = `Check SSH key login and run diff-tool setup ssh ${host}`;
        if (!reconnecting) throw new Error(hint);
        console.error(`Reconnect failed. ${hint}`);
      }
      reconnecting = true;
      if (!signal.aborted) await delay(10000, undefined, { signal }).catch(() => {});
    }
  } finally {
    stop();
    process.off('SIGINT', stop);
    process.off('SIGTERM', stop);
  }
}
