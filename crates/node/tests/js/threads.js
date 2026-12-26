const assert = require('node:assert/strict');
const wt = require('node:worker_threads'), vm = require('node:vm'), fs = require('node:fs');
const { fork, spawn } = require('node:child_process');
const { once } = require('node:events');
const { text } = require('node:stream/consumers');
const test = require('./fixtures/harness');
const { Worker, MessageChannel } = wt;
const run = (code, options) => new Worker(code, { eval: true, ...options });

test('messages, data and exit', async () => {
  assert.equal(wt.isMainThread, true);
  assert.equal(wt.threadId, 0);
  wt.setEnvironmentData('k', 'v');
  const w = run(`
    const { parentPort, workerData, isMainThread, threadId, getEnvironmentData } = require('worker_threads');
    parentPort.postMessage({ workerData, isMainThread, threadId, env: process.env.IN, k: getEnvironmentData('k'), argv: process.argv.slice(2) });
    parentPort.once('message', (m) => { parentPort.postMessage(m.map((x) => x * 2)); });
  `, { workerData: { m: new Map([[1, 2n]]) }, env: { IN: 'side' }, argv: ['a'] });
  const [first] = await once(w, 'message');
  assert.deepEqual(first, { workerData: { m: new Map([[1, 2n]]) }, isMainThread: false, threadId: w.threadId, env: 'side', k: 'v', argv: ['a'] });
  w.postMessage([1, 2, 3]);
  assert.deepEqual((await once(w, 'message'))[0], [2, 4, 6]);
  assert.deepEqual(await once(w, 'exit'), [0]);
  assert.equal(w.threadId, -1);
});
test('files, modules and shared memory', async () => {
  fs.writeFileSync('w.mjs', `
    import { parentPort, workerData } from 'node:worker_threads';
    const a = new Int32Array(workerData);
    await new Promise((r) => setTimeout(r, 5));
    Atomics.store(a, 0, 42);
    Atomics.notify(a, 0);
    parentPort.postMessage('last words');
  `);
  const shared = new SharedArrayBuffer(4), w = new Worker('./w.mjs', { workerData: shared }), said = [];
  w.on('message', (m) => said.push(m));
  await once(w, 'exit');
  assert.equal(new Int32Array(shared)[0], 42);
  assert.deepEqual(said, ['last words']);
  assert.throws(() => new Worker('w.mjs'), { code: 'ERR_WORKER_PATH' });
});
test('errors, process.exit and terminate', async () => {
  const bad = run('throw new RangeError("inside")');
  const [[e], [code]] = await Promise.all([once(bad, 'error'), new Promise((r) => bad.once('exit', (c) => r([c])))]);
  assert.ok(e instanceof RangeError);
  assert.equal(e.message, 'inside');
  assert.equal(code, 1);
  const left = run(`const { parentPort } = require('worker_threads'); process.on('exit', (c) => parentPort.postMessage(c)); try { process.exit(3); } finally { parentPort.postMessage('not this'); }`), said = [];
  left.on('message', (m) => said.push(m));
  assert.deepEqual(await once(left, 'exit'), [3]);
  assert.deepEqual(said, [3]);
  const busy = run('for (;;);');
  await once(busy, 'online');
  assert.equal(await busy.terminate(), 1);
  const idle = run('setInterval(() => {}, 1000)');
  await once(idle, 'online');
  assert.equal(await idle.terminate(), 1);
});
test('output and ports', async () => {
  const w = run('console.log("caught"); require("worker_threads").workerData.postMessage("direct")', { stdout: true, ...(() => { const c = new MessageChannel(); globalThis.port = c.port1; return { workerData: c.port2, transferList: [c.port2] }; })() });
  const [message] = await once(port, 'message');
  assert.equal(message, 'direct');
  port.close();
  assert.equal(await text(w.stdout), 'caught\n');
  const { port1, port2 } = new MessageChannel();
  port1.postMessage({ a: 1 });
  assert.deepEqual(wt.receiveMessageOnPort(port2), { message: { a: 1 } });
  assert.equal(wt.receiveMessageOnPort(port2), undefined);
  port1.close();
});
test('vm', () => {
  const box = vm.createContext({ x: 2, console });
  assert.equal(vm.runInContext('var y = x * 21; x = 5; y', box), 42);
  assert.deepEqual([box.x, box.y, vm.isContext(box), vm.isContext({})], [5, 42, true, false]);
  assert.equal(vm.runInContext('typeof process + typeof y', box), 'undefinednumber');
  assert.notEqual(vm.runInNewContext('Array'), Array);
  // The sandbox stays connected with what the script left behind.
  vm.runInContext('function look() { return [x, typeof later, this === globalThis]; } globalThis.made = 1; let hidden = 2; delete globalThis.y', box);
  box.x = 7; box.later = true;
  assert.deepEqual([...box.look.call()], [7, 'boolean', true]);
  assert.deepEqual([box.made, 'hidden' in box, 'y' in box, vm.runInContext('hidden', box)], [1, false, false, 2]);
  const inner = vm.runInContext('this', box);
  inner.fromOutside = 3;
  assert.equal(vm.runInContext('fromOutside', box) + box.fromOutside, 6);
  box.self = box;
  assert.ok(vm.runInContext('self === globalThis && globalThis.Array === Array && Object.keys(globalThis).includes("made")', box));
  const proto = vm.createContext(Object.create({ inherited: 1, get computed() { return this.a + 1; } }, { a: { value: 4 } }));
  assert.equal(vm.runInContext('inherited + computed + (typeof hasOwnProperty === "function" ? 0 : 1)', proto), 6);
  assert.throws(() => vm.runInContext('"use strict"; nowhere = 1', proto), /nowhere is not defined/);
  assert.equal(vm.compileFunction('return x + b', ['b'], { parsingContext: box })(1), 8);
  const plain = vm.createContext(vm.constants.DONT_CONTEXTIFY);
  assert.equal(vm.runInContext('var q = 5; this', plain), plain);
  assert.equal(plain.q, 5);
  globalThis.here = 1;
  assert.equal(new vm.Script('here + 1').runInThisContext(), 2);
  assert.throws(() => new vm.Script('a b'), SyntaxError);
  assert.throws(() => vm.runInNewContext('for (;;);', {}, { timeout: 20 }), { code: 'ERR_SCRIPT_EXECUTION_TIMEOUT' });
  assert.equal(vm.compileFunction('return a + b', ['a', 'b'])(1, 2), 3);
  const fixed = vm.createContext({});
  vm.runInContext('Object.defineProperty(globalThis, "fixed", { value: 1 })', fixed);
  assert.deepEqual(Object.getOwnPropertyDescriptor(fixed, 'fixed'), { value: 1, writable: false, enumerable: false, configurable: false });
});
test('stdin of workers and closed ports', async () => {
  const w = new Worker('process.stdin.pipe(process.stdout)', { eval: true, stdin: true, stdout: true });
  w.stdin.end('through');
  assert.equal(await text(w.stdout), 'through');
  const { port1, port2 } = new MessageChannel();
  const both = Promise.all([port1, port2].map((p) => new Promise((r) => { p.on('close', r); })));
  port1.close();
  await both;
});
/** Run in a process of its own, for `gc`. */
async function freeing() {
  const vm = require('vm'), assert = require('assert'), gone = [];
  const make = (i) => {
    const box = vm.createContext({ i });
    vm.runInContext('var look = () => this; let hidden = { look }; class A { get() { return hidden; } } globalThis.a = new A(); /x/.exec("x")', box);
    gone.push(new WeakRef(vm.runInContext('Array', box)), new WeakRef(box));
  };
  for (let i = 0; i < 20; i++) make(i);
  const count = vm.runInNewContext('let n = 0; const o = { next: () => ++n }; () => o.next() + [1, 2].map((x) => x + 1)[1]');
  await new Promise((r) => { setTimeout(r); });
  gc();
  assert.equal(gone.filter((w) => w.deref()).length, 0);
  assert.deepEqual([count(), count()], [4, 5]);
}
test('vm contexts are freed', () => {
  require('child_process').execFileSync(process.execPath, ['--expose-gc', '-e', `(${freeing})()`]);
});
test('fork', async () => {
  fs.writeFileSync('child.js', `
    process.on('message', (m) => {
      if (m === 'end') { process.send({ bye: 'x'.repeat(100000) }); process.exit(4); }
      process.send({ got: m, connected: process.connected, inherited: 'NEWWW_IPC' in process.env });
    });
  `);
  const c = fork('./child.js');
  assert.equal(c.connected, true);
  c.send({ n: 1 });
  assert.deepEqual((await once(c, 'message'))[0], { got: { n: 1 }, connected: true, inherited: false });
  c.send('end');
  const seen = [];
  c.on('message', (m) => seen.push(m.bye.length));
  c.on('disconnect', () => seen.push('disconnect'));
  assert.deepEqual(await once(c, 'exit'), [4, null]);
  assert.deepEqual(seen, [100000, 'disconnect']);
  assert.equal(c.connected, false);

  const d = fork('./child.js');
  d.disconnect();
  assert.deepEqual(await once(d, 'exit'), [0, null]);
  // Children that hang up themselves, with and without having listened.
  for (const code of ["process.once('message', () => { process.on('disconnect', () => { process.exitCode = 5; }); process.disconnect(); });", 'process.send(1, () => process.disconnect()); process.exitCode = 5;']) {
    fs.writeFileSync('leaves.js', code);
    const e = fork('./leaves.js');
    e.send('go');
    assert.deepEqual(await once(e, 'exit'), [5, null]);
  }
  // With clones instead of JSON.
  const f = fork('./child.js', { serialization: 'advanced' });
  const n = new Map([[1n, new Uint8Array(200000).fill(7)]]);
  f.send(n);
  assert.deepStrictEqual((await once(f, 'message'))[0].got, n);
  f.kill();
  // One that never opens the channel.
  assert.deepEqual(await once(spawn('true', { stdio: ['ignore', 'ignore', 'ignore', 'ipc'] }), 'exit'), [0, null]);
});
