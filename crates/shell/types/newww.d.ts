// Type definitions for the `newww` module (also importable as `electron`).

/// <reference types="node" />

declare module 'newww' {
  import { EventEmitter } from 'events';
  import { Readable, Writable } from 'stream';

  export interface Rectangle {
    x: number;
    y: number;
    width: number;
    height: number;
  }
  export interface Preventable {
    readonly defaultPrevented: boolean;
    preventDefault(): void;
  }

  // ------------------------------------------------------------ main process

  export interface App extends EventEmitter {
    name: string;
    readonly isPackaged: boolean;
    whenReady(): Promise<void>;
    isReady(): boolean;
    quit(): void;
    exit(code?: number): void;
    /** Starts the app again once it has quit. */
    relaunch(options?: { args?: string[]; execPath?: string }): void;
    focus(): void;
    getName(): string;
    setName(name: string): void;
    getVersion(): string;
    getAppPath(): string;
    getLocale(): string;
    /** `userData` is created when first asked for. */
    getPath(name: PathName): string;
    setPath(name: PathName, path: string): void;
    /** False if the app runs already: quit then. That run gets `second-instance`. */
    requestSingleInstanceLock(additionalData?: any): boolean;
    releaseSingleInstanceLock(): void;
    /** Does something only in packaged apps. */
    setLoginItemSettings(settings: { openAtLogin?: boolean; args?: string[] }): void;
    getLoginItemSettings(): { openAtLogin: boolean };
    setAboutPanelOptions(options: { applicationName?: string; applicationVersion?: string; copyright?: string; credits?: string }): void;
    showAboutPanel(): void;
    on(event: 'second-instance', listener: (event: object, argv: string[], workingDirectory: string, additionalData: any) => void): this;
    on(event: 'ready' | 'window-all-closed' | 'will-finish-launching', listener: () => void): this;
    on(event: 'before-quit' | 'will-quit', listener: (event: Preventable) => void): this;
    on(event: 'quit', listener: (event: object, exitCode: number) => void): this;
    /** Not in Electron: message boxes and file dialogs are windows too, so tests can drive them. */
    on(event: 'web-contents-created', listener: (event: object, contents: WebContents) => void): this;
    on(event: 'dialog-created', listener: (event: object, window: BrowserWindow) => void): this;
    on(
      event: 'browser-window-created' | 'browser-window-focus' | 'browser-window-blur',
      listener: (event: object, window: BrowserWindow) => void,
    ): this;
  }
  export type PathName =
    | 'home' | 'appData' | 'userData' | 'sessionData' | 'logs' | 'temp' | 'exe'
    | 'desktop' | 'documents' | 'downloads' | 'music' | 'pictures' | 'videos';
  export const app: App;

  export interface WebPreferences {
    session?: Session;
    /** Named sessions are in memory unless the name starts with persist:. */
    partition?: string;
    /** Script that runs before the page's own, with access to `require`. */
    preload?: string;
    /** Gives the page itself `require` and `process`. Only for pages you wrote. */
    nodeIntegration?: boolean;
    /** With `false`, pages that are not files themselves may load `file:` URLs. Nothing else changes. */
    webSecurity?: boolean;
    zoomFactor?: number;
  }
  export interface BrowserWindowOptions extends Partial<Rectangle> {
    minWidth?: number;
    minHeight?: number;
    maxWidth?: number;
    maxHeight?: number;
    title?: string;
    icon?: string | NativeImage;
    show?: boolean;
    /** Without a frame, pages mark what moves the window with `-webkit-app-region: drag`. */
    frame?: boolean;
    /** `hidden` is the same as `frame: false`, unless `titleBarOverlay` asks for the buttons of the window. */
    titleBarStyle?: 'default' | 'hidden';
    /** Keeps the title bar of the window manager, which has them. */
    titleBarOverlay?: boolean | { color?: string; symbolColor?: string; height?: number };
    /** The Alt key shows the menu bar. */
    autoHideMenuBar?: boolean;
    resizable?: boolean;
    fullscreen?: boolean;
    alwaysOnTop?: boolean;
    /** Needs a compositor; not on Wayland yet. */
    transparent?: boolean;
    /** `#rgb`, `#rrggbb`, or with `transparent` also `#aarrggbb`. */
    backgroundColor?: string;
    parent?: BrowserWindow;
    webPreferences?: WebPreferences;
  }
  export class BrowserWindow extends EventEmitter {
    constructor(options?: BrowserWindowOptions);
    static getAllWindows(): BrowserWindow[];
    static getFocusedWindow(): BrowserWindow | null;
    static fromId(id: number): BrowserWindow | null;
    static fromWebContents(contents: WebContents): BrowserWindow | null;

    readonly id: number;
    readonly webContents: WebContents;
    /** Holds the views of the window. They are above its own page. */
    contentView: View;

    /** Resolve when the page has loaded. */
    loadFile(path: string, options?: { query?: Record<string, string>; search?: string; hash?: string }): Promise<void>;
    loadURL(url: string): Promise<void>;
    loadHTML(html: string, baseURL?: string): Promise<void>;
    reload(): void;
    capturePage(rect?: Rectangle): Promise<NativeImage>;

