// Plays the desktop for tests/js/system.js, in a worker: the calls under test block their thread.
const { parentPort } = require('worker_threads');
const { Bus, DBusError } = require('../../js/dbus.js');

const NONE = '/';
const SECRETS = '/org/freedesktop/secrets';
const secret = (name) => `org.freedesktop.Secret.${name}`;

(async () => {
  const bus = await Bus.connect();
  const state = { locked: false, dismiss: false, items: [], log: [], idle: 0, onBattery: false, lockedHint: false };
  let prompts = 0;

  /** A question for the user, answered at once. */
  const prompt = (then) => {
    const path = `${SECRETS}/prompt/${++prompts}`;
    bus.export(path, { [secret('Prompt')]: {
      methods: { Prompt: ['s', '', () => {
        state.log.push('prompt');
        setTimeout(() => {
          if (!state.dismiss) then();
          bus.emitSignal(path, secret('Prompt'), 'Completed', state.dismiss, '');
        }, 20);
        return [];
      }] },
      signals: { Completed: 'bv' },
    } });
    return path;
  };
  bus.export(SECRETS, { [secret('Service')]: { methods: {
    OpenSession: ['sv', 'vo', (algorithm) => {
      if (algorithm !== 'plain') throw new DBusError('org.freedesktop.DBus.Error.NotSupported', 'no');
      return ['', `${SECRETS}/session/1`];
    }],
    SearchItems: ['a{ss}', 'aoao', (wanted) => {
      const found = state.items.filter((i) => Object.entries(wanted).every(([k, v]) => i.attributes[k] === v)).map((i) => i.path);
      return state.locked ? [[], found] : [found, []];
    }],
    Unlock: ['ao', 'aoo', (paths) => (state.locked ? [[], prompt(() => (state.locked = false))] : [paths, NONE])],
    ReadAlias: ['s', 'o', (name) => [name === 'default' ? `${SECRETS}/collection/login` : NONE]],
  } } });
  bus.export(`${SECRETS}/collection/login`, { [secret('Collection')]: { methods: {
    CreateItem: ['a{sv}(oayays)b', 'oo', (properties, [, , value]) => {
      const path = `${SECRETS}/collection/login/${state.items.length + 1}`;
      const item = { path, value, label: properties[secret('Item.Label')], attributes: properties[secret('Item.Attributes')] };
      state.items.push(item);
      bus.export(path, { [secret('Item')]: { methods: { GetSecret: ['o', '(oayays)', (session) => [[session, Buffer.alloc(0), item.value, 'text/plain']]] } } });
      return [path, NONE];
    }],
  } } });

  bus.export('/org/freedesktop/ScreenSaver', { 'org.freedesktop.ScreenSaver': { methods: {
    Inhibit: ['ss', 'u', (app, why) => (state.log.push(['screen on', app, why]), [7])],
    UnInhibit: ['u', '', (cookie) => (state.log.push(['screen free', cookie]), [])],
  } } });
  bus.export('/org/gnome/SessionManager', { 'org.gnome.SessionManager': { methods: {
    Inhibit: ['susu', 'u', (_app, _window, _why, flags) => (state.log.push(['no sleep', flags]), [9])],
    Uninhibit: ['u', '', (cookie) => (state.log.push(['sleep', cookie]), [])],
  } } });
  bus.export('/org/gnome/Mutter/IdleMonitor/Core', { 'org.gnome.Mutter.IdleMonitor': { methods: { GetIdletime: ['', 't', () => [state.idle]] } } });

  const LOGIN = '/org/freedesktop/login1', MANAGER = 'org.freedesktop.login1.Manager', PROPERTIES = 'org.freedesktop.DBus.Properties';
  bus.export(LOGIN, { [MANAGER]: { methods: { GetSession: ['s', 'o', () => [`${LOGIN}/session/_1`]] }, signals: { PrepareForSleep: 'b', PrepareForShutdown: 'b' } } });
  bus.export(`${LOGIN}/session/_1`, { 'org.freedesktop.login1.Session': { properties: { LockedHint: ['b', () => state.lockedHint], IdleHint: ['b', () => false] } } });
  bus.export('/org/freedesktop/UPower', { 'org.freedesktop.UPower': { properties: { OnBattery: ['b', () => state.onBattery] } } });
  const changed = (path, iface, values) => bus.signal(path, PROPERTIES, 'PropertiesChanged', 'sa{sv}as', [iface, values, []]);

  const commands = {
    own: (names) => Promise.all(names.map((n) => bus.requestName(n))),
    set: (values) => void Object.assign(state, values),
    look: () => ({ ...state, items: state.items.map(({ label, attributes }) => ({ label, attributes })) }),
    sleep: (on) => bus.emitSignal(LOGIN, MANAGER, 'PrepareForSleep', on),
    lock: (on) => ((state.lockedHint = on), changed(`${LOGIN}/session/_1`, 'org.freedesktop.login1.Session', { LockedHint: on })),
    battery: (on) => ((state.onBattery = on), changed('/org/freedesktop/UPower', 'org.freedesktop.UPower', { OnBattery: on })),
  };
  parentPort.on('message', async ({ id, name, arg }) => parentPort.postMessage({ id, result: await commands[name](arg) }));
})();
