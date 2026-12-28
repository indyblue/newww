import { batch, computed, signal, type ReadonlySignal, type Signal } from '@preact/signals';
import { defaults as folderDefaults } from './watch.ts';
import { accountKey, defaults } from './archive.ts';
import type { Action, Archive, Identity, FolderSettings, LocalData, Protection, Query, Ref, Search, Check, Content, Counts, Draft, Header, HeaderPage, JobInfo, Mailbox, MailBridge, MailUpdate, Message, RemoteFolder } from './types';

// Parse in a detached document. Only text is ever inserted into the reader.
function plainText(html: string) {
  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const node of doc.querySelectorAll('script, style, template, iframe, object, svg, noscript')) node.remove();
  for (const node of doc.querySelectorAll('br, p, div, li, tr, h1, h2, h3')) node.append('\n');
  return doc.body.textContent.replace(/[ \t]+/g, ' ').replace(/\n\s*\n+/g, '\n\n').trim();
}

export const keyOf = (m: Message) => JSON.stringify([m.account, m.folder, m.validity, m.id]);
function withBody(m: Message, content: Content) {
  if (m.id !== content.id || m.validity !== content.validity) return m;
  const parts = content.parts.map(p => ({ version: p.version, value: p.text || (p.html && plainText(p.html)) }));
  const render = (omit: string) => parts.filter(p => p.version !== omit).map(p => p.value).filter(Boolean).join('\n\n').trim();
  const plain = render('html');
  const rich = render('plain');
  const both = parts.some(p => p.version === 'plain' && p.value) && parts.some(p => p.version === 'html' && p.value);
  const note = content.partial ? '\n\n[Showing part of this message.]' : '';
  return { ...m, loaded: true, body: (plain || rich || 'No readable text in this message.') + note,
    htmlText: both && plain && rich ? rich + note : undefined };
}

// Remote header pages are in descending UID order, including filtered views.
function remoteIndex(rows: readonly Message[], uid: number) {
  let lo = 0, hi = rows.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rows[mid].id > uid) lo = mid + 1;
    else hi = mid;
  }
  return rows[lo]?.id === uid ? lo : -1;
}

export class Folder {
  readonly children: Folder[] = [];
  private readonly items = signal<Message[]>([]);
  // Remote pages mutate only their own range. Publish a version alongside
  // the array so a page append does not copy all the preceding messages.
  readonly pageVersion = signal(0);
  private filtered?: { query: string; scanned: number; rows: Message[] };

  matching(query: string) {
    const items = this.messages.value;
    if (!this.account.remote) return items.filter(m => matches(m, query));
    // A new page only needs to filter the newly appended rows.
    if (this.filtered?.query !== query) this.filtered = { query, scanned: 0, rows: [] };
    const result = this.filtered;
    for (; result.scanned < items.length; result.scanned++) {
      const m = items[result.scanned];
      if (matches(m, query)) result.rows.push(m);
    }
    return result.rows;
  }
  readonly messages: ReadonlySignal<readonly Message[]>;
  private readonly counts = signal<Counts | undefined>(undefined);
  readonly total = computed(() => this.account.remote ? this.counts.value?.total : this.messages.value.length);
  // Cache counts per physical folder. The virtual folders can sum badges
  // without constructing a list of every message in the account.
  readonly starredUnread = computed(() => this.items.value.reduce((n, m) => n + Number(m.unread && m.star), 0));
  readonly unread: ReadonlySignal<number> = computed(() => {
    if (this.account.remote) return this.counts.value?.unseen ?? 0;
    if (this.account.mailbox && (this.path === 'All Mail' || this.path === 'Starred')) {
      const field = this.path === 'Starred' ? 'starredUnread' : 'unread';
      return this.account.sources.reduce((n, folder) => n + folder[field].value, 0);
    }
    return this.items.value.reduce((n, m) => n + Number(m.unread), 0);
  });
  readonly syncing = computed(() => this.account.pending.value.some(job => job.label !== 'Watch' && job.folder === this.path));

