import { bodyParts, fields } from './sections.ts';
import PostalMime from 'postal-mime';
import type { Content, Counts, Header } from './types';

type Send = (command: string, pattern: RegExp) => Promise<string[]>;
type Body = { uid: number; validity: number; publish(content: Content): void };
const bodyLimit = 512 * 1024;

// Each FETCH below asks for exactly one literal. Flags and UID can be on
// either side of it. Only the IMAP framing is eligible for metadata parsing.
export function fetchData(lines: string[]) {
  return lines.flatMap(line => {
    if (!/^\* \d+ FETCH /i.test(line)) return [];
    const mark = /\{(\d+)\}\r\n/.exec(line);
    if (!mark) return []; // unsolicited flag update
    const start = mark.index + mark[0].length;
    const end = start + Number(mark[1]);
    const meta = line.slice(0, mark.index) + line.slice(end);
    const id = Number(/\bUID (\d+)/i.exec(meta)?.[1]);
    if (!id || end >= line.length) throw new Error('Invalid IMAP FETCH response');
    return [{ id, size: Number(/RFC822\.SIZE (\d+)/i.exec(meta)?.[1]), flags: /FLAGS \(([^)]*)\)/i.exec(meta)?.[1] ?? '', raw: Buffer.from(line.slice(start, end), 'latin1') }];
  });
}

const parse = (raw: Buffer) => PostalMime.parse(raw, {
  maxNestingDepth: 32, maxPartCount: 200, maxHeadersSize: 128 * 1024, forceRfc822Attachments: true,
});

export const headerFields = '(UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)]<0.8192>)';

export async function content(raw: Buffer, id: number, validity: number, partial = false): Promise<Content> {
  const { text, html } = await parse(raw);
  return { id, validity, partial, parts: text && html ?
    [{ text, version: 'plain' }, { html, version: 'html' }] : [{ text, html }] };
}

export async function decodeHeader({ id, flags, raw }: ReturnType<typeof fetchData>[number], validity: number): Promise<Header> {
  const end = raw.indexOf('\r\n\r\n');
  const status = { id, validity, unread: !/\\Seen\b/i.test(flags), star: /\\Flagged\b/i.test(flags) };
  let mail;
  try { mail = await parse(end < 0 ? raw : raw.subarray(0, end + 4)); }
  catch {
    // One malformed header must not hide every other hit in a search page.
    return { ...status, name: 'Unknown sender', subject: '(unreadable headers)', email: '', to: '', time: '' };
  }
  const email = mail.from?.address ?? '';
  const date = new Date(mail.date ?? '');
  return {
    ...status, date: mail.date, email, name: mail.from?.name || email || 'Unknown sender',
    to: mail.to?.map(a => a.address || a.name).join(', ') ?? '',
    subject: mail.subject || '(no subject)',
    time: Number.isFinite(date.valueOf()) ? date.toLocaleString() : '',
  };
}

export async function decodeHeaders(lines: string[], validity: number) {
  const headers: Header[] = [];
  let until = Date.now() + 16;
  for (const part of fetchData(lines)) {
    headers.push(await decodeHeader(part, validity));
    if (Date.now() >= until) {
      await new Promise(resolve => setTimeout(resolve, 0));
      until = Date.now() + 16;
    }
  }
  return headers.sort((a, b) => b.id - a.id);
}

export function mailboxVersion(lines: string[], expected?: number) {
  const validity = Number(/\[UIDVALIDITY (\d+)\]/i.exec(lines.join('\n'))?.[1]);
  if (!validity) throw new Error('Missing UIDVALIDITY');
  if (expected !== undefined && expected !== validity) throw new Error('Mailbox changed. Refresh the folder or search again.');
  return validity;
}