    /** Asks the window to close; a `close` listener can prevent it. */
    close(): void;
    destroy(): void;
    isDestroyed(): boolean;
    /** Windows with `modal: true` keep their parent from taking input. A window closes its children. */
    getParentWindow(): BrowserWindow | null;
    setParentWindow(parent: BrowserWindow | null): void;
    getChildWindows(): BrowserWindow[];
    isModal(): boolean;
    setEnabled(on: boolean): void;
    isEnabled(): boolean;
    show(): void;
    hide(): void;
    focus(): void;
    minimize(): void;
    restore(): void;
    maximize(): void;
    unmaximize(): void;
    setFullScreen(on: boolean): void;
    isVisible(): boolean;
    isFocused(): boolean;
    isMinimized(): boolean;
    isMaximized(): boolean;
    isFullScreen(): boolean;

    setTitle(title: string): void;
    getTitle(): string;
    getBounds(): Rectangle;
    setBounds(bounds: Partial<Rectangle>): void;
    getSize(): [number, number];
    setSize(width: number, height: number): void;
    setMinimumSize(width: number, height: number): void;
    setMaximumSize(width: number, height: number): void;
    getPosition(): [number, number];
    setPosition(x: number, y: number): void;
    center(): void;
    setResizable(on: boolean): void;
    setAlwaysOnTop(on: boolean): void;
    setIcon(image: string | NativeImage): void;
    flashFrame(on: boolean): void;
    setIgnoreMouseEvents(ignore: boolean): void;
    setBackgroundColor(color: string): void;
    setMenu(menu: Menu | null): void;
    removeMenu(): void;
    setMenuBarVisibility(visible: boolean): void;
    isMenuBarVisible(): boolean;
    setAutoHideMenuBar(hide: boolean): void;
    getParentWindow(): BrowserWindow | null;
    getChildWindows(): BrowserWindow[];
    isResizable(): boolean;
    isAlwaysOnTop(): boolean;

    on(event: 'close', listener: (event: Preventable) => void): this;
    on(event: 'page-title-updated', listener: (event: Preventable, title: string) => void): this;
    on(
      event:
        | 'closed' | 'ready-to-show' | 'show' | 'hide' | 'focus' | 'blur' | 'resize' | 'move' | 'minimize'
        | 'restore' | 'maximize' | 'unmaximize' | 'enter-full-screen' | 'leave-full-screen',
      listener: () => void,
    ): this;
  }

  export type InputEvent = { modifiers?: ('control' | 'shift' | 'alt' | 'meta')[] } & (
    | { type: 'mouseDown' | 'mouseUp'; x: number; y: number; button?: 'left' | 'middle' | 'right' }
    | { type: 'mouseMove' | 'mouseEnter' | 'mouseLeave'; x: number; y: number }
    | { type: 'mouseWheel'; x: number; y: number; deltaX?: number; deltaY?: number }
    | { type: 'keyDown' | 'keyUp' | 'char'; keyCode: string }
  );
  /** A rectangle in a window that can have others inside. Views added later are on top. */
  export class View extends EventEmitter {
    readonly children: View[];
    addChildView(view: View, index?: number): void;
    removeChildView(view: View): void;
    /** In the parent view. */
    setBounds(bounds: Partial<Rectangle>): void;
    getBounds(): Rectangle;
    setBackgroundColor(color: string): void;
    setBorderRadius(radius: number): void;
    setVisible(on: boolean): void;
    getVisible(): boolean;
    on(event: 'bounds-changed', listener: () => void): this;
  }
  /** A page of its own inside of a window. It stays when the view is taken out; `webContents.close()` ends it. */
  export class WebContentsView extends View {
    constructor(options?: { webPreferences?: WebPreferences; webContents?: WebContents });
    readonly webContents: WebContents;
  }
  /** The older way to have a second page in a window. */
  export class BrowserView {
    constructor(options?: { webPreferences?: WebPreferences });
    readonly webContents: WebContents;
    setBounds(bounds: Partial<Rectangle>): void;
    getBounds(): Rectangle;
    setBackgroundColor(color: string): void;
    setAutoResize(options: { width?: boolean; height?: boolean }): void;
  }
  /** A window without a page of its own, for views. */
  export class BaseWindow extends EventEmitter {
    constructor(options?: BrowserWindowOptions);
    readonly id: number;
    contentView: View;
    static getAllWindows(): BaseWindow[];
    close(): void;
    destroy(): void;
    show(): void;
    hide(): void;
    focus(): void;
    setTitle(title: string): void;
    getBounds(): Rectangle;
    setBounds(bounds: Partial<Rectangle>): void;
    getContentSize(): [number, number];
    on(event: 'close', listener: (event: Preventable) => void): this;
    on(event: 'closed' | 'resize' | 'focus' | 'blur', listener: () => void): this;
  }

