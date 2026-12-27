import { app, BrowserWindow, ipcMain, shell, dialog } from 'newww';
import fs from 'node:fs';
import path from 'node:path';
import { Jobs } from './jobs.ts';
import { check } from './protocol.ts';
import { keyring } from './keyring.ts';
import type { DemoRequest, MailBridge, MailUpdate, Provider, RemoteFolder } from './types';
import clients from './clients.js';
import oauth from './oauth.js';

const { load, save, google, outlook } = clients;
const demo: typeof import('./demo.js') | undefined = process.argv.includes('--demo') ? require('./demo.js') : undefined;
let win: BrowserWindow | null;
const jobs: Jobs = new Jobs(() => win?.webContents.send('activity', jobs.snapshot()));
const sessions = new Map<string, { refresh?: string }>();
const listings = new Map<string, readonly RemoteFolder[]>();
const email = /^[^\s@<>\x00-\x1f]+@[^\s@<>\x00-\x1f]+\.[^\s@<>\x00-\x1f]+$/;
const valid = (value: string) => typeof value === 'string' && value.length <= 254 && email.test(value);

ipcMain.handle('start', (): Awaited<ReturnType<MailBridge['start']>> => ({
  accounts: demo?.accounts ?? [], messages: demo ? require('./messages.ts').sampleMail : [],
  saved: demo ? [] : clients.saved(), jobs: jobs.snapshot(),
}));
ipcMain.on('cancel', (_, id) => jobs.cancel(id));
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

ipcMain.handle('registration', () => Object.keys(load()));
ipcMain.handle('import-client', async (_, provider: Provider, id: string) => {
  let client;
  if (provider === 'gmail') {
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
  } else if (provider === 'outlook') client = outlook(id);
  else throw new Error('Unsupported provider');
  const clients = load();
  if (clients[provider]) throw new Error('Already registered. Use the setup script to replace this client.');
  save({ ...clients, [provider]: client });
});
ipcMain.handle('connect', (_, ...args: Parameters<MailBridge['connect']>) => {
  const [provider, address, protocol, reset, path, uid, validity] = args;
  if (!['gmail', 'outlook'].includes(provider) || !valid(address) ||
      !['IMAP', 'SMTP', 'LIST', 'RESTORE', 'HEADERS', 'BODY'].includes(protocol)) {
    throw new Error('Check the provider and email address.');
  }
  const client = load()[provider];
  if (!client) throw new Error('Register the desktop client first.');
  const account = { provider, email: address };
  const key = provider + ':' + client.client_id + ':' + address;
  const publish = (update: MailUpdate) => win?.webContents.send('mail', update);
  const folder = listings.get(key)?.find(f => f.path === path && f.selectable);
  if ((path !== undefined || protocol === 'HEADERS' || protocol === 'BODY') && !folder) {
    throw new Error('Refresh the account folder list first.');
  }
  if (protocol === 'BODY' && (!uid || !validity || !Number.isSafeInteger(uid) || !Number.isSafeInteger(validity) ||
      uid < 1 || validity < 1)) throw new Error('Invalid message identifier.');
  const list = protocol === 'LIST' || protocol === 'RESTORE';
  return jobs.add(address, protocol, async step => {
    if (reset || !sessions.has(key)) sessions.set(key, {});
    const session = sessions.get(key)!;
    if (!reset && !session.refresh && clients.saved().some(a => a.email === address && a.provider === provider)) {
      session.refresh = await step('Look up sign-in in desktop keyring', signal => keyring(key, signal), 5000);
    }
    if (protocol === 'RESTORE' && !session.refresh) throw new Error('Session ended. Add this account again to sign in.');
    const previous = session.refresh;
    const token = await oauth.access(account, client, session, step, (url: string) => shell.openExternal(url));
    const store = async () => {
      if (!session.refresh) throw new Error('No refresh token. Sign in again for this address.');
      await step('Save sign-in until desktop logout', signal => keyring(key, signal, session.refresh), 5000);
    };
    if (previous && previous !== session.refresh) await store();
    if (list) {
      const result = await check(account, 'IMAP', token, step, undefined, { list(folders) {
        listings.set(key, folders);
        publish({ ...account, folders });
      } });
      if (protocol === 'LIST') {
        await store();
        clients.remember(account);
      }
      return result;
    }
    if (protocol === 'HEADERS') {
      return check(account, 'IMAP', token, step, undefined, {
        folder: folder!.wire, headers: (headers, counts) => publish({ ...account, path: path!, headers, counts }),
      });
    }
    if (protocol === 'BODY') {
      return check(account, 'IMAP', token, step, undefined, {
        folder: folder!.wire, body: { uid: uid!, validity: validity!, publish: content => publish({ ...account, path: path!, content }) },
      });
    }
    return check(account, protocol, token, step, undefined, {
      folder: folder?.wire, counts: counts => publish({ ...account, path: path ?? 'Inbox', counts }),
    });
  }, { key: provider + protocol + (uid ?? ''), folder: path ?? (protocol === 'IMAP' ? 'Inbox' : undefined) });
});

app.whenReady().then(() => {
  win = new BrowserWindow({
    width: 1320, height: 960, minWidth: 1000, minHeight: 680,
    title: 'fire-chicken', backgroundColor: '#222328',
    webPreferences: { preload: path.join(import.meta.dirname, 'preload.ts') },
  });
  win.setMenu(null);
  win.on('closed', () => {
    win = null;
    jobs.cancel('all');
    app.quit();
  });
  win.loadFile('index.html');
});
