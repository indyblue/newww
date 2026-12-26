// The `newww` module of the main process (also available as `electron`).
'use strict';

// First, because it starts the UI thread, which connects to the display while the rest here loads.
const ui = native('ui');
const EventEmitter = require('events');
const path = require('path');
const fs = require('fs');
const os = require('os');
const { protocol, net } = require('newww/net');
process._become('browser');

// ---------------------------------------------------------------- app

const info = ui.appInfo(); // { path, name, version, packaged, headless, locale }
let ready = false;
let quitting = false;
let exiting = false;
let relaunch;
let customPaths = {};
let readyResolve;
const readyPromise = new Promise((r) => (readyResolve = r));

const printing = () => require('newww/print');
const xdg = (name, fallback) => process.env[name] || path.join(os.homedir(), fallback);

class App extends EventEmitter {
  name = info.name;
  isPackaged = info.packaged;
  whenReady() {
    return readyPromise;
  }
  isReady() {
    return ready;
  }
  getName() {
    return this.name;
  }
  setName(name) {
    this.name = String(name);
  }
  getVersion() {
    return info.version;
  }
  getAppPath() {
    return info.path;
  }
  getLocale() {
    return info.locale;
  }
  getPath(name) {
    if (customPaths[name]) {
      if (name === 'userData') fs.mkdirSync(customPaths[name], { recursive: true });
      return customPaths[name];
    }
    const home = os.homedir();
    switch (name) {
      case 'home':
        return home;
      case 'appData':
        return xdg('XDG_CONFIG_HOME', '.config');
      case 'sessionData':
        return this.getPath('userData');
      case 'userData': {
        const dir = path.join(this.getPath('appData'), this.name);
        fs.mkdirSync(dir, { recursive: true });
        return dir;
      }
      case 'logs':
        return path.join(this.getPath('userData'), 'logs');
      case 'temp':
        return os.tmpdir();
      case 'exe':
        return process.execPath;
      case 'desktop':
      case 'documents':
      case 'downloads':
      case 'music':
      case 'pictures':
      case 'videos':
        return path.join(home, name[0].toUpperCase() + name.slice(1));
      default:
        throw new Error(`Failed to get '${name}' path`);
    }
  }
  setPath(name, dir) {
    customPaths[name] = String(dir);
  }
  // `app` instead of `this`, as in `click: app.quit`.
  quit() {
    if (quitting) return;
    if (!emitCancelable(app, 'before-quit')) return;
    quitting = true;
    for (const w of [...windows.values()]) w.isDestroyed() || w._internal ? w.destroy() : w.close();
    // The last one to close goes on, unless a window or its page vetoes.
    if (!windows.size) finishQuit();
  }
  /** Starts the app again once it has quit. */
  relaunch({ args = info.args, execPath = process.execPath } = {}) {
    relaunch = [execPath, args.map(String)];
  }
  exit(code = 0) {
    // The last window must not make the app quit with another code.
    quitting = exiting = true;
    for (const w of [...windows.values()]) w.destroy();
    app.emit('quit', {}, code);
    if (relaunch) ui.relaunch(...relaunch);
    ui.quit();
    process.exit(code);
  }
  focus() {
    BrowserWindow.getAllWindows()[0]?.focus();
  }
  /** False if the app runs already; that run then gets `second-instance` with our arguments. */
  requestSingleInstanceLock(data) {
    return (this._locked = ui.lock(this.getPath('userData'), JSON.stringify([process.argv, process.cwd(), data ?? null])));
  }
  hasSingleInstanceLock() {
    return this._locked === true;
  }
  releaseSingleInstanceLock() {
    this._locked = false;
    ui.unlock();
  }
  getSystemLocale() {
    return this.getLocale();
  }
  getPreferredSystemLanguages() {
    return [this.getLocale()];
  }
  #autostart() {
    return path.join(this.getPath('appData'), 'autostart', `${this.name}.desktop`);
  }
  /** Only for packaged apps, which have a program of their own to start. */
  setLoginItemSettings({ openAtLogin, args = [] }) {
    if (!info.packaged) return;
    const file = this.#autostart();
    if (!openAtLogin) return fs.rmSync(file, { force: true });
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const command = [process.execPath, ...args].map((a) => `"${String(a).replace(/["`$\\]/g, '\\$&')}"`).join(' ');
    fs.writeFileSync(file, `[Desktop Entry]\nType=Application\nName=${this.name}\nExec=${command}\n`);
  }
  getLoginItemSettings() {
    return { openAtLogin: fs.existsSync(this.#autostart()) };
  }
  setAboutPanelOptions(options) {
    this._about = options;
  }
  showAboutPanel() {
    const { applicationName = this.name, applicationVersion = this.getVersion(), copyright, credits } = this._about ?? {};
    dialog.showMessageBox({ title: 'About', message: `${applicationName} ${applicationVersion}`, detail: [copyright, credits].filter(Boolean).join('\n') });
  }
  // Switches for Chromium.
  commandLine = { appendSwitch() {}, appendArgument() {}, hasSwitch: () => false, getSwitchValue: () => '', removeSwitch() {} };
  disableHardwareAcceleration() {}
  setAppUserModelId() {}
}

/** Options for `loadURL` from what a form sends, if there is something. */
const posted = (type, bytes) => type && { extraHeaders: `Content-Type: ${type}`, postData: [{ type: 'rawData', bytes }] };
function emitCancelable(target, name, ...args) {
  const event = {
    defaultPrevented: false,
    preventDefault() {
      this.defaultPrevented = true;
    },
  };
  target.emit(name, event, ...args);
  return !event.defaultPrevented;
}
function finishQuit() {
  if (!emitCancelable(app, 'will-quit')) {
    quitting = false;
    return;
  }
  app.exit(0);
}

const app = new App();

// ---------------------------------------------------------------- windows

const windows = new Map();
let nextId = 1;
let focused = null;

class NativeImage {
  #png;
  #size;
  constructor({ png, width, height } = { png: [], width: 0, height: 0 }) {
    this.#png = png;
    this.#size = { width, height };
  }
  toPNG() {
    return Buffer.from(this.#png);
  }
  crop({ x, y, width, height }) {
    return new NativeImage(ui.image(this.#png, [x, y, width, height]) ?? undefined);
  }
  /** With only one side given, the other keeps the proportions. */
  resize({ width, height }) {
    const size = this.#size;
    width ??= height ? (size.width * height) / size.height : size.width;
    height ??= (size.height * width) / size.width;
    return new NativeImage(ui.image(this.#png, null, [width, height]) ?? undefined);
  }
  getAspectRatio() {
    return this.#size.width / this.#size.height;
  }
  /** Path of a file with the picture, for programs that want one. */
  _file() {
    if (this.isEmpty()) return undefined;
    const name = require('crypto').createHash('sha1').update(this.#png).digest('hex');
    const dir = path.join(app.getPath('userData'), 'Images');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, name + '.png'), this.#png);
    return path.join(dir, name + '.png');
  }
  toDataURL() {
    return 'data:image/png;base64,' + this.toPNG().toString('base64');
  }
  getSize() {
    return { ...this.#size };
  }
  isEmpty() {
    return !this.#size.width;
  }
}

const nativeImage = {
  createEmpty: () => new NativeImage(),
  createFromBuffer: (bytes) => new NativeImage(ui.image(bytes) ?? undefined),
  createFromDataURL: (url) => nativeImage.createFromBuffer(Buffer.from(url.slice(url.indexOf(',') + 1), 'base64')),
  /** An empty picture if the file cannot be read. */
  createFromPath(file) {
    try {
      return nativeImage.createFromBuffer(fs.readFileSync(file));
    } catch {
      return new NativeImage();
    }
  },
};
const imageFile = (image) => (image instanceof NativeImage ? image._file() : image && path.resolve(info.path, String(image)));

class WebContents extends EventEmitter {
  #win;
  #url = '';
  #title = '';
  /** Titles of the pages that were here, by address. */
  #titles = new Map();
  #openHandler = null;
  #notifications = new Map();
  #loads = [];
  ipc = new IpcMain();
  #session;
  constructor(win, session) {
    super();
    this.#session = session;
    this.#win = win;
    this.id = win.id;
    // The window waits for these listeners at every key, so it only does if there are any.
    const watch = (name) => name === 'before-input-event' && queueMicrotask(() => this.isDestroyed() || this.#op('before-input', this.listenerCount(name) > 0));
    this.on('newListener', watch);
    this.on('removeListener', watch);
  }
  #op(name, ...args) {
    if (this.#win.isDestroyed()) throw new TypeError('Object has been destroyed');
    return ui.op(this.id, name, ...args);
  }
  #ask(name, ...args) {
    if (this.#win.isDestroyed()) return Promise.reject(new TypeError('Object has been destroyed'));
    return ui.ask(this.id, name, ...args);
  }
  loadURL(url, { postData, extraHeaders = '' } = {}) {
    const bytes = postData?.filter((d) => d.type === 'rawData').map((d) => d.bytes);
    const type = /^content-type:\s*(.*)$/im.exec(extraHeaders)?.[1] ?? 'application/x-www-form-urlencoded';
    return this.#load('load', String(url), ...(bytes ? [type, Buffer.concat(bytes)] : []));
  }
  loadFile(file, options = {}) {
    const url = require('url').pathToFileURL(path.resolve(info.path, String(file)));
    if (options.query) for (const k in options.query) url.searchParams.set(k, options.query[k]);
    if (options.search) url.search = options.search;
    if (options.hash) url.hash = options.hash;
    return this.loadURL(url.href);
  }
  loadHTML(html, base = require('url').pathToFileURL(info.path + '/').href) {
    return this.#load('load-html', String(html), base);
  }
  #load(op, ...args) {
    this.#op(op, ...args);
    const url = op === 'load' ? args[0] : args[1];
    this.emit('did-start-navigation', { url, isSameDocument: false, isMainFrame: true }, url, false, true);
    this.emit('did-start-loading', {});
    return new Promise((resolve, reject) => this.#loads.push({ resolve, reject }));
  }
  reload() {
    this.#load('reload').catch(() => {});
  }
  send(channel, ...args) {
    this.#op('ipc', String(channel), ui.pack(args));
  }
  postMessage(channel, message, transfer) {
    this.#op('ipc', String(channel), ui.pack([message], require('newww/ports').unwrap(transfer)));
  }
  async executeJavaScript(code) {
    return ui.unpack(await this.#ask('eval', String(code)));
  }
  async insertCSS(css) {
    return String(await this.#ask('insert-css', String(css)));
  }
  async removeInsertedCSS(key) {
    await this.#ask('remove-css', +key);
  }
  #history = { index: 0, urls: [], document: 0 };
  /** Where the page has been and can go back to. */
  get navigationHistory() {
    const go = (n) => this.#op('go', n);
    const entry = (i) => {
      const { urls } = this.#history;
      return i in urls ? { url: urls[i], title: this.#titles.get(urls[i]) ?? '' } : null;
    };
    const canGo = (n) => this.#history.index + n in this.#history.urls;
    return {
      canGoBack: () => canGo(-1),
      canGoForward: () => canGo(1),
      canGoToOffset: canGo,
      goBack: () => go(-1),
      goForward: () => go(1),
      goToOffset: go,
      goToIndex: (i) => go(i - this.#history.index),
      getActiveIndex: () => this.#history.index,
      length: () => this.#history.urls.length,
      getEntryAtIndex: entry,
      getAllEntries: () => this.#history.urls.map((_, i) => entry(i)),
      clear: () => this.#op('clear-history'),
    };
  }
  #finds = 0;
  /** Marks the text in the page; searching for the same again goes on to the next place. */
  findInPage(text, { forward = true, matchCase = false } = {}) {
    if (!text) throw new Error('Must provide a non-empty search content');
    const requestId = ++this.#finds;
    this.#ask('find', String(text), !!forward, !!matchCase).then(([matches, activeMatchOrdinal, [x, y, width, height]]) => {
      this.emit('found-in-page', {}, { requestId, matches, activeMatchOrdinal, selectionArea: { x, y, width, height }, finalUpdate: true });
    }, () => {});
    return requestId;
  }
  /** Except with `clearSelection`, the current match is left selected. */
  stopFindInPage(action) {
    this.#op('stop-find', action !== 'clearSelection');
  }
  async printToPDF(options) {
    return Buffer.from(await this.#ask('pdf', printing().layout(options)));
  }
  /** Without `silent`, asks whether to print or to save a PDF. */
  print(options = {}, done = () => {}) {
    const { send, choose } = printing();
    const work = options.silent ? this.printToPDF(options).then((pdf) => send(pdf, options)).then(() => true) : choose(this.#win, options);
    work.then((ok) => done(ok, ok ? '' : 'cancelled'), (e) => done(false, e.message));
  }
  getPrintersAsync() {
    return printing().printers();
  }
  sendInputEvent(event) {
    this.#op('input', event);
  }
  insertText(text) {
    return this.#ask('insert-text', String(text));
  }
  /** Resolves once pending work, animations' next frame and painting are done. */
  settle() {
    return this.#ask('settle');
  }
  /** The whole window, or a part of it in device pixels. */
  async capturePage(rect) {
    const image = new NativeImage(await this.#ask('capture'));
    return rect ? image.crop(rect) : image;
  }
  setZoomFactor(factor) {
    this._zoom = +factor;
    this.#op('zoom', +factor);
  }
  getZoomFactor() {
    return this._zoom ?? 1;
  }
  setZoomLevel(level) {
    this.setZoomFactor(1.2 ** level);
  }
  getZoomLevel() {
    return Math.log(this.getZoomFactor()) / Math.log(1.2);
  }
  setVisualZoomLevelLimits() {
    return Promise.resolve();
  }
  isLoading() {
    return this.#loads.length > 0;
  }
  focus() {
    this.#win.focus();
  }
  isFocused() {
    return this.#win.isFocused();
  }
  /** Null for a view that is in no window. */
  getOwnerBrowserWindow() {
    let view = this.#win._view;
    if (!view) return this.#win;
    while (view._parent) view = view._parent;
    return view._window;
  }
  _host() {
    return this.#win;
  }
  static getAllWebContents() {
    return [...windows.values()].filter((w) => w._view || !w._internal).map((w) => w.webContents);
  }
  static getFocusedWebContents() {
    return focused?.webContents ?? null;
  }
  static fromId(id) {
    return windows.get(id)?.webContents;
  }
  downloadURL(url, options) {
    require('newww/downloads').download(this, url, options);
  }
  get session() {
    return this.#session;
  }
  getURL() {
    return this.#url;
  }
  getTitle() {
    return this.#title;
  }
  isDestroyed() {
    return this.#win.isDestroyed();
  }
  setWindowOpenHandler(handler) {
    this.#openHandler = handler;
  }
  forcefullyCrashRenderer() {
    this.#op('crash');
  }
  openDevTools() {
    console.warn('newww has no devtools; console output of windows goes to the terminal.');
  }
  closeDevTools() {}
  toggleDevTools() {
    this.openDevTools();
  }
  isDevToolsOpened() {
    return false;
  }
  /** Asks the page before its window closes. */
  _mayLeave() {
    return this.#ask('may-leave').catch(() => true);
  }
  _event(name, args) {
    switch (name) {
      case 'loaded': {
        this.#url = args[0];
        const loads = this.#loads.splice(0);
        this.emit('did-frame-navigate', {}, args[0], args[1], require('internal/status_codes')[args[1]] ?? '', true, this.id, 1);
        this.emit('did-navigate', {}, args[0], args[1], require('internal/status_codes')[args[1]] ?? '');
        this.emit('dom-ready', {});
        this.emit('did-frame-finish-load', {}, true, this.id, 1);
        this.emit('did-finish-load', {});
        this.emit('did-stop-loading', {});
        for (const l of loads) l.resolve();
        break;
      }
      case 'load-failed': {
        // A handler may load something else.
        const e = new Error(`${args[1]} loading '${args[0]}'`), loads = this.#loads.splice(0);
        // The address of a download, which goes on by itself.
        const aborted = args[1] === 'ERR_ABORTED';
        Object.assign(e, { code: aborted ? args[1] : 'ERR_FAILED', errno: aborted ? -3 : -2, url: args[0] });
        this.emit('did-fail-load', {}, e.errno, args[1], args[0], true);
        this.emit('did-stop-loading', {});
        for (const l of loads) l.reject(e);
        break;
      }
      case 'crashed': {
        const details = { reason: 'crashed', exitCode: 1 };
        this.emit('render-process-gone', {}, details);
        app.emit('render-process-gone', {}, this, details);
        for (const l of this.#loads.splice(0)) l.reject(new Error('The window crashed'));
        this.#win.destroy();
        break;
      }
      case 'before-input': {
        let pass = true;
        try {
          pass = emitCancelable(this, 'before-input-event', args[0]);
        } finally {
          ui.answerSync(args[1], !pass);
        }
        break;
      }
      case 'leave-anyway': {
        let anyway = false;
        try {
          anyway = !emitCancelable(this, 'will-prevent-unload');
        } finally {
          ui.answerSync(args[0], anyway);
        }
        break;
      }
      case 'print':
        this.print();
        break;
      case 'download': {
        const [url, filename, content] = args;
        require('newww/downloads').download(this, url, { filename, content });
        break;
      }
      case 'history': {
        const [index, urls, document] = args;
        const inPage = this.#url && document === this.#history.document && urls[index] !== this.#url;
        this.#history = { index, urls, document };
        this.#url = urls[index];
        if (inPage) {
          this.#titles.set(this.#url, this.#title);
          this.emit('did-navigate-in-page', {}, this.#url, true);
        }
        break;
      }
      case 'context-menu': {
        const params = { ...args[0], pageURL: this.#url, frameURL: '', titleText: '', misspelledWord: '', dictionarySuggestions: [], menuSourceType: 'mouse' };
        // Without a menu of the app's own, there is one for editing.
        if (this.listenerCount('context-menu')) this.emit('context-menu', { preventDefault() {} }, params);
        else if (params.selectionText || params.isEditable) this.#op('edit-menu', params.editFlags);
        break;
      }
      case 'title':
        this.#title = args[0];
        this.#titles.set(args[1], args[0]);
        if (emitCancelable(this.#win, 'page-title-updated', args[0])) this.#win.setTitle(args[0]);
        this.emit('page-title-updated', {}, args[0]);
        break;
      case 'console':
        this.emit('console-message', { level: args[0], message: args[1] }, args[0], args[1]);
        break;
      case 'notify': {
        const [id, options] = args;
        const report = (clicked) => this.isDestroyed() || this.#op('notification', id, clicked);
        const n = new Notification({ ...options, icon: options.icon.replace(/^file:\/\//, '') });
        n.on('click', () => report(true));
        for (const e of ['close', 'failed']) n.on(e, () => (this.#notifications.delete(id), report(false)));
        this.#notifications.set(id, n);
        n.show();
        break;
      }
      case 'debugger':
        this.debugger._receive(...args);
        break;
      case 'close-notification':
        this.#notifications.get(args[0])?.close();
        break;
      case 'navigate':
        if (emitCancelable(this, 'will-navigate', args[0])) {
          const [url, ...post] = args;
          this.loadURL(url, posted(...post)).catch(() => {});
        }
        break;
      case 'open': {
        const [url, frameName, ...post] = args;
        const load = posted(...post);
        const postBody = load && { contentType: post[0], data: load.postData };
        const answer = this.#openHandler?.({ url, frameName, postBody }) ?? { action: 'allow' };
        if (answer.action !== 'allow') break;
        // The browser of the system cannot take what a form sends.
        if (/^(https?|mailto):/.test(url) && !load) shell.openExternal(url);
        else {
          const options = answer.overrideBrowserWindowOptions ?? {};
          const prefs = options.webPreferences ?? {};
          const win = new BrowserWindow({ ...options, webPreferences: prefs.partition === undefined ? { session: this.session, ...prefs } : prefs });
          this.emit('did-create-window', win, { url, frameName, options, postBody, disposition: 'new-window' });
          win.loadURL(url, load).catch(() => {});
        }
        break;
      }
    }
  }
}

// What the window system does not let us do, or what makes no difference.
const NOTHING = 'setVisibleOnAllWorkspaces setSkipTaskbar setProgressBar setOpacity setMovable setMinimizable setMaximizable setClosable setFocusable setFullScreenable setHasShadow setContentProtection setOverlayIcon setAspectRatio setVibrancy setBackgroundMaterial setTitleBarOverlay setWindowButtonVisibility setAutoHideCursor';
const YES = 'isMovable isMinimizable isMaximizable isClosable isFocusable isFullScreenable hasShadow';

for (const [method, role] of Object.entries({ undo: 'undo', redo: 'redo', cut: 'cut', copy: 'copy', paste: 'paste', pasteAndMatchStyle: 'pasteandmatchstyle', delete: 'delete', selectAll: 'selectall' })) {
  WebContents.prototype[method] = function () {
    ui.op(this.id, 'edit', role);
  };
}

class BrowserWindow extends EventEmitter {
  #parent;
  #background;
  #transparent;
  #enabled = true;
  #content;
  #fixed = {};
  #menuShown;
  #state;
  #title;
  #menu;
  #destroyed = false;
  /** While the page is asked whether it may close. */
  #closing = null;
  #wasReady = false;
  constructor(options = {}) {
    super();
    if (!ready) throw new Error('Cannot create BrowserWindow before app is ready');
    const web = options.webPreferences ?? {};
    if (web.offscreen) process.emitWarning('Off-screen rendering is not supported by newww: the window is an ordinary one', 'NotSupportedWarning');
    // Title bars belong to the window manager here: all or nothing. Its bar stays if the buttons are wanted.
    const plain = options.frame !== false && !String(options.titleBarStyle ?? 'default').startsWith('hidden');
    const frame = plain || (options.frame !== false && !!options.titleBarOverlay);
    this.#parent = options.parent ?? null;
    // Softbuffer has no alpha on Wayland, where clear parts would be black.
    this.#transparent = !!options.transparent && !process.env.WAYLAND_DISPLAY;
    this.#background = this.#color(options.backgroundColor ?? (this.#transparent ? '#00000000' : '#ffffff'));
    this.#fixed = { resizable: options.resizable !== false, alwaysOnTop: !!options.alwaysOnTop, modal: !!options.modal, min: [options.minWidth ?? 0, options.minHeight ?? 0], max: [options.maxWidth ?? 0, options.maxHeight ?? 0] };
    this.#menuShown = { on: plain && !options.autoHideMenuBar, auto: plain && !!options.autoHideMenuBar };
    this.id = nextId++;
    this.#title = String(options.title ?? app.name);
    this.#state = {
      x: options.x ?? 0,
      y: options.y ?? 0,
      width: options.width ?? 800,
      height: options.height ?? 600,
      visible: options.show !== false,
      focused: false,
      minimized: false,
      maximized: false,
      fullscreen: !!options.fullscreen,
    };
    const session = web.session ?? require('newww/session').session.fromPartition(web.partition);
    this.webContents = new WebContents(this, session);
    windows.set(this.id, this);
    ui.op(this.id, 'create', {
      ...options,
      title: this.#title,
      backgroundColor: this.#background,
      parent: options.parent?.id,
      frame,
      icon: imageFile(options.icon),
      preloads: [...session.getPreloads(), ...(web.preload ? [path.resolve(info.path, web.preload)] : [])],
      nodeIntegration: !!web.nodeIntegration,
      webSecurity: web.webSecurity !== false,
      zoomFactor: web.zoomFactor,
      storage: session._folder,
      partition: session._id,
      userAgent: session.getUserAgent(),
      webPreferences: undefined,
    });
    // Dialogs are windows too, but apps do not count them as theirs.
    this._internal = !!options._internal;
    this.#parent?._block();
    if (applicationMenu && !options.parent && !this._internal) this.setMenu(applicationMenu);
    if (!options.view) app.emit(this._internal ? 'dialog-created' : 'browser-window-created', {}, this);
    if (options.view || !this._internal) app.emit('web-contents-created', {}, this.webContents);
  }
  /** Holds the views shown on top of the page. */
  get contentView() {
    return (this.#content ??= new (require('newww/views').ContentView)(this));
  }
  #arranging = false;
  _arrange() {
    if (this.#arranging) return;
    this.#arranging = true;
    queueMicrotask(() => {
      this.#arranging = false;
      if (!this.#destroyed) this.#op('views', this.contentView._flat());
    });
  }
  static getAllWindows() {
    return [...windows.values()].filter((w) => !w._internal);
  }
  static getFocusedWindow() {
    return focused;
  }
  static fromId(id) {
    return windows.get(id) ?? null;
  }
  static fromWebContents(contents) {
    return contents.getOwnerBrowserWindow();
  }
  #op(name, ...args) {
    if (this.#destroyed) throw new TypeError('Object has been destroyed');
    ui.op(this.id, name, ...args);
  }

  loadURL(url, options) {
    return this.webContents.loadURL(url, options);
  }
  loadFile(file, options) {
    return this.webContents.loadFile(file, options);
  }
  loadHTML(html, base) {
    return this.webContents.loadHTML(html, base);
  }
  reload() {
    this.webContents.reload();
  }
  capturePage(rect) {
    return this.webContents.capturePage(rect);
  }

  /** Asks the window to close; `close` handlers can prevent it. */
  close() {
    if (this.#destroyed) return;
    const over = !quitting && this._modalChild();
    if (over) over.focus();
    else if (!emitCancelable(this, 'close')) quitting = false;
    else {
      // The page may still have something to save, or wish to stay.
      this.#closing ??= this.webContents._mayLeave().then((free) => {
        this.#closing = null;
        if (free) this.destroy();
        else quitting = false;
      });
    }
  }
  destroy() {
    if (this.#destroyed) return;
    for (const w of windows.values()) if (w.getParentWindow() === this) w.destroy();
    ui.op(this.id, 'destroy');
    this.#destroyed = true;
    windows.delete(this.id);
    if (focused === this) focused = null;
    this.#parent?._block();
    this.webContents.emit('destroyed');
    this.emit('closed');
    if (quitting && !exiting && !windows.size) return finishQuit();
    if (this._internal || quitting || BrowserWindow.getAllWindows().length) return;
    if (app.listenerCount('window-all-closed')) app.emit('window-all-closed');
    else app.quit();
  }
  isDestroyed() {
    return this.#destroyed;
  }

  show() {
    this.#op('show', true);
  }
  showInactive() {
    this.#op('show', true);
  }
  hide() {
    this.#op('show', false);
  }
  focus() {
    this.#op('focus');
  }
  minimize() {
    this.#op('minimize', true);
  }
  restore() {
    this.#op('minimize', false);
  }
  maximize() {
    this.#op('maximize', true);
  }
  unmaximize() {
    this.#op('maximize', false);
  }
  setFullScreen(on) {
    this.#op('fullscreen', !!on);
  }
  blur() {}
  moveTop() {
    this.focus();
  }
  getParentWindow() {
    return this.#parent;
  }
  setParentWindow(parent) {
    const old = this.#parent;
    this.#parent = parent;
    old?._block();
    parent?._block();
  }
  _modalChild() {
    return [...windows.values()].find((w) => w.getParentWindow() === this && w.isModal() && w.isVisible());
  }
  /** Takes input unless disabled or below a modal window. */
  _block() {
    if (!this.#destroyed) this.#op('enabled', this.#enabled && !this._modalChild());
  }
  setEnabled(on) {
    this.#enabled = !!on;
    this._block();
  }
  isEnabled() {
    return this.#enabled;
  }
  getChildWindows() {
    return BrowserWindow.getAllWindows().filter((w) => w.getParentWindow() === this);
  }
  isModal() {
    return this.#fixed.modal;
  }
  isResizable() {
    return this.#fixed.resizable;
  }
  isAlwaysOnTop() {
    return this.#fixed.alwaysOnTop;
  }
  flashFrame(on) {
    this.#op('flash', !!on);
  }
  setIgnoreMouseEvents(ignore) {
    this.#op('hittable', !ignore);
  }
  setIcon(image) {
    this.#op('icon', imageFile(image) ?? '');
  }
  setKiosk(on) {
    this.setFullScreen(on);
  }
  isKiosk() {
    return this.isFullScreen();
  }
  getMinimumSize() {
    return this.#fixed.min;
  }
  getMaximumSize() {
    return this.#fixed.max;
  }
  isVisible() {
    return this.#state.visible;
  }
  isFocused() {
    return this.#state.focused;
  }
  isMinimized() {
    return this.#state.minimized;
  }
  isMaximized() {
    return this.#state.maximized;
  }
  isFullScreen() {
    return this.#state.fullscreen;
  }
  setTitle(title) {
    this.#title = String(title);
    this.#op('title', this.#title);
  }
  getTitle() {
    return this.#title;
  }
  getBounds() {
    const { x, y, width, height } = this.#state;
    return { x, y, width, height };
  }
  getContentBounds() {
    return this.getBounds();
  }
  getSize() {
    return [this.#state.width, this.#state.height];
  }
  getContentSize() {
    return this.getSize();
  }
  getPosition() {
    return [this.#state.x, this.#state.y];
  }
  setBounds(b) {
    if (b.width != null || b.height != null) {
      this.setSize(b.width ?? this.#state.width, b.height ?? this.#state.height);
    }
    if (b.x != null || b.y != null) this.setPosition(b.x ?? this.#state.x, b.y ?? this.#state.y);
  }
  setSize(width, height) {
    this.#op('size', +width, +height);
  }
  setContentSize(width, height) {
    this.setSize(width, height);
  }
  setMinimumSize(width, height) {
    this.#fixed.min = [+width, +height];
    this.#op('min-size', +width, +height);
  }
  setMaximumSize(width, height) {
    this.#fixed.max = [+width, +height];
    this.#op('max-size', +width, +height);
  }
  setPosition(x, y) {
    this.#op('position', +x, +y);
  }
  center() {
    this.#op('center');
  }
  setResizable(on) {
    this.#fixed.resizable = !!on;
    this.#op('resizable', !!on);
  }
  setAlwaysOnTop(on) {
    const changed = this.#fixed.alwaysOnTop !== !!on;
    this.#fixed.alwaysOnTop = !!on;
    this.#op('on-top', !!on);
    if (changed) this.emit('always-on-top-changed', {}, !!on);
  }
  getBackgroundColor() {
    return this.#background;
  }
  setBackgroundColor(color) {
    this.#background = this.#color(color);
    this.#op('background', this.#background);
  }
  /** Only transparent windows can have a colour with alpha, which comes first: `#80ffffff`. */
  #color(color) {
    return this.#transparent ? String(color) : String(color).replace(/^#..(?=.{6}$)/, '#');
  }
  setMenu(menu) {
    this.#menu = menu ?? null;
    this.#op('menu', menu ? menu._describe(this) : null);
  }
  removeMenu() {
    this.setMenu(null);
  }
  setMenuBarVisibility(on) {
    this.#showMenu({ on: !!on });
  }
  isMenuBarVisible() {
    return this.#menuShown.on;
  }
  setAutoHideMenuBar(auto) {
    this.#showMenu({ auto: !!auto, on: !auto });
  }
  isMenuBarAutoHide() {
    return this.#menuShown.auto;
  }
  #showMenu(change) {
    Object.assign(this.#menuShown, change);
    this.#op('menu-shown', this.#menuShown.on, this.#menuShown.auto);
  }
  /** Shows changed items. */
  _refreshMenu() {
    if (this.#menu) this.#op('menu', this.#menu._describe(this));
  }

  getNormalBounds() {
    return this.getBounds();
  }
  setContentBounds(bounds) {
    this.setBounds(bounds);
  }
  getOpacity() {
    return 1;
  }
  isVisibleOnAllWorkspaces() {
    return false;
  }

  _event(name, args) {
    switch (name) {
      case 'state': {
        const old = this.#state;
        const now = (this.#state = { ...old, ...args[0] });
        const flip = (key, on, off) => {
          if (old[key] !== now[key]) this.emit(now[key] ? on : off);
        };
        if (old.width !== now.width || old.height !== now.height) this.emit('resize');
        if (old.x !== now.x || old.y !== now.y) this.emit('move');
        if (old.focused !== now.focused) {
          if (now.focused) focused = this;
          else if (focused === this) focused = null;
          app.emit(now.focused ? 'browser-window-focus' : 'browser-window-blur', {}, this);
        }
        flip('focused', 'focus', 'blur');
        flip('visible', 'show', 'hide');
        if (old.visible !== now.visible) this.#parent?._block();
        flip('minimized', 'minimize', 'restore');
        flip('maximized', 'maximize', 'unmaximize');
        flip('fullscreen', 'enter-full-screen', 'leave-full-screen');
        break;
      }
      case 'close':
        this.close();
        break;
      case 'blocked':
        this._modalChild()?.focus();
        break;
      case 'painted':
        if (!this.#wasReady) {
          this.#wasReady = true;
          this.emit('ready-to-show');
        }
        break;
      case 'menu':
        this.#menu?._click(args[0], this);
        break;
      default:
        this.webContents._event(name, args);
    }
  }
}

for (const name of NOTHING.split(' ')) BrowserWindow.prototype[name] = () => {};
for (const name of YES.split(' ')) BrowserWindow.prototype[name] = () => true;

// ---------------------------------------------------------------- IPC

class IpcMain extends EventEmitter {
  #handlers = new Map();
  handle(channel, fn) {
    if (this.#handlers.has(channel)) throw new Error(`Attempted to register a second handler for '${channel}'`);
    if (typeof fn !== 'function') throw new TypeError('Expected handler to be a function');
    this.#handlers.set(channel, fn);
  }
  handleOnce(channel, fn) {
    this.handle(channel, (...args) => {
      this.removeHandler(channel);
      return fn(...args);
    });
  }
  removeHandler(channel) {
    this.#handlers.delete(channel);
  }
  _handler(channel) {
    return this.#handlers.get(channel);
  }
}
const ipcMain = new IpcMain();

/** `sendSync`: the window waits until a listener sets `event.returnValue`. */
function onIpcSync(win, channel, args, call) {
  const sender = win.webContents;
  let answered = false;
  const event = {
    sender,
    senderId: sender.id,
    senderFrame: sender.mainFrame,
    reply: (c, ...a) => sender.send(c, ...a),
    get returnValue() {},
    set returnValue(value) {
      if (answered) return;
      answered = true;
      ui.answerSync(call, ui.pack(value));
    },
  };
  try {
    sender.emit('ipc-message-sync', event, channel, ...args);
    const heard = [sender.ipc, ipcMain].filter((ipc) => ipc.emit(channel, event, ...args));
    if (!heard.length) event.returnValue = null;
  } catch (e) {
    event.returnValue = null;
    throw e;
  }
}
function onIpc(win, channel, data, call) {
  const sender = win.webContents;
  let ports = [];
  const args = ui.unpack(data, ports);
  if (ports.length) ports = ports.map(require('newww/ports').wrap);
  const event = { sender, senderId: sender.id, senderFrame: sender.mainFrame, ports, reply: (c, ...a) => sender.send(c, ...a) };
  if (call == null) {
    sender.emit('ipc-message', event, channel, ...args);
    sender.ipc.emit(channel, event, ...args);
    ipcMain.emit(channel, event, ...args);
    return;
  }
  const answer = (ok, value) => {
    if (win.isDestroyed()) return;
    let data;
    try {
      data = ui.pack(value);
    } catch (e) {
      ok = false;
      data = ui.pack(describeError(e));
    }
    ui.op(win.id, 'ipc-reply', call, ok, data);
  };
  const handler = sender.ipc._handler(channel) ?? ipcMain._handler(channel);
  if (!handler) {
    answer(false, { message: `No handler registered for '${channel}'` });
    return;
  }
  new Promise((resolve) => resolve(handler(event, ...args))).then(
    (v) => answer(true, v),
    (e) => {
      console.error(`Error occurred in handler for '${channel}':`, e);
      answer(false, describeError(e));
    },
  );
}
const describeError = (e) => (e instanceof Error ? { name: e.name, message: e.message } : { message: String(e) });

ui.onEvent((id, name, ...args) => {
  if (id === 0) {
    if (name === 'ready') {
      ready = true;
      if (args[0].length) displays = args[0];
      native('cookies').open(path.join(app.getPath('sessionData'), 'cookies.txt'));
      app.emit('will-finish-launching');
      readyResolve();
      app.emit('ready', {}, {});
    } else if (name === 'second-instance') {
      const [argv, cwd, data] = JSON.parse(args[0]);
      app.emit('second-instance', {}, argv, cwd, data);
    } else if (name === 'theme') {
      nativeTheme._set(args[0]);
    } else if (name === 'shortcut') {
      shortcuts.get(args[0])?.();
    }
    return;
  }
  const win = windows.get(id);
  if (name === 'load') {
    if (!win) return ui.answerSync(args[1], 'window closed');
    return win.webContents.session._network.load(args[0]).then((answer) => ui.answerSync(args[1], answer));
  }
  // Whoever waits must get an answer.
  if (!win) return name === 'ipc-sync' ? ui.answerSync(args[2], ui.pack(null)) : name === 'before-input' ? ui.answerSync(args[1], false) : name === 'leave-anyway' && ui.answerSync(args[0], true);
  if (name === 'ipc-sync') onIpcSync(win, args[0], ui.unpack(args[1]), args[2]);
  else if (name === 'ipc') onIpc(win, args[0], args[1], args[2]);
  else win._event(name, args);
});

// ---------------------------------------------------------------- menus

const isMac = process.platform === 'darwin';
const ROLES = {
  quit: ['Quit', 'CmdOrCtrl+Q', () => app.quit()],
  close: ['Close Window', 'CmdOrCtrl+W', (w) => w?.close()],
  minimize: ['Minimize', 'CmdOrCtrl+M', (w) => w?.minimize()],
  reload: ['Reload', 'CmdOrCtrl+R', (w) => w?.reload()],
  togglefullscreen: ['Toggle Full Screen', 'F11', (w) => w?.setFullScreen(!w.isFullScreen())],
  resetzoom: ['Actual Size', 'CmdOrCtrl+0', (w) => w?.webContents.setZoomFactor(1)],
  zoomin: ['Zoom In', 'CmdOrCtrl+Plus', (w) => w?.webContents.setZoomFactor(w.webContents.getZoomFactor() * 1.1)],
  zoomout: ['Zoom Out', 'CmdOrCtrl+-', (w) => w?.webContents.setZoomFactor(w.webContents.getZoomFactor() / 1.1)],
  about: ['About', null, () => app.showAboutPanel()],
};
// The window handles these itself; the keys already work there.
const EDIT_ROLES = {
  undo: ['Undo', 'CmdOrCtrl+Z'],
  redo: ['Redo', 'CmdOrCtrl+Shift+Z'],
  cut: ['Cut', 'CmdOrCtrl+X'],
  copy: ['Copy', 'CmdOrCtrl+C'],
  paste: ['Paste', 'CmdOrCtrl+V'],
  delete: ['Delete', null],
  selectall: ['Select All', 'CmdOrCtrl+A'],
};
const ROLE_MENUS = {
  filemenu: { label: 'File', submenu: [{ role: isMac ? 'close' : 'quit' }] },
  editmenu: {
    label: 'Edit',
    submenu: [
      { role: 'undo' },
      { role: 'redo' },
      { type: 'separator' },
      { role: 'cut' },
      { role: 'copy' },
      { role: 'paste' },
      { role: 'delete' },
      { role: 'selectall' },
    ],
  },
  viewmenu: {
    label: 'View',
    submenu: [
      { role: 'reload' },
      { type: 'separator' },
      { role: 'resetzoom' },
      { role: 'zoomin' },
      { role: 'zoomout' },
      { type: 'separator' },
      { role: 'togglefullscreen' },
    ],
  },
  windowmenu: { label: 'Window', submenu: [{ role: 'minimize' }, { role: 'close' }] },
  help: { label: 'Help', submenu: [] },
};

class MenuItem {
  constructor(options) {
    const role = options.role?.toLowerCase();
    const known = ROLES[role] ?? EDIT_ROLES[role];
    const menu = ROLE_MENUS[role];
    this.id = options.id;
    this.role = role;
    this.label = options.label ?? known?.[0] ?? menu?.label ?? '';
    this.accelerator = options.accelerator ?? known?.[1] ?? undefined;
    const submenu = options.submenu ?? menu?.submenu;
    this.submenu = submenu && (submenu instanceof Menu ? submenu : Menu.buildFromTemplate(submenu));
    this.type = options.type ?? (this.submenu ? 'submenu' : 'normal');
    this.enabled = options.enabled !== false;
    this.visible = options.visible !== false;
    this.checked = !!options.checked;
    this.click = options.click;
    Object.assign(this, { sublabel: '', toolTip: '', icon: undefined, registerAccelerator: true, userAccelerator: null, commandId: ++lastCommand });
    for (const name of ['sublabel', 'toolTip', 'icon', 'registerAccelerator']) if (options[name] !== undefined) this[name] = options[name];
  }
}
let lastCommand = 0;

class Menu extends EventEmitter {
  items = [];
  static buildFromTemplate(template) {
    const menu = new Menu();
    for (const item of template) menu.append(item instanceof MenuItem ? item : new MenuItem(item));
    return menu;
  }
  static setApplicationMenu(menu) {
    applicationMenu = menu;
    for (const w of BrowserWindow.getAllWindows()) w.setMenu(menu);
  }
  static getApplicationMenu() {
    return applicationMenu;
  }
  append(item) {
    this.insert(this.items.length, item);
  }
  insert(index, item) {
    item.menu = this;
    this.items.splice(index, 0, item);
  }
  getMenuItemById(id) {
    for (const item of this.items) {
      const found = item.id === id ? item : item.submenu?.getMenuItemById(id);
      if (found) return found;
    }
    return null;
  }
  popup(options = {}) {
    const win = options.window ?? focused ?? BrowserWindow.getAllWindows()[0];
    if (!win) return;
    this._popup = win;
    this.emit('menu-will-show', {});
    ui.ask(win.id, 'popup', this._describe(win), options.x ?? null, options.y ?? null).then((picked) => {
      if (picked != null) this._click(picked, win);
      options.callback?.();
      this.emit('menu-will-close', {});
    });
  }
  closePopup(win = this._popup) {
    if (win && !win.isDestroyed()) ui.op(win.id, 'close-popup');
  }
  /** Plain data for the window; positions in the tree serve as ids. */
  _describe(win, prefix = '') {
    return this.items.flatMap((item, i) => {
      if (!item.visible) return [];
      const id = prefix + i;
      return {
        id,
        type: item.type,
        label: item.label,
        accelerator: item.accelerator,
        enabled: item.enabled,
        checked: item.checked,
        items: item.submenu?._describe(win, id + '.'),
      };
    });
  }
  _click(id, win) {
    let menu = this;
    let item;
    for (const i of String(id).split('.')) {
      item = menu.items[i];
      menu = item?.submenu;
    }
    if (!item?.enabled) return;
    if (item.type === 'checkbox') item.checked = !item.checked;
    if (item.type === 'radio') {
      const group = findSiblings(this, item) ?? [];
      for (const x of group) if (x.type === 'radio') x.checked = x === item;
    }
    if (item.click) item.click(item, win, {});
    else if (ROLES[item.role]) ROLES[item.role][2](win);
    else if (EDIT_ROLES[item.role] && win) ui.op(win.id, 'edit', item.role);
    if (item.type === 'checkbox' || item.type === 'radio') {
      for (const w of BrowserWindow.getAllWindows()) w._refreshMenu();
    }
  }
}
let applicationMenu = null;

function findSiblings(menu, item) {
  if (menu.items.includes(item)) return menu.items;
  for (const x of menu.items) {
    const found = x.submenu && findSiblings(x.submenu, item);
    if (found) return found;
  }
  return null;
}

// ---------------------------------------------------------------- the rest

let displays = [{ x: 0, y: 0, width: 1920, height: 1080, scaleFactor: 1 }];
/** How far a point is from a display; 0 inside. */
const distance = ({ bounds: b }, { x, y }) => Math.hypot(Math.max(b.x - x, 0, x - b.x - b.width), Math.max(b.y - y, 0, y - b.y - b.height));
const screen = Object.assign(new EventEmitter(), {
  getPrimaryDisplay: () => screen.getAllDisplays()[0],
  getAllDisplays: () =>
    displays.map(({ x, y, width, height, scaleFactor }, i) => ({
      id: i + 1,
      label: `Display ${i + 1}`,
      scaleFactor,
      rotation: 0,
      bounds: { x, y, width, height },
      workArea: { x, y, width, height },
      size: { width, height },
      workAreaSize: { width, height },
    })),
  getDisplayNearestPoint: (point) => screen.getAllDisplays().reduce((a, b) => (distance(b, point) < distance(a, point) ? b : a)),
  getDisplayMatching: ({ x, y, width, height }) => screen.getDisplayNearestPoint({ x: x + width / 2, y: y + height / 2 }),
  /** The top left corner where the system does not tell. */
  getCursorScreenPoint() {
    const { x, y } = ui.pointer() ?? { x: 0, y: 0 };
    const scale = displays[0].scaleFactor;
    return { x: Math.round(x / scale), y: Math.round(y / scale) };
  },
});

const nativeTheme = Object.assign(new EventEmitter(), {
  shouldUseHighContrastColors: false,
  shouldUseInvertedColorScheme: false,
  inForcedColorsMode: false,
  prefersReducedTransparency: false,
  shouldUseDarkColors: false,
  _source: 'system',
  _system: false,
  _set(dark) {
    this._system = dark;
    this._apply();
  },
  _apply() {
    const dark = this._source === 'system' ? this._system : this._source === 'dark';
    if (dark === this.shouldUseDarkColors) return;
    this.shouldUseDarkColors = dark;
    ui.op(0, 'theme', dark);
    this.emit('updated');
  },
});
Object.defineProperty(nativeTheme, 'themeSource', {
  get() {
    return this._source;
  },
  set(v) {
    if (!['system', 'light', 'dark'].includes(v)) throw new TypeError(`Invalid theme source '${v}'`);
    this._source = v;
    this._apply();
  },
});

const clipboard = require('newww/clipboard')(ui, nativeImage);

const shortcuts = new Map();
/** On X11 these work in all programs, elsewhere only in the app's own windows. */
const globalShortcut = {
  register(accelerator, callback) {
    if (shortcuts.has(accelerator) || !ui.register(accelerator)) return false;
    shortcuts.set(accelerator, callback);
    return true;
  },
  registerAll: (list, callback) => list.forEach((a) => globalShortcut.register(a, callback)),
  isRegistered: (accelerator) => shortcuts.has(accelerator),
  unregister(accelerator) {
    if (shortcuts.delete(accelerator)) ui.unregister(accelerator);
  },
  unregisterAll: () => [...shortcuts.keys()].forEach(globalShortcut.unregister),
};


function open(target) {
  const { spawn } = require('child_process');
  const cmd = { darwin: 'open', win32: 'explorer' }[process.platform] ?? 'xdg-open';
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, [target], { stdio: 'ignore', detached: true });
    child.on('error', reject);
    child.on('spawn', resolve);
    child.unref();
  });
}
const shell = {
  async openExternal(url) {
    await open(new URL(url).href);
  },
  openPath: (p) => open(path.resolve(p)).then(() => '', (e) => e.message),
  showItemInFolder: (p) => void open(path.dirname(path.resolve(p))).catch(() => {}),
  beep: () => process.stdout.write('\x07'),
  /** Into the trash of the user's home, as the desktops do it. */
  async trashItem(file) {
    const from = path.resolve(file);
    const trash = path.join(xdg('XDG_DATA_HOME', '.local/share'), 'Trash');
    for (const d of ['files', 'info']) await fs.promises.mkdir(path.join(trash, d), { recursive: true, mode: 0o700 });
    const { name, ext } = path.parse(from);
    const info = `[Trash Info]\nPath=${encodeURI(from)}\nDeletionDate=${new Date().toLocaleString('sv').replace(' ', 'T')}\n`;
    for (let n = 1; ; n++) {
      const to = name + (n > 1 ? `.${n}` : '') + ext;
      const note = path.join(trash, 'info', to + '.trashinfo');
      try {
        // Reserves the name.
        await fs.promises.writeFile(note, info, { flag: 'wx' });
      } catch (e) {
        if (e.code === 'EEXIST') continue;
        throw e;
      }
      try {
        return await fs.promises.rename(from, path.join(trash, 'files', to));
      } catch (e) {
        await fs.promises.unlink(note);
        throw e.code === 'EXDEV' ? new Error(`'${from}' is on another drive than the trash`) : e;
      }
    }
  },
};

/** Shown by the desktop. */
class Notification extends EventEmitter {
  #id;
  #gone = false;
  constructor(options = {}) {
    super();
    Object.assign(this, { title: '', body: '', silent: false, urgency: 'normal', actions: [] }, options);
  }
  static isSupported() {
    return process.platform === 'linux';
  }
  /** Showing it again replaces it. */
  async show() {
    this.#gone = false;
    const onAction = (key) => (key === 'default' ? this.emit('click', {}) : this.emit('action', {}, +key));
    const onClose = () => {
      this.#id = undefined;
      this.emit('close', {});
    };
    try {
      this.#id = await require('newww/notifier').show(this, { id: this.#id, icon: imageFile(this.icon), onAction, onClose });
    } catch (e) {
      this.emit('failed', {}, e.message);
      return;
    }
    this.emit('show', {});
    if (this.#gone) this.close();
  }
  close() {
    this.#gone = true;
    if (this.#id !== undefined) require('newww/notifier').close(this.#id).catch(() => {});
  }
}

const dialog = {};
for (const name of ['showMessageBox', 'showOpenDialog', 'showSaveDialog', 'showErrorBox', 'showMessageBoxSync', 'showOpenDialogSync', 'showSaveDialogSync']) {
  dialog[name] = (...args) => require('newww/dialog')[name](...args);
}

// Tests of an app end it, whatever windows are still open.
if (process._repl) app.on('window-all-closed', () => {});
if (process._test) process.on('newww:tests-done', () => app.exit(process.exitCode ?? 0));

require('newww/compat')({ app, BrowserWindow, WebContents, Menu, NativeImage, nativeImage, screen, net, Notification });

module.exports = {
  app,
  BrowserWindow,
  BaseWindow: class BaseWindow extends BrowserWindow {},
  webContents: WebContents,
  protocol,
  net,
  nativeImage,
  globalShortcut,
  ipcMain,
  Menu,
  MenuItem,
  dialog,
  clipboard,
  shell,
  screen,
  nativeTheme,
  Notification,
  webFrameMain: { fromId: (id) => WebContents.fromId(id)?.mainFrame, fromFrameToken: (id) => WebContents.fromId(id)?.mainFrame ?? null },
  get Tray() {
    return require('newww/tray').Tray;
  },
};
// Parts that load when an app first asks for them.
for (const [file, names] of Object.entries({
  'safe-storage': ['safeStorage'],
  power: ['powerMonitor', 'powerSaveBlocker'],
  ports: ['MessageChannelMain', 'MessagePortMain'],
  utility: ['utilityProcess'],
  session: ['session'],
  views: ['View', 'WebContentsView', 'BrowserView'],
  stubs: ['crashReporter', 'autoUpdater', 'systemPreferences', 'desktopCapturer', 'netLog', 'contentTracing'],
})) for (const name of names) Object.defineProperty(module.exports, name, { get: () => require('newww/' + file)[name], enumerable: true });
ipcMain.once('newww:remote', (...message) => {
  require('newww/remote').serve(ipcMain, module.exports);
  ipcMain.emit('newww:remote', ...message);
});
