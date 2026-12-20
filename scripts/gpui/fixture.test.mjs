import { execFile, spawn } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { createFixture } from './fixture.mjs';

const execFileAsync = promisify(execFile);
const here = path.dirname(fileURLToPath(import.meta.url));
const projectRoot = path.resolve(here, '../..');

let checkConfigDir;
let checkConfigFile;

before(async () => {
  checkConfigDir = await mkdtemp(path.join(tmpdir(), 'diff-tool-gpui-fixture-check-'));
  checkConfigFile = path.join(checkConfigDir, 'gitconfig');
  await writeFile(checkConfigFile, '', 'utf8');
});

after(async () => {
  await rm(checkConfigDir, { recursive: true, force: true });
});

function testGitEnv(extra = {}) {
  const env = { ...process.env, ...extra };
  for (const key of Object.keys(env)) {
    if (
      key === 'GIT_CONFIG' ||
      key === 'GIT_CONFIG_PARAMETERS' ||
      key === 'GIT_CONFIG_COUNT' ||
      key === 'GIT_DIR' ||
      key === 'GIT_WORK_TREE' ||
      key === 'GIT_INDEX_FILE' ||
      key === 'GIT_OBJECT_DIRECTORY' ||
      key === 'GIT_ALTERNATE_OBJECT_DIRECTORIES' ||
      key === 'GIT_COMMON_DIR' ||
      key === 'GIT_NAMESPACE' ||
      key === 'GIT_PREFIX' ||
      key === 'GIT_TEMPLATE_DIR' ||
      key.startsWith('GIT_CONFIG_KEY_') ||
      key.startsWith('GIT_CONFIG_VALUE_')
    ) {
      delete env[key];
    }
  }
  env.GIT_CONFIG_NOSYSTEM = '1';
  env.GIT_CONFIG_GLOBAL = checkConfigFile;
  env.GIT_CONFIG_SYSTEM = path.join(checkConfigDir, 'gitconfig-system');
  env.GIT_TERMINAL_PROMPT = '0';
  return env;
}

async function git(args, cwd) {
  const { stdout } = await execFileAsync('git', args, {
    cwd,
    env: testGitEnv(),
    encoding: 'utf8',
    windowsHide: true,
  });
  return stdout;
}

async function readFixtureFiles(repoPath, expectedCount) {
  const untracked = (await git(['ls-files', '--others', '--exclude-standard'], repoPath))
    .trimEnd()
    .split('\n')
    .filter(Boolean);
  assert.equal(untracked.length, expectedCount);
  return untracked;
}

function expectedPaths(fileCount) {
  return Array.from(
    { length: fileCount },
    (_, index) => `src/fixture/file-${String(index + 1).padStart(3, '0')}.ts`,
  );
}

function runCli(args) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, ['scripts/gpui/fixture.mjs', ...args], {
      cwd: projectRoot,
      env: testGitEnv(),
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('error', reject);
    child.on('close', (code, signal) => {
      resolve({ code, signal, stdout, stderr });
    });
  });
}

