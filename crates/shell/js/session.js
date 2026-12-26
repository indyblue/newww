// `session`: cookies, `webRequest` and other settings of what pages load.
'use strict';

const EventEmitter = require('events');
const path = require('path');
const ui = native('ui');
const network = require('newww/net');
const main = () => require('newww');

// ---------------------------------------------------------------- cookies

const jar = native('cookies');
const SAME_SITE = ['unspecified', 'no_restriction', 'lax', 'strict'];

class Cookies extends EventEmitter {
  constructor(id) {
    super();
    this.id = id;
    this.once('newListener', () => jar.onChange((cookie, cause, removed) => this.emit('changed', {}, cookie, cause, removed), id));
  }
  async get({ url, domain, ...filter } = {}) {
    if (domain) domain = domain.replace(/^\./, '').toLowerCase();
    const inDomain = (c) => `.${c.domain}`.endsWith(`.${domain}`);
    const wanted = ['name', 'path', 'secure', 'session', 'httpOnly'].filter((k) => filter[k] !== undefined);
    return jar.list(url, this.id).filter((c) => (!domain || inDomain(c)) && wanted.every((k) => c[k] === filter[k]));
  }
  async set({ url, name = '', value = '', domain, path, secure = false, httpOnly = false, expirationDate, sameSite = 'lax' }) {
    if (!SAME_SITE.includes(sameSite)) throw new TypeError(`Invalid sameSite value '${sameSite}'`);
    if (sameSite === 'no_restriction' && !secure) throw new Error('Failed to set cookie: SameSite=None needs a secure cookie');
    jar.set(url, name, value, domain, path, secure, httpOnly, expirationDate, sameSite, this.id);
  }
  async remove(url, name) {
    jar.remove(url, name, this.id);
  }
  async flushStore() {
    jar.flush();
  }
}

// ---------------------------------------------------------------- webRequest

const { EVENTS, policy } = require('newww/request');
/** Those whose handlers answer through a callback. */
const ASKING = ['onBeforeRequest', 'onBeforeSendHeaders', 'onHeadersReceived'];