// A small read-only preview of the first event. Preserve the sender's time
// zone and ignore alarms, attendee lists, links to attachments and other data.
function calendarText(raw: string) {
  const values = new Map<string, string>();
  let event = false;
  for (const line of raw.replace(/\r?\n[ \t]/g, '').split(/\r?\n/)) {
    if (!event) { event = /^BEGIN:VEVENT$/i.test(line); continue; }
    if (/^(BEGIN|END):/i.test(line)) break;
    const field = /^(SUMMARY|LOCATION|DESCRIPTION|DTSTART|DTEND)((?:;(?:[^:"]|"[^"]*")*)?):(.*)$/i.exec(line);
    if (!field) continue;
    const key = field[1].toUpperCase();
    let value = field[3].replace(/\\([nN,;\\])/g, (_, c) => c === 'n' || c === 'N' ? '\n' : c);
    if (key === 'DTSTART' || key === 'DTEND') {
      const zone = /;TZID=(?:"([^"]+)"|([^;]+))/i.exec(field[2]);
      value = value.replace(/^(\d{4})(\d\d)(\d\d)/, '$1-$2-$3').replace(/T(\d\d)(\d\d)(\d\d)/, ' $1:$2:$3');
      if (zone) value += ' ' + (zone[1] || zone[2]);
    }
    values.set(key, value);
  }
  const field = (key: string, name: string) => values.has(key) ? name + '  ' + values.get(key) : '';
  return [values.get('SUMMARY') || 'Calendar event', field('DTSTART', 'Starts'), field('DTEND', 'Ends'),
    field('LOCATION', 'Location'), values.get('DESCRIPTION') && '\n' + values.get('DESCRIPTION')].filter(Boolean).join('\n');
}

export async function readMail(send: Send, mailbox: string, body: Body, finish?: (tag: string) => Promise<void>) {
  const selected = await send('A3 EXAMINE ' + mailbox, /^A3 OK\b/i);
  const validity = mailboxVersion(selected, body.validity);
  const fetch = 'UID FETCH ' + body.uid + ' (UID ';
  const structure = await send('A4 ' + fetch + 'BODYSTRUCTURE)', /^A4 OK\b/i);
  const available = bodyParts(fields(structure, body.uid).get('BODYSTRUCTURE'));
  const textParts = available.filter(p => p.kind !== 'calendar');
  const parts = textParts.length ? textParts : available.slice(0, 1);
  const requests = [];
  let remaining = bodyLimit;
  // Reserve space for both alternatives even when the first is oversized.
  const alternative = parts.find(p => p.version === 'html');
  for (const part of parts) {
    if (!remaining || requests.length >= 16) break;
    const reserve = part.version === 'plain' && alternative ? Math.min(alternative.size, Math.floor(remaining / 2)) : 0;
    const length = Math.min(remaining - reserve, part.size);
    remaining -= length;
    requests.push({ ...part, length });
  }
  const decoded = [];
  let partial = requests.length < parts.length;
  if (requests.length) {
    const items = requests.map(p => 'BODY.PEEK[' + p.section + ']<0.' + p.length + '>');
    const replies = await send('A5 ' + fetch + items.join(' ') + ')', /^A5 OK\b/i);
    const data = fields(replies, body.uid);
    for (const part of requests) {
      const key = 'BODY[' + part.section + ']';
      const bytes = data.get(key + '<0>') ?? data.get(key);
      if (typeof bytes !== 'string' || bytes.length > part.length) throw new Error('Invalid or missing IMAP body section');
      partial ||= bytes.length < part.size;
      const { text, html } = await parse(Buffer.from(part.headers + bytes, 'latin1'));
      decoded.push(part.kind === 'calendar' ? { text: calendarText(text ?? '') } :
        { text, html: text ? undefined : html, version: part.version });
    }
  }
  await finish?.('A6');
  body.publish({ id: body.uid, validity, parts: decoded, partial });
  return 'Message opened';
}

type Page = (rows: Header[], counts: Counts) => void;
// A checkpoint is valid only for a completely reconciled UID set. In
// particular, saved partial pages must never imply that older mail is gone.
export type SyncPoint = { uidNext?: number; audited?: number; total?: number };
type Command = (request: string) => Promise<string[]>;
export class MailboxChanged extends Error {
  constructor() { super('Mailbox changed while indexing. Refresh to continue.'); }
}
const batchSize = 100; // Bound UID command lengths even with 10-digit IDs.
const day = 24 * 60 * 60 * 1000;

async function search(command: Command, total: number, criterion: string) {
  const ids = new Set<number>();
  // A UID can take ten digits. Bound even a completely unread 100k folder.
  for (let low = 1; low <= total; low += 40000) {
    const scope = total > 40000 ? low + ':' + Math.min(total, low + 39999) + ' ' : '';
    const reply = await command('UID SEARCH ' + scope + criterion);
    const line = reply.find(s => /^\* SEARCH(?: |$)/i.test(s));
    if (!line) throw new Error('Missing IMAP SEARCH result');
    for (const word of line.slice(8).trim().split(/\s+/)) {
      if (!word) continue;
      const uid = Number(word);
      if (!Number.isSafeInteger(uid) || uid <= 0 || uid > 0xffffffff || ids.has(uid)) throw new MailboxChanged();
      ids.add(uid);
    }
  }
  return ids;
}

async function scanFlags(command: Command, total: number) {
  const ids = new Set<number>(), unread = new Set<number>(), stars = new Set<number>();
  for (let low = 1; low <= total; low += 500) {
    const high = Math.min(total, low + 499);
    for (const line of await command('FETCH ' + low + ':' + high + ' (UID FLAGS)')) {
      const seq = Number(/^\* (\d+) FETCH /i.exec(line)?.[1]);
      const id = Number(/\bUID (\d+)/i.exec(line)?.[1]);
      const flags = /FLAGS \(([^)]*)\)/i.exec(line)?.[1];
      if (!(seq >= low && seq <= high && id > 0) || flags === undefined) continue;
      ids.add(id);
      if (!/\\Seen\b/i.test(flags)) unread.add(id);
      if (/\\Flagged\b/i.test(flags)) stars.add(id);
    }
  }
  if (ids.size !== total) throw new MailboxChanged();
  return { ids, unread, stars, audited: Date.now() };
}

