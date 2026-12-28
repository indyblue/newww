import fs from 'node:fs';
import { randomBytes } from 'node:crypto';
import type { Archive, FolderSettings, Header, Identity, LocalData, Ref } from './types';
import { accountKey, defaults, validatePath } from './archive.ts';

// Folder names are metadata only. Numeric filenames never include untrusted mail data.
export class LocalStore {
  data: LocalData;
  private snapshot?: string;
  constructor(private directory: string) {
    const file = directory + '/index.json';
    this.snapshot = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : undefined;
    this.data = this.snapshot !== undefined ? JSON.parse(this.snapshot) :
      { paths: ['Drafts', 'Outbox', 'Archives', 'Trash'], messages: [], archives: {} };
  }

  private commit(next: LocalData) {
    const dir = this.directory;
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    // Serialize writers across instances. Never replace another instance's newer
    // index, especially when the next step would remove a remote original.
    const file = dir + '/index.json';
    const tmp = dir + '/index.pending';
    const fd = fs.openSync(tmp, 'wx', 0o600);
    try {
      const snapshot = JSON.stringify(next);
      try {
        const current = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : undefined;
        if (this.snapshot !== current) throw new Error('Local folders changed in another window. Restart before saving.');
        fs.writeFileSync(fd, snapshot);
        fs.fsyncSync(fd);
      } finally { fs.closeSync(fd); }
      fs.renameSync(tmp, file);
      this.snapshot = snapshot;
      this.data = next;
    } catch (error) {
      fs.unlinkSync(tmp);
      throw error;
    }
    const parent = fs.openSync(dir, 'r');
    try { fs.fsyncSync(parent); } finally { fs.closeSync(parent); }
  }

  settings(a?: Identity): Archive {
    return this.data.archives[accountKey(a)] ?? defaults(a);
  }

  preferHtml(value: boolean) {
    this.commit({ ...this.data, preferHtml: value });
  }

  configureFolders(a: Identity | undefined, settings: FolderSettings) {
    this.commit({ ...this.data, folders: { ...this.data.folders, [accountKey(a)]: settings } });
  }

  configure(a: Identity | undefined, rule: Archive) {
    validatePath(rule.base);
    if (!['off', 'flat', 'year', 'month'].includes(rule.mode) || (!a && !rule.local)) throw new Error('Invalid archive options');
    this.commit({ ...this.data, archives: { ...this.data.archives, [accountKey(a)]: rule } });
  }

  message(source: Ref) {
    const message = this.data.messages.find(m => m.id === source.id && m.folder === source.path && m.validity === source.validity);
    if (!message) throw new Error('Local message no longer in this folder.');
    return message;
  }

  async read(source: Ref) {
    return fs.promises.readFile(this.directory + '/' + this.message(source).id + '.eml');
  }

  private paths(path: string) {
    return [...new Set([...this.data.paths, validatePath(path)])];
  }

  async add(path: string, header: Header, raw: Buffer, signal: AbortSignal) {
    validatePath(path);
    const id = Number.parseInt(randomBytes(6).toString('hex'), 16);
    fs.mkdirSync(this.directory, { recursive: true, mode: 0o700 });
    const name = this.directory + '/' + id + '.eml';
    const file = await fs.promises.open(name, 'wx', 0o600);
    try {
      try {
        await file.writeFile(raw);
        await file.sync();
      } finally { await file.close(); }
      signal.throwIfAborted();
      const row = { ...header, folder: path, id, validity: 1 };
      this.commit({ ...this.data, paths: this.paths(path), messages: [row, ...this.data.messages] });
    } catch (error) {
      // A directory sync can fail after the index was already renamed.
      if (!this.data.messages.some(m => m.id === id)) fs.unlinkSync(name);
      throw error;
    }
  }

  change(source: Ref, change: { folder: string } | { unread: boolean }) {
    const row = this.message(source);
    this.commit({ ...this.data, paths: 'folder' in change ? this.paths(change.folder) : this.data.paths,
      messages: this.data.messages.map(m => m === row ? { ...m, ...change } : m) });
  }
}
