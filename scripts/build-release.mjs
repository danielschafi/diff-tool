import { chmod, cp, rm } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
await rm('dist', { recursive: true, force: true });
execFileSync(process.execPath, [require.resolve('typescript/bin/tsc'), '-p', 'tsconfig.release.json'], { stdio: 'inherit' });
await chmod('dist/bin/diff-tool.js', 0o755);
await cp('client/dist', 'dist/client/dist', { recursive: true });
