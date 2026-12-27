import net from 'node:net';
import tls from 'node:tls';
import type { Step } from './jobs';
import type { Content, Counts, Header, Protocol, Provider, RemoteFolder } from './types';
import { readMail } from './read.ts';

const servers: Record<Provider, Record<Protocol, [string, number]>> = {
  gmail: { IMAP: ['imap.gmail.com', 993], SMTP: ['smtp.gmail.com', 465] },
  outlook: { IMAP: ['outlook.office365.com', 993], SMTP: ['smtp-mail.outlook.com', 587] },
};

export function xoauth(email: string, token: string) {
  return Buffer.from('user=' + email + '\x01auth=Bearer ' + token + '\x01\x01').toString('base64');
}

interface Peer {
  connect(signal: AbortSignal): Promise<string[]>;
  request(command: string, signal: AbortSignal): Promise<string[]>;
  upgrade(signal: AbortSignal): Promise<void>;
  close(): void;
  simulateDelivery?(step: Step): Promise<void>;
}

// One outstanding command per connection. Keep split lines across reads,
// and consume multiline replies before issuing the next command.
class Connection implements Peer {
  private socket?: net.Socket;
  private failure?: Error;
  private buffer = '';
  private offset = 0;
  private lines: string[] = [];
  private start = 0;
  private pending?: {
    tag?: string; logout?: boolean; fetch?: boolean;
    resolve(lines: string[]): void; reject(error: Error): void;
  };

  constructor(private host: string, private port: number, private protocol: Protocol) {}

  private fail = (error: Error) => {
    this.failure = error;
    this.pending?.reject(error);
    this.pending = undefined;
  };

  private receive = (data: Buffer) => {
    this.buffer += data.toString('latin1');
    const { buffer, pending, protocol, fail } = this;
    const limit = pending?.fetch ? 1024 * 1024 : 65536;
    if (buffer.length > limit || !pending) return fail(new Error('Unexpected mail server response'));
    while (this.offset < buffer.length) {
      const end = buffer.indexOf('\r\n', this.offset);
      if (end < 0) return;
      // IMAP literals are byte-counted. Never interpret message text as a
      // tagged response, even if a packet ends in the middle of a literal.
      const literal = protocol === 'IMAP' && /^\* \d+ FETCH /i.test(buffer.slice(this.start, this.start + 32))
        && /\{(\d+)\}$/.exec(buffer.slice(this.offset, end));
      this.offset = end + 2;
      if (literal) {
        this.offset += Number(literal[1]);
        if (this.offset > limit) return fail(new Error('IMAP message exceeds the read limit'));
        continue;
      }
      const last = buffer.slice(this.start, end);
      this.start = this.offset;
      this.lines.push(last);
      if (protocol === 'IMAP' && pending.tag) {
        if (/^\+/.test(last)) return fail(new Error('IMAP authentication rejected'));
        if (/^\* BYE/i.test(last) && !pending.logout) return fail(new Error('IMAP server closed the session'));
        if (!last.startsWith(pending.tag + ' ')) continue;
      } else if (protocol === 'SMTP' && !/^\d{3} /.test(last)) continue;
      if (this.offset !== buffer.length) return fail(new Error('Unexpected trailing data'));
      this.buffer = '';
      this.offset = this.start = 0;
      pending.resolve(this.lines);
      this.lines = [];
      this.pending = undefined;
      return;
    }
  };

  private watch(stream: net.Socket) {
    this.socket = stream;
    stream.on('data', this.receive);
    stream.on('error', this.fail);
    stream.on('close', () => this.fail(new Error('Mail server disconnected')));
  }

  request(command?: string): Promise<string[]> {
    if (this.failure) return Promise.reject(this.failure);
    return new Promise((resolve, reject) => {
      this.pending = { resolve, reject, tag: command?.split(' ')[0], logout: command?.endsWith(' LOGOUT'),
        fetch: !!command && /^A\d+ (?:UID )?FETCH /.test(command) };
      if (command) this.socket!.write(command + '\r\n');
    });
  }

  connect(signal: AbortSignal) {
    const { host, port } = this;
    signal.addEventListener('abort', () => this.close(), { once: true });
    this.watch(port === 587 ? net.connect({ host, port }) :
      tls.connect({ host, port, servername: host, rejectUnauthorized: true }));
    return this.request();
  }

  upgrade(): Promise<void> {
    if (this.failure) throw this.failure;
    this.socket!.off('data', this.receive);
    return new Promise((resolve, reject) => {
      const secure = tls.connect({ socket: this.socket, servername: this.host, rejectUnauthorized: true });
      this.watch(secure);
      secure.once('secureConnect', resolve);
      secure.once('error', reject);
      secure.once('close', () => reject(new Error('TLS handshake interrupted')));
    });
  }

  close() { this.socket?.destroy(); }
}

export const connection = (host: string, port: number, protocol: Protocol): Peer => new Connection(host, port, protocol);

function expect(lines: string[], pattern: RegExp, command: string) {
  if (!pattern.test(lines.at(-1)!)) {
    const status = /^(?:\d{3}|A\d+ (?:NO|BAD))\b/i.exec(lines.at(-1)!)?.[0];
    throw new Error(command + ' rejected' + (status ? ' (' + status + ')' : ''));
  }
  return lines;
}

