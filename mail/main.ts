import { app, BrowserWindow, ipcMain, shell, dialog, screen } from 'newww';
import fs from 'node:fs';
import path from 'node:path';
import { LocalStore } from './local.ts';
import { perform } from './operations.ts';
import { accountKey } from './archive.ts';
import { defaults as folderDefaults, limits, liveSlots, watchFolders, waitForCheck, type CheckState } from './watch.ts';
import { Jobs, type Step } from './jobs.ts';
import { MailboxChanged } from './read.ts';
import { HeaderIndex, indexFile } from './header-index.ts';
import { check, ReadConnections } from './protocol.ts';
import { Credentials } from './credentials.ts';
import { legacySignIn } from './keyring.ts';
import type { Action, Archive, FolderSettings, Identity, DemoRequest, MailBridge, MailUpdate, Provider, RemoteFolder } from './types';
import clients from './clients.js';
import oauth from './oauth.js';

const { load, save, google, outlook } = clients;
const demo: typeof import('./demo.js') | undefined = process.argv.includes('--demo') ? require('./demo.js') : undefined;
const fake: typeof import('./fake.js') | undefined = process.argv.includes('--fake-imap') ? require('./fake.js') : undefined;
const local = new LocalStore(path.join(clients.privateDir, fake ? 'fake-local' : demo ? 'demo-local' : 'local'));
const credentials = new Credentials(clients.privateDir);
let win: BrowserWindow | null;
const jobs: Jobs = new Jobs(() => win?.webContents.send('activity', jobs.snapshot()));
const reads = fake || demo ? undefined : new ReadConnections(idle => publish({ idle }));
const sessions = new Map<string, { refresh?: string }>();
const listings = new Map<string, readonly RemoteFolder[]>();
const email = /^[^\s@<>\x00-\x1f]+@[^\s@<>\x00-\x1f]+\.[^\s@<>\x00-\x1f]+$/;
const valid = (value: string) => typeof value === 'string' && value.length <= 254 && email.test(value);

ipcMain.handle('start', (): Awaited<ReturnType<MailBridge['start']>> => ({
  accounts: demo?.accounts ?? [], messages: demo ? require('./messages.ts').sampleMail : [],
  protection: fake || demo ? 'standard' : credentials.state,
  local: local.data, fake: !!fake, saved: fake ? fake.accounts : demo ? [] : clients.saved(), jobs: jobs.snapshot(),
}));
ipcMain.handle('password', (_, { current, next }: { current: string; next?: string }) => {
  if (fake || demo) throw new Error('Sign-in settings are unavailable in fixture mode.');
  return credentials.password(current, next);
});
ipcMain.on('cancel', (_, id) => {
  jobs.cancel(id);
  if (id === 'all') reads?.clear();
});
if (demo) ipcMain.handle('demo', (_, index: number, request: DemoRequest) => {
  const { accounts, simulate, delivery } = demo;
  if (!Number.isInteger(index) || !accounts[index]) throw new Error('Unknown account');
  const account = accounts[index];
  const { op } = request;
  if (op === 'send') {
    const { message } = request;
    if (!valid(message.email) || typeof message.subject !== 'string' || typeof message.body !== 'string') {
      throw new Error('Invalid message');
    }
    return jobs.add(account.name, 'SMTP delivery', step => check(account, 'SMTP', 'demo', step, delivery(account, message)));
  }
  const { folder } = request;
  if (!['sync', 'background', 'stall', 'smtp'].includes(op) || !account.paths.includes(folder)) {
    throw new Error('Invalid operation or folder');
  }
  const protocol = op === 'smtp' ? 'SMTP' : 'IMAP';
  const label = op === 'stall' ? 'IMAP stall' : protocol + ' check';
  return jobs.add(account.name, label,
    step => check(account, protocol, 'demo', step, simulate(op === 'stall', request), { folder }),
    { background: op === 'background', key: op, folder: protocol === 'IMAP' ? folder : undefined });
});

