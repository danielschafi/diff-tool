import { execFileSync } from 'node:child_process';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';
import { assertHost, remotePath } from './remote.ts';

type RunCommand = (program: string, args: string[], input?: Buffer) => string;
const runCommand: RunCommand = (program, args, input) => execFileSync(program, args, {
  input, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'], encoding: 'utf8',
}).trim();

// SSH passes commands to the login shell. Keep host names out of the script.
function ssh(host: string, script: string, input?: Buffer, run = runCommand) {
  try {
    return run('ssh', ['-T', '-o', 'BatchMode=yes', host, `sh -c '${script.replaceAll("'", "'\\''")}'`], input);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') throw new Error('Install the OpenSSH client first.');
    throw new Error(`SSH command failed on ${host}. Check the error above and verify key login with ssh ${host}.`);
  }
}

const prelude = `set -eu
umask 077
base="$HOME/.local/share/diff-tool"
${remotePath}
mkdir -p "$base"
chmod 700 "$base"
cd "$base"
`;

const probe = `${prelude}
for cmd in git tar; do
  command -v "$cmd" >/dev/null || { echo "Install $cmd on the destination first." >&2; exit 1; }
done
if node -e 'process.exit(Number(process.versions.node.split(".")[0]) < 24 ? 1 : 0)' 2>/dev/null && npm --version >/dev/null 2>&1; then
  echo ready
else
  echo "$(uname -s) $(uname -m)"
fi`;

async function installNode(host: string, platform: string, run: RunCommand) {
  const targets: Record<string, string> = {
    'Linux x86_64': 'linux-x64', 'Linux aarch64': 'linux-arm64',
    'Darwin x86_64': 'darwin-x64', 'Darwin arm64': 'darwin-arm64',
  };
  const target = targets[platform];
  const manual = `Install Node.js 24+ with npm on ${host}, then retry setup.`;
  if (!Object.hasOwn(targets, platform) || !process.stdin.isTTY) throw new Error(manual);
  const prompt = createInterface({ input: process.stdin, output: process.stderr });
  try {
    const answer = await prompt.question(`Download Node.js 24 and npm from nodejs.org into ${host}:~/.local/share/diff-tool/runtime? [y/N] `);
    if (!/^y(es)?$/i.test(answer.trim())) throw new Error(manual);
  } finally { prompt.close(); }
  ssh(host, `${prelude}
work=$(mktemp -d "$base/node.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
url=https://nodejs.org/dist/latest-v24.x
curl -fsS "$url/SHASUMS256.txt" -o sums
file=$(awk '$2 ~ /^node-v24[.][0-9]+[.][0-9]+-${target}[.]tar[.]gz$/ {print $2}' sums)
test -n "$file"
curl -fsS "$url/$file" -o "$file"
grep "  $file\$" sums > check
if command -v sha256sum >/dev/null; then sha256sum -c check; else shasum -a 256 -c check; fi
mkdir -p "$base/runtime"
tar -xzf "$file" -C "$base/runtime" --strip-components=1
node -v && npm -v`, undefined, run);
}

const installRemote = `${prelude}
app="$base/node_modules/diff-tool"
link="$HOME/.local/bin/diff-tool"
mkdir -p "$base/node_modules" "$HOME/.local/bin"
if [ -e "$link" ] || [ -L "$link" ]; then
  [ "$(readlink "$link")" = "$base/run" ] || { echo "$link already exists. Move it before setup." >&2; exit 1; }
fi
work=$(mktemp -d "$base/install.XXXXXXXX")
cleanup() {
  if [ -d "$work/old" ] && [ ! -e "$app" ]; then
    mv "$work/old" "$app" || { echo "Previous install saved at $work/old" >&2; return 1; }
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir "$work/new"
cd "$work/new"
tar -xzf -
cp dist/ssh-lock.json package-lock.json
npm ci --omit=dev --ignore-scripts --no-audit --no-fund >&2
node dist/bin/diff-tool.js --help >/dev/null
touch .ssh-proof-v1
node -e 'require("node:fs").writeFileSync(".authenticated", require("node:crypto").randomUUID())'
node --input-type=module -e 'import "fastify"'
cd "$base"
if [ -d "$app" ]; then mv "$app" "$work/old"; fi
mv "$work/new" "$app"
cat > "$work/run" <<'EOF'
#!/bin/sh
${remotePath}
exec node "$HOME/.local/share/diff-tool/node_modules/diff-tool/dist/bin/diff-tool.js" "$@"
EOF
chmod 700 "$work/run"
mv "$work/run" "$base/run"
if [ ! -L "$link" ]; then ln -s "$base/run" "$link"; fi
"$link" --help >/dev/null`;

