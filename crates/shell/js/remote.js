// `remote`: objects of the main process used from windows as if they were local. Every access is a
// `sendSync`. Kept for apps that need it (`@electron/remote`); `ipcRenderer.invoke` is better.
'use strict';

const CHANNEL = 'newww:remote';
const isPlain = (v) => {
  const proto = Object.getPrototypeOf(v);
  return proto === null || Object.getPrototypeOf(proto) === null;
};
const isData = (v) => v instanceof Date || v instanceof RegExp || v instanceof Map || v instanceof Set || v instanceof Error || v instanceof ArrayBuffer || ArrayBuffer.isView(v);

/** Values become `[kind, content]`. `share` turns what cannot be copied into such a pair, `find` turns it back. */
function encode(v, share) {
  if (typeof v !== 'function' && (typeof v !== 'object' || v === null)) return ['value', typeof v === 'symbol' ? undefined : v];
  const shared = share(v);
  if (shared) return shared;
  if (Array.isArray(v)) return ['list', v.map((x) => encode(x, share))];
  if (isData(v)) return ['value', v];
  return ['map', Object.entries(v).map(([k, x]) => [k, encode(x, share)])];
}
function decode([kind, v, more], find) {
  if (kind === 'value') return v;
  if (kind === 'list') return v.map((x) => decode(x, find));
  if (kind === 'map') return Object.fromEntries(v.map(([k, x]) => [k, decode(x, find)]));
  return find(kind, v, more);
}

/** The main process's side. */
function serve(ipcMain, api) {
  const clients = new Map();
  function clientOf(contents) {
    let c = clients.get(contents);
    if (c) return c;
    // Lives as long as the window: nobody tells when it drops an object.
    c = { objects: new Map(), ids: new Map(), callbacks: new Map() };
    clients.set(contents, c);
    contents.once('destroyed', () => clients.delete(contents));
    const send = (...message) => contents.isDestroyed() || contents.send(CHANNEL, ...message);
    c.share = (v) => {
      if (v instanceof Promise) {
        const id = c.objects.size;
        c.objects.set(id, v);
        const settled = (ok) => (value) => send('settled', id, ok, encode(value, c.share));
        v.then(settled(true), settled(false));
        return ['promise', id];
      }
      // Modules and the like are used where they are. Other plain objects are copied.
      const hasFunctions = () => Object.values(Object.getOwnPropertyDescriptors(v)).some((d) => d.get || typeof d.value === 'function');
      if (typeof v !== 'function' && ((isPlain(v) && !hasFunctions()) || Array.isArray(v) || isData(v))) return null;
      if (!c.ids.has(v)) {
        c.ids.set(v, c.objects.size);
        c.objects.set(c.objects.size, v);
      }
      return ['object', c.ids.get(v), typeof v === 'function'];
    };
    c.find = (kind, id) => {
      if (kind === 'object') return c.objects.get(id);
      if (!c.callbacks.has(id)) c.callbacks.set(id, (...args) => void send('call', id, encode(args, c.share)));
      return c.callbacks.get(id);
    };
    return c;
  }
  const roots = {
    module: () => api,
    require: (_contents, name) => process.mainModule?.require(name) ?? require(name),
    window: (contents) => api.BrowserWindow.fromWebContents(contents),
    contents: (contents) => contents,
    global: (_contents, name) => globalThis[name],
  };
  ipcMain.on(CHANNEL, (event, op, target, ...rest) => {
    const c = clientOf(event.sender);
    const at = () => decode(target, c.find);
    const run = {
      root: () => roots[target](event.sender, ...rest),
      get: () => at()[rest[0]],
      set: () => void (at()[rest[0]] = decode(rest[1], c.find)),
      has: () => rest[0] in at(),
      keys: () => Object.keys(at()),
      call: () => Reflect.apply(at(), decode(rest[0], c.find), decode(rest[1], c.find)),
      new: () => Reflect.construct(at(), decode(rest[0], c.find)),
    };
    try {
      event.returnValue = [true, encode(run[op](), c.share)];
    } catch (e) {
      event.returnValue = [false, encode(e instanceof Error ? e : new Error(String(e)), c.share)];
    }
  });
}

/** The window's side: the `remote` object. */
function connect(ipcRenderer) {
  const proxies = new Map(); // by id
  const ids = new WeakMap(); // of proxies
  const promises = new Map();
  const callbacks = [];
  const callbackIds = new Map();

  const share = (v) => {
    if (ids.has(v)) return ['object', ids.get(v)];
    if (typeof v !== 'function') return null;
    if (!callbackIds.has(v)) callbackIds.set(v, callbacks.push(v) - 1);
    return ['callback', callbackIds.get(v)];
  };
  const find = (kind, id, callable) => {
    if (kind === 'promise') return new Promise((resolve, reject) => promises.set(id, [reject, resolve]));
    if (!proxies.has(id)) {
      const self = ['object', id];
      const proxy = new Proxy(callable ? function () {} : {}, {
        get: (_target, key) => (typeof key === 'symbol' ? undefined : ask('get', self, key)),
        set: (_target, key, value) => (ask('set', self, key, encode(value, share)), true),
        has: (_target, key) => typeof key !== 'symbol' && ask('has', self, key),
        apply: (_target, on, args) => ask('call', self, ids.has(on) ? share(on) : ['value'], encode(args, share)),
        // A function has properties of its own that these would have to list.
        ...(!callable && {
          ownKeys: () => ask('keys', self),
          getOwnPropertyDescriptor: (_target, key) =>
            typeof key !== 'symbol' && ask('has', self, key) ? { value: ask('get', self, key), writable: true, enumerable: true, configurable: true } : undefined,
        }),
        construct: (_target, args) => ask('new', self, encode(args, share)),
      });
      proxies.set(id, proxy);
      ids.set(proxy, id);
    }
    return proxies.get(id);
  };
  function ask(...message) {
    const [ok, answer] = ipcRenderer.sendSync(CHANNEL, ...message);
    const value = decode(answer, find);
    if (ok) return value;
    throw value;
  }
  ipcRenderer.on(CHANNEL, (_event, what, id, ...rest) => {
    if (what === 'call') return callbacks[id](...decode(rest[0], find));
    promises.get(id)?.[+rest[0]](decode(rest[1], find));
    promises.delete(id);
  });

  const remote = {
    require: (name) => ask('root', 'require', name),
    getCurrentWindow: () => ask('root', 'window'),
    getCurrentWebContents: () => ask('root', 'contents'),
    getGlobal: (name) => ask('root', 'global', name),
    get process() {
      return ask('root', 'global', 'process');
    },
  };
  // The rest is what the module has in the main process.
  let api;
  return new Proxy(remote, { get: (_target, key) => (key in remote || typeof key === 'symbol' ? remote[key] : (api ??= ask('root', 'module'))[key]) });
}

module.exports = { serve, connect };
