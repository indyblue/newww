// `powerMonitor` and `powerSaveBlocker`: logind, UPower and the desktop's own services.
'use strict';

const { app } = require('newww');
const EventEmitter = require('events');
const fs = require('fs');
const { Bus } = require('newww/dbus');
const { call } = require('newww/bus-sync');

const PROPERTIES = 'org.freedesktop.DBus.Properties';
const LOGIN = { destination: 'org.freedesktop.login1', path: '/org/freedesktop/login1', interface: 'org.freedesktop.login1.Manager' };
const SESSION = 'org.freedesktop.login1.Session';
const UPOWER = { destination: 'org.freedesktop.UPower', path: '/org/freedesktop/UPower', interface: 'org.freedesktop.UPower' };
const systemBus = () => process.env.DBUS_SYSTEM_BUS_ADDRESS || 'unix:path=/run/dbus/system_bus_socket';
const ourSession = () => ({ ...LOGIN, member: 'GetSession', signature: 's', body: [process.env.XDG_SESSION_ID || 'auto'] });
const get = (of, iface, name) => ({ ...of, interface: PROPERTIES, member: 'Get', signature: 'ss', body: [iface, name] });

// ---------------------------------------------------------------- monitor

/** What the kernel says, for before UPower has answered. */
function batteryInUse() {
  const dir = '/sys/class/power_supply';
  const read = (name, what) => {
    try {
      return fs.readFileSync(`${dir}/${name}/${what}`, 'utf8').trim();
    } catch {
      return '';
    }
  };
  let supplies = [];
  try {
    supplies = fs.readdirSync(dir);
  } catch {}
  // Mice and keyboards have batteries too.
  if (supplies.some((s) => read(s, 'type') !== 'Battery' && read(s, 'online') === '1')) return false;
  return supplies.some((s) => read(s, 'type') === 'Battery' && read(s, 'scope') !== 'Device' && read(s, 'status') === 'Discharging');
}

/** A property of our login session; undefined if there is no logind. */
function sessionProperty(name) {
  try {
    const [path] = call({ address: systemBus(), ...ourSession() });
    return call({ address: systemBus(), ...get({ ...LOGIN, path }, SESSION, name) })[0];
  } catch {
    return undefined;
  }
}
/** Seconds since the last input. */
function idleTime() {
  const ms = native('bus').idle();
  if (ms != null) return Math.floor(ms / 1000);
  try {
    const [t] = call({ destination: 'org.gnome.Mutter.IdleMonitor', path: '/org/gnome/Mutter/IdleMonitor/Core', interface: 'org.gnome.Mutter.IdleMonitor', member: 'GetIdletime' });
    return Math.floor(Number(t) / 1000);
  } catch {}
  // Only says something once the desktop itself takes the session for idle.
  if (!sessionProperty('IdleHint')) return 0;
  return Math.max(0, Math.floor(Date.now() / 1000 - Number(sessionProperty('IdleSinceHint')) / 1e6));
}

