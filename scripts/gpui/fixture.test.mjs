import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { test } from 'node:test';
import { promisify } from 'node:util';
import { createFixture, fixtureEnv } from './fixture.mjs';

const exec = promisify(execFile);
const cli = join(import.meta.dirname, 'fixture.mjs');
const cleanup = (t, dir) => t.after(() => rm(dir, { recursive: true, force: true }));
async function git(cwd, ...args) {
  const { stdout } = await exec('git', args, { cwd, env: fixtureEnv() });
  return stdout.trimEnd();
}

for (const [size, count, lines] of [['small', 50, 100], ['large', 500, 200]]) {
  test(`${size}: empty base and ${count} untracked files of ${lines} lines`, async t => {
    const repo = await createFixture(size);
    cleanup(t, repo);
    assert.equal(await git(repo, 'rev-list', '--count', 'HEAD'), '1');
    assert.equal(await git(repo, 'ls-tree', '-r', '--name-only', 'HEAD'), '');
    assert.equal(await git(repo, 'ls-files'), '');
    const paths = (await git(repo, 'ls-files', '--others', '--exclude-standard')).split(/\r?\n/);
    assert.equal(paths.length, count);
    for (const [i, path] of paths.entries()) {
      assert.equal(path, `src/fixture/file-${String(i + 1).padStart(3, '0')}.ts`);
      const text = await readFile(join(repo, path), 'utf8');
      assert.ok(text.endsWith('\n'));
      assert.equal(text.split('\n').length - 1, lines, path);
    }
  });
}

test('CLI ignores inherited Git settings and reproduces the same commit and files', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'fixture-config-'));
  cleanup(t, dir);
  const config = join(dir, 'gitconfig');
  await writeFile(config, 'not valid git config!');
  const { stdout, stderr } = await exec(process.execPath, [cli, 'small'], {
    env: { ...process.env, GIT_CONFIG_GLOBAL: config, GIT_DIR: join(dir, 'wrong'), GIT_WORK_TREE: dir },
  });
  const repo = stdout.trimEnd();
  assert.ok(isAbsolute(repo));
  assert.equal(stdout, `${repo}\n`);
  cleanup(t, repo);
  assert.equal(stderr, '');
  const other = await createFixture('small');
  cleanup(t, other);
  for (const cwd of [repo, other]) await git(cwd, 'add', '.');
  for (const args of [['rev-parse', 'HEAD'], ['write-tree']]) {
    assert.equal(await git(repo, ...args), await git(other, ...args));
  }
});

test('user ignore rules and attributes cannot hide the synthetic diff', async t => {
  const repo = await createFixture('small');
  cleanup(t, repo);
  const config = join(repo, '.git', 'xdg');
  await mkdir(join(config, 'git'), { recursive: true });
  await writeFile(join(config, 'git', 'ignore'), '*.ts\n');
  await writeFile(join(config, 'git', 'attributes'), '*.ts binary\n');
  const env = { ...fixtureEnv(), XDG_CONFIG_HOME: config };
  await exec('git', ['add', '.'], { cwd: repo, env });
  const { stdout } = await exec('git', ['diff', '--cached', '--numstat'], { cwd: repo, env });
  assert.equal(stdout.match(/^100\t0\t/gm)?.length, 50);
});

test('CLI rejects invalid sizes without printing a path', async () => {
  await assert.rejects(exec(process.execPath, [cli, 'medium']), { code: 1, stdout: '', stderr: /small\|large/ });
});