test('small fixture creates 50 files with 100 added lines on an empty commit', async () => {
  const repoPath = await createFixture('small');
  try {
    assert.equal(path.isAbsolute(repoPath), true);
    assert.equal((await stat(repoPath)).isDirectory(), true);

    assert.equal((await git(['rev-list', '--count', 'HEAD'], repoPath)).trim(), '1');
    const parents = (await git(['rev-list', '--parents', '-n', '1', 'HEAD'], repoPath))
      .trim()
      .split(/\s+/);
    assert.equal(parents.length, 1, 'base commit has no parent');
    assert.equal((await git(['ls-tree', '-r', '--name-only', 'HEAD'], repoPath)).trim(), '');
    assert.equal((await git(['ls-files'], repoPath)).trim(), '');
    assert.equal((await git(['diff', '--name-only'], repoPath)).trim(), '');
    assert.equal((await git(['diff', '--cached', '--name-only'], repoPath)).trim(), '');

    const files = await readFixtureFiles(repoPath, 50);
    assert.deepEqual(files, expectedPaths(50));

    const statusLines = (await git(['status', '--porcelain=v1', '-uall'], repoPath))
      .trimEnd()
      .split('\n');
    assert.equal(statusLines.length, 50);
    for (const line of statusLines) {
      assert.match(line, /^\?\? src\/fixture\/file-\d{3}\.ts$/);
    }

    for (const relativePath of files) {
      const content = await readFile(path.join(repoPath, relativePath), 'utf8');
      assert.equal(content.endsWith('\n'), true);
      const lines = content.slice(0, -1).split('\n');
      assert.equal(lines.length, 100, relativePath);
    }

    const first = await readFile(
      path.join(repoPath, 'src/fixture/file-001.ts'),
      'utf8',
    );
    assert.match(first, /^\/\/ Synthetic TypeScript fixture file 001\.\n/);
    assert.match(first, /export const fixtureFile001 = "fixture-001";/);
    assert.match(first, /export function compute001Step001\(input: number\): number \{/);
    assert.match(first, /return shifted;/);
  } finally {
    await rm(repoPath, { recursive: true, force: true });
  }
});

test('large fixture creates 500 files with 200 added lines each', async () => {
  const repoPath = await createFixture('large');
  try {
    assert.equal((await git(['rev-list', '--count', 'HEAD'], repoPath)).trim(), '1');
    assert.equal((await git(['ls-tree', '-r', '--name-only', 'HEAD'], repoPath)).trim(), '');

    const files = await readFixtureFiles(repoPath, 500);
    assert.deepEqual(files, expectedPaths(500));

    let totalLines = 0;
    for (const relativePath of files) {
      const content = await readFile(path.join(repoPath, relativePath), 'utf8');
      const lines = content.slice(0, -1).split('\n');
      assert.equal(lines.length, 200, relativePath);
      totalLines += lines.length;
    }
    assert.equal(totalLines, 100_000);
  } finally {
    await rm(repoPath, { recursive: true, force: true });
  }
});

test('fixture contents and base commit are deterministic', async () => {
  const repoA = await createFixture('small');
  const repoB = await createFixture('small');
  try {
    assert.equal(
      await git(['rev-parse', 'HEAD'], repoA),
      await git(['rev-parse', 'HEAD'], repoB),
    );

    const filesA = await readFixtureFiles(repoA, 50);
    const filesB = await readFixtureFiles(repoB, 50);
    assert.deepEqual(filesA, filesB);

    for (const relativePath of filesA) {
      assert.equal(
        await readFile(path.join(repoA, relativePath), 'utf8'),
        await readFile(path.join(repoB, relativePath), 'utf8'),
        relativePath,
      );
    }
  } finally {
    await rm(repoA, { recursive: true, force: true });
    await rm(repoB, { recursive: true, force: true });
  }
});

test('fixture ignores user Git config, injected config and hooks', async () => {
  const maliciousRoot = await mkdtemp(path.join(tmpdir(), 'diff-tool-gpui-hostile-'));
  const hostileHooks = path.join(maliciousRoot, 'hooks');
  const hostileTemplate = path.join(maliciousRoot, 'template');
  const hostileTemplateHooks = path.join(hostileTemplate, 'hooks');
  const sentinel = path.join(maliciousRoot, 'hook-ran');
  const hostileGlobalConfig = path.join(maliciousRoot, 'gitconfig-global');
  const hostileSystemConfig = path.join(maliciousRoot, 'gitconfig-system');

  await mkdir(hostileHooks, { recursive: true });
  await mkdir(hostileTemplateHooks, { recursive: true });
  const hookBody = `#!/bin/sh\necho ran > "${sentinel.replaceAll('\\', '/')}"\nexit 1\n`;
  const hostileHooksFile = path.join(hostileHooks, 'pre-commit');
  const hostileTemplateHookFile = path.join(hostileTemplateHooks, 'pre-commit');
  await writeFile(hostileHooksFile, hookBody, 'utf8');
  await writeFile(hostileTemplateHookFile, hookBody, 'utf8');
  await chmod(hostileHooksFile, 0o755);
  await chmod(hostileTemplateHookFile, 0o755);
  await writeFile(
    hostileGlobalConfig,
    [
      '[commit]',
      '  gpgsign = true',
      '[core]',
      `  hooksPath = ${hostileHooks.replaceAll('\\', '/')}`,
      '[init]',
      `  templateDir = ${hostileTemplate.replaceAll(path.sep, '/')}`,
      '',
    ].join('\n'),
    'utf8',
  );
  await writeFile(
    hostileSystemConfig,
    [
      '[commit]',
      '  gpgsign = true',
      '[core]',
      `  hooksPath = ${hostileHooks.replaceAll('\\', '/')}`,
      '',
    ].join('\n'),
    'utf8',
  );

  const injected = {
    GIT_CONFIG_GLOBAL: hostileGlobalConfig,
    GIT_CONFIG_SYSTEM: hostileSystemConfig,
    GIT_CONFIG_PARAMETERS: "'commit.gpgsign=true'",
    GIT_CONFIG_COUNT: '1',
    GIT_CONFIG_KEY_0: 'commit.gpgsign',
    GIT_CONFIG_VALUE_0: 'true',
    GIT_DIR: path.join(maliciousRoot, 'not-a-repo'),
    GIT_WORK_TREE: path.join(maliciousRoot, 'not-a-worktree'),
    GIT_TEMPLATE_DIR: hostileTemplate,
  };
  const previous = new Map();
  for (const [key, value] of Object.entries(injected)) {
    previous.set(key, process.env[key]);
    process.env[key] = value;
  }

  let repoPath;
  try {
    repoPath = await createFixture('small');

    assert.equal((await git(['rev-list', '--count', 'HEAD'], repoPath)).trim(), '1');
    assert.equal((await git(['ls-tree', '-r', '--name-only', 'HEAD'], repoPath)).trim(), '');
    assert.equal((await readFixtureFiles(repoPath, 50)).length, 50);
    await assert.rejects(stat(sentinel));
  } finally {
    for (const [key, value] of previous) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
    if (repoPath) {
      await rm(repoPath, { recursive: true, force: true });
    }
    await rm(maliciousRoot, { recursive: true, force: true });
  }
});

test('CLI prints only the absolute repository path for small', async () => {
  const result = await runCli(['small']);
  assert.equal(result.code, 0);
  assert.equal(result.stderr, '');
  assert.equal(result.signal, null);

  const lines = result.stdout.trimEnd().split(/\r?\n/);
  assert.equal(lines.length, 1);
  assert.equal(result.stdout, `${lines[0]}\n`);

  const repoPath = lines[0];
  assert.equal(path.isAbsolute(repoPath), true);

  try {
    assert.equal((await stat(repoPath)).isDirectory(), true);
    assert.equal((await readFixtureFiles(repoPath, 50)).length, 50);
  } finally {
    await rm(repoPath, { recursive: true, force: true });
  }
});

test('CLI rejects an unknown size without printing a path', async () => {
  const result = await runCli(['medium']);
  assert.equal(result.code, 1);
  assert.equal(result.stdout, '');
  assert.match(result.stderr, /small\|large/);
});
