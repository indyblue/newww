import fs from 'node:fs';
import path from 'node:path';
import { createCipheriv, createDecipheriv, pbkdf2, randomBytes } from 'node:crypto';
import type { Protection } from './types';

type Box = { nonce: string; data: string; tag: string };
type KeyFile = { version: 1 } & ({ key: string } | { salt: string; wrapped: Box });
const damaged = 'Could not read saved sign-ins. Restore both login files from the same backup.';

function seal(key: Buffer, raw: Buffer): Box {
  const nonce = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, nonce);
  const data = Buffer.concat([cipher.update(raw), cipher.final()]);
  return { nonce: nonce.toString('base64'), data: data.toString('base64'), tag: cipher.getAuthTag().toString('base64') };
}

function open(key: Buffer, box: Box) {
  const nonce = Buffer.from(box.nonce, 'base64');
  if (nonce.length !== 12) throw new Error(damaged);
  const cipher = createDecipheriv('aes-256-gcm', key, nonce, { authTagLength: 16 });
  cipher.setAuthTag(Buffer.from(box.tag, 'base64'));
  return Buffer.concat([cipher.update(Buffer.from(box.data, 'base64')), cipher.final()]);
}

// Version 1 uses PBKDF2-HMAC-SHA256 on a worker, only on unlock or password changes.
function derive(password: string, salt: Buffer) {
  if (!password || salt.length !== 16) throw new Error('A primary password is required.');
  return new Promise<Buffer>((resolve, reject) =>
    pbkdf2(password, salt, 600000, 32, 'sha256', (err, key) => err ? reject(err) : resolve(key)));
}

const read = (file: string) => fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : undefined;

// Never replace a newer profile or leave a partially written credential file.
function replace(file: string, previous: string | undefined, value: object) {
  const dir = path.dirname(file);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  fs.chmodSync(dir, 0o700);
  const tmp = file + '.pending';
  const fd = fs.openSync(tmp, 'wx', 0o600);
  try {
    try {
      if (previous !== read(file)) throw new Error('Sign-ins changed in another window. Restart fire-chicken.');
      fs.writeFileSync(fd, JSON.stringify(value));
      fs.fsyncSync(fd);
    } finally { fs.closeSync(fd); }
    fs.renameSync(tmp, file);
  } catch (error) {
    fs.unlinkSync(tmp);
    throw error;
  }
  const parent = fs.openSync(dir, 'r');
  try { fs.fsyncSync(parent); } finally { fs.closeSync(parent); }
}

// Main process only. Changing the primary password rewraps the profile key,
// leaving the encrypted refresh tokens intact.
export class Credentials {
  private readonly keyFile: string;
  private readonly logins: string;
  private unlocked?: Buffer;

  constructor(directory: string) {
    this.keyFile = path.join(directory, 'login-key.json');
    this.logins = path.join(directory, 'logins.json');
  }

  private parse(raw?: string): KeyFile | undefined {
    if (raw === undefined && !fs.existsSync(this.logins)) return;
    try {
      const record = JSON.parse(raw!);
      if (record.version === 1 && (typeof record.key === 'string' || (record.salt && record.wrapped))) return record;
    } catch {}
    throw new Error(damaged);
  }

  get state(): Protection {
    try {
      const record = this.parse(read(this.keyFile));
      if (!record) return 'standard';
      if ('wrapped' in record && !this.unlocked) return 'locked';
      this.key(record);
      return 'key' in record ? 'standard' : 'unlocked';
    } catch {
      // A broken key must not prevent someone from reading their local mail.
      return 'unavailable';
    }
  }

  private key(record = this.parse(read(this.keyFile))) {
    if (!record) throw new Error(damaged);
    const key = 'key' in record ? Buffer.from(record.key, 'base64') : this.unlocked;
    if (!key) throw new Error('Unlock saved sign-ins first.');
    if (key.length !== 32) throw new Error(damaged);
    return key;
  }

  private entries(raw: string | undefined, key: Buffer): Record<string, string> {
    if (raw === undefined) return {};
    try { return JSON.parse(open(key, JSON.parse(raw)).toString('utf8')); }
    catch { throw new Error(damaged); }
  }

  get(id: string) {
    const raw = read(this.logins);
    return raw === undefined ? undefined : this.entries(raw, this.key())[id];
  }

  save(id: string, refresh: string) {
    if (typeof refresh !== 'string' || !refresh) throw new Error('Missing refresh token.');
    if (!this.parse(read(this.keyFile))) {
      replace(this.keyFile, undefined, { version: 1, key: randomBytes(32).toString('base64') });
    }
    const raw = read(this.logins);
    const key = this.key();
    const entries = this.entries(raw, key);
    if (entries[id] === refresh) return;
    entries[id] = refresh;
    replace(this.logins, raw, seal(key, Buffer.from(JSON.stringify(entries))));
  }

  // Omitting next unlocks. An explicit empty next removes password protection.
  async password(current: string, next?: string) {
    const raw = read(this.keyFile);
    const record = this.parse(raw);
    let key: Buffer;
    if (record && 'wrapped' in record) {
      const derived = await derive(current, Buffer.from(record.salt, 'base64'));
      try { key = open(derived, record.wrapped); }
      catch { throw new Error('Incorrect primary password or damaged login key.'); }
    } else {
      if (!next) throw new Error('Enter a new primary password.');
      key = record ? this.key(record) : randomBytes(32);
    }
    if (key.length !== 32) throw new Error(damaged);
    this.entries(read(this.logins), key);
    if (next !== undefined) {
      const salt = randomBytes(16);
      const value: KeyFile = next ? { version: 1, salt: salt.toString('base64'), wrapped: seal(await derive(next, salt), key) }
        : { version: 1, key: key.toString('base64') };
      replace(this.keyFile, raw, value);
    }
    this.unlocked = key;
    return this.state;
  }
}