  export interface KeyInput {
    type: 'keyDown' | 'keyUp';
    key: string;
    code: string;
    isAutoRepeat: boolean;
    shift: boolean;
    control: boolean;
    alt: boolean;
    meta: boolean;
  }
  export interface PrintToPDFOptions {
    landscape?: boolean;
    /** Off by default, as in Electron. */
    printBackground?: boolean;
    /** 0.1 to 2 */
    scale?: number;
    /** Letter by default; a size is in inches. */
    pageSize?: 'A0' | 'A1' | 'A2' | 'A3' | 'A4' | 'A5' | 'A6' | 'Legal' | 'Letter' | 'Tabloid' | 'Ledger' | { width: number; height: number };
    /** Lets the size in an `@page` rule win over `pageSize`. */
    preferCSSPageSize?: boolean;
    /** In inches; 0.4 by default. */
    margins?: { top?: number; right?: number; bottom?: number; left?: number };
    /** Such as `1-3, 5`. */
    pageRanges?: string;
  }
  export interface PrintOptions extends PrintToPDFOptions {
    silent?: boolean;
    deviceName?: string;
    copies?: number;
    collate?: boolean;
    color?: boolean;
    duplexMode?: 'simplex' | 'shortEdge' | 'longEdge';
  }
  export interface WebContents extends EventEmitter {
    readonly id: number;
    /** IPC from this window only. */
    readonly ipc: IpcMain;
    loadFile: BrowserWindow['loadFile'];
    loadURL: BrowserWindow['loadURL'];
    loadHTML: BrowserWindow['loadHTML'];
    reload(): void;
    /** Marks the text in the page and goes to it. The same text again goes to the next place. Answered by `found-in-page`. */
    findInPage(text: string, options?: { forward?: boolean; matchCase?: boolean }): number;
    stopFindInPage(action: 'clearSelection' | 'keepSelection' | 'activateSelection'): void;
    readonly navigationHistory: NavigationHistory;
    send(channel: string, ...args: any[]): void;
    /** The ports arrive as `event.ports`. */
    postMessage(channel: string, message: any, transfer?: MessagePortMain[]): void;
    /** The result must be cloneable; promises are awaited. */
    executeJavaScript(code: string): Promise<any>;
    /** Resolves with a key for `removeInsertedCSS`. */
    insertCSS(css: string): Promise<string>;
    removeInsertedCSS(key: string): Promise<void>;
    /** Text stays selectable and links work. Lines and small boxes are not cut by page breaks. */
    printToPDF(options?: PrintToPDFOptions): Promise<Buffer>;
    /** Without `silent`, asks whether to print or to save a PDF. Printing uses CUPS. */
    print(options?: PrintOptions, callback?: (success: boolean, failureReason: string) => void): void;
    getPrintersAsync(): Promise<{ name: string; displayName: string; description: string; isDefault: boolean }[]>;
    insertText(text: string): Promise<void>;
    sendInputEvent(event: InputEvent): void;
    /** Resolves once loading, pending work and painting are done, or after two seconds of endless animation. For tests. */
    settle(): Promise<void>;
    /** `rect` is in device pixels. */
    capturePage(rect?: Rectangle): Promise<NativeImage>;
    setZoomFactor(factor: number): void;
    getZoomFactor(): number;
    setZoomLevel(level: number): void;
    getZoomLevel(): number;
    downloadURL(url: string, options?: { headers?: Record<string, string> }): void;
    isLoading(): boolean;
    focus(): void;
    undo(): void;
    redo(): void;
    cut(): void;
    copy(): void;
    paste(): void;
    delete(): void;
    selectAll(): void;
    readonly session: Session;
    /** The DevTools protocol without `--inspect`. */
    readonly debugger: Debugger;
    readonly mainFrame: WebFrameMain;
    /** For requests from now on and the next page. Pages start with `app.userAgentFallback`. */
    setUserAgent(userAgent: string): void;
    getUserAgent(): string;
    /** Closes the window as a bug in newww would, to test for that. */
    forcefullyCrashRenderer(): void;
    getURL(): string;
    getTitle(): string;
    isDestroyed(): boolean;
    setWindowOpenHandler(
      handler: (details: { url: string; frameName: string }) =>
        | { action: 'deny' }
        | { action: 'allow'; overrideBrowserWindowOptions?: BrowserWindowOptions },
    ): void;
    on(event: 'did-finish-load' | 'dom-ready' | 'did-start-loading' | 'did-stop-loading', listener: (event: object) => void): this;
    on(event: 'did-fail-load', listener: (event: object, code: number, reason: string, url: string) => void): this;
    /** A bug in newww closed the window; the app goes on. */
    on(event: 'render-process-gone', listener: (event: object, details: { reason: 'crashed'; exitCode: number }) => void): this;
    /** Before the page sees a key, unless prevented. */
    on(event: 'before-input-event', listener: (event: Preventable, input: KeyInput) => void): this;
    on(event: 'found-in-page', listener: (event: object, result: FoundInPageResult) => void): this;
    /** Without a listener, right clicks on editable or selected text show a menu for editing. */
    on(event: 'context-menu', listener: (event: object, params: ContextMenuParams) => void): this;
    /** The address changed without another document, by `history.pushState()` or a fragment. */
    on(event: 'did-navigate-in-page', listener: (event: object, url: string, isMainFrame: boolean) => void): this;
    on(event: 'did-start-navigation', listener: (event: { url: string }, url: string) => void): this;
    on(event: 'did-create-window', listener: (window: BrowserWindow, details: { url: string; frameName: string }) => void): this;
    on(event: 'ipc-message' | 'ipc-message-sync', listener: (event: IpcMainEvent, channel: string, ...args: any[]) => void): this;
    on(event: 'did-navigate', listener: (event: object, url: string) => void): this;
    on(event: 'will-navigate', listener: (event: Preventable, url: string) => void): this;
    on(event: 'console-message', listener: (event: { level: string; message: string }) => void): this;
    on(event: 'destroyed', listener: () => void): this;
    on(event: string, listener: (...args: any[]) => void): this;
  }
  /** `Runtime`, `Debugger`, screenshots, PDF and input. Scripts from before `attach` can only be debugged after a reload. */
  export interface Debugger extends EventEmitter {
    attach(protocolVersion?: string): void;
    detach(): void;
    isAttached(): boolean;
    sendCommand(method: string, params?: object): Promise<any>;
    on(event: 'message', listener: (event: object, method: string, params: any, sessionId: string) => void): this;
    on(event: 'detach', listener: (event: object, reason: string) => void): this;
  }
  /** The page itself; the frames in it are not listed. */
  export interface WebFrameMain {
    readonly url: string;
    readonly origin: string;
    readonly processId: number;
    readonly routingId: number;
    readonly ipc: IpcMain;
    readonly top: WebFrameMain;
    executeJavaScript(code: string): Promise<any>;
    send(channel: string, ...args: any[]): void;
    postMessage(channel: string, message: any, transfer?: MessagePortMain[]): void;
    reload(): boolean;
    isDestroyed(): boolean;
  }
  export const webFrameMain: { fromId(processId: number, routingId: number): WebFrameMain | undefined };
  export interface NavigationHistory {
    canGoBack(): boolean;
    canGoForward(): boolean;
    canGoToOffset(offset: number): boolean;
    goBack(): void;
    goForward(): void;
    goToOffset(offset: number): void;
    goToIndex(index: number): void;
    getActiveIndex(): number;
    length(): number;
    getEntryAtIndex(index: number): { url: string; title: string } | null;
    getAllEntries(): { url: string; title: string }[];
    clear(): void;
  }
  export interface FoundInPageResult {
    requestId: number;
    matches: number;
    /** Counts from 1. */
    activeMatchOrdinal: number;
    selectionArea: Rectangle;
    finalUpdate: boolean;
  }
  export interface ContextMenuParams {
    x: number;
    y: number;
    linkURL: string;
    linkText: string;
    srcURL: string;
    pageURL: string;
    mediaType: 'none' | 'image' | 'audio' | 'video' | 'canvas';
    hasImageContents: boolean;
    selectionText: string;
    isEditable: boolean;
    editFlags: Record<'canUndo' | 'canRedo' | 'canCut' | 'canCopy' | 'canPaste' | 'canDelete' | 'canSelectAll', boolean>;
  }
  export interface NativeImage {
    toPNG(): Buffer;
    /** `quality` goes from 0 to 100. */
    toJPEG(quality: number): Buffer;
    /** Rows of BGRA pixels. */
    toBitmap(): Buffer;
    toDataURL(): string;
    getSize(): { width: number; height: number };
    isEmpty(): boolean;
    crop(rect: Rectangle): NativeImage;
    resize(options: { width?: number; height?: number }): NativeImage;
    getAspectRatio(): number;
  }
  export const nativeImage: {
    createEmpty(): NativeImage;
    /** Empty if the file cannot be read. */
    createFromPath(path: string): NativeImage;
    /** Rows of BGRA pixels. */
    createFromBitmap(buffer: Uint8Array, options: { width: number; height: number }): NativeImage;
    createThumbnailFromPath(path: string, size: { width: number; height: number }): Promise<NativeImage>;
    createFromBuffer(buffer: Uint8Array): NativeImage;
    createFromDataURL(url: string): NativeImage;
  };