  constructor(readonly account: Account, readonly path: string, readonly parent?: Folder) {
    if (account.mailbox && !account.remote && path === 'All Mail') this.messages = account.allMail;
    else if (account.mailbox && !account.remote && path === 'Starred') this.messages = computed(() => account.allMail.value.filter(m => m.star));
    else this.messages = this.items;
  }

  get name() { return this.path.split('/').at(-1)!; }
  get selectable() { return !this.account.remote || !!this.account.remote.find(f => f.path === this.path)?.selectable; }
  setCounts(counts: Counts) { this.counts.value = counts; }

  readonly cached = signal(false);
  private showingLive = false;

  receivePage({ headers, counts, start = 0, cached = false }: HeaderPage) {
    // Never replace a newer in-memory read/flag change with an older disk snapshot.
    if (cached && this.showingLive) return;
    if (!cached) this.showingLive = true;
    const old = this.items.value;
    const last = headers.at(-1);
    let end = start;
    if (!last || old[start]?.validity !== last.validity || start + headers.length >= counts.total) end = old.length;
    else while (end < old.length && old[end].id >= last.id) end++;
    if (end - start === headers.length && headers.every((h, i) => {
      const m = old[start + i];
      return m?.id === h.id && m.validity === h.validity && m.star === h.star && m.unread === h.unread;
    })) {
      this.cached.value = cached || end < old.length;
      this.setCounts(counts);
      return;
    }
    if (start < old.length) this.filtered = undefined;
    const loaded = new Map(old.slice(start, end).filter(m => m.loaded).map(m => [m.id, m]));
    const page = headers.map(h => this.message(h, loaded.get(h.id)));
    batch(() => {
      this.cached.value = cached || (!cached && end < old.length);
      this.setCounts(counts);
      if (start === old.length) old.push(...page);
      else if (end - start === page.length) {
        for (let i = 0; i < page.length; i++) old[start + i] = page[i];
      } else old.splice(start, end - start, ...page);
      this.pageVersion.value++;
    });
  }

  private message(h: Header, cached?: Message): Message {
    const loaded = cached?.validity === h.validity && cached.loaded;
    return { ...h, account: this.account.index, folder: this.path, sent: false, loaded, body: loaded ? cached.body : '',
      htmlText: loaded ? cached.htmlText : undefined };
  }

  setHeaders(headers: readonly Header[]) {
    const old = new Map(this.items.value.map(m => [m.id, m]));
    this.items.value = headers.map(h => this.message(h, old.get(h.id)));
  }

  setContent(content: Content) {
    const rows = this.items.value;
    if (!this.account.remote) {
      this.items.value = rows.map(m => withBody(m, content));
      return;
    }
    const i = remoteIndex(rows, content.id);
    if (i < 0 || rows[i].validity !== content.validity) return;
    rows[i] = withBody(rows[i], content);
    this.filtered = undefined;
    this.pageVersion.value++;
  }

  invalidate() { this.counts.value = undefined; }

