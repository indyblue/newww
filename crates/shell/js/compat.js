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

module.exports = ({ app, BrowserWindow, WebContents, Menu, NativeImage, nativeImage }) => {
  // ---------------------------------------------------------------- app

  const recent = [];
  let userAgent;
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
    get applicationMenu() {
      return Menu.getApplicationMenu();
    },
    set applicationMenu(menu) {
      Menu.setApplicationMenu(menu);
    },
    get userAgentFallback() {
      return userAgent ?? `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ${app.getName()}/${app.getVersion()} Chrome/${process.versions.chrome} Electron/${process.versions.electron} Safari/537.36`;
    },
    set userAgentFallback(value) {
      userAgent = String(value);
      require('newww/session').session.defaultSession.setUserAgent(userAgent);
    },
  });

  // ---------------------------------------------------------------- nativeImage

  extend(nativeImage, {
    createFromBitmap: (bgra, { width, height }) => nativeImage.createFromBuffer(png(bgra, width, height)),
    async createThumbnailFromPath(file, { width, height }) {
      const image = nativeImage.createFromPath(file);
      const size = image.getSize();
      if (image.isEmpty()) throw new Error(`Failed to load image from path '${file}'`);
      return image.resize({ width: Math.round(size.width * Math.min(width / size.width, height / size.height)) });
    },
  });

  // ---------------------------------------------------------------- BrowserWindow

  extend(BrowserWindow.prototype, {
    ...constant('previewFile closeFilePreview moveAbove setShape addTabbedWindow mergeAllWindows selectNextTab selectPreviousTab setThumbarButtons setThumbnailClip setThumbnailToolTip setAppDetails setSheetOffset setTouchBar refreshPreview hookWindowMessage unhookWindowMessage setAccentColor', undefined),
    ...constant('isTabletMode isDocumentEdited isSimpleFullScreen isWindowMessageHooked isHiddenInMissionControl', false),
    ...constant('isVisibleInAllWindows', true),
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
      return this._userAgent ?? app.userAgentFallback;
    },
    /** For requests of the main process; pages keep reporting ours. */
    setUserAgent(value) {
      this._userAgent = String(value);
    },
    get userAgent() {
      return this.getUserAgent();
    },
    set userAgent(value) {
      this.setUserAgent(value);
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
      });
    },
  });
};
