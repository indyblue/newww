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
  for (const part of fetchData(lines)) headers.push(await decodeHeader(part, validity));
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
const unstable = 'Mailbox changed while indexing. Refresh to continue.';

// Walk a single read-only selection backwards. Sequence numbers are only
// page boundaries here. Only UIDs scoped by UIDVALIDITY leave this function.
export async function readHeaders(send: Send, mailbox: string, unseen: number, page: Page,
  cached = new Map<number, Header>(), finish?: (tag: string) => Promise<void>) {
  let tag = 2;
  const command = async (line: string) => {
    const id = 'A' + ++tag;
    const lines = await send(id + ' ' + line, new RegExp('^' + id + ' OK\\b', 'i'));
    if (lines.some(l => /^\* \d+ EXPUNGE\b/i.test(l))) throw new Error(unstable);
    return lines;
  };
  const selected = await command('EXAMINE ' + mailbox);
  const validity = mailboxVersion(selected);
  const total = Number(/^\* (\d+) EXISTS\b/im.exec(selected.join('\n'))?.[1]);
  if (!Number.isSafeInteger(total)) throw new Error('Missing IMAP mailbox metadata');
  if (cached.values().next().value?.validity !== validity) cached.clear();
  if (!total) page([], { total, unseen: 0 });
  let oldest = Infinity;
  for (const id of cached.keys()) oldest = Math.min(oldest, id);
  let high = total, previous = Infinity, unread = 0;
  while (high) {
    // Stop a flags batch at the cached prefix. Beyond it, publish every 50
    // messages instead of waiting for up to ten missing-header round trips.
    const left = cached.size - (total - high);
    const batch = left > 0 ? Math.min(left, 500) : 50;
    const low = Math.max(1, high - batch + 1);
    const range = low + ':' + high;
    let rows: Header[];
    if (previous <= oldest) {
      rows = await decodeHeaders(await command('FETCH ' + range + ' ' + headerFields), validity);
    } else {
      // Reuse immutable fields. A compact UID/flags pass also detects
      // removals, even when arrivals happen to leave EXISTS unchanged.
      const flags = new Map<number, string>();
      for (const line of await command('FETCH ' + range + ' (UID FLAGS)')) {
        const seq = Number(/^\* (\d+) FETCH /i.exec(line)?.[1]);
        const uid = Number(/\bUID (\d+)/i.exec(line)?.[1]);
        const value = /FLAGS \(([^)]*)\)/i.exec(line)?.[1];
        if (seq >= low && seq <= high && uid && value !== undefined) flags.set(uid, value);
      }
      const ids = [...flags.keys()].sort((a, b) => b - a);
      if (ids.length !== high - low + 1) throw new Error(unstable);
      const missing = ids.filter(uid => !cached.has(uid));
      const added = new Map<number, Header>();
      for (let i = 0; i < missing.length; i += 50) {
        const set = missing.slice(i, i + 50).join(',');
        for (const h of await decodeHeaders(await command('UID FETCH ' + set + ' ' + headerFields), validity)) added.set(h.id, h);
      }
      rows = ids.map(id => {
        const h = cached.get(id);
        if (!h) {
          const fresh = added.get(id);
          if (!fresh) throw new Error(unstable);
          return fresh;
        }
        const unread = !/\\Seen\b/i.test(flags.get(id)!);
        const star = /\\Flagged\b/i.test(flags.get(id)!);
        return h.unread === unread && h.star === star ? h : { ...h, unread, star };
      });
    }
    if (rows.length !== high - low + 1) throw new Error(unstable);
    for (const h of rows) {
      if (h.id >= previous) throw new Error(unstable);
      previous = h.id;
      if (h.unread) unread++;
    }
    high = low - 1;
    page(rows, { total, unseen: high ? unseen : unread });
  }
  await finish?.('A' + ++tag);
  return total + ' headers · ' + unread + ' unread';
}
