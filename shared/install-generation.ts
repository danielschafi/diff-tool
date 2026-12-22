import { readFileSync } from 'node:fs';

/** The installer writes a fresh, non-secret generation into its existing marker. */
export function installGeneration(file: string | URL): string | undefined {
  try {
    const value = readFileSync(file, 'utf8').trim();
    if (/^[a-f0-9-]{36}$/.test(value)) return value;
  } catch { /* The package can briefly be absent while being replaced. */ }
}
