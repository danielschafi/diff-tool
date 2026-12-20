import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { promisify } from 'node:util';

const exec = promisify(execFile);
const sizes = { small: [50, 100], large: [500, 200] };
const pad = value => String(value).padStart(3, '0');

// Neither the generator nor the server should inherit checkout overrides or user hooks.
export function fixtureEnv() {
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !/^(GIT_|DIFF_TOOL_|HC_|NODE_OPTIONS$)/i.test(key)));
  return {
    ...env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', GIT_ATTR_NOSYSTEM: '1',
    GIT_CONFIG_COUNT: '2',
    GIT_CONFIG_KEY_0: 'core.excludesFile', GIT_CONFIG_VALUE_0: '/dev/null',
    GIT_CONFIG_KEY_1: 'core.attributesFile', GIT_CONFIG_VALUE_1: '/dev/null',
    GIT_AUTHOR_DATE: '2000-01-01T00:00:00Z', GIT_COMMITTER_DATE: '2000-01-01T00:00:00Z',
  };
}

function source(index, count) {
  const id = pad(index);
  const lines = [
    `// Synthetic TypeScript fixture file ${id}.`,
    `export const fixtureFile${id} = "fixture-${id}";`,
  ];
  for (let step = 1; lines.length + 6 <= count; step++) {
    lines.push(
      `export function compute${id}Step${pad(step)}(input: number): number {`,
      `  const scaled = input * ${step};`,
      `  const shifted = scaled + ${index};`,
      '  return shifted;', '}', '',
    );
  }
  while (lines.length < count) {
    const line = lines.length + 1;
    lines.push(`export const filler${id}Line${pad(line)} = ${line};`);
  }
  return lines.join('\n') + '\n';
}

export async function createFixture(size) {
  if (!Object.hasOwn(sizes, size)) throw new Error('Usage: node scripts/gpui/fixture.mjs small|large');
  const [files, lines] = sizes[size];
  const cwd = await mkdtemp(join(tmpdir(), 'diff-tool-gpui-fixture-'));
  const env = fixtureEnv();
  try {
    await exec('git', ['init', '--template=', '-b', 'main'], { cwd, env });
    await exec('git', ['-c', 'user.name=Diff Tool Fixture', '-c', 'user.email=fixture@example.invalid',
      'commit', '--allow-empty', '-m', 'Empty fixture base'], { cwd, env });
    const dir = join(cwd, 'src', 'fixture');
    await mkdir(dir, { recursive: true });
    for (let n = 1; n <= files; n++) {
      await writeFile(join(dir, `file-${pad(n)}.ts`), source(n, lines));
    }
    return cwd;
  } catch (error) {
    await rm(cwd, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === import.meta.filename) {
  try {
    console.log(await createFixture(process.argv[2]));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
