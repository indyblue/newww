import { execFile } from 'node:child_process';

// Only the login session's collection. No refresh token in argv, logs or files.
export function keyring(key: string, signal: AbortSignal, refresh?: string): Promise<string | undefined> {
  const args = refresh ? ['store', '--collection=/org/freedesktop/secrets/collection/session', '--label=fire-chicken sign-in'] : ['lookup'];
  return new Promise((resolve, reject) => {
    const child = execFile('secret-tool', [...args, 'application', 'fire-chicken', 'account', key],
      { signal, timeout: 4500, maxBuffer: 16384, encoding: 'utf8' }, (error, value, stderr) => {
        if (!refresh && error?.code === 1 && !stderr) return resolve(undefined);
        if (error) return reject(new Error('Cannot access the desktop session keyring.'));
        resolve(refresh ?? (value.trim() || undefined));
      });
    child.stdin!.end(refresh);
  });
}