  export const protocol: {
    /** Answers all requests of pages for `scheme://...`. Also `file`, where `net.fetch` with `bypassCustomProtocolHandlers` reads the file. */
    handle(scheme: string, handler: (request: Request) => Response | Promise<Response>): void;
    unhandle(scheme: string): void;
    isProtocolHandled(scheme: string): boolean;
    /** Older forms of `handle`; `intercept...` is the same. There are also String, Buffer, Stream and Http. */
    registerFileProtocol(scheme: string, handler: (request: { url: string; method: string }, callback: (answer: string | { path: string }) => void) => void): boolean;
    unregisterProtocol(scheme: string): boolean;
    /** Does nothing: all schemes have the same rights. */
    registerSchemesAsPrivileged(schemes: object[]): void;
  };
  export const net: {
    /** `fetch` that also knows `file:` and handled schemes. */
    fetch(input: string | URL | Request, options?: RequestInit & { bypassCustomProtocolHandlers?: boolean }): Promise<Response>;
    /** Older form of `fetch`. Without `credentials` or `useSessionCookies` it knows no cookies. */
    request(options: string | ClientRequestOptions, listener?: (response: IncomingMessage) => void): ClientRequest;
    isOnline(): boolean;
  };
  export interface ClientRequestOptions {
    session?: Session;
    partition?: string;
    url?: string;
    method?: string;
    headers?: Record<string, string | string[]>;
    credentials?: 'include' | 'omit' | 'same-origin';
    useSessionCookies?: boolean;
    redirect?: 'follow' | 'manual' | 'error';
    protocol?: string;
    host?: string;
    hostname?: string;
    port?: number;
    path?: string;
  }
  export interface IncomingMessage extends Readable {
    statusCode: number;
    statusMessage: string;
    headers: Record<string, string | string[]>;
    rawHeaders: string[];
    httpVersion: string;
  }
  export interface ClientRequest extends Writable {
    setHeader(name: string, value: string): void;
    getHeader(name: string): string | undefined;
    removeHeader(name: string): void;
    /** Only while `redirect` is emitted. */
    followRedirect(): void;
    abort(): void;
    on(event: 'response', listener: (response: IncomingMessage) => void): this;
    on(event: 'redirect', listener: (statusCode: number, method: string, url: string, headers: Record<string, string[]>) => void): this;
    on(event: string, listener: (...args: any[]) => void): this;
  }

