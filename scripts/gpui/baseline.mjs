import { fork, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { cpus, platform, release, tmpdir, totalmem } from 'node:os';
import { join } from 'node:path';
import { createFixture, fixtureEnv } from './fixture.mjs';
import { measure } from './measure.mjs';

const [size = 'small', count = '1'] = process.argv.slice(2);
const runs = Number(count);
if (!['small', 'large'].includes(size) || !Number.isSafeInteger(runs) || runs < 1) {
  throw new Error('Usage: npm run baseline -- small|large [positive launch count]');
}
const executablePath = process.env.BASELINE_BROWSER;
if (!executablePath) throw new Error('Set BASELINE_BROWSER to a Chromium executable.');
await access(executablePath);
const entry = new URL('../../dist/server/index.js', import.meta.url);
await access(entry);
await access(new URL('../../dist/client/dist/index.html', import.meta.url));
const outputDir = await mkdtemp(join(tmpdir(), `diff-tool-baseline-${size}-`));
console.log('Artifacts:', outputDir);
const repo = await createFixture(size);
try {
  const server = fork(entry, [], {
    cwd: repo,
    env: {
      ...fixtureEnv(), HOST: '127.0.0.1', PORT: '0', DIFF_TOOL_MANAGED: '1',
      DIFF_TOOL_REPO: repo,
      DIFF_TOOL_HC_COMMAND: join(repo, '.git', 'no-live-agent'),
    },
  });
  const closed = once(server, 'close');
  try {
    const [port] = await Promise.race([
      once(server, 'message', { signal: AbortSignal.timeout(30_000) }),
      closed.then(() => { throw new Error('Server exited before startup'); }),
    ]);
    const url = `http://127.0.0.1:${port}`;
    const metrics = await measure({ url, executablePath, outputDir, runs });
    const report = {
      size, runs, platform: platform(), release: release(), cpu: cpus()[0].model,
      memoryBytes: totalmem(), node: process.version,
      git: execFileSync('git', ['--version'], { encoding: 'utf8' }).trim(), metrics,
    };
    await writeFile(join(outputDir, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    console.log(report);
  } finally {
    server.kill();
    await closed;
  }
} finally {
  await rm(repo, { recursive: true, force: true, maxRetries: 3 });
}