// Keep the exact IMAP name for STATUS. Split on the advertised delimiter
// before decoding modified UTF-7, so a display name can't change the tree.
export function parseList(lines: string[]): RemoteFolder[] {
  const folders: RemoteFolder[] = [];
  const decode = (part: string) => part.replace(/&([A-Za-z0-9+,]*)-/g, (_, chars: string) =>
    chars ? Buffer.from(chars.replace(/,/g, '/'), 'base64').swap16().toString('utf16le') : '&');
  for (const line of lines) {
    if (!/^\* LIST /i.test(line)) continue;
    const match = /^\* LIST \(([^)]*)\) (?:NIL|"((?:\\.|[^"\\])+)") (?:"((?:\\.|[^"\\])*)"|([^\s{]+))(?: |$)/i.exec(line);
    if (!match) throw new Error('Unsupported IMAP LIST response');
    const [, flags, delimiter, quoted, atom] = match;
    const wire = quoted === undefined ? atom : quoted.replace(/\\(.)/g, '$1');
    if (!wire) continue;
    const parts = delimiter ? wire.split(delimiter.replace(/\\(.)/g, '$1')) : [wire];
    if (parts.length > 100) throw new Error('Folder hierarchy too deep');
    const path = parts.map((part, i) => i === 0 && /^inbox$/i.test(part) ? 'Inbox' :
      decode(part).replaceAll('/', '∕')).join('/');
    folders.push({ path, wire, selectable: !/\\Noselect\b/i.test(flags) });
  }
  return folders;
}

type ImapOptions = {
  folder?: string;
  list?: (folders: RemoteFolder[]) => void;
  counts?: (counts: Counts) => void;
  headers?: (headers: Header[], counts: Counts) => void;
  body?: { uid: number; validity: number; publish(content: Content): void };
};

export async function check(account: { provider: Provider; email: string }, protocol: Protocol, token: string,
  step: Step, transport = connection, options: ImapOptions = {}) {
  const [host, port] = servers[account.provider][protocol];
  const wire = transport(host, port, protocol);
  const auth = xoauth(account.email, token);
  const send = (command: string, pattern: RegExp, secret = '') => step(command, async signal =>
    expect(await wire.request(command + secret, signal), pattern, command));
  try {
    const greeting = await step((port === 587 ? 'TCP ' : 'TLS ') + host + ':' + port, signal => wire.connect(signal));
    if (protocol === 'IMAP') {
      expect(greeting, /^\* OK\b/i, 'Greeting');
      await send('A1 AUTHENTICATE XOAUTH2', /^A1 OK\b/i, ' ' + auth);
      if (options.list) {
        const folders = parseList(await send('A2 LIST "" "*"', /^A2 OK\b/i));
        await send('A3 LOGOUT', /^A3 OK\b/i);
        options.list(folders);
        return folders.length + ' folders';
      }
      const folder = options.folder ?? 'Inbox';
      if (/[\r\n\0]/.test(folder)) throw new Error('Invalid mailbox name');
      const mailbox = folder === 'Inbox' ? 'INBOX' : '"' + folder.replace(/["\\]/g, '\\$&') + '"';
      if (options.body) return await readMail(send, mailbox, options.body);
      const status = await send('A2 STATUS ' + mailbox + ' (MESSAGES UNSEEN)', /^A2 OK\b/i);
      const counts = status.find(line => /^\* STATUS /i.test(line)) || '';
      const total = /MESSAGES (\d+)/i.exec(counts)?.[1], unseen = /UNSEEN (\d+)/i.exec(counts)?.[1];
      if (!total || !unseen) throw new Error('Missing mailbox counts');
      if (options.headers) {
        const headers = await readMail(send, mailbox);
        options.headers(headers, { total: Number(total), unseen: Number(unseen) });
        return headers.length + ' headers · ' + unseen + ' unread';
      }
      await send('A3 LOGOUT', /^A3 OK\b/i);
      options.counts?.({ total: Number(total), unseen: Number(unseen) });
      return total + ' messages · ' + unseen + ' unread';
    }
    expect(greeting, /^220 /, 'Greeting');
    const hello = () => send('EHLO [127.0.0.1]', /^250 /);
    let features = await hello();
    if (port === 587) {
      if (!features.some(line => /^250[ -]STARTTLS\b/i.test(line))) throw new Error('Server lacks STARTTLS');
      await send('STARTTLS', /^220 /);
      await step('TLS ' + host, signal => wire.upgrade(signal));
      features = await hello();
    }
    if (!features.some(line => /^250[ -]AUTH .*\bXOAUTH2\b/i.test(line))) throw new Error('Server lacks XOAUTH2');
    await send('AUTH XOAUTH2', /^235 /, ' ' + auth);
    // Only an in-memory peer can model a delivery. Network connections
    // always issue NOOP, even when a demo composition is open.
    if (wire.simulateDelivery) await wire.simulateDelivery(step);
    else await send('NOOP', /^250 /);
    await send('QUIT', /^221 /);
    return wire.simulateDelivery ? 'Simulated delivery · no mail sent' : 'Authenticated · no mail sent';
  } finally { wire.close(); }
}
