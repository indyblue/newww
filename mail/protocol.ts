import net from 'node:net';
import tls from 'node:tls';
import type { Step } from './jobs';
import type { Content, Counts, Header, Protocol, Provider, RemoteFolder } from './types';
import { accountKey } from './archive.ts';
import { readMail, readHeaders, type SyncPoint } from './read.ts';

const servers: Record<Provider, Record<Protocol, [string, number]>> = {
  gmail: { IMAP: ['imap.gmail.com', 993], SMTP: ['smtp.gmail.com', 465] },
  outlook: { IMAP: ['outlook.office365.com', 993], SMTP: ['smtp-mail.outlook.com', 587] },
};

export function xoauth(email: string, token: string) {
  return Buffer.from('user=' + email + '\x01auth=Bearer ' + token + '\x01\x01').toString('base64');
}

export interface Peer {
  connect(signal: AbortSignal): Promise<string[]>;
  request(command: string, signal: AbortSignal, literal?: Buffer): Promise<string[]>;
  upgrade(signal: AbortSignal): Promise<void>;
  idle?(step: Step, duration: number): Promise<boolean>;
  close(): void;
  onDisconnect?: () => void;
  simulateDelivery?(step: Step): Promise<void>;
}

// One outstanding command per connection. Keep split lines across reads,
// and consume multiline replies before issuing the next command.
class Connection implements Peer {
  onDisconnect?: () => void;
  private socket?: net.Socket;
  private failure?: Error;
  private buffer = '';
  private offset = 0;
  private lines: string[] = [];
  private start = 0;
  private pending?: {
    tag?: string; logout?: boolean; limit: number; literal?: Buffer;
    idle?: { ready(): void; changed(): void };
    resolve(lines: string[]): void; reject(error: Error): void;
  };

  constructor(private host: string, private port: number, private protocol: Protocol) {}

  private fail = (error: Error) => {
    this.failure = error;
    this.onDisconnect?.();
    this.pending?.reject(error);
    this.pending = undefined;
  };

  private receive = (data: Buffer) => {
    this.buffer += data.toString('latin1');
    const { buffer, pending, protocol, fail } = this;
    if (!pending || buffer.length > pending.limit) return fail(new Error('Unexpected or oversized mail server response'));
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
        if (this.offset > pending.limit) return fail(new Error('IMAP message exceeds the read limit'));
        continue;
      }
      const last = buffer.slice(this.start, end);
      this.start = this.offset;
      this.lines.push(last);
      if (protocol === 'IMAP' && pending.tag) {
        if (pending.idle && last.startsWith('+')) {
          pending.idle.ready();
          continue;
        }
        if (pending.idle && /^\* \d+ (?:EXISTS|EXPUNGE|FETCH)\b/i.test(last)) pending.idle.changed();
        if (last.startsWith('+')) {
          if (!pending.literal) return fail(new Error('Unexpected IMAP continuation or authentication rejected'));
          this.socket!.write(Buffer.concat([pending.literal, Buffer.from('\r\n')]));
          pending.literal = undefined;
          continue;
        }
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

  request(command?: string, _signal?: AbortSignal, literal?: Buffer): Promise<string[]> {
    if (this.failure) return Promise.reject(this.failure);
    return new Promise((resolve, reject) => {
      const limit = command?.includes('RFC822.SIZE BODY.PEEK[]') ? 17 * 1024 * 1024 :
        // Up to 250 bounded 8 KiB header literals, plus IMAP framing.
        command?.includes('BODY.PEEK[HEADER.FIELDS') ? 3 * 1024 * 1024 :
        /^A\d+ (?:UID )?(?:FETCH|SEARCH) /.test(command ?? '') ? 1024 * 1024 : 65536;
      this.pending = { resolve, reject, tag: command?.split(' ')[0], logout: command?.endsWith(' LOGOUT'), limit, literal };
      if (command) this.socket!.write(command + '\r\n');
    });
  }

  connect(signal: AbortSignal) {
    const { host, port } = this;
    signal.throwIfAborted();
    this.watch(port === 587 ? net.connect({ host, port }) :
      tls.connect({ host, port, servername: host, rejectUnauthorized: true }));
    return this.request();
  }

  async idle(step: Step, duration: number) {
    let ready!: () => void, changed!: () => void;
    const started = new Promise<void>(resolve => { ready = resolve; });
    const update = new Promise<boolean>(resolve => { changed = () => resolve(true); });
    let complete!: Promise<string[]>;
    let ended!: Promise<never>;
    await step('W1 IDLE', async signal => {
      complete = this.request('W1 IDLE', signal);
      if (this.pending) this.pending.idle = { ready, changed };
      ended = complete.then(() => { throw new Error('Server ended IDLE early'); });
      return Promise.race([started, ended]);
    });
    const received = await step('Listening for folder changes', async () => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const renew = new Promise<boolean>(resolve => { timer = setTimeout(() => resolve(false), duration); });
      try { return await Promise.race([update, ended, renew]); }
      finally { clearTimeout(timer); }
    }, duration + 5000);
    await step('DONE', async () => {
      this.socket!.write('DONE\r\n');
      expect(await complete, /^W1 OK\b/i, 'IDLE');
    });
    return received;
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
    folders.push({ path, wire, delimiter: delimiter?.replace(/\\(.)/g, '$1'), selectable: !/\\Noselect\b/i.test(flags) });
  }
  return folders;
}

