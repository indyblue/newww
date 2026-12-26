// Tray icons on Linux: a StatusNotifierItem with a com.canonical.dbusmenu menu.
'use strict';

const { app, BrowserWindow } = require('newww');
const EventEmitter = require('events');
const fs = require('fs');
const path = require('path');
const { Bus, Variant, DBUS } = require('newww/dbus');
const { pixels } = native('tray');

const ITEM = 'org.kde.StatusNotifierItem';
const WATCHER = 'org.kde.StatusNotifierWatcher';
const MENU = 'com.canonical.dbusmenu';
const ITEM_PATH = '/StatusNotifierItem';
const MENU_PATH = '/MenuBar';
// What KDE's own library says instead of a menu.
const NO_MENU = '/NO_DBUSMENU';
let count = 0;

/** `[width, height, ARGB bytes]` of a picture file or a `nativeImage`; null if it is empty. */
function load(image) {
  if (typeof image === 'string') {
    const file = path.resolve(app.getAppPath(), image);
    const found = fs.existsSync(file) ? pixels(fs.readFileSync(file)) : null;
    if (!found) throw new Error(`Failed to load image from path '${image}'`);
    return found;
  }
  if (typeof image?.toPNG !== 'function') throw new TypeError('Expected an image path or a nativeImage');
  return image.isEmpty() ? null : pixels(image.toPNG());
}

const KEYS = { cmdorctrl: 'Control', commandorcontrol: 'Control', ctrl: 'Control', control: 'Control', alt: 'Alt', option: 'Alt', shift: 'Shift', super: 'Super', meta: 'Super' };
/** Properties of a menu item. Only what differs from the default has to be there. */
function describe(item) {
  const p = {};
  if (item.type === 'separator') p.type = new Variant('s', 'separator');
  // Underscores mark the access key here, not `&`.
  else p.label = new Variant('s', item.label.replaceAll('_', '__').replace(/&(.)/g, (_, c) => (c === '&' ? '&' : '_' + c)));
  if (!item.enabled) p.enabled = new Variant('b', false);
  if (!item.visible) p.visible = new Variant('b', false);
  if (item.type === 'checkbox' || item.type === 'radio') {
    p['toggle-type'] = new Variant('s', item.type === 'radio' ? 'radio' : 'checkmark');
    p['toggle-state'] = new Variant('i', item.checked ? 1 : 0);
  }
  if (item.accelerator) p.shortcut = new Variant('aas', [String(item.accelerator).split('+').map((k) => KEYS[k.toLowerCase()] ?? k)]);
  if (item.submenu) p['children-display'] = new Variant('s', 'submenu');
  return p;
}

class Tray extends EventEmitter {
  #image;
  #toolTip = '';
  #title = '';
  #menu = null;
  #bus = null;
  #destroyed = false;
  /** Numbers of menu items, which stay the same while the menu changes. */
  #ids = new WeakMap();
  #lastId = 0;
  #revision = 1;
  #shown = '';

  constructor(image) {
    super();
    this.#image = load(image);
    // Without a bus there is no tray, which is no reason for an app to fail.
    this.#start().catch(() => {});
  }
  async #start() {
    // A connection each, as all items have the same path.
    const bus = await Bus.connect();
    if (this.#destroyed) return bus.close();
    this.#bus = bus;
    this.#export(bus);
    const name = `${ITEM}-${process.pid}-${++count}`;
    await bus.requestName(name);
    const register = () => bus.call({ destination: WATCHER, path: '/StatusNotifierWatcher', interface: WATCHER, member: 'RegisterStatusNotifierItem', signature: 's', body: [name] }).catch(() => {});
    // The tray may appear later, or start again.
    bus.on('signal', (m) => {
      if (m.member === 'NameOwnerChanged' && m.body[0] === WATCHER && m.body[2]) register();
    });
    await bus.match({ sender: DBUS.destination, member: 'NameOwnerChanged', arg0: WATCHER });
    register();
  }

