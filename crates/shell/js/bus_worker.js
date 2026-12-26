// The other side of bus_sync.js. Runs in a worker, after dbus.js.
const { port, flag } = require('worker_threads').workerData;
const buses = new Map();

const revive = (v) => {
  if (Array.isArray(v)) return v.map(revive);
  if (v === null || typeof v !== 'object' || ArrayBuffer.isView(v)) return v;
  if (typeof v.variant === 'string') return new Variant(v.variant, revive(v.value));
  return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, revive(x)]));
};

async function run({ address, until, message }) {
  let bus = buses.get(address);
  if (!bus || bus.closed) buses.set(address, (bus = await Bus.connect(address)));
  let done;
  if (until) {
    await bus.match(until);
    done = new Promise((resolve, reject) => {
      bus.on('signal', (m) => m.path === until.path && m.member === until.member && resolve(m.body));
      bus.on('close', () => reject(new Error('The connection to the bus is closed')));
    });
    done.catch(() => {});
  }
  const body = await bus.call({ ...message, body: revive(message.body) });
  return done ? done : body;
}

port.on('message', async (request) => {
  const { id } = request;
  const answer = await run(request).then((body) => ({ id, body }), (e) => ({ id, name: e.dbusName, message: e.message }));
  port.postMessage(answer);
  Atomics.add(flag, 0, 1);
  Atomics.notify(flag, 0);
});
