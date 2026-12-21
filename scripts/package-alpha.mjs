import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const stage = await mkdtemp(join(tmpdir(), 'diff-tool-alpha-'));
const archive = resolve('release', `diff-tool-${process.platform}-${process.arch}.tar.gz`);
try {
  for (const entry of ['package.json', 'package-lock.json', 'dist', 'README.md']) {
    await cp(entry, join(stage, entry), { recursive: true });
  }
  const node = join(stage, process.platform === 'win32' ? 'node.exe' : 'node');
  await cp(process.execPath, node);
  const license = await fetch(`https://raw.githubusercontent.com/nodejs/node/${process.version}/LICENSE`);
  if (!license.ok) throw new Error('Cannot retrieve Node.js license');
  await writeFile(join(stage, 'NODE-LICENSE'), await license.text());
  execFileSync(process.execPath, [process.env.npm_execpath, 'ci', '--omit=dev', '--ignore-scripts', '--no-audit', '--no-fund'], { cwd: stage, stdio: 'inherit' });
  execFileSync(node, ['dist/bin/diff-tool.js', '--help'], { cwd: stage });
  execFileSync(node, ['--input-type=module', '-e', `import 'fastify'; import { resolveNativeBin } from './dist/bin/launch.js'; if (!resolveNativeBin()) process.exit(1)`], { cwd: stage });
  await mkdir('release', { recursive: true });
  execFileSync('tar', ['-czf', archive, '-C', stage, '.']);
  const digest = createHash('sha256').update(await readFile(archive)).digest('hex');
  await writeFile(`${archive}.sha256`, `${digest}\n`);
} finally {
  await rm(stage, { recursive: true, force: true });
}
