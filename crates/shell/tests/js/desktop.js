// Tray icons and notifications, against a bus of our own. Run by tests/js.rs.
const { app, Tray, Notification, Menu, nativeImage } = require('electron');
const assert = require('assert');
const { spawn, spawnSync } = require('child_process');
const { once } = require('events');
const { Bus, Variant, DBUS, encode, decode } = require('newww/dbus');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const within = (promise, what) => Promise.race([promise, sleep(4000).then(() => Promise.reject(new Error(`Waited too long for ${what}`)))]);
const signal = (bus, member) => within(new Promise((resolve) => bus.on('signal', function f(m) {
  if (m.member === member) bus.off('signal', f), resolve(m);
})), member);
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==', 'base64');
const image = { toPNG: () => PNG, isEmpty: () => false };

const ITEM = 'org.kde.StatusNotifierItem', MENU = 'com.canonical.dbusmenu', PROPERTIES = 'org.freedesktop.DBus.Properties';
/** Plays the desktop's part: the tray, and the service that shows notifications. */
async function desktop() {
  const bus = await Bus.connect();
  bus.items = [];
  bus.notes = [];
  const NOTES = 'org.freedesktop.Notifications';
  bus.export('/StatusNotifierWatcher', { 'org.kde.StatusNotifierWatcher': { methods: { RegisterStatusNotifierItem: ['s', '', (name) => (bus.items.push(name), bus.emit('item', name), [])] } } });
  bus.export('/org/freedesktop/Notifications', { [NOTES]: {
    methods: {
      GetCapabilities: ['', 'as', () => [['body', 'body-markup', 'actions']]],
      Notify: ['susssasa{sv}i', 'u', (...n) => (bus.notes.push(n), [n[1] || bus.notes.length])],
      CloseNotification: ['u', '', (id) => (bus.emitSignal('/org/freedesktop/Notifications', NOTES, 'NotificationClosed', id, 3), [])],
    },
    signals: { NotificationClosed: 'uu', ActionInvoked: 'us' },
  } });
  bus.act = (id, key) => bus.emitSignal('/org/freedesktop/Notifications', NOTES, 'ActionInvoked', id, key);
  bus.end = (id) => bus.emitSignal('/org/freedesktop/Notifications', NOTES, 'NotificationClosed', id, 1);
  await bus.requestName(NOTES);
  await bus.match({ interface: ITEM });
  await bus.match({ interface: MENU });
  return bus;
}

