import { spawn } from 'node:child_process';
import { createConnection, createServer, type Socket } from 'node:net';
import { challengeFor } from '../shared/ssh-proof.ts';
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

// Verify on the very socket that will carry native requests. A separate health
// connection would leave a port-reuse race before the first authenticated byte.
async function verifiedSocket(port: number, token: string, repo: string, signal: AbortSignal) {
  const socket = createConnection({ host: '127.0.0.1', port, signal });
  const { challenge, expected } = challengeFor(token, repo);
  const timer = setTimeout(() => socket.destroy(), 3000);
  try {
    socket.write(`HEAD /api/health HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nX-Diff-Tool-Challenge: ${challenge}\r\n\r\n`);
    let head = '';
    for await (const chunk of socket.iterator({ destroyOnReturn: false })) {
      head += chunk.toString('latin1');
      if (head.length > 16384) break;
      if (!head.includes('\r\n\r\n')) continue;
      const lines = head.trimEnd().split('\r\n');
      if (head.endsWith('\r\n\r\n') && lines[0].startsWith('HTTP/1.1 204 ') &&
          lines.some(line => line.toLowerCase() === `x-diff-tool-proof: ${expected}`)) return socket;
      break;
    }
    throw new Error('Unverified SSH service');
  } catch (error) {
    socket.destroy();
    throw error;
  } finally { clearTimeout(timer); }
}

// Keep the native origin bound across SSH outages. Share one SSH process across
// polling connections, but never replay requests or switch a listener's identity.
async function startTunnel(host: string, remote: string, token: string, repo: string, watcher: AbortSignal) {
  const lifetime = new AbortController();
  const signal = AbortSignal.any([watcher, lifetime.signal]);
  let child: ReturnType<typeof spawn> | undefined;
  let pending: Promise<number> | undefined;
  const clients = new Set<Socket>();
  const listener = createServer({ pauseOnConnect: true }, client => {
    clients.add(client);
    client.on('error', () => client.destroy());
    client.once('close', () => clients.delete(client));
    connect().then(upstream => {
      if (client.destroyed || signal.aborted) return upstream.destroy();
      upstream.on('error', () => upstream.destroy());
      upstream.once('close', () => client.destroy());
      client.once('close', () => upstream.destroy());
      client.pipe(upstream).pipe(client);
    }).catch(() => client.destroy());
  });
  function stop() {
    lifetime.abort();
    listener.close();
    for (const client of clients) client.destroy();
    child?.kill();
  }
  async function start() {
    const port = await localPort();
    signal.throwIfAborted();
    // A shared OpenSSH master could retain the forward after this child exits.
    const ssh = spawn('ssh', [...options, '-S', 'none', '-N', '-o', 'ExitOnForwardFailure=yes',
      '-L', `127.0.0.1:${port}:127.0.0.1:${remote}`, host], { windowsHide: true, stdio: 'ignore' });
    child = ssh;
    ssh.on('error', () => {});
    ssh.once('close', () => {
      if (child !== ssh) return;
      child = undefined;
      pending = undefined;
      if (!signal.aborted) console.error(`SSH forward lost on ${host}. Retrying on the next request.`);
    });
    for (let i = 0; i < 25 && child === ssh; i++) {
      await delay(300, undefined, { signal });
      if (child !== ssh) break;
      try {
        const probe = await verifiedSocket(port, token, repo, signal);
        probe.destroy();
        if (child === ssh) return port;
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ECONNREFUSED') break;
      }
    }
    ssh.kill();
    throw new Error('Could not verify SSH forward');
  }
  async function connect() {
    const port = await (pending ??= start());
    return verifiedSocket(port, token, repo, signal);
  }
  try {
    listener.listen(0, '127.0.0.1');
    await once(listener, 'listening');
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('Missing local listener');
    await (pending = start());
    signal.throwIfAborted();
    return { port: address.port, remote, token, stop, connect };
  } catch (error) {
    stop();
    throw error;
  }
}

type Tunnel = Awaited<ReturnType<typeof startTunnel>>;

async function forward(host: string, url: URL, tunnels: Map<string, Tunnel>, signal: AbortSignal) {
  const remote = url.port;
  const token = url.searchParams.get('token');
  const repo = url.searchParams.get('sshRepo');
  if (!token || !repo || !/^[a-f0-9]{64}$/.test(token) || !/^[a-f0-9]{64}$/.test(repo) ||
      url.searchParams.getAll('token').length !== 1 || url.searchParams.getAll('sshRepo').length !== 1) return false;
  url.searchParams.delete('sshRepo');
  try {
    const previous = tunnels.get(repo);
    let tunnel = previous;
    if (!tunnel || tunnel.remote !== remote || tunnel.token !== token) {
      // Verify a replacement before retiring the old generation. Never repoint it.
      tunnel = await startTunnel(host, remote, token, repo, signal);
      tunnels.set(repo, tunnel);
      previous?.stop();
    } else {
      const probe = await tunnel.connect();
      probe.destroy();
    }
    url.port = String(tunnel.port);
    console.log(`Forwarding ${host}:${remote} to ${url.origin}. Keep this terminal open. Press Ctrl+C to stop.`);
    return !signal.aborted;
  } catch { return false; }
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
    for (const tunnel of tunnels.values()) tunnel.stop();
  }
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    if (direct !== undefined) {
      const url = reviewUrl(direct);
      if (!url || !await forward(host, url, tunnels, signal)) throw new Error(`Could not forward the review from ${host}`);
      open(url);
      if (!signal.aborted) await once(signal, 'abort');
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
