// Type definitions for the `newww` module (also importable as `electron`).

declare module 'newww' {
  import { EventEmitter } from 'events';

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
    /** Script that runs before the page's own, with access to `require`. */
    preload?: string;
    /** Gives the page itself `require` and `process`. Only for pages you wrote. */
    nodeIntegration?: boolean;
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
    /** `hidden` is the same as `frame: false`. */
    titleBarStyle?: 'default' | 'hidden';
    /** The Alt key shows the menu bar. */
    autoHideMenuBar?: boolean;
    resizable?: boolean;
    fullscreen?: boolean;
    alwaysOnTop?: boolean;
    transparent?: boolean;
    /** `#rgb`, `#rrggbb` or `#aarrggbb`. */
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
    /** Resolves once loading, pending work and painting are done. For tests. */
    settle(): Promise<void>;
    /** `rect` is in device pixels. */
    capturePage(rect?: Rectangle): Promise<NativeImage>;
    setZoomFactor(factor: number): void;
    getZoomFactor(): number;
    setZoomLevel(level: number): void;
    getZoomLevel(): number;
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
    on(event: 'will-navigate', listener: (event: Preventable, url: string) => void): this;
    on(event: 'console-message', listener: (event: { level: string; message: string }) => void): this;
    on(event: 'destroyed', listener: () => void): this;
  }
  export interface NativeImage {
    toPNG(): Buffer;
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
    createFromBuffer(buffer: Uint8Array): NativeImage;
    createFromDataURL(url: string): NativeImage;
  };

  export const protocol: {
    /** Answers all requests of pages for `scheme://...`. */
    handle(scheme: string, handler: (request: Request) => Response | Promise<Response>): void;
    unhandle(scheme: string): void;
    isProtocolHandled(scheme: string): boolean;
    /** Does nothing: all schemes have the same rights. */
    registerSchemesAsPrivileged(schemes: object[]): void;
  };
  export const net: {
    /** `fetch` that also knows `file:` and handled schemes. */
    fetch(input: string | URL | Request, options?: RequestInit): Promise<Response>;
    isOnline(): boolean;
  };
  export interface Session extends EventEmitter {
    protocol: typeof protocol;
    fetch: (typeof net)['fetch'];
  }
  export const session: { defaultSession: Session };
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
    /** http, https and mailto only. */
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

  /** A script of the app in a process of its own, with all of Node. */
  export class UtilityProcess extends EventEmitter {
    /** Undefined before `spawn` and after `exit`. */
    readonly pid: number | undefined;
    /** With `stdio: 'pipe'`. */
    readonly stdout: import('stream').Readable | null;
    readonly stderr: import('stream').Readable | null;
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

  export const clipboard: { readText(): string; writeText(text: string): void };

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
