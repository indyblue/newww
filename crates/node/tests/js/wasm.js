// Only runs in full with the `wasm` feature. Modules are put together by hand.
const test = require('./fixtures/harness.js');
const assert = require('assert');

if (typeof WebAssembly === 'undefined') {
  test('left out', () => assert.strictEqual('WebAssembly' in globalThis, false));
  return;
}
const [I32, I64, F32, F64, FUNCREF, EXTERNREF] = [0x7F, 0x7E, 0x7D, 0x7C, 0x70, 0x6F];
const leb = (n) => { const out = []; do { let b = n & 127; n >>>= 7; if (n) b |= 128; out.push(b); } while (n); return out; };
const vec = (items) => [...leb(items.length), ...items.flat()];
const str = (s) => vec([...Buffer.from(s)].map((b) => [b]));
const section = (id, items) => (items ? [id, ...leb(vec(items).length), ...vec(items)] : []);
const type = (params, results) => [0x60, ...vec(params.map((p) => [p])), ...vec(results.map((p) => [p]))];
const body = (...code) => { const b = [0, ...code.flat(), 0x0B]; return [...leb(b.length), ...b]; };
const FUNC = 0, TABLE = 1, MEMORY = 2, GLOBAL = 3;
const get = (i) => [0x20, i], call = (i) => [0x10, i], i32 = (n) => [0x41, n], END = 0x0B;
/** `imports`: [module, name, ...description], `funcs`: [type, ...code], `exports`: [name, kind, index] */
const build = ({ types, imports, funcs = [], tables, memories, globals, exports, start, elements, data, custom }) => new Uint8Array([
  0, 0x61, 0x73, 0x6D, 1, 0, 0, 0,
  ...section(1, types), ...section(2, imports?.map(([m, n, ...d]) => [...str(m), ...str(n), ...d])), ...section(3, funcs.map((f) => [f[0]])),
  ...section(4, tables), ...section(5, memories), ...section(6, globals),
  ...section(7, exports?.map(([n, kind, i]) => [...str(n), kind, i])), ...(start === undefined ? [] : [8, 1, start]),
  ...section(9, elements), ...section(10, funcs.map((f) => body(...f.slice(1)))), ...section(11, data),
  ...(custom ? [0, ...leb(str(custom[0]).length + custom[1].length), ...str(custom[0]), ...custom[1]] : []),
]);
const make = (parts, imports) => new WebAssembly.Instance(new WebAssembly.Module(build(parts)), imports).exports;

