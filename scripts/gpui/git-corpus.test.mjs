import { execFileSync } from 'node:child_process';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

test('fresh Git worktrees reproduce the native row fixtures without changing staged entries', () => {
  const script = fileURLToPath(new URL('./git-corpus.mjs', import.meta.url));
  execFileSync(process.execPath, ['--import', 'tsx', script], { stdio: 'pipe' });
});