/** A test for the URL patterns of filters, such as `https://*.example.com/*`. */
function matcher(patterns) {
  const escape = (s) => s.replace(/[.+?^${}()|[\]\\]/g, '\\$&');
  const tests = patterns.map((p) => {
    if (p === '<all_urls>') return /^/;
    const m = /^(\*|[a-z][a-z0-9+.-]*):\/\/([^/]*)(\/.*)?$/i.exec(p);
    if (!m) throw new TypeError(`Invalid url pattern ${p}: Missing scheme separator`);
    const scheme = m[1] === '*' ? '(https?|wss?)' : escape(m[1]);
    const [, sub, host, port] = /^(\*\.)?(.*?)(:(?:\d+|\*))?$/.exec(m[2]);
    const hosts = host === '*' ? '[^/:]*' : `${sub ? '([^/:]*\\.)?' : ''}${escape(host).replace(/\*/g, '[^/:]*')}`;
    return new RegExp(`^${scheme}://${hosts}${port && port !== ':*' ? port : '(:\\d+)?'}${escape(m[3] ?? '/').replace(/\*/g, '.*')}$`, 'i');
  });
  return (url) => tests.some((t) => t.test(url.replace(/#.*/, '')));
}
function requests(id) {
  const handlers = new Map();
  const webRequest = {};
  for (const event of EVENTS) {
    webRequest[event] = (filter, listener) => {
      if (typeof filter === 'function' || filter === null) [filter, listener] = [{}, filter];
      if (listener === null || listener === undefined) handlers.delete(event);
      else {
        if (typeof listener !== 'function') throw new TypeError('Must pass null or a Function');
        const [included, excluded] = [matcher(filter.urls?.length ? filter.urls : ['<all_urls>']), matcher(filter.excludeUrls ?? [])];
        const types = filter.types?.length ? filter.types : null;
        handlers.set(event, { listener, wants: ({ url, resourceType }) => included(url) && !excluded(url) && (!types || types.includes(resourceType)) });
        serve();
      }
      ui.setRequestHandlers(EVENTS.reduce((bits, e, i) => bits | (handlers.has(e) << i), 0), id);
    };
  }
  // Redirects are followed below all this.
  webRequest.onBeforeRedirect = () => {};

  async function ask(event, details) {
    const handler = handlers.get(event);
    if (!handler?.wants(details)) return undefined;
    if (details.uploadData) for (const d of details.uploadData) d.bytes = Buffer.from(d.bytes);
    if (!ASKING.includes(event)) return void handler.listener(details);
    return new Promise((resolve) => handler.listener(details, (answer) => resolve(answer)));
  }
  return { webRequest, ask };
}

/** Answers windows. */
function serve() {
  serve = () => {};
  main().ipcMain.handle('newww:web-request', ({ sender }, event, details) => sender.session._ask(event, { ...details, webContentsId: sender.id, webContents: sender }));
}

// ---------------------------------------------------------------- the session

const ignore = () => {};
class Session extends EventEmitter {
  #path;
  #userAgent;
  #preloads = [];
  constructor(id, folder) {
    super();
    this._id = id;
    this.#path = folder;
    this.cookies = new Cookies(id);
    if (folder) jar.open(path.join(folder, 'cookies.txt'), id);
    const { webRequest, ask } = requests(id);
    this.webRequest = webRequest;
    this._ask = ask;
    this._network = id ? network.network(id, this) : network;
    this._policy = policy({
      userAgent: () => this.getUserAgent(),
      partition: id,
      cookies: ({ credentials }) => credentials !== 'omit',
      handlers: () => ui.requestHandlers(id),
      ask,
    });
  }
  get protocol() {
    return this._network.protocol;
  }
  get storagePath() {
    return this._id ? this.#path : main().app.getPath('sessionData');
  }
  get _folder() {
    return this.storagePath && path.resolve(this.storagePath, 'Local Storage');
  }
  fetch(input, options) {
    return this._network.net.fetch(input, options);
  }
  getStoragePath() {
    return this.storagePath;
  }
  isPersistent() {
    return this.storagePath !== null;
  }
  getUserAgent() {
    return this.#userAgent ?? ui.userAgent();
  }
  /** For windows opened from now on. */
  setUserAgent(userAgent) {
    this.#userAgent = String(userAgent);
  }
  flushStorageData() {
    jar.flush();
  }
  /** They run in windows opened from now on, before the window's own. Those for service workers never do. */
  registerPreloadScript({ type, id = require('crypto').randomUUID(), filePath }) {
    if (!path.isAbsolute(filePath)) throw new Error(`Preload script must have absolute path: ${filePath}`);
    if (this.#preloads.some((p) => p.id === id)) throw new Error(`Cannot register preload script with existing ID '${id}'`);
    if (type === 'frame') this.#preloads.push({ id, type, filePath });
    return id;
  }
  unregisterPreloadScript(id) {
    const i = this.#preloads.findIndex((p) => p.id === id);
    if (i < 0) throw new Error(`Cannot unregister preload script with non-existing ID '${id}'`);
    this.#preloads.splice(i, 1);
  }
  getPreloadScripts() {
    return this.#preloads.map((p) => ({ ...p }));
  }
  setPreloads(files) {
    this.#preloads.length = 0;
    for (const filePath of files) this.registerPreloadScript({ type: 'frame', filePath });
  }
  getPreloads() {
    return this.#preloads.map((p) => p.filePath);
  }
  async clearStorageData({ origin, storages } = {}) {
    const has = (name) => !storages?.length || storages.includes(name);
    const site = origin == null ? undefined : new URL(origin).origin;
    if (has('cookies') && site !== 'null') {
      jar.clear(site, this._id);
      jar.flush();
    }
    ui.clearStorage(this._folder, this._id, site, has('localstorage'), has('indexdb') || has('indexeddb'));
  }
  clearData({ dataTypes, origins } = {}) {
    const storages = dataTypes?.map((t) => ({ localStorage: 'localstorage', indexedDB: 'indexdb' })[t] ?? t);
    return Promise.all((origins ?? [undefined]).map((origin) => this.clearStorageData({ origin, storages }))).then(ignore);
  }
  // Nothing is cached.
  async clearCache() {}
  async clearCodeCaches() {}
  async clearHostResolverCache() {}
  async clearAuthCache() {}
  async getCacheSize() {
    return 0;
  }
  async setProxy({ mode, proxyRules, pacScript } = {}) {
    if (proxyRules || pacScript || !['direct', 'system', undefined].includes(mode)) throw new Error('Proxies are not supported');
  }
  async resolveProxy() {
    return 'DIRECT';
  }
  async closeAllConnections() {}
  setDownloadPath(dir) {
    this.downloadPath = dir;
  }
  downloadURL(url, options) {
    require('newww/downloads').download(null, url, options, this);
  }
  // Pages have no permissions to ask for, and certificates are always checked.
  setPermissionRequestHandler() {}
  setPermissionCheckHandler() {}
  setDevicePermissionHandler() {}
  setDisplayMediaRequestHandler() {}
  setCertificateVerifyProc() {}
  setBluetoothPairingHandler() {}
  setUSBProtectedClassesHandler() {}
  setSSLConfig() {}
  allowNTLMCredentialsForDomains() {}
  // There is no spelling checker.
  setSpellCheckerEnabled() {}
  setSpellCheckerLanguages() {}
  setSpellCheckerDictionaryDownloadURL() {}
  isSpellCheckerEnabled() {
    return false;
  }
  getSpellCheckerLanguages() {
    return [];
  }
  spellCheckerEnabled = false;
  availableSpellCheckerLanguages = [];
  addWordToSpellCheckerDictionary() {
    return false;
  }
  removeWordFromSpellCheckerDictionary() {
    return false;
  }
  async listWordsInSpellCheckerDictionary() {
    return [];
  }
  setCodeCachePath() {}
  async clearSharedDictionaryCache() {}
  async forceReloadProxyConfig() {}
  preconnect() {}
  resolveHost(host) {
    return main().net.resolveHost(host);
  }
  // Extensions are not supported: there never are any.
  extensions = Object.assign(new EventEmitter(), {
    getAllExtensions: () => [],
    getExtension: () => null,
    removeExtension() {},
    loadExtension: () => Promise.reject(new Error('Extensions are not supported by newww')),
  });
  getAllExtensions() {
    return [];
  }
  getExtension() {
    return null;
  }
  removeExtension() {}
  loadExtension() {
    return this.extensions.loadExtension();
  }
  serviceWorkers = Object.assign(new EventEmitter(), { getAllRunning: () => ({}), getInfoFromVersionID: () => undefined });
  get netLog() {
    return main().netLog;
  }
}

const defaultSession = new Session(0);
const sessions = new Map();
function getSession(key, folder) {
  if (!sessions.has(key)) sessions.set(key, new Session(sessions.size + 1, folder));
  return sessions.get(key);
}
const session = {
  defaultSession,
  fromPartition(partition = '') {
    if (typeof partition !== 'string') throw new TypeError('Expected a partition name');
    if (!partition) return defaultSession;
    if (!partition.startsWith('persist:')) return getSession('memory:' + partition, null);
    const name = partition.slice(8);
    if (!name || name === '.' || name === '..') throw new Error('Invalid persistent partition name');
    return session.fromPath(path.join(defaultSession.storagePath, 'Partitions', encodeURIComponent(name)));
  },
  fromPath(folder) {
    if (!path.isAbsolute(folder)) throw new Error('Expected an absolute session path');
    folder = path.resolve(folder);
    if (folder === path.resolve(defaultSession.storagePath)) return defaultSession;
    return getSession(folder, folder);
  },
};

module.exports = { session };
