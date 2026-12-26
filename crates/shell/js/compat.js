// The long tail of Electron's API: small conveniences, and answers for what there is no equivalent of,
// so that apps written for Electron find every method they call.
'use strict';

const fs = require('fs');
const path = require('path');
const zlib = require('zlib');
const { spawnSync } = require('child_process');

/** Adds the own properties of `more`, accessors included, that `target` does not have yet. */
function extend(target, more) {
  for (const [name, d] of Object.entries(Object.getOwnPropertyDescriptors(more))) {
    if (!(name in target)) Object.defineProperty(target, name, { ...d, enumerable: false });
  }
}
/** A PNG file of BGRA pixels. */
function png(bgra, width, height) {
  const rows = Buffer.alloc((width * 4 + 1) * height);
  for (let y = 0, from = 0, to = 0; y < height; y++) {
    to++; // No filter.
    for (let x = 0; x < width; x++, from += 4, to += 4) {
      rows[to] = bgra[from + 2];
      rows[to + 1] = bgra[from + 1];
      rows[to + 2] = bgra[from];
      rows[to + 3] = bgra[from + 3];
    }
  }
  const chunk = (type, data) => {
    const out = Buffer.concat([Buffer.alloc(4), Buffer.from(type), data, Buffer.alloc(4)]);
    out.writeUInt32BE(data.length, 0);
    out.writeUInt32BE(zlib.crc32(out.subarray(4, -4)), out.length - 4);
    return out;
  };
  const header = Buffer.from([0, 0, 0, 0, 0, 0, 0, 0, 8, 6, 0, 0, 0]);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  return Buffer.concat([Buffer.from('\x89PNG\r\n\x1a\n', 'latin1'), chunk('IHDR', header), chunk('IDAT', zlib.deflateSync(rows)), chunk('IEND', Buffer.alloc(0))]);
}
const constant = (names, value) => Object.fromEntries(names.split(' ').map((n) => [n, () => value]));

const ui = native('ui');