export type Command = (line: string, literal?: Buffer) => Promise<string[]>;
// Keep at most one idle connection per account. No watches,
// search commands or writes ever borrow a read socket.
export class ReadConnections {
  private idle = new Map<string, { wire: Peer; token: string; timer: ReturnType<typeof setTimeout> }>();

  constructor(private changed: (count: number) => void, private lifetime = 30000) {}

  private remove(key: string) {
    const saved = this.idle.get(key);
    if (!saved) return;
    this.idle.delete(key);
    clearTimeout(saved.timer);
    saved.wire.onDisconnect = undefined;
    this.changed(this.idle.size);
    return saved;
  }

  take(key: string, token: string) {
    const saved = this.remove(key);
    if (!saved) return;
    if (saved.token === token) return saved.wire;
    saved.wire.close();
  }

  save(key: string, token: string, wire: Peer) {
    this.drop(key);
    const expire = () => this.drop(key);
    wire.onDisconnect = expire;
    this.idle.set(key, { wire, token, timer: setTimeout(expire, this.lifetime) });
    this.changed(this.idle.size);
  }

  drop(key: string) {
    this.remove(key)?.wire.close();
  }

  clear() {
    for (const key of this.idle.keys()) this.drop(key);
  }
}

type ImapOptions = {
  reads?: ReadConnections;
  work?: boolean;
  run?: (command: Command, wire: Peer) => Promise<string>;
  folder?: string;
  list?: (folders: RemoteFolder[]) => void;
  counts?: (counts: Counts) => void;
  cached?: Map<number, Header>;
  point?: SyncPoint;
  headers?: (headers: Header[], counts: Counts) => void;
  body?: { uid: number; validity: number; publish(content: Content): void };
};