export async function setupSsh(host: string, onlyMissing = false, run = runCommand, archive = serverArchive) {
  assertHost(host);
  if (onlyMissing && ssh(host, 'if [ -x "$HOME/.local/share/diff-tool/run" ] && [ -f "$HOME/.local/share/diff-tool/node_modules/diff-tool/.ssh-proof-v1" ]; then echo installed; fi', undefined, run) === 'installed') return;
  const bytes = archive();
  console.log(`Checking ${host} over SSH (requires key or agent login)…`);
  const platform = ssh(host, probe, undefined, run);
  if (platform !== 'ready') await installNode(host, platform, run);
  console.log(`Installing the Diff Tool server on ${host}…`);
  ssh(host, installRemote, bytes, run);
  if (!onlyMissing) console.log(`Run ~/.local/bin/diff-tool in a Git repository on ${host}. Next time, run diff-tool watch ${host} locally.`);
}

function serverArchive() {
  const root = fileURLToPath(new URL(import.meta.url.endsWith('.ts') ? '../' : '../../', import.meta.url));
  return execFileSync('tar', ['-czf', '-', 'package.json', 'dist/ssh-lock.json', 'dist/bin', 'dist/server', 'dist/shared', 'dist/integrations'], { cwd: root, windowsHide: true, maxBuffer: 8 * 1024 * 1024 });
}

export function wslArgs(distro: string, script: string, repo?: string) {
  if (distro && !/^[a-zA-Z0-9_][a-zA-Z0-9_. -]*$/.test(distro)) throw new Error('Enter a WSL distribution name.');
  if (repo !== undefined && (!repo.startsWith('/') || Array.from(repo).some(char => char.charCodeAt(0) < 32))) throw new Error('Enter an absolute Linux repository path.');
  return [...(distro ? ['--distribution', distro] : []), ...(repo ? ['--cd', repo] : []), '--exec', 'sh', '-c', script];
}

export function setupWsl(distro = '', run = runCommand, archive = serverArchive) {
  if (process.platform !== 'win32') throw new Error('WSL setup requires Windows.');
  if (run('wsl.exe', wslArgs(distro, probe)) !== 'ready') throw new Error('Install Linux Node.js 24+ and npm in WSL first.');
  run('wsl.exe', wslArgs(distro, installRemote), archive());
}

export function wslReview(repo: string, distro: string, open: (url: URL) => void, run = runCommand) {
  if (process.platform !== 'win32') throw new Error('Run this command on Windows.');
  // Reuse the private link handoff used for direct SSH reviews. Windows opens
  // its own app over WSL's localhost forwarding; Linux needs no native app.
  const args = wslArgs(distro, `export DIFF_TOOL_SSH_DIRECT=1
exec "$HOME/.local/share/diff-tool/run" open all --no-open`, repo);
  let output: string;
  try {
    output = run('wsl.exe', args);
  } catch {
    throw new Error('Could not open the WSL review. Check the distribution, repository path, and server install.');
  }
  const url = URL.parse(output);
  if (!url || url.protocol !== 'http:' || url.hostname !== '127.0.0.1' || !url.port || url.username || url.password || !url.searchParams.has('token')) {
    throw new Error('The WSL server did not return a managed loopback review link.');
  }
  open(url);
}

export function remoteReview(host: string, repo: string, mode = 'all') {
  assertHost(host);
  // Send user input as data, not shell syntax. Relative paths start in the SSH user's home.
  return ssh(host, `${remotePath}
export DIFF_TOOL_SSH_DIRECT=1
exec node -e 'const [repo, mode] = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
const cli = require("node:os").homedir() + "/.local/share/diff-tool/run";
const result = require("node:child_process").spawnSync(cli, ["open", mode, "--no-open"], { cwd: repo, stdio: "inherit" });
if (result.error) console.error(result.error.message);
process.exit(result.status ?? 1)'`, Buffer.from(JSON.stringify([repo, mode])));
}