module.exports = ({ app, BrowserWindow, WebContents, Menu, NativeImage, nativeImage, screen, net, Notification }) => {
  const defaultSession = () => require('newww/session').session.defaultSession;
  // ---------------------------------------------------------------- app

  // What sites and libraries look for in the browsers they know, as they do not know ours.
  const { newww, chrome, electron } = process.versions;
  ui.setUserAgent(`Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) newww/${newww} Chrome/${chrome} Electron/${electron} Safari/537.36`);

  const recent = [];
  /** Runs one of the desktop's own tools; what it printed, or undefined. */
  const xdg = (tool, ...args) => {
    const r = spawnSync(tool, args, { encoding: 'utf8' });
    return r.status === 0 ? r.stdout.trim() : undefined;
  };
  /** The app as the desktop knows it, which takes an installed .desktop file. */
  const desktopFile = () => process.env.CHROME_DESKTOP ?? `${app.getName()}.desktop`;

  extend(app, {
    ...constant('hide show enableSandbox disableDomainBlockingFor3DAPIs setAccessibilitySupportEnabled showEmojiPanel setActivationPolicy setUserActivity', undefined),
    ...constant('isAccessibilitySupportEnabled isEmojiPanelSupported isInApplicationsFolder isUnityRunning isHidden setBadgeCount setUserTasks isSecureKeyboardEntryEnabled', false),
    getBadgeCount: () => 0,
    runningUnderARM64Translation: false,
    getLocaleCountryCode: () => /_([A-Z]{2})/.exec(process.env.LC_ALL || process.env.LANG || '')?.[1] ?? '',
    addRecentDocument: (file) => void recent.unshift(path.resolve(file)),
    clearRecentDocuments: () => void (recent.length = 0),
    getRecentDocuments: () => [...new Set(recent)],
    // These need a .desktop file of the app that lists the scheme.
    setAsDefaultProtocolClient: (scheme) => xdg('xdg-settings', 'set', 'default-url-scheme-handler', scheme, desktopFile()) !== undefined,
    isDefaultProtocolClient: (scheme) => xdg('xdg-settings', 'check', 'default-url-scheme-handler', scheme, desktopFile()) === 'yes',
    removeAsDefaultProtocolClient: () => false,
    getApplicationNameForProtocol: (url) => (xdg('xdg-mime', 'query', 'default', `x-scheme-handler/${String(url).split(':')[0]}`) ?? '').replace(/\.desktop$/, ''),
    /** One process does everything. */
    getAppMetrics() {
      const { user, system } = process.cpuUsage();
      const memory = { workingSetSize: Math.round(process.memoryUsage().rss / 1024) };
      const seconds = process.uptime();
      return [{ pid: process.pid, type: 'Browser', creationTime: Date.now() - seconds * 1000, cpu: { percentCPUUsage: (user + system) / 1e4 / seconds, idleWakeupsPerSecond: 0 }, memory }];
    },
    getGPUFeatureStatus: () => ({ gpu_compositing: 'disabled_software', '2d_canvas': 'disabled_software', webgl: 'disabled_off' }),
    getGPUInfo: async () => ({ gpuDevice: [] }),
    getFileIcon: async () => new NativeImage(),
    configureHostResolver() {},
    setClientCertRequestPasswordHandler() {},
    accessibilitySupportEnabled: false,
    badgeCount: 0,
    setProxy: (config) => defaultSession().setProxy(config),
    resolveProxy: (url) => defaultSession().resolveProxy(url),
    setAppLogsPath: (dir = path.join(app.getPath('userData'), 'logs')) => app.setPath('logs', dir),
    getApplicationInfoForProtocol: () => Promise.reject(new Error('Not supported on this platform')),
    get applicationMenu() {
      return Menu.getApplicationMenu();
    },
    set applicationMenu(menu) {
      Menu.setApplicationMenu(menu);
    },
    get userAgentFallback() {
      return ui.userAgent();
    },
    set userAgentFallback(value) {
      ui.setUserAgent(value);
    },
  });

  // ---------------------------------------------------------------- nativeImage

  extend(NativeImage.prototype, {
    /** Rows of BGRA pixels. */
    toBitmap() {
      return Buffer.from((!this.isEmpty() && ui.pixels(this.toPNG(), null)) || []);
    },
    getBitmap() {
      return this.toBitmap();
    },
    /** `quality` goes from 0 to 100. */
    toJPEG(quality) {
      return Buffer.from((!this.isEmpty() && ui.pixels(this.toPNG(), +quality)) || []);
    },
    getScaleFactors: () => [1],
    addRepresentation() {},
    isTemplateImage: () => false,
    setTemplateImage() {},
    isMacTemplateImage: false,
  });
  extend(nativeImage, {
    createFromBitmap: (bgra, { width, height }) => nativeImage.createFromBuffer(png(bgra, width, height)),
    async createThumbnailFromPath(file, { width, height }) {
      const image = nativeImage.createFromPath(file);
      const size = image.getSize();
      if (image.isEmpty()) throw new Error(`Failed to load image from path '${file}'`);
      return image.resize({ width: Math.round(size.width * Math.min(width / size.width, height / size.height)) });
    },
  });

  // ---------------------------------------------------------------- screen, net, Notification

  const scaled = (k) => ({ x, y, width, height }) => (width === undefined ? { x: Math.round(x * k), y: Math.round(y * k) } : { x: Math.round(x * k), y: Math.round(y * k), width: Math.round(width * k), height: Math.round(height * k) });
  const scale = () => screen.getPrimaryDisplay().scaleFactor;
  extend(screen, {
    dipToScreenPoint: (p) => scaled(scale())(p),
    screenToDipPoint: (p) => scaled(1 / scale())(p),
    dipToScreenRect: (_win, r) => scaled(scale())(r),
    screenToDipRect: (_win, r) => scaled(1 / scale())(r),
  });
  extend(net, {
    get online() {
      return net.isOnline();
    },
    async resolveHost(host) {
      const found = await require('dns').promises.lookup(host, { all: true });
      return { endpoints: found.map(({ address, family }) => ({ address, family: `ipv${family}` })) };
    },
  });
  extend(Notification.prototype, { subtitle: '', hasReply: false, replyPlaceholder: '', sound: '', closeButtonText: '', timeoutType: 'default', toastXml: '' });

  // ---------------------------------------------------------------- BrowserWindow

  /** Properties for pairs of methods, by the names of the methods. */
  const properties = (pairs) => {
    const o = {};
    for (const [name, [get, set]] of Object.entries(pairs)) {
      Object.defineProperty(o, name, {
        get() {
          return this[get]();
        },
        set(v) {
          this[set](v);
        },
        enumerable: true,
        configurable: true,
      });
    }
    return o;
  };
  extend(BrowserWindow.prototype, properties({
    autoHideMenuBar: ['isMenuBarAutoHide', 'setAutoHideMenuBar'],
    menuBarVisible: ['isMenuBarVisible', 'setMenuBarVisibility'],
    closable: ['isClosable', 'setClosable'],
    focusable: ['isFocusable', 'setFocusable'],
    fullScreenable: ['isFullScreenable', 'setFullScreenable'],
    kiosk: ['isKiosk', 'setKiosk'],
    maximizable: ['isMaximizable', 'setMaximizable'],
    minimizable: ['isMinimizable', 'setMinimizable'],
    movable: ['isMovable', 'setMovable'],
    resizable: ['isResizable', 'setResizable'],
    shadow: ['hasShadow', 'setHasShadow'],
    simpleFullScreen: ['isSimpleFullScreen', 'setSimpleFullScreen'],
    documentEdited: ['isDocumentEdited', 'setDocumentEdited'],
    representedFilename: ['getRepresentedFilename', 'setRepresentedFilename'],
    visibleOnAllWorkspaces: ['isVisibleOnAllWorkspaces', 'setVisibleOnAllWorkspaces'],
  }));
  extend(BrowserWindow.prototype, {
    ...constant('previewFile closeFilePreview moveAbove setShape addTabbedWindow mergeAllWindows selectNextTab selectPreviousTab setThumbarButtons setThumbnailClip setThumbnailToolTip setAppDetails setSheetOffset setTouchBar refreshPreview hookWindowMessage unhookWindowMessage setAccentColor', undefined),
    ...constant('isTabletMode isDocumentEdited isSimpleFullScreen isWindowMessageHooked isHiddenInMissionControl', false),
    ...constant('isContentProtected isSnapped', false),
    snapped: false,
    excludedFromShownWindowsMenu: false,
    focusOnWebView() {
      this.webContents.focus();
    },
    blurWebView() {},
    isNormal() {
      return !this.isMaximized() && !this.isMinimized() && !this.isFullScreen();
    },
    setSimpleFullScreen(on) {
      this.setFullScreen(on);
    },
    setDocumentEdited() {},
    getRepresentedFilename: () => '',
    setRepresentedFilename() {},
    getMediaSourceId() {
      return `window:${this.id}:0`;
    },
    getNativeWindowHandle: () => Buffer.alloc(8),
    get title() {
      return this.getTitle();
    },
    set title(value) {
      this.setTitle(value);
    },
    get fullScreen() {
      return this.isFullScreen();
    },
    set fullScreen(on) {
      this.setFullScreen(on);
    },
    // Electron keeps these older names of its `webContents`.
    ...Object.fromEntries(['openDevTools', 'closeDevTools', 'toggleDevTools', 'isDevToolsOpened', 'inspectElement'].map((n) => [n, function (...args) {
      return this.webContents[n](...args);
    }])),
    get accessibleTitle() {
      return this.getTitle();
    },
  });
  WebContents.fromFrame ??= (frame) => WebContents.fromId(frame?.processId);
  WebContents.fromDevToolsTargetId ??= () => undefined;
  // BrowserViews, on top of the newer views.
  const browserViews = new WeakMap();
  const viewsOf = (win) => {
    if (!browserViews.has(win)) {
      const views = [];
      browserViews.set(win, views);
      let [w, h] = win.getSize();
      win.on('resize', () => {
        const [w1, h1] = win.getSize();
        for (const v of views) v._grow(w1 - w, h1 - h);
        [w, h] = [w1, h1];
      });
    }
    return browserViews.get(win);
  };
  extend(BrowserWindow.prototype, {
    addBrowserView(view) {
      this.removeBrowserView(view);
      viewsOf(this).push(view);
      this.contentView.addChildView(view._view);
    },
    removeBrowserView(view) {
      const views = viewsOf(this);
      if (views.includes(view)) views.splice(views.indexOf(view), 1);
      this.contentView.removeChildView(view._view);
    },
    setBrowserView(view) {
      for (const v of [...viewsOf(this)]) this.removeBrowserView(v);
      if (view) this.addBrowserView(view);
    },
    getBrowserView() {
      return viewsOf(this)[0] ?? null;
    },
    getBrowserViews() {
      return [...viewsOf(this)];
    },
    setTopBrowserView(view) {
      this.addBrowserView(view);
    },
  });
  BrowserWindow.fromBrowserView = (view) => BrowserWindow.getAllWindows().find((w) => viewsOf(w).includes(view)) ?? null;

  // ---------------------------------------------------------------- webContents

  const run = (contents, code) => contents.executeJavaScript(code).catch(() => {});
  extend(WebContents.prototype, {
    ...constant('stop setIgnoreMenuShortcuts setAudioMuted centerSelection addWorkSpace enableDeviceEmulation disableDeviceEmulation beginFrameSubscription endFrameSubscription setBackgroundThrottling setImageAnimationPolicy setWebRTCIPHandlingPolicy setDevToolsWebContents copyImageAt inspectElement inspectServiceWorker invalidate incrementCapturerCount decrementCapturerCount replaceMisspelling', undefined),
    ...constant('isAudioMuted isCurrentlyAudible isBeingCaptured isWaitingForResponse isDevToolsFocused isOffscreen isPainting getBackgroundThrottling', false),
    isCrashed() {
      return this.isDestroyed();
    },
    isLoadingMainFrame() {
      return this.isLoading();
    },
    reloadIgnoringCache() {
      this.reload();
    },
    close() {
      this.getOwnerBrowserWindow()?.close();
    },
    canGoBack() {
      return this.navigationHistory.canGoBack();
    },
    canGoForward() {
      return this.navigationHistory.canGoForward();
    },
    canGoToOffset(n) {
      return this.navigationHistory.canGoToOffset(n);
    },
    goBack() {
      this.navigationHistory.goBack();
    },
    goForward() {
      this.navigationHistory.goForward();
    },
    goToIndex(i) {
      this.navigationHistory.goToIndex(i);
    },
    goToOffset(n) {
      this.navigationHistory.goToOffset(n);
    },
    clearHistory() {
      this.navigationHistory.clear();
    },
    getType: () => 'window',
    getOSProcessId: () => process.pid,
    getProcessId() {
      return this.id;
    },
    getUserAgent() {
      return this._userAgent ?? ui.userAgent();
    },
    setUserAgent(value) {
      this._userAgent = String(value);
      ui.op(this.id, 'user-agent', this._userAgent);
    },
    get debugger() {
      return (this._debugger ??= new (require('newww/debugger').Debugger)(this));
    },
    get userAgent() {
      return this.getUserAgent();
    },
    set userAgent(value) {
      this.setUserAgent(value);
    },
    getMediaSourceId() {
      return `web-contents-media-stream://${this.id}:1`;
    },
    // Frames come as fast as the page draws, up to 60 a second.
    getFrameRate: () => 60,
    setFrameRate() {},
    frameRate: 60,
    startDrag() {
      process.emitWarning('Dragging files out of a window is not supported by newww', 'NotSupportedWarning');
    },
    startPainting() {},
    stopPainting() {},
    getWebRTCIPHandlingPolicy: () => 'default',
    getWebRTCUDPPortRange: () => ({ min: 0, max: 0 }),
    setWebRTCUDPPortRange() {},
    getAllSharedWorkers: () => [],
    getDevToolsTitle: () => '',
    setDevToolsTitle() {},
    adjustSelection({ start = 0, end = 0 }) {
      run(this, `{ const e = document.activeElement; if (e && e.selectionStart != null) e.setSelectionRange(e.selectionStart + ${+start}, e.selectionEnd + ${+end}); }`);
    },
    sendToFrame(_frame, channel, ...args) {
      this.send(channel, ...args);
    },
    get focusedFrame() {
      return this.mainFrame;
    },
    get zoomFactor() {
      return this.getZoomFactor();
    },
    set zoomFactor(factor) {
      this.setZoomFactor(factor);
    },
    get zoomLevel() {
      return this.getZoomLevel();
    },
    set zoomLevel(level) {
      this.setZoomLevel(level);
    },
    audioMuted: false,
    backgroundThrottling: true,
    hostWebContents: null,
    devToolsWebContents: null,
    opener: null,
    /** There is one world. */
    executeJavaScriptInIsolatedWorld(_world, scripts) {
      return this.executeJavaScript([scripts].flat().map((s) => s.code).join(';\n'));
    },
    unselect: function () {
      run(this, 'getSelection().empty()');
    },
    replace(text) {
      this.insertText(text);
    },
    scrollToTop() {
      run(this, 'scrollTo(0, 0)');
    },
    scrollToBottom() {
      run(this, 'scrollTo(0, document.documentElement.scrollHeight)');
    },
    /** Only the document itself, without its pictures and styles. */
    async savePage(file) {
      fs.writeFileSync(file, await this.executeJavaScript(`'<!DOCTYPE html>' + document.documentElement.outerHTML`));
    },
    /** The page's only frame. */
    get mainFrame() {
      const contents = this;
      return (this._mainFrame ??= {
        get url() {
          return contents.getURL();
        },
        name: '',
        frames: [],
        framesInSubtree: [],
        parent: null,
        frameTreeNodeId: this.id,
        routingId: 1,
        processId: this.id,
        osProcessId: process.pid,
        ipc: this.ipc,
        get top() {
          return this;
        },
        get origin() {
          return new URL(contents.getURL()).origin;
        },
        executeJavaScript: (code) => contents.executeJavaScript(code),
        send: (channel, ...args) => contents.send(channel, ...args),
        postMessage: (...args) => contents.postMessage(...args),
        reload: () => (contents.reload(), true),
        isDestroyed: () => contents.isDestroyed(),
        detached: false,
        frameToken: String(this.id),
        get visibilityState() {
          return contents.getOwnerBrowserWindow().isVisible() ? 'visible' : 'hidden';
        },
        collectJavaScriptCallStack: async () => '',
      });
    },
  });
};
