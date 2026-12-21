#!/bin/sh
set -eu
repo=danielschafi/diff-tool
command -v gh >/dev/null || { echo 'Install GitHub CLI from https://cli.github.com/ and run gh auth login.' >&2; exit 1; }
gh auth status --hostname github.com >/dev/null 2>&1 || { echo 'Run gh auth login and retry.' >&2; exit 1; }
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=darwin-arm64 ;;
  Linux-x86_64) target=linux-x64 ;;
  *) echo 'No alpha build for this platform. See README.md for source installation.' >&2; exit 1 ;;
esac
if ! git --version >/dev/null 2>&1; then
  if [ "$target" = darwin-arm64 ]; then set -- xcode-select --install
  elif command -v brew >/dev/null; then set -- brew install git
  elif command -v apt-get >/dev/null; then set -- sudo apt-get install git
  elif command -v dnf >/dev/null; then set -- sudo dnf install git
  else echo 'Install Git first.' >&2; exit 1; fi
  printf 'Git is missing. Run %s? [y/N] ' "$*" >&2
  read -r answer </dev/tty || exit 1
  case "$answer" in y|Y|yes|YES) "$@" </dev/tty ;; *) exit 1 ;; esac
  git --version >/dev/null 2>&1 || { echo 'Finish installing Git and rerun this command.' >&2; exit 1; }
fi
bin="$HOME/.local/bin"
app="$HOME/.local/opt/diff-tool"
link="$bin/diff-tool"
mkdir -p "$bin" "$HOME/.local/opt"
if [ -e "$link" ] || [ -L "$link" ]; then
  [ "$(readlink "$link")" = "$app/run" ] || { echo "Move $link before installing." >&2; exit 1; }
fi
if [ -e "$app" ] && [ ! -f "$app/.alpha-install" ]; then echo "Refusing to replace $app" >&2; exit 1; fi
tag=$(gh release list -R "$repo" --json tagName,isDraft --jq '[.[] | select(.isDraft == false and (.tagName | test("^v[0-9]+\\.[0-9]+\\.[0-9]+-alpha\\.[0-9]+$")))][0].tagName // empty')
[ -n "$tag" ] || { echo 'No published Diff Tool alpha found.' >&2; exit 1; }
work=$(mktemp -d "$HOME/.local/opt/.diff-tool.XXXXXXXX")
cleanup() {
  if [ -d "$work/old" ] && [ ! -e "$app" ]; then
    mv "$work/old" "$app" || { echo "Previous install saved at $work/old" >&2; return 1; }
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
file="diff-tool-$target.tar.gz"
echo "Downloading Diff Tool $tag ($target)…"
gh release download "$tag" -R "$repo" -D "$work" -p "$file" -p "$file.sha256"
cd "$work"
if command -v sha256sum >/dev/null; then sum=$(sha256sum "$file"); else sum=$(shasum -a 256 "$file"); fi
[ "${sum%% *}" = "$(cat "$file.sha256")" ] || { echo 'Checksum mismatch.' >&2; exit 1; }
mkdir new
tar -xzf "$file" -C new
cat >new/run <<'EOF'
#!/bin/sh
app="$HOME/.local/opt/diff-tool"
exec "$app/node" "$app/dist/bin/diff-tool.js" "$@"
EOF
chmod 755 new/run
new/node new/dist/bin/diff-tool.js --help >/dev/null
touch new/.alpha-install
if [ -d "$app" ]; then mv "$app" old; fi
mv new "$app"
ln -sf "$app/run" "$link"
echo "Installed Diff Tool $tag. Run diff-tool in a Git repository."
case ":$PATH:" in *":$bin:"*) exit 0 ;; esac
case "${SHELL:-}" in
  */zsh) profile="$HOME/.zshrc" ;;
  */bash) profile="$HOME/.bashrc" ;;
  *) profile='' ;;
esac
line='export PATH="$HOME/.local/bin:$PATH"'
if [ -n "$profile" ] && ! grep -Fqx "$line" "$profile" 2>/dev/null && [ -t 2 ]; then
  printf 'Add ~/.local/bin to PATH in %s? [y/N] ' "$profile" >&2
  if read -r answer </dev/tty; then
    case "$answer" in y|Y|yes|YES) printf '\n%s\n' "$line" >> "$profile" ;; esac
  fi
fi
echo "Run now: $link"
echo "To use diff-tool in this terminal, run: $line"
