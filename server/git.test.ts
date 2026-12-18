import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, rm, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { getDiff, listRefSuggestions, listWorktrees, reviewTree, parsePatch } from './git.js';

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
}

async function fixture() {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-git-test-'));
  git(dir, 'init', '-b', 'main');
  git(dir, 'config', 'user.name', 'Diff Tool Test');
  git(dir, 'config', 'user.email', 'test@example.invalid');
  return dir;
}

test('worktree diff includes staged, unstaged, and untracked content without changing the index', async () => {
  const dir = await fixture();
  try {
    await writeFile(join(dir, 'tracked.txt'), 'before\n');
    git(dir, 'add', 'tracked.txt');
    git(dir, 'commit', '-m', 'base');
    await writeFile(join(dir, 'tracked.txt'), 'after\n');
    await writeFile(join(dir, 'staged.txt'), 'staged\n');
    git(dir, 'add', 'staged.txt');
    await writeFile(join(dir, 'new file.txt'), 'untracked\n');
    const beforeIndex = git(dir, 'diff', '--cached', '--name-only');

    const diff = await getDiff(dir, { source: 'worktree' });
    assert.deepEqual(diff.files.map(f => f.newPath).sort(), ['new file.txt', 'staged.txt', 'tracked.txt']);
    assert.equal(diff.files.find(f => f.newPath === 'tracked.txt')?.hunks[0].lines.some(l => l.type === 'add' && l.text === 'after'), true);
    assert.equal(diff.files.find(f => f.newPath === 'new file.txt')?.status, 'added');
    assert.equal(git(dir, 'diff', '--cached', '--name-only'), beforeIndex);
    assert.equal(diff.id, (await getDiff(dir, { source: 'worktree' })).id);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('linked worktrees expose their own changes and reject unrelated paths', async () => {
  const dir = await fixture();
  const sibling = `${dir} linked`;
  try {
    git(dir, 'commit', '--allow-empty', '-m', 'base');
    git(dir, 'worktree', 'add', '-b', 'agent/task', sibling);
    await writeFile(join(sibling, 'agent.txt'), 'new');
    const trees = await listWorktrees(dir);
    assert.equal(trees.find(tree => tree.current)?.changes, 0);
    const linked = trees.find(tree => tree.branch === 'agent/task');
    assert.equal(linked?.changes, 1);
    const target = await reviewTree(dir, linked.path);
    assert.equal((await getDiff(target, { source: 'worktree' })).files[0].newPath, 'agent.txt');
    await assert.rejects(reviewTree(dir, tmpdir()), /registered/);
  } finally {
    for (const path of [dir, sibling]) await rm(path, { recursive: true, force: true });
  }
});

test('worktrees are listed by latest edits or Git activity, with creation as the fallback', async () => {
  const dir = await fixture();
  const older = `${dir}-a-older`;
  const newer = `${dir}-z-newer`;
  try {
    git(dir, 'config', 'core.logAllRefUpdates', 'true');
    await writeFile(join(dir, 'tracked.txt'), 'base\n');
    git(dir, 'add', 'tracked.txt');
    git(dir, 'commit', '-m', 'base');
    await mkdir(newer);
    git(dir, 'worktree', 'add', '-b', 'older', older);
    git(dir, 'worktree', 'add', '-b', 'newer', newer);

    const trees = await listWorktrees(older);
    assert.deepEqual(trees.map(tree => tree.branch), ['newer', 'older', 'main']);
    assert.equal(trees.find(tree => tree.current)?.branch, 'older');

    git(older, 'commit', '--allow-empty', '-m', 'new commit');
    assert.deepEqual((await listWorktrees(older)).map(tree => tree.branch), ['older', 'newer', 'main']);

    const edited = join(newer, 'tracked.txt');
    await writeFile(edited, 'edited\n');
    const later = new Date(Date.now() + 60_000);
    await utimes(edited, later, later);
    assert.deepEqual((await listWorktrees(older)).map(tree => tree.branch), ['newer', 'older', 'main']);
  } finally {
    for (const path of [dir, older, newer]) await rm(path, { recursive: true, force: true });
  }
});

test('commit diff uses parent by default and accepts an explicit base', async () => {
  const dir = await fixture();
  try {
    await writeFile(join(dir, 'file.ts'), 'one\n');
    git(dir, 'add', '.'); git(dir, 'commit', '-m', 'one');
    const first = git(dir, 'rev-parse', 'HEAD');
    await writeFile(join(dir, 'file.ts'), 'two\n');
    git(dir, 'add', '.'); git(dir, 'commit', '-m', 'two');
    const latest = git(dir, 'rev-parse', 'HEAD');
    const diff = await getDiff(dir, { source: 'commit', target: latest });
    assert.equal(diff.base, first);
    assert.equal(diff.summary.files, 1);
    assert.equal(diff.files[0].hunks[0].lines.some(l => l.type === 'add' && l.text === 'two'), true);
    assert.equal((await getDiff(dir, { source: 'commit', target: latest, base: first })).summary.files, 1);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('submodule files use reviewable root-relative paths and respect comparison endpoints', async () => {
  const parent = await fixture();
  const child = await fixture();
  try {
    await writeFile(join(child, 'file.txt'), 'one\n');
    git(child, 'add', '.'); git(child, 'commit', '-m', 'one');
    git(parent, '-c', 'protocol.file.allow=always', 'submodule', 'add', child, 'lib');
    git(parent, 'commit', '-am', 'add module');
    const checkout = join(parent, 'lib');
    await writeFile(join(checkout, 'file.txt'), 'two\n');
    const dirty = await getDiff(parent, { source: 'worktree' });
    assert.equal(dirty.files[0]?.submodulePath, 'lib');
    assert.equal(dirty.files[0]?.newPath, 'lib/file.txt');
    git(checkout, '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-am', 'two');
    git(parent, 'commit', '-am', 'bump');
    await writeFile(join(checkout, 'file.txt'), 'three\n');
    const pinned = await getDiff(parent, { source: 'commit' });
    assert.deepEqual(pinned.files.map(f => f.newPath), ['lib', 'lib/file.txt']);
    assert.equal(pinned.files[1].hunks[0].lines.find(l => l.type === 'add')?.text, 'two');
    git(parent, 'submodule', 'deinit', '-f', '--', 'lib');
    assert.deepEqual((await getDiff(parent, { source: 'commit' })).files.map(f => f.newPath), ['lib']);
  } finally {
    for (const path of [parent, child]) await rm(path, { recursive: true, force: true });
  }
});

test('parser handles renamed files and numbered hunk lines', () => {
  const files = parsePatch(`diff --git a/old.ts b/new.ts\n${'similarity index 70%'}\nrename from old.ts\nrename to new.ts\n--- a/old.ts\n+++ b/new.ts\n@@ -2,2 +2,2 @@\n old\n-before\n+after\n`);
  assert.equal(files[0].status, 'renamed');
  assert.equal(files[0].oldPath, 'old.ts');
  assert.equal(files[0].newPath, 'new.ts');
  assert.deepEqual(files[0].hunks[0].lines.map(l => [l.type, l.oldLine, l.newLine]), [
    ['context', 2, 2], ['delete', 3, null], ['add', null, 3],
  ]);
});

test('comparison suggestions include branches, tags, and recent commits with search', async () => {
  const dir = await fixture();
  try {
    await writeFile(join(dir, 'file.txt'), 'hello\n');
    git(dir, 'add', '.'); git(dir, 'commit', '-m', 'Initial change');
    git(dir, 'branch', 'feature-search');
    git(dir, 'tag', 'v1.0');
    git(dir, 'update-ref', 'refs/remotes/origin/release', 'HEAD');

    const refs = await listRefSuggestions(dir);
    assert.ok(refs.some(ref => ref.kind === 'branch' && ref.name === 'feature-search'));
    assert.ok(refs.some(ref => ref.kind === 'branch' && ref.name === 'origin/release'));
    assert.ok(refs.some(ref => ref.kind === 'tag' && ref.name === 'v1.0'));
    assert.ok(refs.some(ref => ref.kind === 'commit' && ref.detail === 'Initial change'));
    assert.deepEqual((await listRefSuggestions(dir, 'FEATURE')).map(ref => ref.name), ['feature-search']);
    assert.ok(refs.length <= 50);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
