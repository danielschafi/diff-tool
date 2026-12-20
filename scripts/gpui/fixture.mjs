#!/usr/bin/env node
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

export const FIXTURE_SIZES = Object.freeze({
  small: Object.freeze({ files: 50, lines: 100 }),
  large: Object.freeze({ files: 500, lines: 200 }),
});

const FIXTURE_PREFIX = 'diff-tool-gpui-fixture-';
const AUTHOR_DATE = '2000-01-01T00:00:00Z';

function pad(value, width) {
  return String(value).padStart(width, '0');
}

function gitConfigPath(value) {
  return value.split(path.sep).join('/');
}

function isolatedEnvironment(isolationDir) {
  const env = { ...process.env };

  // Drop Git variables that could redirect commands, inject config or install templates.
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
  env.GIT_CONFIG_GLOBAL = gitConfigPath(path.join(isolationDir, 'gitconfig-global'));
  env.GIT_CONFIG_SYSTEM = gitConfigPath(path.join(isolationDir, 'gitconfig-system'));
  env.GIT_TERMINAL_PROMPT = '0';
  env.GIT_ASKPASS = '';

  env.GIT_AUTHOR_NAME = 'Diff Tool Fixture';
  env.GIT_AUTHOR_EMAIL = 'fixture@example.invalid';
  env.GIT_AUTHOR_DATE = AUTHOR_DATE;
  env.GIT_COMMITTER_NAME = 'Diff Tool Fixture';
  env.GIT_COMMITTER_EMAIL = 'fixture@example.invalid';
  env.GIT_COMMITTER_DATE = AUTHOR_DATE;

  return env;
}

function gitConfigArgs(isolationDir) {
  const hooksDir = gitConfigPath(path.join(isolationDir, 'hooks'));
  const templateDir = gitConfigPath(path.join(isolationDir, 'template'));

  return [
    '-c',
    'init.defaultBranch=main',
    '-c',
    'init.defaultObjectFormat=sha1',
    '-c',
    `init.templateDir=${templateDir}`,
    '-c',
    `core.hooksPath=${hooksDir}`,
    '-c',
    'core.autocrlf=false',
    '-c',
    'core.eol=lf',
    '-c',
    'commit.gpgsign=false',
    '-c',
    'user.name=Diff Tool Fixture',
    '-c',
    'user.email=fixture@example.invalid',
  ];
}

async function runGit(args, cwd, env) {
  await execFileAsync('git', args, {
    cwd,
    env,
    encoding: 'utf8',
    windowsHide: true,
  });
}

function buildSource(fileIndex, lineCount) {
  const fileId = pad(fileIndex, 3);
  const lines = [
    `// Synthetic TypeScript fixture file ${fileId}.`,
    `export const fixtureFile${fileId} = "fixture-${fileId}";`,
  ];

  let step = 1;
  while (lines.length + 6 <= lineCount) {
    const functionId = `${fileId}Step${pad(step, 3)}`;
    lines.push(
      `export function compute${functionId}(input: number): number {`,
      `  const scaled = input * ${step};`,
      `  const shifted = scaled + ${fileIndex};`,
      '  return shifted;',
      '}',
      '',
    );
    step += 1;
  }

  while (lines.length < lineCount) {
    const lineNumber = lines.length + 1;
    lines.push(
      `export const filler${fileId}Line${pad(lineNumber, 3)} = ${lineNumber};`,
    );
  }

  return `${lines.slice(0, lineCount).join('\n')}\n`;
}

export async function createFixture(size) {
  const spec = FIXTURE_SIZES[size];
  if (!spec) {
    throw new Error(
      `Unknown fixture size "${String(size)}". Expected "small" or "large".`,
    );
  }

  const repoDir = await mkdtemp(path.join(tmpdir(), FIXTURE_PREFIX));
  const isolationDir = await mkdtemp(path.join(tmpdir(), `${FIXTURE_PREFIX}isolated-`));

  try {
    await writeFile(path.join(isolationDir, 'gitconfig-global'), '', 'utf8');
    await writeFile(path.join(isolationDir, 'gitconfig-system'), '', 'utf8');
    await mkdir(path.join(isolationDir, 'hooks'), { recursive: true });
    await mkdir(path.join(isolationDir, 'template'), { recursive: true });

    const env = isolatedEnvironment(isolationDir);
    const configArgs = gitConfigArgs(isolationDir);

    await runGit([...configArgs, 'init', '-q', repoDir], repoDir, env);
    await runGit(
      [
        ...configArgs,
        'commit',
        '--allow-empty',
        '--no-verify',
        '-q',
        '-m',
        'Empty fixture base',
      ],
      repoDir,
      env,
    );

    const fixtureDir = path.join(repoDir, 'src', 'fixture');
    await mkdir(fixtureDir, { recursive: true });

    for (let fileIndex = 1; fileIndex <= spec.files; fileIndex += 1) {
      const fileName = `file-${pad(fileIndex, 3)}.ts`;
      await writeFile(
        path.join(fixtureDir, fileName),
        buildSource(fileIndex, spec.lines),
        'utf8',
      );
    }

    return path.resolve(repoDir);
  } catch (error) {
    await rm(repoDir, { recursive: true, force: true });
    throw error;
  } finally {
    await rm(isolationDir, { recursive: true, force: true });
  }
}

function isMainModule() {
  if (!process.argv[1]) {
    return false;
  }
  return path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));
}

if (isMainModule()) {
  const size = process.argv[2];
  if (!Object.hasOwn(FIXTURE_SIZES, size)) {
    process.stderr.write(
      `Usage: node scripts/gpui/fixture.mjs <small|large>\n`,
    );
    process.exitCode = 1;
  } else {
    try {
      const repoPath = await createFixture(size);
      process.stdout.write(`${repoPath}\n`);
    } catch (error) {
      process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
      process.exitCode = 1;
    }
  }
}
