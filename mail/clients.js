const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const privateDir = path.join(__dirname, '.private');
const file = path.join(privateDir, 'clients.json');
const redirect = 'http://localhost/callback';

function google(json) {
  const { client_id, client_secret } = json?.installed ?? {};
  if (!/^[a-z0-9-]+\.apps\.googleusercontent\.com$/i.test(client_id) ||
      typeof client_secret !== 'string' || !client_secret.trim()) {
    throw new Error('Expected a Google Desktop app JSON download with its client secret.');
  }
  return { client_id, client_secret };
}

const guid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i;
function outlook(id) {
  if (!guid.test(id)) {
    throw new Error('Expected a Microsoft application (client) ID.');
  }
  return { client_id: id };
}

/** @typedef {{ gmail?: ReturnType<typeof google>, outlook?: ReturnType<typeof outlook>, personal?: Record<string, ReturnType<typeof google>>, work?: Record<string, {client_id: string, tenant: string}> }} Clients */

/** @param {Clients} clients */
function addWork(clients, address, id, tenant) {
  if (!guid.test(tenant)) throw new Error('Expected a Microsoft directory (tenant) ID.');
  const email = personalAddress(address);
  clients.work = { ...clients.work, [email]: { ...outlook(id), tenant } };
}

/** @param {Clients} clients @param {import('./types').Identity} account */
function forAccount(clients, account) {
  if (account.provider === 'outlook') return clients.work?.[account.email.toLowerCase()] ?? clients.outlook;
  return clients.personal?.[account.email.toLowerCase()] ?? clients.gmail;
}

function personalAddress(email) {
  if (typeof email !== 'string' || email.length > 254 || !/^[^\s@<>\x00-\x1f]+@[^\s@<>\x00-\x1f]+\.[^\s@<>\x00-\x1f]+$/.test(email)) {
    throw new Error('Enter the primary mailbox address for this client.');
  }
  return email.toLowerCase();
}

/** @param {Clients} clients @param {string} address @param {ReturnType<typeof google>} client */
function addPersonal(clients, address, client) {
  const email = personalAddress(address);
  if (Object.entries(clients.personal ?? {}).some(([a, c]) => a !== email && c.client_id === client.client_id)) {
    throw new Error('This Personal client is already assigned to another address.');
  }
  clients.personal = { ...clients.personal, [email]: client };
}

/** @returns {Clients} */
function load() {
  if (!fs.existsSync(file)) return {};
  const { gmail, outlook: ms, personal, work } = JSON.parse(fs.readFileSync(file, 'utf8'));
  /** @type {Clients} */
  const clients = {};
  if (gmail) clients.gmail = google({ installed: gmail });
  for (const [address, installed] of Object.entries(personal ?? {})) addPersonal(clients, address, google({ installed }));
  if (ms) clients.outlook = outlook(ms.client_id);
  for (const [address, client] of Object.entries(work ?? {})) addWork(clients, address, client.client_id, client.tenant);
  return clients;
}

function writePrivate(file, value) {
  fs.mkdirSync(privateDir, { recursive: true, mode: 0o700 });
  const temp = file + '.' + crypto.randomBytes(8).toString('hex');
  fs.writeFileSync(temp, JSON.stringify(value), { flag: 'wx', mode: 0o600 });
  fs.renameSync(temp, file);
}

const addresses = path.join(privateDir, 'accounts.json');
/** @returns {import('./types').Identity[]} */
function saved() {
  return fs.existsSync(addresses) ? JSON.parse(fs.readFileSync(addresses, 'utf8')) : [];
}
/** @param {import('./types').Identity} account */
function remember(account) {
  const list = saved();
  if (!list.some(a => a.email === account.email && a.provider === account.provider)) {
    writePrivate(addresses, [...list, account]);
  }
}

module.exports = { privateDir, forAccount, addPersonal, addWork, personalAddress, google, outlook, load, save: clients => writePrivate(file, clients), redirect, saved, remember };