  export interface Cookie {
    name: string;
    value: string;
    /** With a dot in front unless `hostOnly`. */
    domain?: string;
    hostOnly?: boolean;
    path?: string;
    secure?: boolean;
    httpOnly?: boolean;
    session?: boolean;
    /** In seconds since 1970. */
    expirationDate?: number;
    /** Kept, but not enforced. */
    sameSite: 'unspecified' | 'no_restriction' | 'lax' | 'strict';
  }
  /** Those of `net.fetch` and of `fetch` and `WebSocket` in windows. Not of `document.cookie`, nor of Node's `fetch`. */
  export interface Cookies extends EventEmitter {
    get(filter: { url?: string; name?: string; domain?: string; path?: string; secure?: boolean; session?: boolean; httpOnly?: boolean }): Promise<Cookie[]>;
    set(details: Partial<Omit<Cookie, 'hostOnly' | 'session'>> & { url: string }): Promise<void>;
    remove(url: string, name: string): Promise<void>;
    flushStore(): Promise<void>;
    on(event: 'changed', listener: (event: object, cookie: Cookie, cause: string, removed: boolean) => void): this;
  }
  export interface RequestFilter {
    /** Patterns such as `https://*.example.com/*`. */
    urls: string[];
    excludeUrls?: string[];
    types?: string[];
  }
  export interface RequestDetails {
    id: number;
    url: string;
    method: string;
    resourceType: 'xhr';
    timestamp: number;
    /** Missing for requests of the main process. */
    webContentsId?: number;
    webContents?: WebContents;
  }
  type RequestEvent<Details, Answer> = {
    (filter: RequestFilter, listener: ((details: RequestDetails & Details, callback: (answer: Answer) => void) => void) | null): void;
    (listener: ((details: RequestDetails & Details, callback: (answer: Answer) => void) => void) | null): void;
  };
  type RequestNews<Details> = {
    (filter: RequestFilter, listener: ((details: RequestDetails & Details) => void) | null): void;
    (listener: ((details: RequestDetails & Details) => void) | null): void;
  };
  type ResponseDetails = { statusCode: number; statusLine: string; responseHeaders: Record<string, string[]> };
  /** For `fetch` in windows and `net`: once for each request, not for each redirect. */
  export interface WebRequest {
    onBeforeRequest: RequestEvent<{ uploadData?: { type: 'rawData'; bytes: Buffer }[] }, { cancel?: boolean; redirectURL?: string }>;
    onBeforeSendHeaders: RequestEvent<{ requestHeaders: Record<string, string> }, { cancel?: boolean; requestHeaders?: Record<string, string | string[]> }>;
    onSendHeaders: RequestNews<{ requestHeaders: Record<string, string | string[]> }>;
    /** The status cannot be changed. */
    onHeadersReceived: RequestEvent<ResponseDetails, { cancel?: boolean; responseHeaders?: Record<string, string | string[]> }>;
    onResponseStarted: RequestNews<ResponseDetails>;
    /** Once the headers are there. */
    onCompleted: RequestNews<ResponseDetails>;
    onErrorOccurred: RequestNews<{ error: string }>;
  }
  /** Without a save path by the end of `will-download`, the user is asked for one. */
  export interface DownloadItem extends EventEmitter {
    getURL(): string;
    getFilename(): string;
    getMimeType(): string;
    /** 0 if unknown. */
    getTotalBytes(): number;
    getReceivedBytes(): number;
    /** -1 if the size is unknown. */
    getPercentComplete(): number;
    getState(): 'progressing' | 'completed' | 'cancelled' | 'interrupted';
    setSavePath(path: string): void;
    getSavePath(): string;
    setSaveDialogOptions(options: FileDialogOptions): void;
    pause(): void;
    isPaused(): boolean;
    resume(): void;
    cancel(): void;
    on(event: 'updated', listener: (event: object, state: 'progressing') => void): this;
    on(event: 'done', listener: (event: object, state: 'completed' | 'cancelled' | 'interrupted') => void): this;
  }
  export interface Session extends EventEmitter {
    downloadURL(url: string, options?: { headers?: Record<string, string> }): void;
    /** A link with `download` was clicked, or `downloadURL` called. `webContents` is null for downloads of the session. */
    on(event: 'will-download', listener: (event: Preventable, item: DownloadItem, webContents: WebContents | null) => void): this;
    readonly cookies: Cookies;
    readonly webRequest: WebRequest;
    protocol: typeof protocol;
    fetch: (typeof net)['fetch'];
    readonly storagePath: string | null;
    getStoragePath(): string | null;
    getUserAgent(): string;
    /** For `net` and windows opened from now on. */
    setUserAgent(userAgent: string): void;
    /** Clear cookies, localStorage and IndexedDB, optionally for one origin. */
    clearStorageData(options?: { origin?: string; storages?: string[] }): Promise<void>;
    clearData(options?: { origins?: string[]; dataTypes?: string[] }): Promise<void>;
    /** Nothing is cached, so this only answers. */
    clearCache(): Promise<void>;
    getCacheSize(): Promise<number>;
    /** Rejects proxies: there is no support for them. */
    setProxy(config: { mode?: string; proxyRules?: string; pacScript?: string }): Promise<void>;
    resolveProxy(url: string): Promise<string>;
    flushStorageData(): void;
    /** For windows opened from now on; they run before the window's own. */
    registerPreloadScript(script: { type: 'frame' | 'service-worker'; id?: string; filePath: string }): string;
    unregisterPreloadScript(id: string): void;
    getPreloadScripts(): { type: 'frame'; id: string; filePath: string }[];
    isPersistent(): boolean;
  }
  export const session: { defaultSession: Session; fromPartition(partition: string): Session; fromPath(path: string): Session };
  /** On X11 these work in all programs, elsewhere only in the app's own windows. */
  export const globalShortcut: {
    /** False if another program has the keys. */
    register(accelerator: string, callback: () => void): boolean;
    isRegistered(accelerator: string): boolean;
    unregister(accelerator: string): void;
    unregisterAll(): void;
  };

