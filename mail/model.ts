import { batch, computed, signal, type ReadonlySignal, type Signal } from '@preact/signals';
import type { Check, Content, Counts, Draft, Header, JobInfo, Mailbox, MailBridge, MailUpdate, Message, RemoteFolder } from './types';

// Parse in a detached document. Only text is ever inserted into the reader.
function plainText(html: string) {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const node of doc.querySelectorAll('script, style, template, iframe, object, svg, noscript')) node.remove();
  for (const node of doc.querySelectorAll('br, p, div, li, tr, h1, h2, h3')) node.append('\n');
  return doc.body.textContent.replace(/[ \t]+/g, ' ').replace(/\n\s*\n+/g, '\n\n').trim();
}

export class Folder {
  readonly children: Folder[] = [];
  private readonly items = signal<readonly Message[]>([]);
  readonly messages: ReadonlySignal<readonly Message[]>;
  private readonly counts = signal<Counts | undefined>(undefined);
  readonly total = computed(() => this.account.remote ? this.counts.value?.total : this.messages.value.length);
  // Cache counts per physical folder. The virtual folders can sum badges
  // without constructing a list of every message in the account.
  readonly starredUnread = computed(() => this.items.value.reduce((n, m) => n + Number(m.unread && m.star), 0));
  readonly unread: ReadonlySignal<number> = computed(() => {
    if (this.account.remote) return this.counts.value?.unseen ?? 0;
    if (this.path === 'All Mail' || this.path === 'Starred') {
      const field = this.path === 'Starred' ? 'starredUnread' : 'unread';
      return this.account.sources.reduce((n, folder) => n + folder[field].value, 0);
    }
    return this.items.value.reduce((n, m) => n + Number(m.unread), 0);
  });
  readonly syncing = computed(() => this.account.pending.value.some(job => job.folder === this.path));

  constructor(readonly account: Account, readonly path: string, readonly parent?: Folder) {
    if (!account.remote && path === 'All Mail') this.messages = account.allMail;
    else if (!account.remote && path === 'Starred') this.messages = computed(() => account.allMail.value.filter(m => m.star));
    else this.messages = this.items;
  }

  get name() { return this.path.split('/').at(-1)!; }
  get selectable() { return !this.account.remote || !!this.account.remote.find(f => f.path === this.path)?.selectable; }
  setCounts(counts: Counts) { this.counts.value = counts; }

  setHeaders(headers: readonly Header[]) {
    const old = new Map(this.items.value.map(m => [m.id, m]));
    this.items.value = headers.map(h => {
      const cached = old.get(h.id);
      const loaded = cached?.validity === h.validity && cached.loaded;
      return { ...h, account: this.account.index, folder: this.path, sent: false, loaded, body: loaded ? cached.body : '' };
    });
  }

  setContent(content: Content) {
    this.items.value = this.items.value.map(m => {
      if (m.id !== content.id || m.validity !== content.validity) return m;
      const text = content.text || (content.html && plainText(content.html)) || 'No readable text in this message.';
      return { ...m, loaded: true, body: text + (content.partial ? '\n\n[Showing the first 512 KiB of the message.]' : '') };
    });
  }

  insert(message: Message) {
    this.items.value = [{ ...message, folder: this.path }, ...this.items.value];
  }

  update(message: Message, change: Partial<Pick<Message, 'star' | 'unread'>>) {
    const source = this.account.folder(message.folder);
    source.items.value = source.items.value.map(m => m.id === message.id ? { ...m, ...change } : m);
  }

  move(message: Message, path: string) {
    const source = this.account.folder(message.folder);
    const target = this.account.folder(path);
    batch(() => {
      source.items.value = source.items.value.filter(m => m.id !== message.id);
      target.insert(message);
    });
  }
}

export class Account {
  readonly roots: Folder[] = [];
  private readonly folders = new Map<string, Folder>();
  readonly sources: readonly Folder[];
  readonly allMail = computed(() => this.sources.flatMap(f => f.messages.value));
  readonly pending: ReadonlySignal<readonly JobInfo[]>;

