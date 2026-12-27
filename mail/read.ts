import PostalMime from 'postal-mime';
import type { Content, Header } from './types';

type Send = (command: string, pattern: RegExp) => Promise<string[]>;
type Body = { uid: number; validity: number; publish(content: Content): void };
const bodyLimit = 512 * 1024;

// Each FETCH below asks for exactly one literal. Flags and UID can be on
// either side of it. Only the IMAP framing is eligible for metadata parsing.
function fetchData(lines: string[]) {
  return lines.flatMap(line => {
    if (!/^\* \d+ FETCH /i.test(line)) return [];
    const mark = /\{(\d+)\}\r\n/.exec(line);
    if (!mark) return []; // unsolicited flag update
    const start = mark.index + mark[0].length;
    const end = start + Number(mark[1]);
    const meta = line.slice(0, mark.index) + line.slice(end);
    const id = Number(/\bUID (\d+)/i.exec(meta)?.[1]);
    if (!id || end >= line.length) throw new Error('Invalid IMAP FETCH response');
    return [{ id, flags: /FLAGS \(([^)]*)\)/i.exec(meta)?.[1] ?? '', raw: Buffer.from(line.slice(start, end), 'latin1') }];
  });
}

const parse = (raw: Buffer) => PostalMime.parse(raw, {
  maxNestingDepth: 32, maxPartCount: 200, maxHeadersSize: 128 * 1024, forceRfc822Attachments: true,
});

export function readMail(send: Send, mailbox: string): Promise<Header[]>;
export function readMail(send: Send, mailbox: string, body: Body): Promise<string>;
export async function readMail(send: Send, mailbox: string, body?: Body): Promise<Header[] | string> {
  const selected = await send('A3 EXAMINE ' + mailbox, /^A3 OK\b/i);
  const validity = Number(/\[UIDVALIDITY (\d+)\]/i.exec(selected.join('\n'))?.[1]);
  const total = Number(/^\* (\d+) EXISTS\b/im.exec(selected.join('\n'))?.[1]);
  if (!validity || !Number.isSafeInteger(total)) throw new Error('Missing IMAP mailbox metadata');
  if (body) {
    if (validity !== body.validity) throw new Error('Mailbox changed. Refresh the folder.');
    const lines = await send('A4 UID FETCH ' + body.uid + ' (UID BODY.PEEK[]<0.' + bodyLimit + '>)', /^A4 OK\b/i);
    const part = fetchData(lines).find(item => item.id === body.uid);
    if (!part) throw new Error('Message no longer available. Refresh the folder.');
    await send('A5 LOGOUT', /^A5 OK\b/i);
    const { text, html } = await parse(part.raw);
    body.publish({ id: body.uid, validity, text, html: text ? undefined : html, partial: part.raw.length === bodyLimit });
    return 'Message opened';
  }

  const headers: Header[] = [];
  if (total) {
    const range = Math.max(1, total - 49) + ':' + total;
    const lines = await send('A4 FETCH ' + range + ' (UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE)]<0.8192>)', /^A4 OK\b/i);
    for (const { id, flags, raw } of fetchData(lines)) {
      const mail = await parse(raw);
      const email = mail.from?.address ?? '';
      const date = new Date(mail.date ?? '');
      headers.push({
        id, validity, email, name: mail.from?.name || email || 'Unknown sender',
        to: mail.to?.map(a => a.address || a.name).join(', ') ?? '',
        subject: mail.subject || '(no subject)',
        time: Number.isFinite(date.valueOf()) ? date.toLocaleString() : '',
        unread: !/\\Seen\b/i.test(flags), star: /\\Flagged\b/i.test(flags),
      });
    }
  }
  await send('A5 LOGOUT', /^A5 OK\b/i);
  return headers.sort((a, b) => b.id - a.id);
}
