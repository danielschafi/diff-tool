import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { PassThrough } from 'node:stream';
import { test } from 'node:test';
import { buildEnv, confirm, findCargo, installRustup } from './ensure-cargo.mjs';

const script = join(import.meta.dirname, 'ensure-cargo.mjs');
const cargo = process.platform === 'win32' ? 'cargo.exe' : 'cargo';

async function withTemp(fn) {
  const dir = await mkdtemp(join(tmpdir(), 'ensure-cargo-test-'));
  try {
    return await fn(dir);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

// Minimal env: no cargo from the developer's machine may leak into a test.
function cleanEnv(overrides) {
  return {
    PATH: '/nonexistent',
    HOME: '/nonexistent-home',
    USERPROFILE: overrides?.HOME ?? '/nonexistent-home',
    npm_config_cache: '/nonexistent-npm-cache',
    ...overrides,
  };
}

async function fakeBin(dir, { exe = process.platform === 'win32' ? 'cargo.exe' : 'cargo' } = {}) {
  await mkdir(dir, { recursive: true });
  await writeFile(join(dir, exe), '#!/bin/sh\nexit 0\n');
  await chmod(join(dir, exe), 0o755);
  return dir;
}

// Fake npm: records how it was called, then exits with EXIT_CODE.
async function fakeNpm(dir) {
  const log = join(dir, 'npm.log');
  const file = join(dir, 'fake-npm.mjs');
  await writeFile(file, [
    `import { appendFileSync } from 'node:fs';`,
    `appendFileSync(${JSON.stringify(log)}, JSON.stringify({ argv: process.argv.slice(2), PATH: process.env.PATH }) + '\\n');`,
    'process.exit(Number(process.env.EXIT_CODE ?? 0));',
    '',
  ].join('\n'));
  return { file, log };
}

async function readLog(log) {
  return (await readFile(log, 'utf8')).trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
}

function runScript(env, input = '') {
  const result = spawnSync(process.execPath, [script], {
    env: cleanEnv(env),
    input, // a piped stdin is never a TTY
    encoding: 'utf8',
  });
  return { code: result.status, output: result.stdout + result.stderr };
}

const guidance = /rustup\.rs/;

test('findCargo: discovers cargo on PATH, then the rustup bin directory', async () => {
  await withTemp(async dir => {
    const pathDir = await fakeBin(join(dir, 'on-path'));
    const homeDir = await fakeBin(join(dir, 'home', '.cargo', 'bin'));
    const home = join(dir, 'home');

    const onPath = findCargo({ PATH: pathDir, HOME: home });
    assert.equal(onPath.exe, join(pathDir, cargo));
    assert.equal(onPath.source, 'PATH');

    const fromHome = findCargo({ PATH: '', HOME: home, USERPROFILE: home });
    assert.equal(fromHome.exe, join(homeDir, cargo));
    assert.equal(fromHome.source, 'cargo-home');

    const viaCargoHome = findCargo({ PATH: '', HOME: '/nonexistent-home', CARGO_HOME: join(dir, 'home', '.cargo') });
    assert.equal(viaCargoHome.dir, homeDir);

    assert.equal(findCargo({ PATH: `${pathDir}${delimiter}`, HOME: home }).dir, pathDir);
    assert.equal(findCargo({ PATH: '/nonexistent', HOME: '/nonexistent-home' }), null);
  });
});

test('findCargo: ignores a cargo that is not executable (POSIX)', { skip: process.platform === 'win32' }, async () => {
  await withTemp(async dir => {
    const bin = await fakeBin(dir);
    await chmod(join(bin, 'cargo'), 0o644);
    assert.equal(findCargo({ PATH: bin, HOME: '/nonexistent-home' }), null);
  });
});

test('findCargo: windows looks for cargo.exe on PATH, then %USERPROFILE%\\.cargo\\bin', () => {
  // Paths are joined with the host separator, so expectations are too.
  const onPath = join('C:\\tools', 'cargo.exe');
  const inHome = join('C:\\Users\\u', '.cargo', 'bin', 'cargo.exe');
  const fs = { exists: file => file === onPath || file === inHome, executable: () => true };
  const env = { PATH: 'C:\\tools;C:\\other', USERPROFILE: 'C:\\Users\\u' };
  assert.equal(findCargo(env, 'win32', fs).exe, onPath);
  assert.equal(findCargo({ ...env, PATH: '' }, 'win32', fs).exe, inHome);
  assert.equal(findCargo({ PATH: '', USERPROFILE: 'C:\\nowhere' }, 'win32', fs), null);
});

test('buildEnv: puts the cargo directory first on PATH', () => {
  const env = buildEnv({ dir: '/cargo-bin' }, { PATH: `/a${delimiter}/b`, OTHER: 'x' });
  assert.equal(env.PATH, ['/cargo-bin', '/a', '/b'].join(delimiter));
  assert.equal(env.OTHER, 'x');
});

test('confirm: only an explicit yes installs', async () => {
  const answer = async text => {
    const input = new PassThrough();
    const output = new PassThrough();
    input.end(text);
    return confirm(input, output, 'Install? [y/N] ');
  };
  assert.equal(await answer('y\n'), true);
  assert.equal(await answer(' YES \n'), true);
  assert.equal(await answer('\n'), false);
  assert.equal(await answer('no\n'), false);
  assert.equal(await answer('yes please\n'), false);
  assert.equal(await answer(''), false); // EOF without an answer
});

test('installRustup: downloads the official installer and runs it without a shell', async () => {
  await withTemp(async () => {
    const calls = [];
    const fetch = async url => {
      calls.push({ url });
      return { ok: true, status: 200, arrayBuffer: async () => new Uint8Array([1, 2, 3]).buffer };
    };
    const run = (file, args, options) => {
      calls.push({ file, args, env: options.env, stdio: options.stdio });
      return 0;
    };
    const env = cleanEnv();
    const result = await installRustup({ env, platform: 'linux', arch: 'x64', fetch, run });
    assert.deepEqual(result, { installed: true });
    assert.equal(calls[0].url, 'https://sh.rustup.rs');
    assert.equal(calls[1].file, 'sh');
    assert.match(calls[1].args[0], /rustup-init\.sh$/);
    assert.deepEqual(calls[1].args.slice(1), ['-y']);
    assert.equal(calls[1].stdio, 'inherit');
    assert.equal(calls[1].env, env);

    calls.length = 0;
    await installRustup({ env: cleanEnv(), platform: 'win32', arch: 'arm64', fetch, run });
    assert.equal(calls[0].url, 'https://win.rustup.rs/aarch64');
    assert.match(calls[1].file, /rustup-init\.exe$/);
    assert.deepEqual(calls[1].args, ['-y']);

    calls.length = 0;
    assert.equal((await installRustup({ env, platform: 'darwin', arch: 'ia32', fetch, run })).installed, true);
    assert.equal(calls[0].url, 'https://sh.rustup.rs');
  });
});

test('installRustup: removes its temp files on success and failure', async () => {
  const run = async () => {
    const before = (await readdir(tmpdir())).filter(name => name.startsWith('diff-tool-rustup-'));
    const fetch = async () => ({ ok: true, arrayBuffer: async () => new Uint8Array([1]).buffer });
    await installRustup({ env: cleanEnv(), platform: 'linux', fetch, run: () => 0 });
    await assert.rejects(installRustup({ env: cleanEnv(), platform: 'linux', fetch, run: () => 3 }), /status 3/);
    await assert.rejects(installRustup({
      env: cleanEnv(), platform: 'linux', fetch: async () => ({ ok: false, status: 404 }), run: () => 0,
    }), /HTTP 404/);
    const after = (await readdir(tmpdir())).filter(name => name.startsWith('diff-tool-rustup-'));
    assert.deepEqual(after, before);
  };
  await run();
});

test('installRustup: unsupported platforms never download', async () => {
  let downloads = 0;
  const fetch = async () => { downloads++; };
  for (const [platform, arch] of [['freebsd', 'x64'], ['linux', 's390x']]) {
    assert.deepEqual(await installRustup({ platform, arch, fetch, run: () => 0 }), { installed: false, reason: 'unsupported' });
  }
  assert.equal(downloads, 0);
});

test('script: cargo on PATH runs npm run build through the current node', async () => {
  await withTemp(async dir => {
    const bin = await fakeBin(join(dir, 'bin'));
    const npm = await fakeNpm(dir);
    const { code, output } = runScript({ PATH: bin, npm_execpath: npm.file, EXIT_CODE: '0' });
    assert.equal(code, 0, output);
    const [call] = await readLog(npm.log);
    assert.deepEqual(call.argv, ['run', 'build']);
    assert.ok(call.PATH.startsWith(bin + delimiter));
  });
});

test('script: exit code of the build is passed through', async () => {
  await withTemp(async dir => {
    const bin = await fakeBin(join(dir, 'bin'));
    const npm = await fakeNpm(dir);
    assert.equal(runScript({ PATH: bin, npm_execpath: npm.file, EXIT_CODE: '7' }).code, 7);
  });
});

test('script: cargo only in ~/.cargo/bin is added to PATH for the build', async () => {
  await withTemp(async dir => {
    await fakeBin(join(dir, 'home', '.cargo', 'bin'));
    const npm = await fakeNpm(dir);
    const { code, output } = runScript({ HOME: join(dir, 'home'), npm_execpath: npm.file });
    assert.equal(code, 0, output);
    const [call] = await readLog(npm.log);
    assert.equal(call.PATH.split(delimiter)[0], join(dir, 'home', '.cargo', 'bin'));
  });
});

test('script: missing cargo without a terminal prints guidance and never builds or downloads', async () => {
  await withTemp(async dir => {
    const npm = await fakeNpm(dir);
    const cases = [
      { env: { npm_execpath: npm.file }, input: 'y\n' }, // piped stdin: the answer is ignored
      { env: { npm_execpath: npm.file, CI: 'true' } },
    ];
    for (const { env, input } of cases) {
      const { code, output } = runScript(env, input);
      assert.equal(code, 1, output);
      assert.match(output, guidance);
      assert.match(output, /not run|not found/);
      await assert.rejects(readFile(npm.log), { code: 'ENOENT' });
    }
    assert.equal(runScript({ npm_execpath: npm.file }).code, 1);
    assert.ok(npm.log);
  });
});

test('script: without npm_execpath it explains how to run instead of building', async () => {
  await withTemp(async dir => {
    const npm = await fakeNpm(dir);
    const { code, output } = runScript({ npm_execpath: undefined });
    assert.equal(code, 1);
    assert.match(output, /npm_execpath/);
    await assert.rejects(readFile(npm.log), { code: 'ENOENT' });
  });
});

test('script: a missing npm CLI fails cleanly', async () => {
  await withTemp(async dir => {
    const bin = await fakeBin(join(dir, 'bin'));
    const { code, output } = runScript({ PATH: bin, npm_execpath: join(dir, 'no-such-npm.mjs') });
    assert.notEqual(code, 0);
    assert.doesNotMatch(output, guidance);
  });
});