test('values in and out', () => {
  const x = make({
    types: [type([I32, I32], [I32]), type([I64], [I64]), type([F32], [F32]), type([F64], [F64]), type([I32, I64], [I64, I32]), type([EXTERNREF], [EXTERNREF])],
    funcs: [[0, get(0), get(1), 0x6A], [1, get(0), 0x42, 1, 0x7C], [2, get(0)], [3, get(0), 0x9F], [4, get(1), get(0)], [5, get(0)]],
    exports: [['add', FUNC, 0], ['inc', FUNC, 1], ['f32', FUNC, 2], ['sqrt', FUNC, 3], ['swap', FUNC, 4], ['ref', FUNC, 5]],
  });
  assert.strictEqual(x.add(2, 40), 42);
  assert.strictEqual(x.add(0x7FFFFFFF, 1), -0x80000000);
  assert.strictEqual(x.add('5'), 5);
  assert.strictEqual(x.inc(2n ** 63n - 1n), -(2n ** 63n));
  assert.throws(() => x.inc(1), TypeError);
  assert.strictEqual(x.f32(0.1), Math.fround(0.1));
  assert.ok(Number.isNaN(x.f32(NaN)));
  assert.strictEqual(x.sqrt(2), Math.SQRT2);
  assert.deepStrictEqual(x.swap(1, 2n), [2n, 1]);
  const o = {};
  for (const v of [o, o, null, undefined, 'text', 1.5]) assert.strictEqual(x.ref(v), v);
  assert.deepStrictEqual([x.add.name, x.add.length, x.add === x.add], ['0', 2, true]);
  assert.ok(Object.isFrozen(x) && Object.getPrototypeOf(x) === null);
});
test('imports, start, exceptions', () => {
  const log = [];
  const parts = {
    types: [type([I32], [I32]), type([], [])],
    imports: [['env', 'f', FUNC, 0]],
    funcs: [[1, i32(1), call(0), 0x1A], [0, get(0), call(0), i32(1), 0x6A]],
    exports: [['run', FUNC, 2], ['f', FUNC, 0]], start: 1, custom: ['note', [1, 2]],
  };
  const f = (n) => { log.push(n); if (n === 13) throw new RangeError('unlucky'); return n > 0 && n < 5 ? x?.run(n - 1) ?? 7 : 100; };
  let x;
  x = make(parts, { env: { f } });
  assert.deepStrictEqual(log.splice(0), [1]);
  assert.strictEqual(x.run(9), 101);
  // JS and WebAssembly nested in each other.
  assert.strictEqual(x.run(3), 104);
  assert.deepStrictEqual(log.splice(0), [9, 3, 2, 1, 0]);
  assert.throws(() => x.run(13), { name: 'RangeError', message: 'unlucky' });
  assert.strictEqual(x.run(9), 101);
  assert.strictEqual(x.f(9), 100);
  const m = new WebAssembly.Module(build(parts));
  assert.deepStrictEqual(WebAssembly.Module.imports(m), [{ module: 'env', name: 'f', kind: 'function' }]);
  assert.deepStrictEqual(WebAssembly.Module.exports(m), [{ name: 'run', kind: 'function' }, { name: 'f', kind: 'function' }]);
  assert.deepStrictEqual(WebAssembly.Module.customSections(m, 'note').map((b) => [...new Uint8Array(b)]), [[1, 2]]);
  assert.throws(() => new WebAssembly.Instance(m), TypeError);
  assert.throws(() => new WebAssembly.Instance(m, { env: {} }), WebAssembly.LinkError);
  // An exported function goes from one module to another directly.
  assert.strictEqual(make(parts, { env: { f: x.run } }).run(9), 102);
  assert.throws(() => make(parts, { env: { f: make({ types: [type([], [])], funcs: [[0]], exports: [['g', FUNC, 0]] }).g } }), WebAssembly.LinkError);
});
test('memory', () => {
  const memory = new WebAssembly.Memory({ initial: 1, maximum: 3 });
  const seen = [];
  const x = make({
    types: [type([I32], [I32]), type([I32, I32], []), type([], [])],
    imports: [['env', 'memory', MEMORY, 1, 1, 3], ['env', 'look', FUNC, 2]],
    funcs: [[0, get(0), 0x2D, 0, 0], [1, get(0), get(1), 0x3A, 0, 0, call(0)], [0, get(0), 0x40, 0]],
    exports: [['load', FUNC, 1], ['store', FUNC, 2], ['grow', FUNC, 3], ['memory', MEMORY, 0]],
    data: [[0, ...i32(8), END, ...str('hi')]],
  }, { env: { memory, look: () => seen.push(new Uint8Array(memory.buffer)[100]) } });
  assert.strictEqual(x.memory, memory);
  assert.strictEqual(memory.buffer, memory.buffer);
  const u8 = new Uint8Array(memory.buffer), view = new DataView(memory.buffer);
  assert.strictEqual(new TextDecoder().decode(u8.subarray(8, 10)), 'hi');
  u8[5] = 77;
  assert.strictEqual(x.load(5), 77);
  x.store(100, 42);
  assert.deepStrictEqual([seen, u8[100], view.getUint8(100)], [[42], 42, 42]);
  u8.set([1, 2, 3], 200);
  u8.copyWithin(300, 200, 203);
  assert.deepStrictEqual([...u8.slice(300, 304), Buffer.from(memory.buffer, 200, 3).toString('hex')], [1, 2, 3, 0, '010203']);
  assert.throws(() => x.load(65536), { name: 'RuntimeError', message: 'memory access out of bounds' });
  assert.throws(() => structuredClone(memory.buffer, { transfer: [memory.buffer] }));
  assert.throws(() => memory.buffer.transfer(), TypeError);
  assert.strictEqual(u8.length, 65536);
  const old = memory.buffer;
  assert.strictEqual(x.grow(1), 1);
  assert.deepStrictEqual([old.byteLength, old.detached, u8.length, memory.buffer.byteLength], [0, true, 0, 131072]);
  assert.strictEqual(memory.grow(1), 2);
  assert.throws(() => memory.grow(1), RangeError);
  assert.strictEqual(new Uint8Array(memory.buffer)[5], 77);
  assert.throws(() => new WebAssembly.Memory({}), TypeError);
  assert.throws(() => new WebAssembly.Memory({ initial: 2, maximum: 1 }), RangeError);
});
test('tables and globals', () => {
  const table = new WebAssembly.Table({ element: 'anyfunc', initial: 2 });
  const counter = new WebAssembly.Global({ value: 'i32', mutable: true }, 5);
  const x = make({
    types: [type([], [I32]), type([I32], [I32])],
    imports: [['e', 't', TABLE, FUNCREF, 0, 2], ['e', 'g', GLOBAL, I32, 1], ['e', 'k', GLOBAL, F64, 0]],
    funcs: [[0, 0x23, 0, i32(1), 0x6A, 0x24, 0, 0x23, 0], [1, get(0), 0x11, 0, 0]],
    globals: [[I64, 0, 0x42, 9, END]],
    exports: [['next', FUNC, 0], ['at', FUNC, 1], ['g', GLOBAL, 0], ['big', GLOBAL, 2], ['k', GLOBAL, 1]],
    elements: [[0, ...i32(0), END, 1, 0]],
  }, { e: { t: table, g: counter, k: 1.5 } });
  assert.strictEqual(table.get(0), x.next);
  assert.strictEqual(x.at(0), 6);
  assert.deepStrictEqual([counter.value, x.g === counter, x.big.value, x.k.value], [6, true, 9n, 1.5]);
  counter.value = 10;
  assert.strictEqual(x.next(), 11);
  assert.throws(() => { x.big.value = 1n; }, TypeError);
  assert.throws(() => x.at(1), { name: 'RuntimeError', message: 'null function or function signature mismatch' });
  assert.throws(() => x.at(9), { message: 'table index is out of bounds' });
  table.set(1, x.next);
  assert.strictEqual(x.at(1), 12);
  assert.throws(() => table.set(1, () => 1), TypeError);
  assert.throws(() => table.get(2), RangeError);
  assert.strictEqual(table.grow(1), 2);
  assert.deepStrictEqual([table.length, table.get(2)], [3, null]);
});
test('traps and errors', async () => {
  const x = make({
    types: [type([], []), type([I32, I32], [I32])],
    funcs: [[0, 0], [0, call(1)], [1, get(0), get(1), 0x6D]],
    exports: [['unreachable', FUNC, 0], ['deep', FUNC, 1], ['div', FUNC, 2]],
  });
  assert.throws(() => x.unreachable(), (e) => e instanceof WebAssembly.RuntimeError && e instanceof Error && e.message === 'unreachable');
  assert.throws(() => x.deep(), { name: 'RangeError', message: 'Maximum call stack size exceeded' });
  assert.throws(() => x.div(1, 0), { message: 'divide by zero' });
  assert.throws(() => x.div(-(2 ** 31), -1), { message: 'divide result unrepresentable' });
  const bad = new Uint8Array([0, 0x61, 0x73, 0x6D, 1, 0, 0, 0, 1, 9]);
  assert.strictEqual(WebAssembly.validate(bad), false);
  assert.throws(() => new WebAssembly.Module(bad), WebAssembly.CompileError);
  await assert.rejects(WebAssembly.compile(bad), WebAssembly.CompileError);
  await assert.rejects(WebAssembly.instantiate('text'), TypeError);
  assert.throws(() => new WebAssembly.Module(build({ types: [type([I32], [])], funcs: [[0]], start: 0 })), WebAssembly.CompileError);
  const good = build({ types: [type([], [I32])], funcs: [[0, i32(3)]], exports: [['three', FUNC, 0]] });
  assert.ok(WebAssembly.validate(good));
  const { module, instance } = await WebAssembly.instantiate(good.buffer);
  assert.ok(module instanceof WebAssembly.Module && instance instanceof WebAssembly.Instance);
  assert.strictEqual((await WebAssembly.instantiate(module)).exports.three(), 3);
  const response = new Response(good, { headers: { 'content-type': 'application/wasm' } });
  assert.strictEqual((await WebAssembly.instantiateStreaming(response)).instance.exports.three(), 3);
  assert.strictEqual(String(WebAssembly), '[object WebAssembly]');
});
test('endless loops can be stopped', async () => {
  const { Worker } = require('worker_threads'), vm = require('vm');
  const loop = build({ types: [type([], [])], funcs: [[0, 0x03, 0x40, 0x0C, 0, END]], exports: [['spin', FUNC, 0]] });
  const x = new WebAssembly.Instance(new WebAssembly.Module(loop)).exports;
  assert.throws(() => vm.runInNewContext('spin()', { spin: x.spin }, { timeout: 50 }), { code: 'ERR_SCRIPT_EXECUTION_TIMEOUT' });
  const w = new Worker(`const { workerData, parentPort } = require('worker_threads');
    WebAssembly.instantiate(workerData).then(({ instance }) => { parentPort.postMessage('go'); instance.exports.spin(); });`, { eval: true, workerData: loop });
  await new Promise((ok, no) => { w.once('message', ok); w.once('error', no); });
  assert.strictEqual(await w.terminate(), 1);
});
