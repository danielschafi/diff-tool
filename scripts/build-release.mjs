import { existsSync } from 'node:fs';
import { chmod, cp, mkdir, rm } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const require = createRequire(import.meta.url);
const requireNative = process.argv.includes('--require-native');

await rm('dist', { recursive: true, force: true });
execFileSync(process.execPath, [require.resolve('typescript/bin/tsc'), '-p', 'tsconfig.release.json'], { stdio: 'inherit' });
await chmod('dist/bin/diff-tool.js', 0o755);
await cp('package-lock.json', 'dist/ssh-lock.json');

const exe = process.platform === 'win32' ? 'diff-tool-native.exe' : 'diff-tool-native';
const nativeSource = join('native', 'target', 'release', exe);
if (existsSync(nativeSource)) {
  if (process.platform === 'darwin') {
    const appDir = join('dist', 'native', 'Diff Tool.app', 'Contents');
    const macOsDir = join(appDir, 'MacOS');
    const resourcesDir = join(appDir, 'Resources');
    await mkdir(macOsDir, { recursive: true });
    await mkdir(resourcesDir, { recursive: true });
    const nativeDest = join(macOsDir, exe);
    await cp(nativeSource, nativeDest);
    await chmod(nativeDest, 0o755);
    await cp(join('native', 'assets', 'Info.plist'), join(appDir, 'Info.plist'));
    await cp(join('native', 'assets', 'AppIcon.icns'), join(resourcesDir, 'AppIcon.icns'));
  } else {
    const nativeDest = join('dist', 'native', exe);
    await mkdir(join('dist', 'native'), { recursive: true });
    await cp(nativeSource, nativeDest);
    if (process.platform !== 'win32') await chmod(nativeDest, 0o755);
  }
} else if (requireNative) {
  throw new Error(`Native binary not found at ${nativeSource}. Run "npm run build:native" first.`);
}