class PowerMonitor extends EventEmitter {
  #onBattery;
  #watching = false;
  constructor() {
    super();
    this.on('newListener', () => this.#watch());
  }
  #watch() {
    if (this.#watching) return;
    this.#watching = true;
    // Without these services there is nothing to report.
    this.#connect().catch(() => {});
  }
  async #connect() {
    const bus = await Bus.connect(systemBus());
    const heard = {
      PrepareForSleep: ([starts]) => this.emit(starts ? 'suspend' : 'resume', {}),
      PrepareForShutdown: ([starts]) => starts && this.emit('shutdown', { preventDefault() {} }),
      PropertiesChanged: ([iface, changed]) => {
        if (iface === SESSION && 'LockedHint' in changed) this.emit(changed.LockedHint ? 'lock-screen' : 'unlock-screen', {});
        if (iface === UPOWER.interface && 'OnBattery' in changed) this.#power(changed.OnBattery);
      },
    };
    bus.on('signal', (m) => heard[m.member]?.(m.body));
    await bus.match({ sender: LOGIN.destination, interface: LOGIN.interface });
    const tasks = [
      bus.call(ourSession()).then(([path]) => bus.match({ sender: LOGIN.destination, interface: PROPERTIES, path })),
      bus.match({ sender: UPOWER.destination, interface: PROPERTIES, path: UPOWER.path }).then(() => bus.call(get(UPOWER, UPOWER.interface, 'OnBattery'))).then(([on]) => (this.#onBattery = on)),
    ];
    await Promise.allSettled(tasks);
  }
  #power(on) {
    if (this.#onBattery === on) return;
    this.#onBattery = on;
    this.emit(on ? 'on-battery' : 'on-ac', {});
  }
  isOnBatteryPower() {
    return this.#onBattery ?? batteryInUse();
  }
  get onBatteryPower() {
    return this.isOnBatteryPower();
  }
  getSystemIdleTime() {
    return idleTime();
  }
  getSystemIdleState(threshold) {
    if (!(threshold > 0)) throw new TypeError('Invalid idle threshold, must be greater than 0');
    if (sessionProperty('LockedHint')) return 'locked';
    return idleTime() >= threshold ? 'idle' : 'active';
  }
  getCurrentThermalState() {
    return 'unknown';
  }
}

// ---------------------------------------------------------------- blocker

const SUSPEND = 4;
const IDLE = 8;
const gnome = (flags) => ({
  take: (app, why) => ({ destination: 'org.gnome.SessionManager', path: '/org/gnome/SessionManager', interface: 'org.gnome.SessionManager', member: 'Inhibit', signature: 'susu', body: [app, 0, why, flags] }),
  release: ([cookie]) => ({ destination: 'org.gnome.SessionManager', path: '/org/gnome/SessionManager', interface: 'org.gnome.SessionManager', member: 'Uninhibit', signature: 'u', body: [cookie] }),
});
const plain = (service, path) => ({
  take: (app, why) => ({ destination: service.replace(/\.Inhibit$/, ''), path, interface: service, member: 'Inhibit', signature: 'ss', body: [app, why] }),
  release: ([cookie]) => ({ destination: service.replace(/\.Inhibit$/, ''), path, interface: service, member: 'UnInhibit', signature: 'u', body: [cookie] }),
});
const portal = (flags) => ({
  take: (_app, why) => ({ destination: 'org.freedesktop.portal.Desktop', path: '/org/freedesktop/portal/desktop', interface: 'org.freedesktop.portal.Inhibit', member: 'Inhibit', signature: 'sua{sv}', body: ['', flags, { reason: why }] }),
  release: ([request]) => ({ destination: 'org.freedesktop.portal.Desktop', path: request, interface: 'org.freedesktop.portal.Request', member: 'Close' }),
});
// The first service that answers does it.
const SERVICES = {
  'prevent-app-suspension': [gnome(SUSPEND), plain('org.freedesktop.PowerManagement.Inhibit', '/org/freedesktop/PowerManagement/Inhibit'), portal(SUSPEND)],
  'prevent-display-sleep': [plain('org.freedesktop.ScreenSaver', '/org/freedesktop/ScreenSaver'), gnome(SUSPEND | IDLE), portal(SUSPEND | IDLE)],
};
const blockers = new Map();
let nextBlocker = 1;

/** Returns a function that lifts the block. */
async function block(type) {
  // The services lift a block when the connection that asked for it ends, so also if we crash.
  const bus = await Bus.connect();
  let why;
  for (const { take, release } of SERVICES[type]) {
    try {
      const got = await bus.call(take(app.name, 'Work in progress'));
      return () => bus.call(release(got)).catch(() => {}).then(() => bus.close());
    } catch (e) {
      why ??= e;
    }
  }
  bus.close();
  throw why;
}
const powerSaveBlocker = {
  start(type) {
    if (!Object.hasOwn(SERVICES, type)) throw new TypeError(`Invalid type '${type}'`);
    const id = nextBlocker++;
    const lift = block(type);
    blockers.set(id, lift);
    lift.catch((e) => {
      blockers.delete(id);
      console.warn(`powerSaveBlocker: nothing here can do that (${e.message})`);
    });
    return id;
  },
  stop(id) {
    const lift = blockers.get(id);
    if (!lift) return false;
    blockers.delete(id);
    lift.then((f) => f(), () => {});
    return true;
  },
  /** False again if it turns out that the desktop has no such service. */
  isStarted: (id) => blockers.has(id),
};

module.exports = { powerMonitor: new PowerMonitor(), powerSaveBlocker };