ipcMain.handle('registration', () => {
  const app = fake ? {} : load();
  return { gmail: !!app.gmail, outlook: !!app.outlook, addresses: {
    gmail: Object.keys(app.personal ?? {}), outlook: Object.keys(app.work ?? {}),
  } };
});
ipcMain.handle('import-client', async (_, provider: Provider, id: string) => {
  if (fake) throw new Error('Offline fixture mode');
  let client;
  if (provider === 'gmail') {
    clients.personalAddress(id);
    const { canceled, filePaths } = await dialog.showOpenDialog(win!, {
      title: 'Import Google Desktop app credentials', filters: [{ name: 'Google client', extensions: ['json'] }],
      properties: ['openFile'],
    });
    if (canceled) return;
    const text = await fs.promises.readFile(filePaths[0], 'utf8');
    let json;
    try { json = JSON.parse(text); }
    catch { throw new Error('Expected a Google Desktop app JSON file.'); }
    client = google(json);
    const app = load();
    if (app.personal?.[id.toLowerCase()]) throw new Error('Client already registered for this address.');
    clients.addPersonal(app, id, client);
    return save(app);
  } else if (provider === 'outlook') client = outlook(id);
  else throw new Error('Unsupported provider');
  const app = load();
  if (app[provider]) throw new Error('Already registered. Use the setup script to replace this client.');
  save({ ...app, [provider]: client });
});
function publish(update: MailUpdate) {
  if ('changed' in update && update.changed.account) jobs.invalidateIndex(update.changed.account.email, update.changed.path);
  if ('invalidate' in update) jobs.invalidateIndex(update.email, update.invalidate);
  if ('added' in update) {
    const key = accountKey(update);
    listings.set(key, [...(listings.get(key) ?? []), ...update.added]);
  }
  win?.webContents.send('mail', update);
}

async function authorize(account: Identity, step: Step, reset = false, restore = false) {
  const { provider, email: address } = account;
  if (fake) return { token: 'fixture', work: false, transport: fake.transport(address), store: async () => {} };
  const protection = credentials.state;
  if (protection === 'unavailable') throw new Error('Cannot read the sign-in key. Restore both login files from the same backup.');
  if (protection === 'locked') throw new Error('Unlock saved sign-ins first.');
  const client = clients.forAccount(load(), account);
  if (!client) throw new Error('Register the desktop client first.');
  const key = provider + ':' + client.client_id + ':' + address;
  if (reset || !sessions.has(key)) sessions.set(key, {});
  const session = sessions.get(key)!;
  const remembered = clients.saved().some(a => a.email === address && a.provider === provider);
  let migrated = false;
  if (!reset && !session.refresh && remembered) {
    session.refresh = credentials.get(key);
    if (!session.refresh && restore) {
      session.refresh = await step('Check for a previous desktop sign-in', signal => legacySignIn(key, signal), 5000);
      migrated = !!session.refresh;
    }
  }
  if (restore && !session.refresh) throw new Error('No saved sign-in. Add this account again to sign in.');
  const previous = session.refresh;
  const token = await oauth.access(account, client, session, step, (url: string) => shell.openExternal(url));
  const store = async () => {
    if (!session.refresh) throw new Error('No refresh token. Sign in again for this address.');
    await step('Save encrypted sign-in in profile', async () => credentials.save(key, session.refresh!));
  };
  if (migrated || (remembered && previous && previous !== session.refresh)) await store();
  return { token, store, transport: undefined, work: 'tenant' in client };
}

const watchers = new Map<string, Set<number>>();
function watchAccount(account: Identity) {
  const key = accountKey(account);
  for (const id of watchers.get(key) ?? []) jobs.cancel(id);
  const ids = new Set<number>();
  watchers.set(key, ids);
  const all = (listings.get(key) ?? []).filter(f => f.selectable);
  const settings = local.data.folders?.[key] ?? folderDefaults(!fake && all.some(f => f.path === 'Inbox'));
  const live = settings.live.map(p => all.find(f => f.path === p)).filter((f): f is RemoteFolder => !!f);
  const poll = all.filter(f => settings.poll.includes(f.path));
  const liveLimit = liveSlots({ ...settings, live: live.map(f => f.path), poll: poll.map(f => f.path) });
  const polling = [...live.slice(liveLimit), ...poll];
  for (const [index, folder] of live.slice(0, liveLimit).entries()) {
    startWatch(account, ids, [folder], index, folder.path);
  }
  if (polling.length) startWatch(account, ids, polling, Math.min(live.length, liveLimit));
}

