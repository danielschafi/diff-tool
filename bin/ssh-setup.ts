import { execFileSync } from 'node:child_process';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';
import { assertHost, remotePath } from './remote.ts';

// SSH passes commands to the login shell. Keep host names out of the script.
function ssh(host: string, script: string, input?: Buffer) {
  try {
    return execFileSync('ssh', ['-T', '-o', 'BatchMode=yes', host, `sh -c '${script.replaceAll("'", "'\\''")}'`], {
      input, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'], encoding: 'utf8',
    }).trim();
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
  command -v "$cmd" >/dev/null || { echo "Install $cmd on the SSH host first." >&2; exit 1; }
done
if node -e 'process.exit(Number(process.versions.node.split(".")[0]) < 24 ? 1 : 0)' 2>/dev/null && npm --version >/dev/null 2>&1; then
  echo ready
else
  echo "$(uname -s) $(uname -m)"
fi`;

async function installNode(host: string, platform: string) {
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
node -v && npm -v`);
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
touch .authenticated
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

export async function setupSsh(host: string, onlyMissing = false) {
  assertHost(host);
  if (onlyMissing && ssh(host, 'if [ -x "$HOME/.local/share/diff-tool/run" ] && [ -f "$HOME/.local/share/diff-tool/node_modules/diff-tool/.authenticated" ]; then echo installed; fi') === 'installed') return;
  const root = fileURLToPath(new URL(import.meta.url.endsWith('.ts') ? '../' : '../../', import.meta.url));
  const archive = execFileSync('tar', ['-czf', '-', 'package.json', 'dist/ssh-lock.json', 'dist/bin', 'dist/server', 'dist/shared', 'dist/integrations'], { cwd: root, windowsHide: true, maxBuffer: 8 * 1024 * 1024 });
  console.log(`Checking ${host} over SSH (requires key or agent login)…`);
  const platform = ssh(host, probe);
  if (platform !== 'ready') await installNode(host, platform);
  console.log(`Installing the Diff Tool server on ${host}…`);
  ssh(host, installRemote, archive);
  if (!onlyMissing) console.log(`Run ~/.local/bin/diff-tool in a Git repository on ${host}. Next time, run diff-tool watch ${host} locally.`);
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
