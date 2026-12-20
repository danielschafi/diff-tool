// From the repository root after npm ci:
//   node --import tsx scripts/gpui/git-corpus.mjs --write
//   git diff -- native/tests/fixtures/git
//   (cd native && cargo test --locked --test git_corpus)
// Without --write, compare fresh responses with the checked-in fixtures.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { getDiff } from '../../server/git.ts';

// This script runs in its own process. Keep inherited index and repo overrides
// out of both the setup commands and the server's Git subprocesses.
for (const key of Object.keys(process.env)) {
  if (key.startsWith('GIT_')) delete process.env[key];
}
// Git canonicalizes macOS /var symlinks when resolving submodule paths, so run
// everything under the real (unsymlinked) temporary directory on every host.
const root = await realpath(await mkdtemp(join(tmpdir(), 'diff-tool-corpus-')));
const fixtures = new URL('../../native/tests/fixtures/git/', import.meta.url);
const write = process.argv.includes('--write');
Object.assign(process.env, {
  GIT_CONFIG_GLOBAL: join(root, 'empty.gitconfig'), GIT_CONFIG_NOSYSTEM: '1',
  XDG_CONFIG_HOME: root, GIT_ATTR_NOSYSTEM: '1',
  GIT_AUTHOR_DATE: '2025-01-01T00:00:00Z', GIT_COMMITTER_DATE: '2025-01-01T00:00:00Z',
  GIT_AUTHOR_NAME: 'Corpus', GIT_COMMITTER_NAME: 'Corpus',
  GIT_AUTHOR_EMAIL: 'test@example.invalid', GIT_COMMITTER_EMAIL: 'test@example.invalid',
  LC_ALL: 'C',
});

function git(cwd, ...args) {
  return execFileSync('git', args, { cwd, encoding: 'utf8' });
}

async function repository(name, files) {
  const dir = join(root, name);
  await mkdir(dir);
  git(dir, 'init', '-q', '-b', 'main', '--object-format=sha1');
  for (const [path, content] of Object.entries(files)) await writeFile(join(dir, path), content);
  git(dir, 'add', '.');
  git(dir, 'commit', '-qm', 'base');
  return dir;
}

async function capture(repo, name) {
  const staged = git(repo, 'ls-files', '--stage');
  const response = await getDiff(repo, { source: 'worktree' });
  assert.equal(git(repo, 'ls-files', '--stage'), staged);
  // Only the review ID hashes the random absolute checkout path.
  const json = JSON.stringify({ ...response, id: name }, null, 2) + '\n';
  const file = new URL(`${name}.json`, fixtures);
  if (write) await writeFile(file, json);
  else {
    // Git may check the fixture out with CRLF on Windows; compare logical lines.
    const checkedOut = (await readFile(file, 'utf8')).replace(/\r\n/g, '\n');
    assert.equal(json, checkedOut, `${name} fixture changed`);
  }
}

try {
  if (write) await mkdir(fixtures, { recursive: true });
  const repo = await repository('parent', {
    'tracked.txt': 'start\nbefore\nend\n', 'old.txt': 'unchanged\n',
    'gone.txt': 'removed\n', 'data.bin': Buffer.from([0, 1]),
  });
  await capture(repo, 'empty');
  await writeFile(join(repo, 'tracked.txt'), 'start\nafter\nextra\nend\n');
  await writeFile(join(repo, 'staged.txt'), 'staged\n');
  git(repo, 'add', 'staged.txt');
  await writeFile(join(repo, 'new file.txt'), 'untracked');
  git(repo, 'mv', 'old.txt', 'renamed.txt');
  await rm(join(repo, 'gone.txt'));
  await writeFile(join(repo, 'data.bin'), Buffer.from([0, 2]));
  await capture(repo, 'mixed');

  await repository('child', { 'file.txt': 'one\n' });
  const parent = await repository('modules', { 'readme.txt': 'parent\n' });
  git(parent, '-c', 'protocol.file.allow=always', 'submodule', 'add', '../child', 'lib');
  git(parent, 'commit', '-qm', 'add module');
  await writeFile(join(parent, 'lib', 'file.txt'), 'two\n');
  await capture(parent, 'submodule');
} finally {
  await rm(root, { recursive: true, force: true });
}