  constructor(readonly index: number, readonly name: string, paths: readonly string[],
    jobs: ReadonlySignal<readonly JobInfo[]>, readonly mailbox?: Mailbox, readonly remote?: readonly RemoteFolder[]) {
    this.pending = computed(() => jobs.value.filter(j => !j.end && j.account === name));
    for (const path of paths) this.addPath(path);
    this.sources = Array.from(this.folders.values())
      .filter(f => !['Starred', 'All Mail', 'Trash', 'Spam', 'Drafts'].includes(f.path));
  }

  // Build missing parents as needed, even when child paths arrive first.
  private addPath(path: string): Folder {
    const previous = this.folders.get(path);
    if (previous) return previous;
    const split = path.lastIndexOf('/');
    const parent = split < 0 ? undefined : this.addPath(path.slice(0, split));
    const folder = new Folder(this, path, parent);
    (parent?.children ?? this.roots).push(folder);
    this.folders.set(path, folder);
    return folder;
  }

  folder(path: string): Folder {
    const folder = this.folders.get(path);
    if (!folder) throw new Error('Unknown folder ' + path);
    return folder;
  }

  find(path: string) { return this.folders.get(path); }
}

function matches(m: Message, query: string) {
  return !query || [m.subject, m.body, m.name, m.email].some(s => s.toLowerCase().includes(query));
}

export class MessageList {
  private readonly location: Signal<Folder>;
  private readonly query = signal('');
  private readonly selectedId = signal<number | undefined>(undefined);
  get folder(): ReadonlySignal<Folder> { return this.location; }
  readonly filter: ReadonlySignal<string> = this.query;
  readonly visible = computed(() => {
    const q = this.query.value.trim().toLowerCase();
    const items = this.location.value.messages.value;
    return q ? items.filter(m => matches(m, q)) : items;
  });
  readonly current = computed(() => {
    const id = this.selectedId.value, messages = this.visible.value;
    if (this.location.value.account.remote) return messages.find(m => m.id === id);
    return id === undefined ? messages[0] : messages.find(m => m.id === id) ?? messages[0];
  });

  constructor(initial: Folder) { this.location = signal(initial); }

  open(folder: Folder) {
    batch(() => {
      this.location.value = folder;
      this.query.value = '';
      this.selectedId.value = undefined;
    });
  }

  select(message: Message) {
    batch(() => {
      this.selectedId.value = message.id;
      if (message.unread && !this.location.value.account.remote) this.location.value.update(message, { unread: false });
    });
  }

  search(text: string) { this.query.value = text; }
}

export class Mail {
  readonly accounts: Account[];
  private readonly connected = signal<readonly Account[]>([]);
  readonly live: ReadonlySignal<readonly Account[]> = this.connected;
  readonly local: Account;
  readonly list: MessageList;
  private readonly operations = signal<readonly JobInfo[]>([]);
  readonly jobs: ReadonlySignal<readonly JobInfo[]> = this.operations;
  readonly running = computed(() => this.jobs.value.filter(j => !j.end).length);
  private readonly expanded = signal<number | undefined>(undefined);
  readonly detail: ReadonlySignal<number | undefined> = this.expanded;
  private readonly folded = signal(false);
  readonly collapsed: ReadonlySignal<boolean> = this.folded;
  private readonly sending = new Map<number, Message>();
  private nextId: number;
  private readonly notification = signal('');
  readonly notice: ReadonlySignal<string> = this.notification;
  private timer?: number;

  constructor(readonly bridge: MailBridge, data: Awaited<ReturnType<MailBridge['start']>>) {
    this.accounts = data.accounts.map((a, i) => new Account(i, a.name, a.paths, this.jobs, a));
    this.local = new Account(-1, 'Local Folders', ['Drafts', 'Outbox',
      ...this.accounts.map(a => a.name), 'Trash'], this.jobs);
    this.nextId = data.messages.length;
    for (const m of data.messages.toReversed()) this.accounts[m.account].folder(m.folder).insert(m);
    this.list = new MessageList(this.accounts[0]?.folder('Inbox') ?? this.local.folder('Drafts'));
    this.operations.value = data.jobs;
    bridge.activity(jobs => this.receive(jobs));
    bridge.onMail(update => this.receiveMail(update));
    for (const { provider, email } of data.saved) {
      void bridge.connect(provider, email, 'RESTORE', false).catch(e => this.notify(String(e)));
    }
  }

