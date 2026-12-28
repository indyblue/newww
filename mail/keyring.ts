import { execFile } from 'node:child_process';

// One-way migration for accounts added before profile storage. A missing
// secret-tool or expired desktop session simply requires a fresh sign-in.
export function legacySignIn(key: string, signal: AbortSignal): Promise<string | undefined> {
  return new Promise(resolve => {
    execFile('secret-tool', ['lookup', 'application', 'fire-chicken', 'account', key],
      { signal, timeout: 4500, maxBuffer: 16384, encoding: 'utf8' },
      (error, value) => resolve(error ? undefined : value.trim() || undefined));
  });
}
