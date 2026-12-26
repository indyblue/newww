// safeStorage and power, against services of our own. Run by tests/js.rs.
const { app, powerMonitor, powerSaveBlocker, ...electron } = require('electron');
const assert = require('assert');
const path = require('path');
const { Worker } = require('worker_threads');
const { sleep, within, run } = require('./harness.js');

let worker, last = 0;
const waiting = new Map();
/** Tells the fake services something. */
function services(name, arg) {
  if (!worker) {
    worker = new Worker(path.join(__dirname, 'fake_services.js'));
    worker.on('message', ({ id, result }) => (waiting.get(id)(result), waiting.delete(id)));
    worker.on('error', (e) => console.error(e));
  }
  return within(new Promise((resolve) => (waiting.set(++last, resolve), worker.postMessage({ id: last, name, arg }))), name);
}
const FILE = require.resolve('../../js/safe_storage.js');
/** `safeStorage` as after a restart, as it looks for the keyring once. */
function restarted() {
  delete require.cache[FILE];
  return require(FILE).safeStorage;
}

run({
  lonely: {
    async 'without a keyring nothing counts as encrypted'() {
      const { safeStorage } = electron;
      assert.strictEqual(safeStorage.isEncryptionAvailable(), false);
      assert.strictEqual(safeStorage.getSelectedStorageBackend(), 'basic_text');
      assert.throws(() => safeStorage.encryptString('x'), /not available/);
      safeStorage.setUsePlainTextEncryption(true);
      assert.strictEqual(safeStorage.isEncryptionAvailable(), true);
      const data = safeStorage.encryptString('tëxt');
      assert.strictEqual(safeStorage.decryptString(data), 'tëxt');
      assert.throws(() => safeStorage.decryptString(Buffer.from('other data')), /does not appear/);
      safeStorage.setUsePlainTextEncryption(false);
      assert.throws(() => safeStorage.decryptString(data), /not available/);
    },
    async 'power without services'() {
      assert.strictEqual(typeof powerMonitor.isOnBatteryPower(), 'boolean');
      assert.strictEqual(powerMonitor.getSystemIdleTime(), 0);
      assert.throws(() => powerSaveBlocker.start('x'), /Invalid type/);
      const id = powerSaveBlocker.start('prevent-display-sleep');
      await sleep(50);
      assert.strictEqual(powerSaveBlocker.isStarted(id), false);
    },
  },
  async 'keyring'() {
    await services('own', ['org.freedesktop.secrets', 'org.freedesktop.ScreenSaver', 'org.gnome.Mutter.IdleMonitor', 'org.freedesktop.login1', 'org.freedesktop.UPower']);
    const first = restarted();
    assert.strictEqual(first.getSelectedStorageBackend(), 'gnome_libsecret');
    assert.strictEqual(first.isEncryptionAvailable(), true);
    const data = first.encryptString('pässword');
    assert.ok(!data.toString('latin1').includes('ssword'));
    assert.strictEqual(first.decryptString(data), 'pässword');
    const { items } = await services('look');
    assert.deepStrictEqual(items, [{ label: `${app.name} Safe Storage`, attributes: { 'xdg:schema': 'newww.SafeStorage', application: app.name } }]);
    data[20] ^= 1;
    assert.throws(() => first.decryptString(data), /It was changed/);
    data[20] ^= 1;

    // The key is still there next time, and the user is asked to unlock it.
    await services('set', { locked: true });
    assert.strictEqual(restarted().decryptString(data), 'pässword');
    assert.deepStrictEqual((await services('look')).log, ['prompt']);
    await services('set', { locked: true, dismiss: true });
    const refused = restarted();
    refused.setUsePlainTextEncryption(true);
    assert.strictEqual(refused.isEncryptionAvailable(), false);
    assert.throws(() => refused.encryptString('x'), /not available/);
    await services('set', { locked: false, log: [] });
  },
  async 'power events'() {
    const heard = [];
    for (const e of ['suspend', 'resume', 'lock-screen', 'unlock-screen', 'on-battery', 'on-ac']) powerMonitor.on(e, () => heard.push(e));
    await sleep(100);
    assert.strictEqual(powerMonitor.isOnBatteryPower(), false);
    for (const [name, on] of [['sleep', true], ['sleep', false], ['battery', true]]) await services(name, on);
    await services('lock', true);
    assert.strictEqual(powerMonitor.getSystemIdleState(10), 'locked');
    await services('lock', false);
    await services('battery', false);
    await sleep(50);
    assert.deepStrictEqual(heard, ['suspend', 'resume', 'on-battery', 'lock-screen', 'unlock-screen', 'on-ac']);
    await services('set', { idle: 61_500 });
    assert.strictEqual(powerMonitor.getSystemIdleTime(), 61);
    assert.strictEqual(powerMonitor.getSystemIdleState(60), 'idle');
    assert.strictEqual(powerMonitor.getSystemIdleState(62), 'active');
  },
  async 'power save blocker'() {
    const screen = powerSaveBlocker.start('prevent-display-sleep');
    await sleep(50);
    assert.strictEqual(powerSaveBlocker.isStarted(screen), true);
    assert.strictEqual(powerSaveBlocker.stop(screen), true);
    assert.strictEqual(powerSaveBlocker.stop(screen), false);
    await services('own', ['org.gnome.SessionManager']);
    const app1 = powerSaveBlocker.start('prevent-app-suspension');
    await sleep(50);
    powerSaveBlocker.stop(app1);
    await sleep(50);
    const { log } = await services('look');
    assert.deepStrictEqual(log, [['screen on', app.name, 'Work in progress'], ['screen free', 7], ['no sleep', 4], ['sleep', 9]]);
  },
});
