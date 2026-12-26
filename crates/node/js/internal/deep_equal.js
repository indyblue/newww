'use strict';
// Shared by `assert.deepEqual`, `deepStrictEqual`, `partialDeepStrictEqual` and `util.isDeepStrictEqual`.
const { classOf, namedKeys } = native('inspect');
const cryptoKey = (k) => require('crypto').KeyObject.from(k);
/** The class, without looking at names that code can set. */
function kindOf(o) {
  const c = classOf(o);
  if (c === 'Proxy') return Array.isArray(o) ? 'Array' : 'Object';
  if (c !== 'Object') return c;
  return o instanceof URL ? 'URL' : /^(?:KeyObject|CryptoKey)$/.test(o[Symbol.toStringTag]) ? o[Symbol.toStringTag] : c;
}
const LOOSE = 0, STRICT = 1, PARTIAL = 2;
const enumerableSymbols = (o) => Object.getOwnPropertySymbols(o).filter((s) => Object.prototype.propertyIsEnumerable.call(o, s));

function eq(a, b, mode, seen) {
  if (a === b) return a !== 0 || mode === LOOSE || Object.is(a, b);
  if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') {
    if (mode === LOOSE && (a === null || typeof a !== 'object') && (b === null || typeof b !== 'object')) return a == b || (a !== a && b !== b);
    return Object.is(a, b);
  }
  const cls = kindOf(a);
  if (cls !== kindOf(b)) return false;
  if (mode === STRICT && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
  // Inside of a comparison of the same two objects, only the rest can make a difference.
  for (const [x, y] of seen) if (x === a && y === b) return true;
  seen = [...seen, [a, b]];
  switch (cls) {
    case 'Date': if (Date.prototype.getTime.call(a) !== Date.prototype.getTime.call(b) && !(isNaN(a) && isNaN(b))) return false; break;
    case 'RegExp': if (String(a) !== String(b) || a.lastIndex !== b.lastIndex) return false; break;
    case 'Error': if (a.message !== b.message || a.name !== b.name || !eq(a.cause, b.cause, mode, seen) || !eq(a.errors, b.errors, mode, seen)) return false; break;
    case 'Number': case 'String': case 'Boolean': case 'BigInt': case 'Symbol': { const { valueOf } = globalThis[cls].prototype; if (!Object.is(valueOf.call(a), valueOf.call(b))) return false; break; }
    case 'URL': if (a.href !== b.href) return false; break;
    case 'KeyObject': return a.equals(b);
    case 'CryptoKey': return cryptoKey(a).equals(cryptoKey(b)) && a.extractable === b.extractable && eq(a.algorithm, b.algorithm, mode, seen) && eq(a.usages, b.usages, mode, seen);
    case 'WeakMap': case 'WeakSet': case 'WeakRef': case 'Promise': return false;
    case 'Array': if (mode === PARTIAL ? a.length < b.length : a.length !== b.length) return false; break;
    case 'ArrayBuffer': case 'SharedArrayBuffer': return sameBytes(new Uint8Array(a), new Uint8Array(b));
    case 'Set': if (!sameSet(a, b, mode, seen)) return false; break;
    case 'Map': if (!sameMap(a, b, mode, seen)) return false; break;
    default:
      if (ArrayBuffer.isView(a)) {
        if (mode === PARTIAL && a.length !== b.length) return eq([...a], [...b], mode, seen);
        if (a.byteLength !== b.byteLength) return false;
        if (!/^Float/.test(cls)) { if (!sameBytes(new Uint8Array(a.buffer, a.byteOffset, a.byteLength), new Uint8Array(b.buffer, b.byteOffset, b.byteLength))) return false; }
        else for (let i = 0; i < a.length; i++) if (mode === LOOSE ? a[i] !== b[i] && !(a[i] !== a[i] && b[i] !== b[i]) : !Object.is(a[i], b[i])) return false;
        const named = (o) => Object.fromEntries([...namedKeys(o), ...enumerableSymbols(o)].map((k) => [k, o[k]]));
        return eq(named(a), named(b), mode, seen);
      }
  }
  if (mode === PARTIAL && cls === 'Array') {
    // `b` must be a subsequence of `a`.
    let i = 0;
    for (const x of b) { while (i < a.length && !eq(a[i], x, mode, seen)) i++; if (i++ >= a.length) return false; }
    return true;
  }
  const ka = Object.keys(a), kb = Object.keys(b);
  if (mode !== PARTIAL && ka.length !== kb.length) return false;
  for (const k of kb) if (!Object.prototype.propertyIsEnumerable.call(a, k) || !eq(a[k], b[k], mode, seen)) return false;
  if (mode === LOOSE) return true;
  const sa = enumerableSymbols(a), sb = enumerableSymbols(b);
  if (mode === STRICT && sa.length !== sb.length) return false;
  return sb.every((s) => sa.includes(s) && eq(a[s], b[s], mode, seen));
}
const sameBytes = (a, b) => native('encoding').compare(a, b) === 0;
function sameSet(a, b, mode, seen) {
  if (mode === PARTIAL ? a.size < b.size : a.size !== b.size) return false;
  const rest = [...b].filter((x) => !a.has(x) || (mode === LOOSE && typeof x === 'object'));
  if (!rest.length) return true;
  const left = [...a].filter((x) => !b.has(x) || typeof x === 'object');
  return rest.every((x) => { const i = left.findIndex((y) => eq(y, x, mode, seen)); if (i !== -1) left.splice(i, 1); return i !== -1; });
}
function sameMap(a, b, mode, seen) {
  if (mode === PARTIAL ? a.size < b.size : a.size !== b.size) return false;
  const left = [...a.keys()].filter((k) => !b.has(k));
  for (const [k, v] of b) {
    if (a.has(k)) { if (!eq(a.get(k), v, mode, seen)) return false; continue; }
    const i = left.findIndex((x) => eq(x, k, mode, seen) && eq(a.get(x), v, mode, seen));
    if (i === -1) return false;
    left.splice(i, 1);
  }
  return true;
}
module.exports = { equal: (a, b, strict) => eq(a, b, strict ? STRICT : LOOSE, []), partial: (a, b) => eq(a, b, PARTIAL, []) };
