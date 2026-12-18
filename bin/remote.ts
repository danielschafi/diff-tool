import { spawn } from 'node:child_process';
import { createConnection, createServer } from 'node:net';
import { mkdirSync, rmSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const dir = join(homedir(), '.local/share/diff-tool');
const socket = join(dir, 'review.sock');

export function notifyDesktop(url: URL) {
  const client = createConnection(socket, () => client.end(`${url.href}\n`));
  client.on('error', () => client.destroy()); // Always leave the printed URL as a fallback.
  client.setTimeout(1500, () => client.destroy());
}

// Runs under the remote account. No port or browser token is written to disk.
export function listenForReviews() {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  if ((statSync(dir).mode & 0o077) !== 0) throw new Error('Expected a private Diff Tool directory');
  if (statSync(socket, { throwIfNoEntry: false })?.isSocket()) rmSync(socket);
  const listener = createServer(client => {
    client.on('error', () => client.destroy());
    client.setTimeout(3000, () => client.destroy());
    createInterface({ input: client }).once('line', line => process.stdout.write(`${line}\n`));
  });
  listener.listen(socket, () => process.stdout.write('ready\n'));
  process.stdin.resume();
  process.stdin.once('end', () => listener.close());
}

export async function watchHost(host: string, open: (url: URL) => void) {
  if (!/^[a-zA-Z0-9_][a-zA-Z0-9_.@-]*$/.test(host)) throw new Error('Use an SSH host alias');
  const options = ['-T', '-o', 'BatchMode=yes', '-o', 'ServerAliveInterval=20', '-o', 'ServerAliveCountMax=3'];
  const tunnels = new Map<number, ReturnType<typeof spawn>>();
  let stopped = false;
  let watcher: ReturnType<typeof spawn> | undefined;
  function stop() {
    stopped = true;
    watcher?.kill();
    for (const tunnel of tunnels.values()) tunnel.kill();
  }
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  while (!stopped) {
    const child = spawn('ssh', [...options, host, 'PATH="$HOME/.local/bin:$PATH" node ~/.local/share/diff-tool/node_modules/diff-tool/dist/bin/diff-tool.js listen'], { stdio: ['pipe', 'pipe', 'inherit'] });
    watcher = child;
    child.on('error', stop);
    for await (const line of createInterface({ input: child.stdout })) {
      if (line === 'ready') { console.log(`Listening for Diff Tool reviews on ${host}`); continue; }
      if (stopped || !/^http:\/\/127\.0\.0\.1:\d+\/\?/.test(line)) continue;
      const url = URL.parse(line);
      if (!url || url.pathname !== '/' || Number(url.port) < 1024 || !url.searchParams.has('source')) continue;
      const port = Number(url.port);
      if (!tunnels.has(port)) {
        const tunnel = spawn('ssh', [...options, '-N', '-o', 'ExitOnForwardFailure=yes', '-L', `127.0.0.1:${port}:127.0.0.1:${port}`, host], { stdio: ['ignore', 'ignore', 'inherit'] });
        tunnels.set(port, tunnel);
        tunnel.on('error', () => tunnel.kill());
        tunnel.once('close', () => tunnels.delete(port));
      }
      const tunnel = tunnels.get(port);
      for (let i = 0; i < 25 && tunnel && tunnels.get(port) === tunnel; i++) {
        await delay(300);
        try {
          const response = await fetch(`${url.origin}/api/health`, { redirect: 'error', signal: AbortSignal.timeout(1500) });
          const health = await response.json() as { ok?: boolean; pi?: number };
          if (health.ok && health.pi === 1 && tunnel.exitCode === null && !stopped) {
            console.log(`Forwarding ${host}:${port} to ${url.origin}`);
            open(url);
            break;
          }
        } catch { /* SSH may still be connecting. */ }
      }
    }
    if (!stopped) await delay(10000);
  }
}