function startWatch(account: Identity, ids: Set<number>, folders: RemoteFolder[], slot: number, live?: string) {
  const key = accountKey(account);
  const state: CheckState = { previous: new Map(), polling: false };
  let failures = 0;
  function schedule(delay: number) {
    if (!win || watchers.get(key) !== ids) return;
    const id = jobs.add(account.email, 'Watch', async step => {
      if (delay) await waitForCheck(step, delay, failures ? 'Reconnect in ' + delay / 1000 + ' s' :
        state.polling ? 'Checking every minute' : 'Starting watch');
      const { token, transport } = await authorize(account, step, false, true);
      return check(account, 'IMAP', token, step, transport, {
        run: (command, wire) => watchFolders(command, wire, step, state, folders, live, (path, counts, refresh) =>
          publish({ ...account, path, counts, refresh })),
      });
    }, { watch: true, key: 'watch:' + key + ':' + slot, folder: live ?? (folders.length === 1 ? folders[0].path : folders.length + ' folders'), finished(job) {
      if (!ids.delete(job.id)) return;
      if (job.state === 'Cancelled' || !win) return;
      failures = job.state === 'Done' ? 0 : failures + 1;
      if (failures >= 4 || /rejected|sign in|OAuth|no saved/i.test(job.detail ?? '')) return;
      schedule(failures ? 5000 * 2 ** (failures - 1) : 500);
    } });
    ids.add(id);
  }
  schedule(1500 + 800 * slot);
}

ipcMain.handle('prefer-html', (_, value: boolean) => local.preferHtml(value === true));

ipcMain.handle('folders', (_, account: Identity | undefined, settings: FolderSettings) => {
  const remote = account && listings.get(accountKey(account));
  if (account && !remote) throw new Error('Account unavailable');
  const paths = remote ? remote.map(f => f.path) : local.data.paths;
  const selectable = new Set(remote?.filter(f => f.selectable).map(f => f.path));
  if (!limits.includes(settings.limit) || !Array.isArray(settings.hidden) || !Array.isArray(settings.poll) || !Array.isArray(settings.live) ||
      settings.hidden.some(p => typeof p !== 'string' || !paths.some(path => path === p || path.startsWith(p + '/'))) ||
      settings.poll.some(p => !selectable.has(p)) ||
      settings.live.some(p => !selectable.has(p) || settings.poll.includes(p)) ||
      new Set(settings.live).size !== settings.live.length) {
    throw new Error('Invalid folder selection');
  }
  local.configureFolders(account, { limit: settings.limit, hidden: settings.hidden, live: settings.live, poll: settings.poll });
  publish({ local: local.data });
  if (account) watchAccount(account);
});

ipcMain.handle('preferences', (_, account: Identity | undefined, rule: Archive) => {
  local.configure(account, rule);
  publish({ local: local.data });
});

ipcMain.handle('action', (_, request: Action) => {
  const search = request.op === 'search';
  const account = search ? request.account : request.source.account ?? (request.op === 'copy' ? request.target.account : undefined);
  const label = { search: 'Search', mark: 'Mark', archive: 'Archive', copy: 'Copy', localBody: 'Read' }[request.op];
  return jobs.add(account?.email ?? 'Local Folders', label, step =>
    perform(request, local, step, async (identity, run) => {
      if (!search) reads?.drop(accountKey(identity));
      const folders = listings.get(accountKey(identity));
      if (!folders) throw new Error('Account unavailable. Reconnect first.');
      const { token, transport } = await authorize(identity, step);
      return check(identity, 'IMAP', token, step, transport, { run: command => run(command, folders) });
    }, publish), { search, key: request.op === 'localBody' ? 'localBody:' + request.source.id : undefined,
      folder: search ? undefined : request.source.path });
});

const headerDir = clients.privateDir + '/headers';

