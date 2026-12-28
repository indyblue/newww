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
  return Number.isSafeInteger(h.id) && h.id > 0 && Number.isSafeInteger(h.validity) && h.validity > 0 &&
    typeof h.star === 'boolean' && typeof h.unread === 'boolean' &&
    [h.subject, h.name, h.email, h.to, h.time].every(s => typeof s === 'string');
}

export class HeaderIndex {
  readonly cached = new Map<number, Header>();
  private fresh: Header[] = [];
  private counts?: Counts;
  private dirty = false;
  private appending = false;
  private restored?: Counts;

  constructor(private file: string | undefined, private publish: (page: HeaderPage) => void) {}

  async restore(step: Step) {
    const file = this.file;
    if (!file || !fs.existsSync(file)) return;
    await step('Read cached headers', async signal => {
      try {
        let pending = '';
        for await (const chunk of fs.createReadStream(file, { encoding: 'utf8' })) {
          signal.throwIfAborted();
          const lines = (pending + chunk).split('\n');
          pending = lines.pop()!;
          for (const line of lines) {
            const { headers, counts }: HeaderPage = JSON.parse(line);
            if (!Number.isSafeInteger(counts.total) || !Number.isSafeInteger(counts.unseen) ||
                !Array.isArray(headers) || !headers.every(valid)) throw new Error('Invalid header cache');
            const start = this.cached.size;
            this.restored = counts;
            for (const h of headers) {
              if (this.cached.has(h.id)) throw new Error('Duplicate cached UID');
              this.cached.set(h.id, h);
            }
            this.publish({ counts, headers, start, cached: true });
          }
        }
        if (pending) throw new Error('Truncated header cache');
      } catch {
        signal.throwIfAborted();
        // Treat an unreadable snapshot as a miss. Replace it only after a successful sync.
        this.cached.clear();
        this.restored = undefined;
        this.dirty = true;
      }
    });
  }

  page(headers: Header[], counts: Counts) {
    const start = this.fresh.length;
    this.counts = counts;
    // Append only after revalidating the entire unchanged prefix. Any change
    // to flags, membership or validity still needs a fresh atomic snapshot.
    if (start && start === this.cached.size && !this.dirty &&
        this.restored?.total === counts.total && this.restored.unseen === counts.unseen) {
      this.appending = true;
    }
    for (const h of headers) {
      if (this.cached.get(h.id) !== h) this.dirty = true;
      this.fresh.push(h);
    }
    this.publish({ counts, headers, start });
    // A cold, multi-page download can be interrupted by navigation or logout.
    // Keep completed pages, without overwriting a previous good snapshot.
    if (!this.file || !headers.length) return;
    if (!start && headers.length < counts.total && !fs.existsSync(this.file)) {
      fs.mkdirSync(dirname(this.file), { recursive: true, mode: 0o700 });
      fs.writeFileSync(this.file, this.line(headers), { flag: 'wx', mode: 0o600 });
      this.appending = true;
    } else if (this.appending) {
      fs.appendFileSync(this.file, this.line(headers), { mode: 0o600 });
    }
  }

  private line(headers: Header[]) {
    return JSON.stringify({ counts: this.counts, headers }) + '\n';
  }

  async commit(step: Step) {
    const file = this.file;
    if (this.appending || !file || !this.counts) return;
    if (!this.dirty && this.cached.size === this.fresh.length &&
        (!this.restored || (this.restored.total === this.counts.total && this.restored.unseen === this.counts.unseen))) return;
    await step('Cache ' + this.fresh.length + ' headers', async signal => {
      fs.mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
      const tmp = file + '.' + randomBytes(8).toString('hex');
      const fd = fs.openSync(tmp, 'wx', 0o600);
      try {
        try {
          // Yield between batches so a large folder does not monopolize the main process.
          for (let i = 0; i < this.fresh.length; i += 250) {
            signal.throwIfAborted();
            fs.writeFileSync(fd, this.line(this.fresh.slice(i, i + 250)));
            if (i + 250 < this.fresh.length) await new Promise(resolve => setTimeout(resolve, 0));
          }
        } finally { fs.closeSync(fd); }
        signal.throwIfAborted();
        fs.renameSync(tmp, file);
      } catch (e) {
        fs.unlinkSync(tmp);
        throw e;
      }
    });
  }
}
