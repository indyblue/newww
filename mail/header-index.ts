import type { SyncPoint } from './read';
import fs from 'node:fs';
import { dirname } from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import type { Counts, Header, HeaderPage, Identity } from './types';
import type { Step } from './jobs';

// A disposable snapshot per mailbox. No message bodies, tokens or server-provided filenames.
export function indexFile(dir: string, account: Identity, wire: string) {
  const key = JSON.stringify([account.provider, account.email, wire]);
  return dir + '/' + createHash('sha256').update(key).digest('hex') + '.jsonl';
}

function valid(h: Header) {
  return Number.isSafeInteger(h.id) && h.id > 0 && h.id <= 0xffffffff && Number.isSafeInteger(h.validity) && h.validity > 0 &&
    typeof h.star === 'boolean' && typeof h.unread === 'boolean' &&
    [h.subject, h.name, h.email, h.to, h.time].every(s => typeof s === 'string');
}

// Headers are keyed by UID within one UIDVALIDITY. Append changes and completed
// batches immediately; only a final checkpoint can certify a complete UID set.
type RecordPage = { headers: Header[]; counts: Counts; removed?: number[]; point?: SyncPoint };

function parsePage(line: string): RecordPage {
  const page: RecordPage = JSON.parse(line);
  if (!Number.isSafeInteger(page.counts.total) || !Number.isSafeInteger(page.counts.unseen) ||
      !Array.isArray(page.headers) || !page.headers.every(valid)) throw new Error('Invalid header cache');
  return page;
}

export class HeaderIndex {
  static pending(file: string) { return fs.existsSync(file + '.partial'); }
  static pause(file: string) {
    if (HeaderIndex.pending(file)) fs.unlinkSync(file + '.partial');
  }

  readonly cached = new Map<number, Header>();
  readonly point: SyncPoint = {};
  private fresh: Header[] = [];
  private counts?: Counts;
  private saved?: RecordPage;
  private records = 0;
  private reset = false;
  private validity?: number;
  private changed = false;
  private signal?: AbortSignal;

  constructor(private file: string | undefined, private publish: (page: HeaderPage) => void) {}

  async restore(step: Step) {
    const file = this.file;
    await step('Read cached headers', async signal => {
      this.signal = signal;
      if (!file || !fs.existsSync(file)) return;
      // The first page is small even when replaying the log takes seconds.
      const head = file + '.head';
      if (fs.existsSync(head)) {
        try {
          const { counts, headers } = parsePage(fs.readFileSync(head, 'utf8'));
          this.publish({ counts, headers, start: 0, cached: true });
        } catch { /* The log can restore a missing or outdated preview. */ }
      }
      try {
        let pending = '', bytes = 0;
        for await (const chunk of fs.createReadStream(file, { encoding: 'utf8' })) {
          signal.throwIfAborted();
          const lines = (pending + chunk).split('\n');
          pending = lines.pop()!;
          for (const line of lines) {
            const page = parsePage(line);
            for (const h of page.headers) {
              this.validity ??= h.validity;
              if (this.validity !== h.validity) throw new Error('Mixed mailbox generations');
              this.cached.set(h.id, h);
            }
            for (const id of page.removed ?? []) this.cached.delete(id);
            this.records += page.headers.length + 1;
            this.saved = page;
            bytes += Buffer.byteLength(line) + 1;
          }
        }
        signal.throwIfAborted();
        if (pending) fs.truncateSync(file, bytes);
        if (!this.saved) return;
        const { counts, point } = this.saved;
        if (point?.total === this.cached.size && point.total === counts.total &&
            Number.isSafeInteger(point.uidNext) && Number.isSafeInteger(point.audited)) {
          this.point.uidNext = point.uidNext;
          this.point.audited = point.audited;
          this.point.total = point.total;
        }
        const rows = [...this.cached.values()].sort((a, b) => b.id - a.id);
        if (this.point.uidNext && rows.length && this.point.uidNext <= rows[0].id) this.point.uidNext = undefined;
        for (let i = 0; i < rows.length; i += 500) {
          signal.throwIfAborted();
          this.publish({ counts, headers: rows.slice(i, i + 500), start: i, cached: true });
          if (i + 500 < rows.length) await new Promise(resolve => setTimeout(resolve, 0));
        }
      } catch {
        signal.throwIfAborted();
        this.cached.clear();
        this.saved = undefined;
        this.reset = true;
      }
    }, 60000);
  }

  page(headers: Header[], counts: Counts) {
    this.signal?.throwIfAborted();
    const start = this.fresh.length;
    this.counts = counts;
    this.fresh.push(...headers);
    this.publish({ counts, headers, start });
    const file = this.file;
    if (!file) return;
    if (!start && (this.reset || (this.validity && headers[0]?.validity !== this.validity))) {
      this.saved = undefined;
      this.records = 0;
      this.cached.clear();
    }
    const updates = headers.filter(h => this.cached.get(h.id) !== h);
    if (!updates.length && this.saved) return;
    if (!this.saved) fs.mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
    const page = { headers: updates, counts };
    fs.writeFileSync(file, JSON.stringify(page) + '\n', { mode: 0o600, flag: this.saved ? 'a' : 'w' });
    this.records += updates.length + 1;
    this.saved = page;
    if (!this.changed && this.fresh.length < counts.total) {
      this.preview();
      fs.writeFileSync(file + '.partial', '', { mode: 0o600 });
    }
    this.changed = true;
  }

  private preview() {
    const path = this.file + '.head';
    const tmp = path + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify({ headers: this.fresh.slice(0, 50), counts: this.counts }), { mode: 0o600 });
    fs.renameSync(tmp, path);
  }

  async commit(step: Step) {
    const file = this.file;
    if (!file || !this.counts) return;
    const counts = this.counts;
    if (this.fresh.length !== counts.total) throw new Error('Incomplete header index');
    const old = this.saved?.point;
    if (!this.changed && old && old.total === counts.total && old.uidNext === this.point.uidNext &&
        this.saved?.counts.unseen === counts.unseen && (old.audited ?? 0) > Date.now() - 86400000) return HeaderIndex.pause(file);
    await step('Cache ' + this.fresh.length + ' headers', async signal => {
      const removed: number[] = [];
      for (const h of this.fresh) this.cached.delete(h.id);
      for (const id of this.cached.keys()) removed.push(id);
      this.preview();
      const footer = { counts, headers: [], point: this.point };
      if (this.records + removed.length <= Math.max(500, this.fresh.length * 1.5)) {
        fs.appendFileSync(file, JSON.stringify({ ...footer, removed }) + '\n');
        return;
      }
      // Compact a churned log without blocking the event loop or replacing
      // the old file before the new one is complete.
      const tmp = file + '.' + randomBytes(8).toString('hex');
      const fd = fs.openSync(tmp, 'wx', 0o600);
      try {
        try {
          for (let i = 0; i < this.fresh.length; i += 250) {
            signal.throwIfAborted();
            fs.writeFileSync(fd, JSON.stringify({ counts, headers: this.fresh.slice(i, i + 250) }) + '\n');
            await new Promise(resolve => setTimeout(resolve, 0));
          }
          signal.throwIfAborted();
          fs.writeFileSync(fd, JSON.stringify(footer) + '\n');
        } finally { fs.closeSync(fd); }
        fs.renameSync(tmp, file);
      } catch (e) {
        fs.unlinkSync(tmp);
        throw e;
      }
    }, 60000);
    HeaderIndex.pause(file);
  }
}