  export interface IpcMainEvent {
    readonly sender: WebContents;
    readonly senderId: number;
    readonly senderFrame: WebFrameMain;
    /** From `ipcRenderer.postMessage`. */
    readonly ports: MessagePortMain[];
    reply(channel: string, ...args: any[]): void;
    /** Answers `ipcRenderer.sendSync`. */
    returnValue: any;
  }
  export interface IpcMain extends EventEmitter {
    on(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => void): this;
    once(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => void): this;
    /** Answers `ipcRenderer.invoke`. */
    handle(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => any): void;
    handleOnce(channel: string, listener: (event: IpcMainEvent, ...args: any[]) => any): void;
    removeHandler(channel: string): void;
  }
  export const ipcMain: IpcMain;

  export type MenuItemConstructorOptions = MenuItemOptions;
  export type BrowserWindowConstructorOptions = BrowserWindowOptions;
  export interface MenuItemOptions {
    id?: string;
    label?: string;
    type?: 'normal' | 'separator' | 'submenu' | 'checkbox' | 'radio';
    /** Such as `CmdOrCtrl+Shift+Z`. */
    accelerator?: string;
    enabled?: boolean;
    visible?: boolean;
    checked?: boolean;
    submenu?: MenuItemOptions[] | Menu;
    role?:
      | 'quit' | 'close' | 'minimize' | 'reload' | 'toggleFullScreen' | 'resetZoom' | 'zoomIn' | 'zoomOut' | 'about'
      | 'undo' | 'redo' | 'cut' | 'copy' | 'paste' | 'delete' | 'selectAll'
      | 'fileMenu' | 'editMenu' | 'viewMenu' | 'windowMenu';
    click?: (item: MenuItem, window: BrowserWindow | undefined, event: object) => void;
  }
  export class MenuItem {
    constructor(options: MenuItemOptions);
    id?: string;
    click: () => void;
    label: string;
    enabled: boolean;
    visible: boolean;
    checked: boolean;
    submenu?: Menu;
  }
  export class Menu {
    items: MenuItem[];
    static buildFromTemplate(template: (MenuItemOptions | MenuItem)[]): Menu;
    static setApplicationMenu(menu: Menu | null): void;
    static getApplicationMenu(): Menu | null;
    append(item: MenuItem): void;
    insert(index: number, item: MenuItem): void;
    getMenuItemById(id: string): MenuItem | null;
    /** Opens at the pointer unless a position is given. */
    popup(options?: { window?: BrowserWindow; x?: number; y?: number; callback?: () => void }): void;
  }

  export interface MessageBoxOptions {
    message: string;
    detail?: string;
    type?: 'none' | 'info' | 'question' | 'warning' | 'error';
    title?: string;
    buttons?: string[];
    defaultId?: number;
    cancelId?: number;
    checkboxLabel?: string;
    checkboxChecked?: boolean;
  }
  export interface FileDialogOptions {
    title?: string;
    defaultPath?: string;
    buttonLabel?: string;
    filters?: { name: string; extensions: string[] }[];
  }
  export interface OpenDialogOptions extends FileDialogOptions {
    properties?: ('openFile' | 'openDirectory' | 'multiSelections' | 'showHiddenFiles')[];
  }
  type Dialog<O, R> = { (options: O): Promise<R>; (window: BrowserWindow, options: O): Promise<R> };
  type DialogSync<O, R> = { (options: O): R; (window: BrowserWindow, options: O): R };
  export const dialog: {
    showMessageBox: Dialog<MessageBoxOptions, { response: number; checkboxChecked: boolean }>;
    showOpenDialog: Dialog<OpenDialogOptions, { canceled: boolean; filePaths: string[] }>;
    showSaveDialog: Dialog<FileDialogOptions, { canceled: boolean; filePath: string }>;
    showErrorBox(title: string, content: string): void;
    /** These block the main process until the user answers. */
    showMessageBoxSync: DialogSync<MessageBoxOptions, number>;
    showOpenDialogSync: DialogSync<OpenDialogOptions, string[] | undefined>;
    showSaveDialogSync: DialogSync<FileDialogOptions, string>;
  };