  private receiveMail(update: MailUpdate) {
    const { email, provider } = update;
    const accounts = this.connected.value;
    const previous = accounts.find(a => a.name === email && a.mailbox?.provider === provider);
    if ('path' in update) {
      const folder = previous?.find(update.path);
      if ('counts' in update) folder?.setCounts(update.counts);
      if ('headers' in update) folder?.setHeaders(update.headers);
      if ('content' in update) folder?.setContent(update.content);
      return;
    }
    const paths = update.folders.map(folder => folder.path);
    const account = new Account(previous?.index ?? -2 - accounts.length, email, paths, this.jobs,
      { name: email, email, provider, paths }, update.folders);
    this.connected.value = previous ? accounts.map(a => a === previous ? account : a) : [...accounts, account];
    const selected = this.list.folder.value;
    if ((!previous && selected.account === this.local) || selected.account === previous) {
      const target = previous && account.find(selected.path);
      this.open(target?.selectable ? target : account.find('Inbox') ?? account.roots[0] ?? this.local.folder('Drafts'));
    }
    this.notify('Loaded ' + paths.length + ' folders for ' + email);
  }

  private receive(jobs: readonly JobInfo[]) {
    batch(() => {
      this.operations.value = jobs;
      for (const job of jobs) {
        const message = this.sending.get(job.id);
        if (!message || !job.end) continue;
        this.sending.delete(job.id);
        if (job.state !== 'Done') continue;
        this.accounts[message.account].folder('Sent').insert(message);
        this.notify('Simulated delivery complete. A copy is in Sent.');
      }
    });
  }

  notify(message: string) {
    this.notification.value = message;
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => { this.notification.value = ''; }, 4000);
  }

  copyLocal(message: Message) {
    const name = this.accounts[message.account].name;
    this.local.folder(name).insert({ ...message, id: this.nextId++ });
    this.notify('Demo copy saved in Local Folders / ' + name);
  }

  togglePanel() { this.folded.value = !this.folded.value; }
  show(id?: number) {
    this.folded.value = false;
    this.expanded.value = id;
  }

  open(folder: Folder) {
    this.list.open(folder);
    if (folder.account.remote && folder.total.value === undefined) void this.check(folder);
  }

  async select(message: Message) {
    this.list.select(message);
    const folder = this.list.folder.value;
    const { mailbox, remote } = folder.account;
    if (!remote || !mailbox || message.loaded) return;
    try {
      this.show(await this.bridge.connect(mailbox.provider, mailbox.email, 'BODY', false, folder.path,
        message.id, message.validity));
    } catch (e) { this.notify(String(e)); }
  }

  async check(folder: Folder, op: Check = 'sync') {
    const { mailbox, remote } = folder.account;
    if (!mailbox || !folder.selectable) return;
    try {
      if (remote) {
        if (op === 'sync') this.show(await this.bridge.connect(mailbox.provider, mailbox.email, 'HEADERS', false, folder.path));
        return;
      }
      const id = await this.bridge.demo(folder.account.index, {
        op, folder: folder.path, total: folder.messages.value.length, unseen: folder.unread.value,
      });
      if (op !== 'background') this.show(op === 'stall' || op === 'smtp' ? id : undefined);
    } catch (e) { this.notify(String(e)); }
  }

  refreshAll(background = false) {
    for (const account of this.accounts) void this.check(account.folder('Inbox'), background ? 'background' : 'sync');
    if (!background) for (const account of this.live.value) {
      const inbox = account.find('Inbox');
      if (inbox) void this.check(inbox);
    }
  }

  async send(index: number, message: Draft) {
    const id = await this.bridge.demo(index, { op: 'send', message });
    this.sending.set(id, { ...message, id: this.nextId++, name: message.email, account: index,
      folder: 'Sent', time: 'Now', sent: true, unread: false, star: false });
    this.show(id);
  }
}
