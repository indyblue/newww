// Desktop notifications through org.freedesktop.Notifications.
'use strict';

const { app } = require('newww');
const { Bus, Variant } = require('newww/dbus');

const SERVICE = { destination: 'org.freedesktop.Notifications', path: '/org/freedesktop/Notifications', interface: 'org.freedesktop.Notifications' };
const URGENCY = { low: 0, normal: 1, critical: 2 };
let current;

async function connect() {
  const bus = await Bus.connect();
  const shown = new Map();
  bus.on('signal', ({ interface: iface, member, body: [id, what] }) => {
    const n = iface === SERVICE.interface && shown.get(id);
    if (!n) return;
    if (member === 'ActionInvoked') n.onAction(what);
    if (member === 'NotificationClosed') {
      shown.delete(id);
      n.onClose();
    }
  });
  const ended = () => {
    current = undefined;
    for (const n of shown.values()) n.onClose();
  };
  bus.on('close', ended);
  try {
    await bus.match({ interface: SERVICE.interface });
    const [abilities] = await bus.call({ ...SERVICE, member: 'GetCapabilities' });
    return { bus, shown, markup: abilities.includes('body-markup') };
  } catch (e) {
    bus.close();
    throw e;
  }
}

/** Shows a notification and returns its number. `onAction` gets the key of what was chosen. */
async function show(n, { id = 0, icon = '', onAction, onClose }) {
  current ??= connect().catch((e) => {
    current = undefined;
    throw e;
  });
  const { bus, shown, markup } = await current;
  const body = String(n.body);
  const hints = { urgency: new Variant('y', URGENCY[n.urgency] ?? 1) };
  if (n.silent) hints['suppress-sound'] = new Variant('b', true);
  const actions = ['default', 'Open', ...(n.actions ?? []).flatMap((a, i) => [String(i), String(a.text ?? '')])];
  const [given] = await bus.call({
    ...SERVICE,
    member: 'Notify',
    signature: 'susssasa{sv}i',
    body: [app.name, id, icon, String(n.title), markup ? body.replace(/[&<>]/g, (c) => `&#${c.charCodeAt(0)};`) : body, actions, hints, n.timeoutType === 'never' ? 0 : -1],
  });
  shown.set(given, { onAction, onClose });
  return given;
}
async function close(id) {
  const { bus } = await current;
  await bus.call({ ...SERVICE, member: 'CloseNotification', signature: 'u', body: [id] });
}

module.exports = { show, close };