async function changes(command: Command, total: number, cached: Map<number, Header>, point: SyncPoint, next?: number) {
  if (total <= 500) return scanFlags(command, total);
  try {
    // Membership cannot change without a removal or UIDNEXT advancing.
    // Check new UIDs independently of the count (arrival + removal can cancel).
    let ids: Set<number> | undefined;
    let audited = point.audited ?? 0;
    if (point.total === cached.size && point.uidNext && next && next >= point.uidNext &&
        audited <= Date.now() && Date.now() - audited < day) {
      ids = new Set(cached.keys());
      if (next > point.uidNext) {
        for (const id of await search(command, total, 'UID ' + point.uidNext + ':' + (next - 1))) ids.add(id);
      }
    }
    if (ids?.size !== total) {
      ids = await search(command, total, 'ALL');
      audited = Date.now();
    }
    const unread = await search(command, total, 'UNSEEN');
    const stars = await search(command, total, 'FLAGGED');
    if (ids.size !== total || [...unread, ...stars].some(id => !ids.has(id))) return scanFlags(command, total);
    return { ids, unread, stars, audited };
  } catch (error) {
    if (!(error instanceof Error) || !/SEARCH .* rejected|Missing IMAP SEARCH/.test(error.message)) throw error;
    return scanFlags(command, total);
  }
}

export async function readHeaders(send: Send, mailbox: string, unseen: number, page: Page,
  cached = new Map<number, Header>(), finish?: (tag: string) => Promise<void>, point: SyncPoint = {}) {
  let tag = 2, expected: number | undefined;
  const command = async (line: string) => {
    const id = 'A' + ++tag;
    const lines = await send(id + ' ' + line, new RegExp('^' + id + ' OK\\b', 'i'));
    for (const l of lines) {
      const change = /^\* (\d+) (EXPUNGE|EXISTS)\b/i.exec(l);
      if (change && (change[2].toUpperCase() === 'EXPUNGE' ||
          (expected !== undefined && Number(change[1]) !== expected))) throw new MailboxChanged();
    }
    return lines;
  };
  const selected = await command('EXAMINE ' + mailbox);
  const validity = mailboxVersion(selected);
  const info = selected.join('\n');
  const total = Number(/^\* (\d+) EXISTS\b/im.exec(info)?.[1]);
  const uidNext = Number(/\[UIDNEXT (\d+)\]/i.exec(info)?.[1]) || undefined;
  if (!Number.isSafeInteger(total)) throw new Error('Missing IMAP mailbox metadata');
  expected = total;
  if (cached.values().next().value?.validity !== validity) cached.clear();
  let unread = 0, audited = Date.now();
  if (!total) page([], { total, unseen: 0 });
  else if (!cached.size) {
    // First paint does not wait for searches. Sequence ranges are safe within
    // this one read-only selection as long as no EXPUNGE has been received.
    let previous = Infinity, batch = 50;
    for (let high = total; high > 0;) {
      const low = Math.max(1, high - batch + 1);
      const start = Date.now();
      const lines = await command('FETCH ' + low + ':' + high + ' ' + headerFields);
      // Amortize fast round trips but keep slow servers far below the deadline.
      const elapsed = Date.now() - start;
      batch = elapsed < 500 ? Math.min(250, batch * 2) : elapsed > 2000 ? Math.max(50, Math.floor(batch / 2)) : 100;
      const rows = await decodeHeaders(lines, validity);
      if (rows.length !== high - low + 1) throw new MailboxChanged();
      for (const h of rows) {
        if (h.id >= previous) throw new MailboxChanged();
        previous = h.id;
        if (h.unread) unread++;
      }
      high = low - 1;
      page(rows, { total, unseen: high ? unseen : unread });
    }
  } else {
    const flags = await changes(command, total, cached, point, uidNext);
    audited = flags.audited;
    const ids = [...flags.ids].sort((a, b) => b - a);
    for (let start = 0; start < ids.length;) {
      // Batch sparse holes too. A partially populated cache can alternate
      // between present and missing UIDs throughout the folder.
      const missing: number[] = [];
      let end = start;
      while (end < ids.length && end < start + 500 && missing.length < batchSize) {
        const id = ids[end++];
        if (!cached.has(id)) missing.push(id);
      }
      const added = new Map<number, Header>();
      if (missing.length) {
        const rows = await decodeHeaders(await command('UID FETCH ' + missing.join(',') + ' ' + headerFields), validity);
        if (rows.length !== missing.length || rows.some((h, i) => h.id !== missing[i])) throw new MailboxChanged();
        for (const h of rows) added.set(h.id, h);
      }
      const rows = ids.slice(start, end).map(id => {
        const h = cached.get(id);
        if (!h) return added.get(id)!;
        const unread = flags.unread.has(id), star = flags.stars.has(id);
        return h.unread === unread && h.star === star ? h : { ...h, unread, star };
      });
      for (const h of rows) if (h.unread) unread++;
      start = end;
      page(rows, { total, unseen: end === total ? unread : flags.unread.size });
      if (!missing.length && end < total) await new Promise(resolve => setTimeout(resolve, 0));
    }
  }
  await finish?.('A' + ++tag);
  Object.assign(point, { uidNext, total, audited });
  return total + ' headers · ' + unread + ' unread';
}
