#!/usr/bin/env node
// Run the build in a child process so it inherits Cargo's updated PATH.
import { spawnSync } from 'node:child_process';
import { accessSync, constants, existsSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const GUIDANCE = `Rust was not installed. Install it manually, make sure cargo is on PATH, then re-run the command:
  https://rustup.rs              official rustup installer (macOS, Linux, Windows)
  macOS:        brew install rustup && rustup-init
  Debian/Linux: apt install cargo
  Windows:      winget install Rustlang.Rustup

cargo is normally installed to ~/.cargo/bin (%USERPROFILE%\\.cargo\\bin on Windows).
If that folder is not on PATH this script still finds it.`;

const SUPPORTED = new Set(['darwin', 'linux', 'win32']);
const ARCH = new Map([['x64', 'x86_64'], ['arm64', 'aarch64'], ['ia32', 'i686']]);

function pathList(env, platform = process.platform) {
  return (env.PATH ?? '').split(platform === 'win32' ? ';' : delimiter).filter(Boolean);
}

// Returns { exe, dir, source } for the first usable cargo, or null.
export function findCargo(env = process.env, platform = process.platform, fs = { exists: existsSync, executable: isExecutable }) {
  const windows = platform === 'win32';
  const names = windows ? ['cargo.exe'] : ['cargo'];
  const usable = file => fs.exists(file) && (windows || fs.executable(file));
  for (const dir of pathList(env, platform)) {
    for (const name of names) {
      const exe = join(dir, name);
      if (usable(exe)) return { exe, dir, source: 'PATH' };
    }
  }
  const home = windows ? env.USERPROFILE : env.HOME;
  const cargoHome = env.CARGO_HOME || join(home ?? '', '.cargo');
  const dir = join(cargoHome, 'bin');
  for (const name of names) {
    const exe = join(dir, name);
    if (usable(exe)) return { exe, dir, source: 'cargo-home' };
  }
  return null;
}

function isExecutable(file) {
  try {
    accessSync(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

// Environment for the build child: cargo's directory goes first on PATH.
export function buildEnv(cargo, env = process.env) {
  return { ...env, PATH: [cargo.dir, ...pathList(env)].join(delimiter) };
}

const TRUE = /^(y|yes)$/i;

// Resolves true only on an explicit yes. Empty input, EOF and anything
// unexpected mean no.
export function confirm(input, output, question) {
  return new Promise(resolve => {
    const rl = createInterface({ input, output, terminal: false });
    let settled = false;
    const answer = value => {
      if (settled) return;
      settled = true;
      resolve(TRUE.test(value.trim()));
      rl.close();
    };
    // EOF before an answer (Ctrl-D, closed input) counts as no.
    rl.once('close', () => {
      if (settled) return;
      settled = true;
      resolve(false);
    });
    rl.question(question, answer);
  });
}

// Downloads the official rustup installer into a throwaway directory and
// runs it with argument arrays (no shell). `deps` exists for tests.
export async function installRustup({
  env = process.env,
  platform = process.platform,
  arch = process.arch,
  fetch = globalThis.fetch,
  run = (file, args, options) => spawnSync(file, args, options).status,
} = {}) {
  if (!SUPPORTED.has(platform) || !ARCH.has(arch)) return { installed: false, reason: 'unsupported' };
  const windows = platform === 'win32';
  const url = windows
    ? `https://win.rustup.rs/${ARCH.get(arch)}`
    : 'https://sh.rustup.rs';
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-rustup-'));
  try {
    const response = await fetch(url, { redirect: 'follow' });
    if (!response.ok) throw new Error(`Download failed: ${url} (HTTP ${response.status})`);
    const bytes = Buffer.from(await response.arrayBuffer());
    if (bytes.length === 0) throw new Error(`Download was empty: ${url}`);
    const installer = windows ? join(dir, 'rustup-init.exe') : join(dir, 'rustup-init.sh');
    await writeFile(installer, bytes, { mode: 0o700 });
    const status = windows
      ? run(installer, ['-y'], { stdio: 'inherit', env })
      : run('sh', [installer, '-y'], { stdio: 'inherit', env });
    if (status !== 0) throw new Error(`rustup installer exited with status ${status}`);
    return { installed: true };
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

export async function main({ env = process.env, stdin = process.stdin, stdout = process.stdout, deps } = {}) {
  const log = message => stdout.write(`${message}\n`);

  const npmExecpath = env.npm_execpath;
  if (!npmExecpath) {
    log('ensure-cargo: npm_execpath is not set. Run this script through npm (npm run install:local / install:pi).');
    return 1;
  }

  let cargo = findCargo(env);
  if (cargo) {
    log(`ensure-cargo: using cargo at ${cargo.exe}`);
  } else {
    log('ensure-cargo: cargo (Rust) was not found on PATH or in the rustup bin directory.');
    const supported = SUPPORTED.has(process.platform) && ARCH.has(process.arch);
    if (!supported) {
      log(`The rustup installer is not offered automatically on ${process.platform} ${process.arch}.\n${GUIDANCE}`);
      return 1;
    }
    const interactive = stdin.isTTY && stdout.isTTY && env.CI === undefined;
    if (!interactive) {
      log(`No interactive terminal, so the rustup installer was not run.\n${GUIDANCE}`);
      return 1;
    }
    const yes = await confirm(stdin, stdout, 'Download and run the official rustup installer now? [y/N] ');
    if (!yes) {
      log(`Skipping the rustup installer.\n${GUIDANCE}`);
      return 1;
    }
    try {
      await installRustup({ env, ...deps });
    } catch (error) {
      log(`ensure-cargo: rustup installer failed: ${error.message}\n${GUIDANCE}`);
      return 1;
    }
    cargo = findCargo(env);
    if (!cargo) {
      log(`ensure-cargo: rustup finished but cargo is still not findable.\n${GUIDANCE}`);
      return 1;
    }
    log(`ensure-cargo: using cargo at ${cargo.exe}`);
  }

  const result = spawnSync(process.execPath, [npmExecpath, 'run', 'build'], {
    stdio: 'inherit',
    env: buildEnv(cargo, env),
  });
  if (result.error) {
    log(`ensure-cargo: could not start npm: ${result.error.message}`);
    return 1;
  }
  return result.status ?? 1;
}

// Early Node 24 releases do not expose import.meta.main.
if (import.meta.main ?? (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url)) {
  process.exitCode = await main();
}
