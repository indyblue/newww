// Calls built-in functions with odd receivers and arguments. `seed` comes before this script.
const next = () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), seed | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
};
const { apply, construct, ownKeys, getOwnPropertyDescriptor, getPrototypeOf } = Reflect;
const { push } = Array.prototype, { floor } = Math;
const pick = (list) => list[floor(next() * list.length)];

const objects = [], functions = [], seen = new Set();
const walk = (v) => {
  if (v === null || (typeof v !== 'object' && typeof v !== 'function') || seen.has(v)) return;
  seen.add(v);
  objects.push(v);
  if (typeof v === 'function') functions.push(v);
  for (const k of ownKeys(v)) {
    const d = getOwnPropertyDescriptor(v, k);
    walk(d.value), walk(d.get), walk(d.set);
  }
  walk(getPrototypeOf(v));
};
walk(globalThis);
for (const v of [[][Symbol.iterator](), new Map().keys(), new Set().keys(), ''[Symbol.iterator](), 'a'.matchAll(/a/g), (function* () {})(),
  (async function* () {})(), [].values().map((x) => x), Iterator.from({ next() {} }), new Intl.Segmenter().segment('a')]) walk(v);

const size = () => pick([0, 1, 2, 7, 8, 100, 2 ** 16, 1e6, 2 ** 31 - 1, 2 ** 32 - 1, 2 ** 32, 2 ** 53 - 1, Infinity, -1, -(2 ** 31), 0.5, NaN]);
const make = [
  size, size, size,
  () => undefined, () => null, () => true, () => '', () => 'abc', () => 'a'.repeat(pick([10, 1000, 1e6])), () => '\ud800\u{1f600}\u00e4',
  () => pick(['next', 'value', 'length', 'constructor', '0', 'en', 'de-x-y', 'UTC', '2020-01-01', '2020-01-01T00:00[UTC]', 'P1Y2M', 'day', '(a|b)*', 'gv', 'utf8']),
  () => 1n, () => -(2n ** 70n), () => Symbol.iterator, () => Symbol('x'),
  () => [], () => [1, 2, 3], () => [, 1, , {}], () => new Array(pick([10, 1e5, 2 ** 32 - 1])), () => Array(1000).fill('x'), () => ({ length: size(), 0: 1 }),
  () => ({}), () => ({ a: 1, b: { c: 2 } }), () => ({ year: 2020, month: 2, day: 30 }), () => ({ valueOf: value, toString: value }),
  () => ({ [Symbol.iterator]: () => ({ next: () => ({ value: value(), done: next() < 0.01 }), return: value }) }),
  () => new Map([[1, 2], ['a', {}]]), () => new Set([1, 'a', {}]), () => new WeakMap(), () => new WeakRef({}),
  () => new Date(pick([0, NaN, 8.64e15])), () => /(?<x>a)|b*/dg, () => /[^\w]+?/iy, () => new Error('x', { cause: 1 }),
  () => new ArrayBuffer(8), () => new ArrayBuffer(8, { maxByteLength: 64 }), () => new SharedArrayBuffer(8),
  () => new (pick([Int8Array, Uint8ClampedArray, Int32Array, Float16Array, Float64Array, BigInt64Array]))(pick([0, 8, 1000])),
  () => new DataView(new ArrayBuffer(16)), () => Promise.resolve(1), () => Promise.reject(1), () => new Promise(() => {}),
  () => (a) => a, () => () => { throw 1; }, () => function () { return value(); }, () => class { static x = 1; }, () => (a, b) => (a > b ? 1 : -1),
  () => function* () { yield* [1, 2]; }, () => function* () { yield 1; }(), () => async () => 1,
  () => new Proxy({}, {}), () => new Proxy([1, 2], Reflect), () => new Proxy(function () {}, { get: () => value() }), () => new Proxy({}, { ownKeys: () => ['a', 'a'] }),
  () => new DisposableStack(), () => Temporal.PlainDate.from('2020-02-29'), () => Temporal.ZonedDateTime.from('2020-02-29T00:00[Europe/Berlin]'),
  () => Temporal.Duration.from('P1Y2M3DT4H'), () => Temporal.Instant.from('2020-02-29T00:00Z'),
  () => new Intl.NumberFormat('en', { style: 'percent' }), () => new Intl.DateTimeFormat('de'), () => new Intl.PluralRules('ar'),
  () => pick(functions), () => pick(objects), () => pick(made),
];
const made = [0];
let depth = 0;
const value = () => {
  if (depth > 5) return 1;
  depth++;
  try { return pick(make)(); } finally { depth--; }
};

// Without these every later call would only throw.
const skip = new Set([Object.freeze, Object.seal, Object.preventExtensions, Reflect.preventExtensions]);
for (let i = 0; i < 300; i++) {
  const f = pick(functions), args = [];
  for (let n = floor(next() * 5); n > 0; n--) apply(push, args, [value()]);
  if (skip.has(f)) continue;
  try {
    const r = next() < 0.3 ? construct(f, args) : apply(f, value(), args);
    apply(push, made, [r]);
    if (next() < 0.2) `${r}`;
    if (next() < 0.1) JSON.stringify(r);
    if (next() < 0.1) for (const x of r) if (next() < 0.1) break;
  } catch (e) { if (typeof e === 'object') apply(push, made, [e]); }
}