  export const shell: {
    /** Any address the desktop has a program for, also `file:`. Check addresses that come from a page. */
    openExternal(url: string): Promise<void>;
    /** Resolves to an error message, or an empty string. */
    openPath(path: string): Promise<string>;
    showItemInFolder(path: string): void;
    trashItem(path: string): Promise<void>;
    beep(): void;
  };
  export interface NotificationOptions {
    title?: string;
    body?: string;
    icon?: string;
    silent?: boolean;
    urgency?: 'low' | 'normal' | 'critical';
    timeoutType?: 'default' | 'never';
    actions?: { type: 'button'; text: string }[];
  }
  export class Notification extends EventEmitter {
    constructor(options?: NotificationOptions);
    static isSupported(): boolean;
    show(): void;
    close(): void;
    on(event: 'show' | 'click' | 'close', listener: () => void): this;
    on(event: 'action', listener: (event: object, index: number) => void): this;
    on(event: 'failed', listener: (event: object, error: string) => void): this;
  }
  /** Icon in the desktop's tray. On a desktop without one it does nothing. */
  export class Tray extends EventEmitter {
    /** A path, or a picture such as `nativeImage` makes. Relative paths start at the app's folder. */
    constructor(image: string | NativeImage);
    setImage(image: string | NativeImage): void;
    setToolTip(text: string): void;
    setTitle(title: string): void;
    getTitle(): string;
    /** Opened by a right click, and by a left one if nobody listens for `click`. */
    setContextMenu(menu: Menu | null): void;
    destroy(): void;
    isDestroyed(): boolean;
    on(
      event: 'click' | 'right-click' | 'middle-click',
      listener: (event: object, bounds: Rectangle, position: { x: number; y: number }) => void,
    ): this;
  }
  export interface Display {
    id: number;
    scaleFactor: number;
    bounds: Rectangle;
    workArea: Rectangle;
    size: { width: number; height: number };
    workAreaSize: { width: number; height: number };
  }
  export const screen: EventEmitter & {
    getPrimaryDisplay(): Display;
    getAllDisplays(): Display[];
    getDisplayNearestPoint(point: { x: number; y: number }): Display;
    getDisplayMatching(rect: Rectangle): Display;
    /** The top left corner where the system does not tell, as on Wayland. */
    getCursorScreenPoint(): { x: number; y: number };
  };
  export const nativeTheme: EventEmitter & {
    readonly shouldUseDarkColors: boolean;
    themeSource: 'system' | 'light' | 'dark';
  };

  /** One end of a channel. Messages wait until `start()`. Send ports with the `postMessage` methods. */
  export class MessagePortMain extends EventEmitter {
    postMessage(message: any, transfer?: MessagePortMain[]): void;
    start(): void;
    close(): void;
    on(event: 'message', listener: (event: { data: any; ports: MessagePortMain[] }) => void): this;
    on(event: 'close', listener: () => void): this;
  }
  export class MessageChannelMain {
    readonly port1: MessagePortMain;
    readonly port2: MessagePortMain;
  }

  // These exist so that apps start. They reject, or send `error`, with `ERR_NOT_SUPPORTED`.

  /** Collects nothing; `start` warns about that. */
  export const crashReporter: {
    start(options?: { submitURL?: string; uploadToServer?: boolean; extra?: Record<string, string> }): void;
    getLastCrashReport(): null;
    getUploadedReports(): never[];
    getUploadToServer(): boolean;
    setUploadToServer(upload: boolean): void;
    addExtraParameter(key: string, value: string): void;
    removeExtraParameter(key: string): void;
    getParameters(): Record<string, string>;
  };
  /** `checkForUpdates` always ends with `error`. */
  export const autoUpdater: EventEmitter & {
    setFeedURL(options: { url: string } | string): void;
    getFeedURL(): string;
    checkForUpdates(): void;
    quitAndInstall(): void;
  };
  export const systemPreferences: EventEmitter & {
    getAnimationSettings(): { shouldRenderRichAnimation: boolean; scrollAnimationsEnabledBySystem: boolean; prefersReducedMotion: boolean };
  };
  export const desktopCapturer: { getSources(options: object): Promise<never> };
  export const netLog: { readonly currentlyLogging: boolean; startLogging(path: string): Promise<never>; stopLogging(): Promise<never> };
  export const contentTracing: { getCategories(): Promise<string[]>; startRecording(options: object): Promise<never>; stopRecording(path?: string): Promise<never> };

  /** A script of the app in a process of its own, with all of Node. */
  export class UtilityProcess extends EventEmitter {
    /** Undefined before `spawn` and after `exit`. */
    readonly pid: number | undefined;
    /** With `stdio: 'pipe'`. */
    readonly stdout: Readable | null;
    readonly stderr: Readable | null;
    postMessage(message: any, transfer?: MessagePortMain[]): void;
    /** With SIGTERM. */
    kill(): boolean;
    on(event: 'spawn', listener: () => void): this;
    on(event: 'message', listener: (message: any) => void): this;
    on(event: 'exit', listener: (code: number) => void): this;
  }
  export const utilityProcess: {
    /** After `ready`. The script talks through `process.parentPort`. */
    fork(
      modulePath: string,
      args?: string[],
      options?: {
        env?: Record<string, string | undefined>;
        execArgv?: string[];
        cwd?: string;
        stdio?: 'pipe' | 'ignore' | 'inherit' | ('pipe' | 'ignore' | 'inherit')[];
        serviceName?: string;
      },
    ): UtilityProcess;
  };
  /** `process.parentPort` in a script of `utilityProcess.fork`. */
  export interface ParentPort extends EventEmitter {
    postMessage(message: any, transfer?: MessagePortMain[]): void;
    on(event: 'message', listener: (event: { data: any; ports: MessagePortMain[] }) => void): this;
  }

