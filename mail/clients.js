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

function outlook(id) {
  if (!/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(id)) {
    throw new Error('Expected a Microsoft application (client) ID.');
  }
  return { client_id: id };
}

/** @returns {Partial<Record<import('./types').Provider, { client_id: string, client_secret?: string }>>} */
function load() {
  if (!fs.existsSync(file)) return {};
  const { gmail, outlook: ms } = JSON.parse(fs.readFileSync(file, 'utf8'));
  const clients = {};
  if (gmail) clients.gmail = google({ installed: gmail });
  if (ms) clients.outlook = outlook(ms.client_id);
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

module.exports = { google, outlook, load, save: clients => writePrivate(file, clients), redirect, saved, remember };