  #export(bus) {
    const pixmaps = () => (this.#image ? [this.#image] : []);
    const clicked = (event) => (x, y) => {
      process.nextTick(() => this.emit(event, { altKey: false, shiftKey: false, ctrlKey: false, metaKey: false }, { x, y, width: 0, height: 0 }, { x, y }));
      return [];
    };
    const text = (value) => ['s', () => value];
    bus.export(ITEM_PATH, {
      [ITEM]: {
        methods: {
          Activate: ['ii', '', clicked('click')],
          SecondaryActivate: ['ii', '', clicked('middle-click')],
          ContextMenu: ['ii', '', clicked('right-click')],
          Scroll: ['is', '', () => []],
        },
        properties: {
          Category: text('ApplicationStatus'),
          Id: ['s', () => app.name],
          Title: ['s', () => this.#title || app.name],
          Status: text('Active'),
          WindowId: ['i', () => 0],
          IconName: text(''),
          IconThemePath: text(''),
          IconPixmap: ['a(iiay)', pixmaps],
          OverlayIconName: text(''),
          OverlayIconPixmap: ['a(iiay)', () => []],
          AttentionIconName: text(''),
          AttentionIconPixmap: ['a(iiay)', () => []],
          AttentionMovieName: text(''),
          ToolTip: ['(sa(iiay)ss)', () => ['', [], this.#toolTip, '']],
          // An app that does not care for clicks gets its menu opened by them.
          ItemIsMenu: ['b', () => !!this.#menu && this.listenerCount('click') === 0],
          Menu: ['o', () => (this.#menu ? MENU_PATH : NO_MENU)],
        },
        signals: { NewTitle: '', NewIcon: '', NewToolTip: '', NewStatus: 's', NewMenu: '' },
      },
    });
    const layout = (parent, depth, names) => {
      const wanted = (p) => (names.length ? Object.fromEntries(Object.entries(p).filter(([k]) => names.includes(k))) : p);
      const node = (id, props, items, left) => [id, wanted(props), left === 0 ? [] : items.map((i) => new Variant('(ia{sv}av)', node(this.#id(i), describe(i), i.submenu?.items ?? [], left - 1)))];
      const found = parent === 0 ? null : this.#find(parent);
      if (parent !== 0 && !found) throw new Error(`No menu item ${parent}`);
      return found ? node(parent, describe(found.item), found.item.submenu?.items ?? [], depth) : node(0, { 'children-display': new Variant('s', 'submenu') }, this.#menu?.items ?? [], depth);
    };
    const event = (id, name) => {
      const found = name === 'clicked' && this.#find(id);
      if (!found) return;
      process.nextTick(() => {
        this.#menu?._click(found.path, BrowserWindow.getFocusedWindow() ?? undefined);
        // Checked items look different now.
        this.#refresh();
      });
    };
    bus.export(MENU_PATH, {
      [MENU]: {
        methods: {
          GetLayout: ['iias', 'u(ia{sv}av)', (parent, depth, names) => [this.#revision, layout(parent, depth, names)]],
          GetGroupProperties: ['aias', 'a(ia{sv})', (ids) => [this.#all().filter((x) => !ids.length || ids.includes(x.id)).map((x) => [x.id, describe(x.item)])]],
          GetProperty: ['is', 'v', (id, name) => [describe(this.#find(id)?.item ?? {})[name] ?? '']],
          Event: ['isvu', '', (id, name) => event(id, name)],
          EventGroup: ['a(isvu)', 'ai', (events) => (events.forEach(([id, name]) => event(id, name)), [[]])],
          AboutToShow: ['i', 'b', () => [this.#refresh()]],
          AboutToShowGroup: ['ai', 'aiai', () => [this.#refresh() ? [0] : [], []]],
        },
        properties: { Version: ['u', () => 3], TextDirection: text('ltr'), Status: text('normal'), IconThemePath: ['as', () => []] },
        signals: { ItemsPropertiesUpdated: 'a(ia{sv})a(ias)', LayoutUpdated: 'ui', ItemActivationRequested: 'iu' },
      },
    });
  }

  #id(item) {
    if (!this.#ids.has(item)) this.#ids.set(item, ++this.#lastId);
    return this.#ids.get(item);
  }
  /** Every menu item with its number and its path, as `Menu._click` wants it. */
  #all(menu = this.#menu, prefix = '') {
    return (menu?.items ?? []).flatMap((item, i) => [{ id: this.#id(item), path: prefix + i, item }, ...this.#all(item.submenu ?? null, `${prefix}${i}.`)]);
  }
  #find(id) {
    return this.#all().find((x) => x.id === id);
  }
  /** Tells the tray if the menu is not what it was. */
  #refresh() {
    const now = JSON.stringify(this.#all().map(({ id, path, item }) => [id, path, describe(item)]));
    if (now === this.#shown) return false;
    this.#shown = now;
    this.#revision++;
    this.#bus?.emitSignal(MENU_PATH, MENU, 'LayoutUpdated', this.#revision, 0);
    return true;
  }
  #changed(signal) {
    this.#bus?.emitSignal(ITEM_PATH, ITEM, signal);
  }
  #check() {
    if (this.#destroyed) throw new TypeError('Tray is destroyed');
  }

  setImage(image) {
    this.#check();
    this.#image = load(image);
    this.#changed('NewIcon');
  }
  setPressedImage() {}
  setToolTip(text) {
    this.#check();
    this.#toolTip = String(text);
    this.#changed('NewToolTip');
  }
  setTitle(text) {
    this.#check();
    this.#title = String(text);
    this.#changed('NewTitle');
  }
  getTitle() {
    return this.#title;
  }
  setContextMenu(menu) {
    this.#check();
    this.#menu = menu ?? null;
    this.#changed('NewMenu');
    this.#refresh();
  }
  /** The tray decides where icons and menus go, and does not tell. */
  getBounds() {
    return { x: 0, y: 0, width: 0, height: 0 };
  }
  popUpContextMenu() {}
  closeContextMenu() {}
  setIgnoreDoubleClickEvents() {}
  focus() {}
  destroy() {
    if (this.#destroyed) return;
    this.#destroyed = true;
    this.#bus?.close();
    this.#bus = null;
  }
  isDestroyed() {
    return this.#destroyed;
  }
}

module.exports = { Tray };
