#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
archive_dir=$(mktemp -d)
trap 'rm -rf -- "$archive_dir"' EXIT

# npm pack runs the build through the prepack script.
npm pack --pack-destination "$archive_dir"

# Stage the upload so a broken connection cannot overwrite the last archive.
ssh -T -o BatchMode=yes nitrogen 'set -eu; umask 077; mkdir -p "$HOME/.local/share/diff-tool"; cat > "$HOME/.local/share/diff-tool/release.incoming.tgz"' \
  < "$archive_dir"/diff-tool-*.tgz

ssh -T -o BatchMode=yes nitrogen 'bash -s' <<'REMOTE'
set -euo pipefail
export PATH="$HOME/.local/bin:$PATH"
cd "$HOME/.local/share/diff-tool"

mv -- release.incoming.tgz release.tgz
npm install --omit=dev --no-audit --no-fund ./release.tgz

# npm replaces the package directory. Stop only launchers' old review servers,
# not Pi, Herdr, the watcher, or servers started from other installations.
server="$PWD/node_modules/diff-tool/dist/server/index.js"
for entry in /proc/[0-9]*; do
  [[ -O "$entry" ]] || continue
  cwd=$(readlink "$entry/cwd" 2>/dev/null) || continue
  [[ $cwd == "$PWD/node_modules/"*'/dist (deleted)' ]] || continue
  mapfile -d '' -t args < "$entry/cmdline" || continue
  [[ ${args[1]:-} == "$server" ]] || continue
  kill -TERM "${entry##*/}" 2>/dev/null || continue
done
REMOTE

printf '%s\n' 'Updated Diff Tool on Nitrogen. In your Herdr Pi session, run /reload, then /diff-tool.'
