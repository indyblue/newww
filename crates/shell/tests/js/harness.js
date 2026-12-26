// What the test files share: a runner, and a D-Bus of our own.
const { app } = require('electron');
const { spawn } = require('child_process');
const { once } = require('events');
const fs = require('fs');
const os = require('os');
const path = require('path');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const within = (promise, what) => Promise.race([promise, sleep(4000).then(() => Promise.reject(new Error(`Waited too long for ${what}`)))]);

/** Starts a bus that knows no services, so that nothing of the user's can start. Null without dbus-daemon. */
async function startBus() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'newww-bus-'));
  const config = path.join(dir, 'bus.conf');
  fs.writeFileSync(config, `<busconfig><type>session</type><listen>unix:path=${dir}/bus</listen>
    <policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>`);
  const daemon = spawn('dbus-daemon', [`--config-file=${config}`, '--print-address', '--nofork'], { stdio: ['ignore', 'pipe', 'inherit'] });
  const address = await Promise.race([once(daemon.stdout, 'data').then(String), once(daemon, 'error').then(() => null)]);
  if (!address) return null;
  process.env.DBUS_SESSION_BUS_ADDRESS = process.env.DBUS_SYSTEM_BUS_ADDRESS = address.trim();
  return { stop: () => (daemon.kill(), fs.rmSync(dir, { recursive: true, force: true })) };
}

let failed = 0;
async function all(tests) {
  await app.whenReady();
  for (const [name, test] of Object.entries(tests)) {
    try {
      await test();
    } catch (e) {
      failed++;
      console.error(`FAIL ${name}:`, e);
    }
  }
}
/** Runs `tests`, functions by name, and ends the app. */
async function runAll(tests) {
  await all(tests);
  app.exit(failed ? 1 : 0);
}
/** The same with a bus. Those in `lonely` run before there is one. */
async function run({ lonely = {}, ...tests }) {
  await all(lonely);
  const bus = await startBus();
  if (bus) await all(tests);
  else console.log('skipped: no dbus-daemon');
  bus?.stop();
  app.exit(failed ? 1 : 0);
}

module.exports = { sleep, within, run, runAll };