export async function check(account: { provider: Provider; email: string }, protocol: Protocol, token: string,
  step: Step, transport = connection, options: ImapOptions = {}) {
  const [defaultHost, port] = servers[account.provider][protocol];
  const host = options.work && protocol === 'SMTP' && account.provider === 'outlook' ? 'smtp.office365.com' : defaultHost;
  const reads = protocol === 'IMAP' && (options.body || options.headers || options.list) ? options.reads : undefined;
  const key = accountKey(account);
  const saved = options.list ? undefined : reads?.take(key, token);
  let wire = saved ?? transport(host, port, protocol);
  let parked = false;
  const auth = xoauth(account.email, token);
  const endpoint = (port === 587 ? 'TCP ' : 'TLS ') + host + ':' + port;
  let reuse: AbortSignal | undefined;
  const send = async (command: string, pattern: RegExp, secret = '') => {
    const attempt = () => step(command, signal => wire.request(command + secret, signal));
    // An idle connection can disappear between checkout and the first read.
    // Never replay a rejection, a partial download, or a write.
    const first = reuse;
    reuse = undefined;
    let reply;
    try { reply = await attempt(); }
    catch (error) {
      if (!first || first.aborted || !/^A\d+ (STATUS|EXAMINE) /.test(command)) throw error;
      wire.close();
      wire = transport(host, port, protocol);
      await authenticate('Reconnect ');
      reply = await attempt();
    }
    return expect(reply, pattern, command);
  };
  async function authenticate(prefix = '') {
    const greeting = await step(prefix + endpoint, signal => wire.connect(signal));
    expect(greeting, /^\* OK\b/i, 'Greeting');
    const login = 'A1 AUTHENTICATE XOAUTH2';
    // A second Gmail connection can greet us and then go silent at AUTH.
    // Only silence is retryable, and only before any mailbox command.
    const authenticated = await step(login, async signal => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const stalled = new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), 3000); });
      try {
        const lines = await Promise.race([wire.request(login + ' ' + auth, signal), stalled]);
        if (!lines) return false;
        expect(lines, /^A1 OK\b/i, login);
        return true;
      } finally { clearTimeout(timer); }
    });
    if (!authenticated) {
      wire.close();
      wire = transport(host, port, protocol);
      expect(await step('AUTH stalled · reconnect ' + endpoint, signal => wire.connect(signal)), /^\* OK\b/i, 'Greeting');
      await send(login, /^A1 OK\b/i, ' ' + auth);
    }
  }
  try {
    if (protocol === 'IMAP') {
      if (saved) reuse = await step('Reuse ' + endpoint, async signal => signal);
      else await authenticate();
      if (options.run) {
        let serial = 1;
        const command: Command = (line, literal) => {
          if (/[\r\n\0]/.test(line)) throw new Error('Invalid IMAP command');
          const tag = 'A' + ++serial;
          const request = tag + ' ' + line;
          return step(request, async signal => expect(await wire.request(request, signal, literal),
            new RegExp('^' + tag + ' OK\\b', 'i'), line.split(' ').slice(0, 2).join(' ')));
        };
        // Closing the socket cannot turn an acknowledged write into a failed
        // copy, and unlike CLOSE it never expunges unrelated deleted messages.
        return await options.run(command, wire);
      }
      async function finish(tag: string) {
        const ok = new RegExp('^' + tag + ' OK\\b', 'i');
        if (!reads) { await send(tag + ' LOGOUT', ok); return; }
        if (!options.list) {
          // The read already succeeded. If the server cannot deselect safely,
          // discard the socket without invalidating the message or index.
          const command = tag + ' UNSELECT';
          const released = await step(command, async signal => {
            const reply = await wire.request(command, signal).catch(() => []);
            return ok.test(reply.at(-1) ?? '');
          });
          if (!released) return;
        }
        reads.save(key, token, wire);
        parked = true;
      }
      if (options.list) {
        const folders = parseList(await send('A2 LIST "" "*"', /^A2 OK\b/i));
        await finish('A3');
        options.list(folders);
        return folders.length + ' folders';
      }
      const folder = options.folder ?? 'Inbox';
      if (/[\r\n\0]/.test(folder)) throw new Error('Invalid mailbox name');
      const mailbox = folder === 'Inbox' ? 'INBOX' : '"' + folder.replace(/["\\]/g, '\\$&') + '"';
      if (options.body) return await readMail(send, mailbox, options.body, finish);
      if (options.headers && options.cached?.size) {
        return await readHeaders(send, mailbox, 0, options.headers, options.cached, finish, options.point);
      }
      const status = await send('A2 STATUS ' + mailbox + ' (MESSAGES UNSEEN)', /^A2 OK\b/i);
      const counts = status.find(line => /^\* STATUS /i.test(line)) || '';
      const total = /MESSAGES (\d+)/i.exec(counts)?.[1], unseen = /UNSEEN (\d+)/i.exec(counts)?.[1];
      if (!total || !unseen) throw new Error('Missing mailbox counts');
      if (options.headers) return await readHeaders(send, mailbox, Number(unseen), options.headers, options.cached, finish, options.point);
      await send('A3 LOGOUT', /^A3 OK\b/i);
      options.counts?.({ total: Number(total), unseen: Number(unseen) });
      return total + ' messages · ' + unseen + ' unread';
    }
    const greeting = await step(endpoint, signal => wire.connect(signal));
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
  } finally {
    // Step rejects on abort. A previous job must never close a socket after
    // handing it off, even if its subsequent disk-cache commit is cancelled.
    if (!parked) wire.close();
  }
}