function indexFolder(account: Identity, folder: RemoteFolder, background: boolean) {
  const file = fake ? undefined : indexFile(headerDir, account, folder.wire);
  async function sync(step: Step) {
    const index = new HeaderIndex(file, page => publish({ ...account, path: folder.path, ...page }));
    await index.restore(step);
    const { token, transport } = await authorize(account, step);
    const result = await check(account, 'IMAP', token, step, transport, {
      reads, folder: folder.wire, cached: index.cached, point: index.point,
      headers: (headers, counts) => index.page(headers, counts),
    });
    await index.commit(step);
    return result;
  }
  return jobs.add(account.email, 'HEADERS', async step => {
    try { return await sync(step); }
    catch (error) {
      if (!(error instanceof MailboxChanged)) throw error;
      await waitForCheck(step, 250, 'Mailbox changed · rechecking saved pages');
      return sync(step);
    }
  }, {
    index: true, background, key: account.provider + 'HEADERS', folder: folder.path,
    onCancel() { if (win && file) HeaderIndex.pause(file); },
  });
}

ipcMain.handle('connect', (_, ...args: Parameters<MailBridge['connect']>) => {
  const [provider, address, protocol, reset, path, uid, validity, background] = args;
  if (!['gmail', 'outlook'].includes(provider) || !valid(address) ||
      !['IMAP', 'SMTP', 'LIST', 'RESTORE', 'HEADERS', 'BODY'].includes(protocol)) {
    throw new Error('Check the provider and email address.');
  }
  const account = { provider, email: address };
  const key = accountKey(account);
  const folder = listings.get(key)?.find(f => f.path === path && f.selectable);
  if ((path !== undefined || protocol === 'HEADERS' || protocol === 'BODY') && !folder) {
    throw new Error('Refresh the account folder list first.');
  }
  if (protocol === 'BODY' && (!uid || !validity || !Number.isSafeInteger(uid) || !Number.isSafeInteger(validity) ||
      uid < 1 || validity < 1)) throw new Error('Invalid message identifier.');
  if (protocol === 'HEADERS') return indexFolder(account, folder!, background === true);
  const list = protocol === 'LIST' || protocol === 'RESTORE';
  return jobs.add(address, protocol, async step => {
    if (protocol !== 'BODY') reads?.drop(key);
    const { token, store, transport, work } = await authorize(account, step, reset, protocol === 'RESTORE');
    if (list) {
      const result = await check(account, 'IMAP', token, step, transport, { reads, list(folders) {
        listings.set(key, folders);
        publish({ ...account, folders });
      } });
      if (protocol === 'LIST' && !fake) {
        await store();
        clients.remember(account);
      }
      watchAccount(account);
      if (!fake && protocol === 'RESTORE') {
        const hidden = local.data.folders?.[key]?.hidden ?? [];
        for (const f of listings.get(key) ?? []) {
          if (!f.selectable || hidden.some(p => p === f.path || f.path.startsWith(p + '/'))) continue;
          if (HeaderIndex.pending(indexFile(headerDir, account, f.wire))) indexFolder(account, f, true);
        }
      }
      return result;
    }
    if (protocol === 'BODY') {
      return check(account, 'IMAP', token, step, transport, {
        reads, folder: folder!.wire, body: { uid: uid!, validity: validity!, publish: content => publish({ ...account, path: path!, content }) },
      });
    }
    return check(account, protocol, token, step, transport, {
      work, folder: folder?.wire, counts: counts => publish({ ...account, path: path ?? 'Inbox', counts }),
    });
  }, { key: provider + protocol + (uid ? ':' + validity + ':' + uid : ''), folder: path ?? (protocol === 'IMAP' ? 'Inbox' : undefined) });
});

app.whenReady().then(() => {
  const { width, height } = screen.getPrimaryDisplay().workAreaSize;
  win = new BrowserWindow({
    width: Math.min(1320, width - 40), height: Math.min(960, height - 90), minWidth: 1000, minHeight: 680,
    title: 'fire-chicken', backgroundColor: '#222328',
    webPreferences: { preload: path.join(import.meta.dirname, 'preload.ts') },
  });
  win.setMenu(null);
  win.on('closed', () => {
    win = null;
    jobs.cancel('all');
    reads?.clear();
    app.quit();
  });
  win.loadFile('index.html');
});