  /** Encryption with a key kept by the desktop's keyring (Secret Service). Calls may wait for the user to unlock it. */
  export const safeStorage: {
    /** False before `ready` and where there is no keyring. */
    isEncryptionAvailable(): boolean;
    encryptString(plainText: string): Buffer;
    decryptString(encrypted: Buffer): string;
    /** Without a keyring, lets `encryptString` pass text through. Nothing is encrypted then. */
    setUsePlainTextEncryption(usePlainText: boolean): void;
    /** `basic_text` means that there is no keyring. */
    getSelectedStorageBackend(): 'unknown' | 'basic_text' | 'gnome_libsecret';
  };
  /** Events come from logind and UPower. */
  export const powerMonitor: EventEmitter & {
    on(event: 'suspend' | 'resume' | 'on-ac' | 'on-battery' | 'shutdown' | 'lock-screen' | 'unlock-screen', listener: () => void): EventEmitter;
    readonly onBatteryPower: boolean;
    isOnBatteryPower(): boolean;
    /** In seconds. Known on X11 and GNOME; elsewhere 0 until the desktop itself takes the session for idle. */
    getSystemIdleTime(): number;
    getSystemIdleState(idleThreshold: number): 'active' | 'idle' | 'locked';
    getCurrentThermalState(): 'unknown';
  };
  export const powerSaveBlocker: {
    start(type: 'prevent-app-suspension' | 'prevent-display-sleep'): number;
    stop(id: number): boolean;
    /** Turns false if the desktop has no service for it. */
    isStarted(id: number): boolean;
  };

  // ------------------------------------------------------------ both sides

  export const clipboard: {
    readText(): string;
    writeText(text: string): void;
    readHTML(): string;
    writeHTML(html: string): void;
    readRTF(): string;
    writeRTF(rtf: string): void;
    /** In the main process only; pages have `navigator.clipboard.read()`. */
    readImage(): NativeImage;
    writeImage(image: NativeImage): void;
    readBookmark(): { title: string; url: string };
    writeBookmark(title: string, url: string): void;
    /** Several forms of the same thing. What pastes it takes the one it likes best. */
    write(data: { text?: string; html?: string; rtf?: string; image?: NativeImage; bookmark?: string }): void;
    /** Text of a format, by its MIME type. */
    read(format: string): string;
    /** MIME types. */
    availableFormats(): string[];
    has(format: string): boolean;
    readBuffer(format: string): Buffer;
    writeBuffer(format: string, data: Uint8Array): void;
    clear(): void;
  };

  // ------------------------------------------------------------ windows (preload scripts)

  export const ipcRenderer: EventEmitter & {
    send(channel: string, ...args: any[]): void;
    /** Blocks the window until the main process sets `event.returnValue`. */
    sendSync(channel: string, ...args: any[]): any;
    invoke(channel: string, ...args: any[]): Promise<any>;
    postMessage(channel: string, message: any, transfer?: (MessagePort | ArrayBuffer)[]): void;
    on(channel: string, listener: (event: { ports: MessagePort[] }, ...args: any[]) => void): EventEmitter;
    once(channel: string, listener: (event: { ports: MessagePort[] }, ...args: any[]) => void): EventEmitter;
  };
  export const contextBridge: {
    /** Defines a frozen global for the page. Preload and page share one JS context. */
    exposeInMainWorld(key: string, api: any): void;
  };
  export const webFrame: { setZoomFactor(factor: number): void; getZoomFactor(): number };
}

declare module 'electron' {
  export * from 'newww';
}
declare module 'electron/main' {
  export * from 'newww';
}
declare module 'electron/renderer' {
  export * from 'newww';
}
declare module 'electron/common' {
  export * from 'newww';
}
declare namespace NodeJS {
  interface Process {
    /** In scripts of `utilityProcess.fork`. */
    parentPort: import('newww').ParentPort;
    readonly resourcesPath: string;
  }
}

// What pages can import besides scripts.
declare module '*.css' {}
declare module '*.svg' {
  const url: string;
  export default url;
}
declare module '*.png' {
  const url: string;
  export default url;
}
declare module '*.jpg' {
  const url: string;
  export default url;
}
declare module '*.jpeg' {
  const url: string;
  export default url;
}
declare module '*.gif' {
  const url: string;
  export default url;
}
declare module '*.webp' {
  const url: string;
  export default url;
}
declare module '*.avif' {
  const url: string;
  export default url;
}
declare module '*.ico' {
  const url: string;
  export default url;
}
declare module '*.ttf' {
  const url: string;
  export default url;
}
declare module '*.woff' {
  const url: string;
  export default url;
}
declare module '*.woff2' {
  const url: string;
  export default url;
}