  changed(source: Ref, unread: boolean | undefined, original?: Message) {
    const matches = (m: Message) => m.id === source.id && m.validity === source.validity;
    this.filtered = undefined;
    const row = this.items.value.find(matches) ?? original;
    this.items.value = unread === undefined ? this.items.value.filter(m => !matches(m)) :
      this.items.value.map(m => matches(m) ? { ...m, unread } : m);
    const counts = this.counts.value;
    if (counts && row) this.setCounts({
      total: Math.max(0, counts.total - Number(unread === undefined)),
      unseen: Math.max(0, counts.unseen + Number(!!unread) - Number(row.unread)),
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
  readonly revision = signal(0);
  get identity(): Identity | undefined {
    return this.mailbox && this.remote ? { email: this.mailbox.email, provider: this.mailbox.provider } : undefined;
  }
  allPaths() { return Array.from(this.folders.keys()); }
  paths() { return Array.from(this.folders.values()).filter(f => f.selectable).map(f => f.path); }
  extend(paths: string[], remote?: RemoteFolder[]) {
    if (remote && this.remote) this.remote = [...this.remote, ...remote];
    for (const path of paths) this.addPath(path);
    this.revision.value++;
  }
  private readonly folders = new Map<string, Folder>();
  readonly sources: readonly Folder[];
  readonly allMail = computed(() => this.sources.flatMap(f => f.messages.value));
  readonly pending: ReadonlySignal<readonly JobInfo[]>;

  constructor(readonly index: number, readonly name: string, paths: readonly string[],
    jobs: ReadonlySignal<readonly JobInfo[]>, readonly mailbox?: Mailbox, public remote?: readonly RemoteFolder[]) {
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
  private readonly selected = signal<Message | undefined>(undefined);
  readonly results = signal<readonly Message[] | undefined>(undefined);
  get folder(): ReadonlySignal<Folder> { return this.location; }
  readonly filter: ReadonlySignal<string> = this.query;
  readonly visible = computed(() => {
    const q = this.query.value.trim().toLowerCase();
    const folder = this.location.value;
    const hits = this.results.value;
    const rows = q ? (hits ? hits.filter(m => matches(m, q)) : folder.matching(q)) : (hits ?? folder.messages.value);
    return { rows, version: folder.pageVersion.value };
  });
  readonly current = computed(() => {
    const selected = this.selected.value, messages = this.visible.value.rows;
    if (this.location.value.account.remote && !this.results.value) {
      if (!selected) return undefined;
      const row = messages[remoteIndex(messages, selected.id)];
      return row?.validity === selected.validity ? row : undefined;
    }
    const id = selected && keyOf(selected);
    if (this.results.value || messages[0]?.validity) return id === undefined ? undefined : messages.find(m => keyOf(m) === id);
    return id === undefined ? messages[0] : messages.find(m => keyOf(m) === id) ?? messages[0];
  });

  constructor(initial: Folder) { this.location = signal(initial); }

  open(folder: Folder) {
    batch(() => {
      this.location.value = folder;
      this.results.value = undefined;
      this.query.value = '';
      this.selected.value = undefined;
    });
  }

  clearSelection() { this.selected.value = undefined; }

  select(message: Message) {
    batch(() => {
      this.selected.value = message;
      if (message.unread && !message.validity) this.location.value.update(message, { unread: false });
    });
  }

  search(text: string) { this.query.value = text; }
}

export class Mail {
  readonly accounts: Account[];
  private readonly connected = signal<readonly Account[]>([]);
  readonly live: ReadonlySignal<readonly Account[]> = this.connected;
  readonly local: Account;
  readonly fake: boolean;
  readonly protection: Signal<Protection>;
  readonly saved: Identity[];
  readonly preferHtml = signal(false);
  chooseBody(html: boolean) {
    this.preferHtml.value = html;
    void this.bridge.preferHtml(html).catch(e => this.notify(String(e)));
  }

  readonly preferences = signal<Record<string, FolderSettings>>({});
  folderSettings(account: Account) {
    return this.preferences.value[accountKey(account.identity)] ?? folderDefaults(!this.fake && !!account.remote && !!account.find('Inbox')?.selectable);
  }

  readonly rules = signal<Record<string, Archive>>({});
  private serial = 0;
  private preview?: { key: string; id?: number };
  private searchJobs: number[] = [];
  readonly more = signal<Search[]>([]);
  query?: Query;
  readonly searching = computed(() => this.jobs.value.some(j => !j.end && j.label === 'Search'));
  readonly list: MessageList;
  private readonly operations = signal<readonly JobInfo[]>([]);
  readonly jobs: ReadonlySignal<readonly JobInfo[]> = this.operations;
  readonly idleConnections = signal(0);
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
    this.fake = data.fake;
    this.preferHtml.value = !!data.local.preferHtml;
    this.protection = signal(data.protection);
    this.saved = data.saved;
    if (!this.accounts.length) this.loadLocal(data.local);
    this.nextId = data.messages.length;
    for (const m of data.messages.toReversed()) this.accounts[m.account].folder(m.folder).insert(m);
    this.list = new MessageList(this.accounts[0]?.folder('Inbox') ?? this.local.folder('Drafts'));
    this.operations.value = data.jobs;
    bridge.activity(jobs => this.receive(jobs));
    bridge.onMail(update => this.receiveMail(update));
    if (data.protection !== 'locked') this.restore();
  }

  restore() {
    for (const { provider, email } of this.saved) {
      void this.bridge.connect(provider, email, 'RESTORE', false).catch(e => this.notify(String(e)));
    }
  }

  private loadLocal(data: LocalData) {
    this.preferences.value = data.folders ?? {};
    this.rules.value = data.archives;
    this.local.extend(data.paths);
    for (const path of this.local.paths()) this.local.folder(path).setHeaders(data.messages.filter(m => m.folder === path));
  }

  private receiveMail(update: MailUpdate) {
    if ('idle' in update) { this.idleConnections.value = update.idle; return; }
    if ('local' in update) return this.loadLocal(update.local);
    if ('localPath' in update) return this.local.find(update.localPath)?.setContent(update.content);
    if ('changed' in update) {
      const { changed, unread } = update;
      const acc = this.live.value.find(a => accountKey(a.identity) === accountKey(changed.account));
      if (!acc) return;
      const matches = (m: Message) => m.account === acc.index && m.folder === changed.path &&
        m.id === changed.id && m.validity === changed.validity;
      const hits = this.list.results.value;
      acc.find(changed.path)?.changed(changed, unread, hits?.find(matches));
      if (hits) this.list.results.value = unread === undefined ? hits.filter(m => !matches(m)) :
        hits.map(m => matches(m) ? { ...m, unread } : m);
      return;
    }
    const { email, provider } = update;
    const accounts = this.connected.value;
    const previous = accounts.find(a => a.name === email && a.mailbox?.provider === provider);
    if ('added' in update) return previous?.extend(update.added.map(f => f.path), update.added);
    if ('invalidate' in update) {
      const changed = previous?.find(update.invalidate);
      changed?.invalidate();
      if (changed && changed === this.list.folder.value && !this.list.results.value) void this.check(changed);
      return;
    }
    if ('hits' in update) {
      if (!previous || update.serial !== this.serial || !this.list.results.value) return;
      const rows = update.hits.map(h => ({ ...h, account: previous.index, folder: update.path, sent: false, body: '' }));
      const all = [...this.list.results.value, ...rows];
      const stamp = (m: Message) => Date.parse(m.date ?? '') || 0;
      this.list.results.value = all.sort((a, b) => stamp(b) - stamp(a));
      const last = rows.at(-1);
      this.more.value = this.more.value.filter(p => p.account.email !== email || p.account.provider !== provider || p.path !== update.path);
      if (last && update.more) this.more.value = [...this.more.value, { op: 'search', serial: this.serial,
        account: { email, provider }, path: update.path, query: this.query!, older: { uid: last.id, validity: last.validity } }];
      return;
    }
    if ('path' in update) {
      const folder = previous?.find(update.path);
      if ('headers' in update) folder?.receivePage(update);
      else if ('counts' in update && folder) {
        // Watch signatures are compared with prior STATUS replies. A selected
        // mailbox can have a different (and authoritative) visible count.
        if (!('refresh' in update) || folder.total.value === undefined || update.refresh) folder.setCounts(update.counts);
        if (update.refresh && this.list.folder.value === folder && !this.list.results.value) {
          void this.check(folder, 'background');
        }
      }
      if ('content' in update) {
        folder?.setContent(update.content);
        const results = this.list.results.value;
        if (results) this.list.results.value = results.map(m => m.account === previous?.index && m.folder === update.path ?
          withBody(m, update.content) : m);
      }
      return;
    }
    const paths = update.folders.map(folder => folder.path);
    const account = new Account(previous?.index ?? -2 - accounts.length, email, paths, this.jobs,
      { name: email, email, provider, paths }, update.folders);
    this.connected.value = previous ? accounts.map(a => a === previous ? account : a) : [...accounts, account];
    const selected = this.list.folder.value;
    if ((!previous && selected.account === this.local && !this.list.results.value && !this.list.current.value) || selected.account === previous) {
      const target = previous && account.find(selected.path);
      const visible = (path: string) => !this.folderSettings(account).hidden.includes(path);
      const fallback = account.paths().find(visible);
      const initial = target?.selectable && visible(target.path) ? target :
        visible('Inbox') && account.find('Inbox')?.selectable ? account.folder('Inbox') : fallback && account.folder(fallback);
      if (initial) this.open(initial);
    }
    this.notify('Loaded ' + paths.length + ' folders for ' + email);
  }

  private receive(jobs: readonly JobInfo[]) {
    batch(() => {
      this.operations.value = jobs;
      const expanded = this.expanded.value;
      if (expanded !== undefined && !jobs.some(j => j.id === expanded)) this.expanded.value = undefined;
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

  source(message: Message) {
    return (this.live.value.find(a => a.index === message.account) ?? this.local).folder(message.folder);
  }

  ref(message: Message): Ref {
    return { account: this.source(message).account.identity, path: message.folder, id: message.id, validity: message.validity! };
  }

  rule(account: Account) { return this.rules.value[accountKey(account.identity)] ?? defaults(account.identity); }

  change(message: Message, op: 'mark' | 'archive') {
    if (!message.validity) {
      const current = this.list.folder.value;
      if (op === 'mark') current.update(message, { unread: !message.unread });
      else if (current.account.find('Archives')) current.move(message, 'Archives');
      return;
    }
    const source = this.ref(message);
    if (op === 'mark') void this.act({ op, source, unread: !message.unread });
    else if (this.rule(this.source(message).account).mode === 'off') this.notify('Archiving disabled in Archive options');
    else void this.act({ op, source, date: message.date });
  }

  async act(request: Action) {
    try {
      const id = await this.bridge.action(request);
      if (request.op === 'search') {
        if (request.serial !== this.serial) return this.bridge.cancel(id);
        this.searchJobs.push(id);
      }
      if (request.op !== 'localBody') this.show(id);
    } catch (error) { this.notify(String(error)); }
  }

  cancelSearch() {
    this.serial++;
    for (const id of this.searchJobs) this.bridge.cancel(id);
    this.searchJobs = [];
    this.more.value = [];
  }

  search(query: Query, scope: readonly Account[], path?: string) {
    this.cancelPreview();
    this.cancelSearch();
    this.query = query;
    this.list.open(this.list.folder.value);
    this.list.results.value = [];
    for (const account of scope) void this.act({ op: 'search', serial: this.serial, account: account.identity!, path, query });
  }

  nextPage(page: Search) {
    void this.act(page);
  }

  private cancelPreview() {
    const id = this.preview?.id;
    this.preview = undefined;
    if (id !== undefined && this.jobs.value.some(j => j.id === id && !j.end)) this.bridge.cancel(id);
  }

  clearSelection() {
    this.cancelPreview();
    this.list.clearSelection();
  }

  open(folder: Folder) {
    this.cancelPreview();
    this.cancelSearch();
    this.list.open(folder);
    if (folder.account.remote) void this.check(folder);
  }

  async select(message: Message) {
    const key = keyOf(message);
    const current = this.preview;
    if (current?.key === key && (current.id === undefined ||
        this.jobs.value.some(j => j.id === current.id && !j.end))) return;
    this.cancelPreview();
    this.list.select(message);
    if (!message.validity || message.loaded) return;
    const folder = this.source(message);
    if (folder.account === this.local) return this.act({ op: 'localBody', source: this.ref(message) });
    const { mailbox, remote } = folder.account;
    if (!remote || !mailbox) return;
    const preview: { key: string; id?: number } = { key };
    this.preview = preview;
    try {
      const id = await this.bridge.connect(mailbox.provider, mailbox.email, 'BODY', false, folder.path,
        message.id, message.validity);
      // Navigation may precede the acknowledgement from the main process.
      if (this.preview !== preview) return this.bridge.cancel(id);
      preview.id = id;
    } catch (e) {
      if (this.preview !== preview) return;
      this.preview = undefined;
      this.notify(String(e));
    }
  }

  async check(folder: Folder, op: Check = 'sync') {
    const { mailbox, remote } = folder.account;
    if (!mailbox || !folder.selectable) return;
    try {
      if (remote) {
        if (op === 'sync' || op === 'background') {
          await this.bridge.connect(mailbox.provider, mailbox.email, 'HEADERS', false, folder.path, undefined, undefined, op === 'background');
        }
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