const tests = {
  async 'nothing happens without a bus'() {
    process.env.DBUS_SESSION_BUS_ADDRESS = 'unix:path=/nonexistent/bus';
    const tray = new Tray(image);
    tray.setToolTip('x');
    tray.setContextMenu(Menu.buildFromTemplate([{ label: 'a' }]));
    await sleep(20);
    tray.destroy();
    assert.throws(() => tray.setTitle('x'), /destroyed/);
    assert.throws(() => new Tray('no.png'), /Failed to load image/);
    const n = new Notification({ title: 'x' });
    n.show();
    await within(once(n, 'failed'), 'failure');
  },
  async 'messages survive the trip'() {
    const signature = 'ybnqiuxtdsogaya{sv}(iav)aai';
    const body = [7, true, -2, 3, -4, 5, 2n ** 60n, 6, 1.5, 'é\u{1F600}', '/a', 'a(i)', Buffer.from([1, 2]), { k: new Variant('as', ['x']) }, [1, [new Variant('d', 0.5), 'text']], [[], [1, 2]]];
    const { m, size } = decode(encode({ type: 1, serial: 9, path: '/x', member: 'M', signature, body }));
    assert.strictEqual(m.path, '/x');
    body[13] = { k: ['x'] };
    body[14] = [1, [0.5, 'text']];
    assert.deepStrictEqual(m.body, body);
    assert.strictEqual(decode(encode({ type: 1, serial: 9, path: '/x', member: 'M' }).subarray(0, size > 20 ? 20 : 0)), null);
  },
  async 'calls, errors and introspection'() {
    const bus = await Bus.connect(), other = await Bus.connect();
    other.export('/o', { 'a.B': { methods: { Add: ['ii', 'i', async (a, b) => [a + b]], Fail: ['', '', () => { throw new Error('no'); }] }, properties: { P: ['s', () => 'v'] } } });
    const to = { destination: other.name, path: '/o', interface: 'a.B' };
    assert.deepStrictEqual(await bus.call({ ...to, member: 'Add', signature: 'ii', body: [2, 3] }), [5]);
    await assert.rejects(bus.call({ ...to, member: 'Fail' }), /no/);
    await assert.rejects(bus.call({ ...to, member: 'None' }), (e) => e.dbusName === 'org.freedesktop.DBus.Error.UnknownMethod');
    assert.deepStrictEqual(await bus.call({ ...to, interface: PROPERTIES, member: 'GetAll', signature: 's', body: ['a.B'] }), [{ P: 'v' }]);
    // The reference implementation can read what we write.
    const { stdout } = spawnSync('busctl', [`--address=${process.env.DBUS_SESSION_BUS_ADDRESS}`, '--version']);
    if (stdout?.length) {
      const child = spawn('busctl', [`--address=${process.env.DBUS_SESSION_BUS_ADDRESS}`, 'introspect', other.name, '/o']);
      let out = '';
      child.stdout.on('data', (d) => (out += d));
      child.stderr.on('data', (d) => (out += d));
      await within(once(child, 'close'), 'busctl');
      assert.match(out, /\.Add +method +ii +i/);
    }
    bus.close();
    await assert.rejects(bus.call({ ...to, member: 'Add' }), /closed/);
    other.close();
  },
  async 'tray'() {
    const host = await desktop();
    const clicks = [];
    const menu = Menu.buildFromTemplate([
      { label: '&Open_it && go', accelerator: 'CmdOrCtrl+O', click: (item, win) => clicks.push(item.label, win) },
      { type: 'separator' },
      { label: 'More', submenu: [{ label: 'Check', type: 'checkbox', click: (i) => clicks.push(i.checked) }, { label: 'Off', enabled: false }] },
    ]);
    const tray = new Tray(image);
    tray.setToolTip('tip');
    tray.setContextMenu(menu);
    // The tray starts after the app does.
    await sleep(30);
    assert.deepStrictEqual(host.items, []);
    const registered = once(host, 'item');
    await host.requestName('org.kde.StatusNotifierWatcher');
    const [name] = await within(registered, 'registration');
    const item = { destination: name, path: '/StatusNotifierItem', interface: ITEM };
    const get = async () => (await host.call({ ...item, interface: PROPERTIES, member: 'GetAll', signature: 's', body: [ITEM] }))[0];
    let p = await get();
    assert.deepStrictEqual(p.ToolTip, ['', [], 'tip', '']);
    const [[w, h, argb]] = p.IconPixmap;
    assert.deepStrictEqual([w, h, argb.length], [1, 1, 4]);
    assert.strictEqual(p.ItemIsMenu, true);
    assert.strictEqual(p.Menu, '/MenuBar');

    const at = { destination: name, path: p.Menu, interface: MENU };
    const layout = async (id = 0, depth = -1) => (await host.call({ ...at, member: 'GetLayout', signature: 'iias', body: [id, depth, []] }))[0 + 1];
    const [, , items] = await layout();
    assert.deepStrictEqual(items.map((i) => i[1].label ?? i[1].type), ['_Open__it & go', 'separator', 'More']);
    assert.deepStrictEqual(items[0][1].shortcut, [['Control', 'O']]);
    const [check, off] = items[2][2];
    assert.deepStrictEqual([check[1]['toggle-type'], check[1]['toggle-state'], off[1].enabled], ['checkmark', 0, false]);
    assert.deepStrictEqual((await layout(0, 1))[2][2][2], []);

    const press = (id) => host.call({ ...at, member: 'Event', signature: 'isvu', body: [id, 'clicked', '', 0] });
    await press(items[0][0]);
    const updated = signal(host, 'LayoutUpdated');
    await press(check[0]);
    await updated;
    assert.deepStrictEqual(clicks, ['&Open_it && go', undefined, true]);
    assert.strictEqual((await layout(check[0]))[1]['toggle-state'], 1);

    const clicked = once(tray, 'click');
    await host.call({ ...item, member: 'Activate', signature: 'ii', body: [3, 4] });
    assert.deepStrictEqual((await clicked)[2], { x: 3, y: 4 });
    const renamed = signal(host, 'NewTitle');
    tray.setTitle('Title');
    await renamed;
    p = await get();
    assert.strictEqual(p.Title, 'Title');

    // Two at once, and leaving.
    const second = once(host, 'item');
    const other = new Tray(nativeImage.createFromPath(image));
    const [otherName] = await within(second, 'second icon');
    assert.notStrictEqual(otherName, name);
    tray.destroy();
    assert.strictEqual(tray.isDestroyed(), true);
    await sleep(30);
    await assert.rejects(get(), (e) => e.dbusName === 'org.freedesktop.DBus.Error.ServiceUnknown');
    other.destroy();
    host.close();
  },
  async 'notifications'() {
    const host = await desktop();
    const n = new Notification({ title: 'T', body: 'a < b', actions: [{ type: 'button', text: 'Later' }], urgency: 'critical', timeoutType: 'never', silent: true });
    const events = [];
    for (const e of ['show', 'click', 'action', 'close', 'failed']) n.on(e, (_, arg) => events.push(arg === undefined ? e : [e, arg]));
    const shown = once(n, 'show');
    n.show();
    await within(shown, 'notification');
    const [name, , , title, body, actions, hints, timeout] = host.notes[0];
    assert.deepStrictEqual([name, title, body, actions, hints, timeout], [app.name, 'T', 'a &#60; b', ['default', 'Open', '0', 'Later'], { urgency: 2, 'suppress-sound': true }, 0]);
    const closed = once(n, 'close');
    host.act(1, 'default');
    host.act(1, '0');
    host.act(99, 'default');
    host.end(1);
    await within(closed, 'close');
    assert.deepStrictEqual(events, ['show', 'click', ['action', 0], 'close']);

    const early = new Notification({ title: 'gone at once' });
    const over = once(early, 'close');
    early.show();
    early.close();
    await within(over, 'closing');
    host.close();
  },
};

(async () => {
  let daemon;
  let failed = 0;
  for (const [name, run] of Object.entries(tests)) {
    if (!daemon && name !== 'nothing happens without a bus') {
      // Never the user's own bus.
      daemon = spawn('dbus-daemon', ['--session', '--print-address', '--nofork', `--address=unix:tmpdir=${require('os').tmpdir()}`], { stdio: ['ignore', 'pipe', 'inherit'] });
      const address = await Promise.race([once(daemon.stdout, 'data').then(String), once(daemon, 'error').then(() => null)]);
      if (!address) {
        console.log('skipped: no dbus-daemon');
        break;
      }
      process.env.DBUS_SESSION_BUS_ADDRESS = address.trim();
    }
    try {
      await run();
    } catch (e) {
      failed++;
      console.error(`FAIL ${name}:`, e);
    }
  }
  daemon?.kill();
  app.exit(failed ? 1 : 0);
})();
