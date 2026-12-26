'use strict';
// `util.inspect` and `util.format`, following Node's output format.
const raw = native('inspect');
const custom = Symbol.for('nodejs.util.inspect.custom');
const defaults = {
  showHidden: false, depth: 2, colors: false, customInspect: true, showProxy: false, maxArrayLength: 100,
  maxStringLength: 10000, breakLength: 128, compact: 3, sorted: false, getters: false, numericSeparator: false,
};
const codes = {
  __proto__: null, reset: [0, 0], bold: [1, 22], dim: [2, 22], italic: [3, 23], underline: [4, 24], blink: [5, 25], inverse: [7, 27], hidden: [8, 28], strikethrough: [9, 29],
  black: [30, 39], red: [31, 39], green: [32, 39], yellow: [33, 39], blue: [34, 39], magenta: [35, 39], cyan: [36, 39], white: [37, 39],
  gray: [90, 39], grey: [90, 39], redBright: [91, 39], greenBright: [92, 39], yellowBright: [93, 39], blueBright: [94, 39], magentaBright: [95, 39], cyanBright: [96, 39], whiteBright: [97, 39],
  bgGrey: [100, 49], blackBright: [90, 39], faint: [2, 22], doubleunderline: [21, 24], framed: [51, 54], overlined: [53, 55],
  bgBlackBright: [100, 49], bgRedBright: [101, 49], bgGreenBright: [102, 49], bgYellowBright: [103, 49], bgBlueBright: [104, 49], bgMagentaBright: [105, 49], bgCyanBright: [106, 49], bgWhiteBright: [107, 49],
  bgBlack: [40, 49], bgRed: [41, 49], bgGreen: [42, 49], bgYellow: [43, 49], bgBlue: [44, 49], bgMagenta: [45, 49], bgCyan: [46, 49], bgWhite: [47, 49], bgGray: [100, 49],
};
const styles = {
  __proto__: null, special: 'cyan', number: 'yellow', bigint: 'yellow', boolean: 'yellow', undefined: 'grey', null: 'bold', string: 'green',
  symbol: 'green', date: 'magenta', regexp: 'red', module: 'underline',
};
const color = (s, style) => {
  const c = codes[styles[style]];
  return c ? `\x1b[${c[0]}m${s}\x1b[${c[1]}m` : s;
};
const plain = (s) => s;

const ESCAPES = { '\b': '\\b', '\t': '\\t', '\n': '\\n', '\f': '\\f', '\r': '\\r', '\\': '\\\\' };
function quote(s) {
  let q = "'";
  if (s.includes("'")) q = !s.includes('"') ? '"' : !s.includes('`') && !s.includes('${') ? '`' : "'";
  // eslint-disable-next-line no-control-regex
  if (!/[\x00-\x1f\x7f-\x9f\\'\ud800-\udfff]/.test(s)) return q + s + q;
  s = s.replace(/[\x00-\x1f\x7f-\x9f\\]|[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, (c) => {
    const n = c.charCodeAt(0);
    return ESCAPES[c] ?? (n < 256 ? `\\x${n.toString(16).toUpperCase().padStart(2, '0')}` : `\\u${n.toString(16).toUpperCase()}`);
  });
  return q + (q === "'" ? s.replaceAll("'", "\\'") : s) + q;
}
function separated(s) {
  const [i, f] = s.split('.');
  return i.replace(/\B(?=(\d{3})+$)/g, '_') + (f === undefined ? '' : `.${f.replace(/(\d{3})(?=\d)/g, '$1_')}`);
}
const formatNumber = (n, ctx) => ctx.stylize(Object.is(n, -0) ? '-0' : ctx.numericSeparator && Number.isFinite(n) && !`${n}`.includes('e') ? separated(`${n}`) : `${n}`, 'number');
const formatBigInt = (n, ctx) => ctx.stylize(`${ctx.numericSeparator ? separated(`${n}`) : n}n`, 'bigint');

function formatPrimitive(ctx, v, typed) {
  switch (typeof v) {
    case 'string': {
      let rest = '';
      if (v.length > ctx.maxStringLength) {
        const n = v.length - ctx.maxStringLength;
        v = v.slice(0, ctx.maxStringLength);
        rest = `... ${n} more character${n > 1 ? 's' : ''}`;
      }
      if (!typed && ctx.compact !== true && v.length > 16 && v.length > ctx.breakLength - ctx.indent - 4 && v.includes('\n')) {
        return v.split(/(?<=\n)/).map((l) => ctx.stylize(quote(l), 'string')).join(` +\n${' '.repeat(ctx.indent + 2)}`) + rest;
      }
      return ctx.stylize(quote(v), 'string') + rest;
    }
    case 'number': return formatNumber(v, ctx);
    case 'bigint': return formatBigInt(v, ctx);
    case 'boolean': return ctx.stylize(`${v}`, 'boolean');
    case 'undefined': return ctx.stylize('undefined', 'undefined');
    case 'symbol': return ctx.stylize(symbolText(v), 'symbol');
  }
  return ctx.stylize('null', 'null');
}
const symbolText = (s) => (s.description === undefined || /^[\w.@\s:$-]*$/.test(s.description) ? s.toString() : `Symbol(${quote(s.description)})`);

/** The name of the constructor on the prototype chain, or null. */
function constructorName(o, ctx) {
  const first = o;
  let depth = 0;
  while (o) {
    const d = Object.getOwnPropertyDescriptor(o, 'constructor');
    if (d !== undefined && typeof d.value === 'function' && d.value.name !== '' && isInstance(first, d.value)) return d.value.name;
    o = Object.getPrototypeOf(o);
    if (++depth > 1000) break;
  }
  return null;
}
const isInstance = (o, C) => { try { return o instanceof C; } catch { return false; } };

function prefix(name, tag, fallback, size = '') {
  if (name === null) return tag && tag !== fallback ? `[${fallback}${size}: null prototype] [${tag}] ` : `[${fallback}${size}: null prototype] `;
  return tag && tag !== name ? `${name}${size} [${tag}] ` : `${name}${size} `;
}

function getKeys(v, ctx) {
  if (ctx.showHidden) return Reflect.ownKeys(v).filter((k) => !(Array.isArray(v) || ArrayBuffer.isView(v)) || !isIndex(k));
  let keys;
  // Module namespaces throw for uninitialized bindings.
  try { keys = ArrayBuffer.isView(v) ? raw.namedKeys(v) : Object.keys(v); } catch { keys = Object.getOwnPropertyNames(v); }
  for (const s of Object.getOwnPropertySymbols(v)) if (Object.prototype.propertyIsEnumerable.call(v, s)) keys.push(s);
  return keys;
}
const isIndex = (k) => typeof k === 'string' && /^(0|[1-9]\d*)$/.test(k) && +k < 2 ** 32 - 1;
const otherKeys = (v, ctx) => getKeys(v, ctx).filter((k) => !isIndex(k));

function formatValue(ctx, v, recurse, typed) {
  if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return formatPrimitive(ctx, v, typed);
  const original = v;
  let proxy = raw.proxy(v);
  if (proxy !== undefined) {
    if (proxy === null) return ctx.stylize('<Revoked Proxy>', 'special');
    if (ctx.showProxy) {
      if (recurse > ctx.depth && ctx.depth !== null) return ctx.stylize('Proxy [Array]', 'special');
      ctx.indent += 2;
      const parts = [formatValue(ctx, proxy[0], recurse + 1), formatValue(ctx, proxy[1], recurse + 1)];
      ctx.indent -= 2;
      return reduce(ctx, parts, '', ['Proxy [', ']'], ARRAY_EXTRAS, recurse);
    }
    while (proxy) { v = proxy[0]; proxy = raw.proxy(v); }
    if (proxy === null) return ctx.stylize('<Revoked Proxy>', 'special');
  }
  if (ctx.customInspect) {
    const f = v[custom];
    if (typeof f === 'function' && f !== inspect && Object.getOwnPropertyDescriptor(v, 'constructor')?.value?.prototype !== v) {
      const depth = ctx.depth === null ? null : ctx.depth - recurse;
      const r = f.call(original, depth, userOptions(ctx), inspect);
      if (r !== original) return typeof r === 'object' || typeof r === 'function' ? formatValue(ctx, r, recurse) : String(r).replaceAll('\n', `\n${' '.repeat(ctx.indent)}`);
    }
  }
  if (ctx.seen.includes(v)) {
    ctx.circular ??= new Map();
    let i = ctx.circular.get(v);
    if (i === undefined) ctx.circular.set(v, (i = ctx.circular.size + 1));
    return ctx.stylize(`[Circular *${i}]`, 'special');
  }
  return formatRaw(ctx, v, recurse, typed);
}
function userOptions(ctx) {
  const o = { ...ctx.user, stylize: ctx.stylize };
  for (const k in defaults) o[k] = ctx[k];
  return o;
}

const OBJECT = 0, ARRAY = 1, ARRAY_EXTRAS = 2;
const noEntries = () => [];

function formatRaw(ctx, v, recurse, typed) {
  const cls = raw.classOf(v);
  const name = constructorName(v, ctx);
  let tag = '';
  try {
    tag = v[Symbol.toStringTag];
    if (typeof tag !== 'string' || (tag !== '' && (ctx.showHidden ? Object.hasOwn : Object.prototype.propertyIsEnumerable.call.bind(Object.prototype.propertyIsEnumerable))(v, Symbol.toStringTag))) tag = '';
  } catch { tag = ''; }
  let keys, base = '', braces, kind = OBJECT, format = noEntries;
  if (cls === 'Array') {
    keys = otherKeys(v, ctx);
    const p = name !== 'Array' || tag ? prefix(name, tag, 'Array', `(${v.length})`) : '';
    braces = [`${p}[`, ']'];
    if (v.length === 0 && keys.length === 0) return `${braces[0]}]`;
    kind = ARRAY_EXTRAS;
    format = formatArray;
  } else if (cls === 'Set' || cls === 'Map') {
    keys = getKeys(v, ctx);
    const isSet = cls === 'Set';
    const size = Reflect.get((isSet ? Set : Map).prototype, 'size', v);
    const p = prefix(name, tag, cls, `(${size})`);
    if (size === 0 && keys.length === 0) return `${p}{}`;
    braces = [`${p}{`, '}'];
    format = isSet ? formatSet : formatMap;
  } else if (ArrayBuffer.isView(v) && cls !== 'DataView') {
    keys = otherKeys(v, ctx);
    const p = prefix(name, tag, cls, `(${v.length})`);
    braces = [`${p}[`, ']'];
    if (v.length === 0 && keys.length === 0) return `${braces[0]}]`;
    kind = ARRAY_EXTRAS;
    format = formatTyped;
  } else if (cls === 'Map Iterator' || cls === 'Set Iterator') {
    keys = getKeys(v, ctx);
    braces = [`[${tag || cls}] {`, '}'];
  } else {
    keys = getKeys(v, ctx);
    braces = ['{', '}'];
    if (cls === 'Arguments') {
      braces = ['[Arguments] [', ']'];
      keys = otherKeys(v, ctx);
      if (v.length === 0 && keys.length === 0) return '[Arguments] []';
      kind = ARRAY_EXTRAS;
      format = formatArray;
    } else if (typeof v === 'function') {
      base = functionBase(v, name, tag);
      if (keys.length === 0) return ctx.stylize(base, 'special');
    } else if (cls === 'RegExp') {
      base = RegExp.prototype.toString.call(v);
      const p = prefix(name, tag, 'RegExp');
      if (p !== 'RegExp ') base = `${p}${base}`;
      if (keys.length === 0 || over(ctx, recurse)) return ctx.stylize(base, 'regexp');
    } else if (cls === 'Date') {
      base = Number.isNaN(Date.prototype.getTime.call(v)) ? 'Invalid Date' : Date.prototype.toISOString.call(v);
      const p = prefix(name, tag, 'Date');
      if (p !== 'Date ') base = `${p}${base}`;
      if (keys.length === 0) return ctx.stylize(base, 'date');
    } else if (cls === 'Error' || isInstance(v, Error)) {
      base = formatError(v, name, tag, ctx, keys);
      if (keys.length === 0) return base;
    } else if (cls === 'ArrayBuffer' || cls === 'SharedArrayBuffer') {
      const p = prefix(name, tag, cls);
      if (typed === undefined) format = formatBuffer;
      else if (keys.length === 0) return `${p}{ byteLength: ${formatNumber(v.byteLength, ctx)} }`;
      braces[0] = `${p}{`;
      keys.unshift('byteLength');
    } else if (cls === 'DataView') {
      braces[0] = `${prefix(name, tag, 'DataView')}{`;
      keys.unshift('byteLength', 'byteOffset', 'buffer');
    } else if (cls === 'Promise') {
      braces[0] = `${prefix(name, tag, 'Promise')}{`;
      format = formatPromise;
    } else if (cls === 'WeakSet' || cls === 'WeakMap') {
      braces[0] = `${prefix(name, tag, cls)}{`;
      format = (ctx) => [ctx.stylize('<items unknown>', 'special')];
    } else if (cls === 'WeakRef') {
      braces[0] = `${prefix(name, tag, 'WeakRef')}{`;
      format = (ctx, v, r) => { ctx.indent += 2; const s = formatValue(ctx, v.deref(), r); ctx.indent -= 2; return [s]; };
    } else if (cls === 'Module') {
      braces[0] = `[Module${name === null ? ': null prototype' : ''}] {`;
      return formatNamespace(ctx, v, keys, braces, recurse);
    } else if (['Number', 'String', 'Boolean', 'BigInt', 'Symbol'].includes(cls)) {
      const p = globalThis[cls].prototype.valueOf.call(v);
      if (cls === 'String') keys = keys.filter((k) => !isIndex(k));
      base = `[${cls}${name !== cls ? (name === null ? ' (null prototype)' : ` (${name})`) : ''}: ${formatPrimitive({ ...ctx, stylize: plain }, p, true)}]`;
      if (tag && tag !== name) base += ` [${tag}]`;
      base = ctx.stylize(base, cls.toLowerCase());
      if (keys.length === 0) return base;
    } else {
      if (cls === 'Generator') braces[0] = `${prefix(name, tag, 'Generator')}{`;
      else if (name !== 'Object' || tag) braces[0] = `${prefix(name, tag, cls === 'Object' ? 'Object' : cls)}{`;
      if (keys.length === 0) return `${braces[0]}}`;
    }
  }
  if (over(ctx, recurse)) {
    const n = (prefix(name, tag, cls === 'Array' ? 'Array' : 'Object').slice(0, -1));
    return ctx.stylize(`[${name === null ? n : n}]`, 'special');
  }
  recurse += 1;
  ctx.seen.push(v);
  ctx.current = recurse;
  let output;
  try {
    output = format(ctx, v, recurse);
    for (const k of keys) output.push(formatProperty(ctx, v, recurse, k, kind));
    if (ctx.showHidden) output.push(...inherited(ctx, v, recurse, keys));
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
    ctx.seen.pop();
    return ctx.stylize(`[${name ?? 'Object'}: Inspection interrupted prematurely. Maximum call stack size exceeded.]`, 'special');
  }
  if (ctx.circular?.has(v)) {
    const ref = ctx.stylize(`<ref *${ctx.circular.get(v)}>`, 'special');
    if (ctx.compact !== true) base = base === '' ? ref : `${ref} ${base}`;
    else braces[0] = `${ref} ${braces[0]}`;
  }
  ctx.seen.pop();
  if (ctx.sorted) {
    const cmp = ctx.sorted === true ? undefined : ctx.sorted;
    if (kind === OBJECT) output.sort(cmp);
    else if (keys.length > 1) output.splice(output.length - keys.length, keys.length, ...output.slice(output.length - keys.length).sort(cmp));
  }
  const res = reduce(ctx, output, base, braces, kind, recurse, v);
  const budget = (ctx.budget[ctx.indent] ?? 0) + res.length;
  ctx.budget[ctx.indent] = budget;
  // Very large objects stop nesting, as in Node.
  if (budget > 2 ** 27) ctx.depth = -1;
  return res;
}
const over = (ctx, recurse) => ctx.depth !== null && recurse > ctx.depth;

function functionBase(v, name, tag) {
  const src = Function.prototype.toString.call(v);
  if (src.startsWith('class') && src.endsWith('}')) {
    let s = `[class ${Object.hasOwn(v, 'name') && v.name ? v.name : '(anonymous)'}`;
    if (name !== 'Function' && name !== null) s += ` [${name}]`;
    if (tag && name !== tag) s += ` [${tag}]`;
    const parent = Object.getPrototypeOf(v);
    if (parent === null) s += ' extends null';
    else if (parent.name) s += ` extends ${parent.name}`;
    return `${s}]`;
  }
  let type = 'Function';
  const proto = Object.prototype.toString.call(v).slice(8, -1);
  if (proto.endsWith('Function')) type = proto;
  let s = `[${type}`;
  if (name === null) s += ' (null prototype)';
  s += v.name === '' ? ' (anonymous)' : `: ${typeof v.name === 'string' ? v.name : '(anonymous)'}`;
  s += ']';
  if (name !== type && name !== null) s += ` ${name}`;
  if (tag && name !== tag) s += ` [${tag}]`;
  return s;
}

function formatError(err, name, tag, ctx, keys) {
  const ename = err.name != null ? String(err.name) : 'Error';
  let stack = typeof err.stack === 'string' && err.stack ? err.stack : Error.prototype.toString.call(err);
  // A name given after construction is not in the stack yet.
  const head = /^([A-Z][\w$]*)(?=:|\n|$)/.exec(stack);
  if (head && head[1] !== ename && !stack.slice(0, stack.indexOf('\n') >>> 0).includes(ename)) stack = ename + stack.slice(head[1].length);
  if (!ctx.showHidden && keys.length) {
    for (const k of ['name', 'message', 'stack']) {
      const i = keys.indexOf(k);
      if (i !== -1 && (typeof err[k] !== 'string' || stack.includes(err[k]))) keys.splice(i, 1);
    }
  }
  if ('cause' in err && !keys.includes('cause')) keys.push('cause');
  if (Array.isArray(err.errors) && !keys.includes('errors')) keys.push('errors');
  // Show the class when the stack only has the inherited name.
  if (name !== null && name !== ename && ename.endsWith('Error') && stack.startsWith(ename) && !stack.includes(name)) {
    stack = `${name}${stack.slice(ename.length)}`;
    if (name !== 'Error' && !name.includes(ename) && ename !== 'Error') stack = stack.replace(name, `${name} [${ename}]`);
  }
  const at = stack.indexOf('\n    at');
  if (at === -1) stack = `[${stack}]`;
  else {
    const lines = stack.slice(at + 1).split('\n');
    const user = lines.filter((l) => !l.includes('(node:internal/') && !l.includes('at node:internal/'));
    stack = `${stack.slice(0, at)}${user.length ? `\n${user.map((l) => (ctx.colors && l.includes('node:') ? `\x1b[90m${l}\x1b[39m` : l)).join('\n')}` : ''}`;
  }
  return ctx.indent ? stack.replaceAll('\n', `\n${' '.repeat(ctx.indent)}`) : stack;
}

const more = (n) => `... ${n} more item${n > 1 ? 's' : ''}`;
function formatArray(ctx, v, recurse) {
  const len = v.length, max = Math.min(Math.max(0, ctx.maxArrayLength), len), out = [];
  let i = 0;
  while (i < len && out.length < max) {
    if (!Object.hasOwn(v, i)) {
      let n = 1;
      // Jump over large gaps instead of counting them one by one.
      if (len - i > 10000) {
        const next = Object.keys(v).find((k) => isIndex(k) && +k > i);
        n = (next === undefined ? len : +next) - i;
      } else while (i + n < len && !Object.hasOwn(v, i + n)) n++;
      out.push(ctx.stylize(`<${n} empty item${n > 1 ? 's' : ''}>`, 'undefined'));
      i += n;
    } else out.push(formatProperty(ctx, v, recurse, i++, ARRAY));
  }
  if (i < len) out.push(more(len - i));
  return out;
}
function formatTyped(ctx, v, recurse) {
  const max = Math.min(Math.max(0, ctx.maxArrayLength), v.length), out = [];
  const f = typeof v[0] === 'bigint' ? formatBigInt : formatNumber;
  for (let i = 0; i < max; i++) out.push(f(v[i], ctx));
  if (v.length > max) out.push(more(v.length - max));
  if (ctx.showHidden) {
    ctx.indent += 2;
    for (const k of ['BYTES_PER_ELEMENT', 'length', 'byteLength', 'byteOffset', 'buffer']) out.push(`[${k}]: ${formatValue(ctx, v[k], recurse, true)}`);
    ctx.indent -= 2;
  }
  return out;
}
function formatBuffer(ctx, v) {
  const b = new Uint8Array(v), n = Math.min(Math.max(0, ctx.maxArrayLength), b.length);
  let s = Array.from(b.subarray(0, n), (x) => x.toString(16).padStart(2, '0')).join(' ');
  if (b.length > n) s += ` ... ${b.length - n} more byte${b.length - n > 1 ? 's' : ''}`;
  return [`${ctx.stylize('[Uint8Contents]', 'special')}: <${s}>`];
}
function formatSet(ctx, v, recurse) {
  const out = [], max = Math.max(0, ctx.maxArrayLength);
  ctx.indent += 2;
  for (const x of Set.prototype.values.call(v)) {
    if (out.length >= max) { out.push(more(v.size - max)); break; }
    out.push(formatValue(ctx, x, recurse));
  }
  ctx.indent -= 2;
  return out;
}
function formatMap(ctx, v, recurse) {
  const out = [], max = Math.max(0, ctx.maxArrayLength);
  ctx.indent += 2;
  for (const [k, x] of Map.prototype.entries.call(v)) {
    if (out.length >= max) { out.push(more(v.size - max)); break; }
    out.push(`${formatValue(ctx, k, recurse)} => ${formatValue(ctx, x, recurse)}`);
  }
  ctx.indent -= 2;
  return out;
}
function formatPromise(ctx, v, recurse) {
  const [state, r] = raw.promise(v);
  if (state === 0) return [ctx.stylize('<pending>', 'special')];
  ctx.indent += 2;
  const s = formatValue(ctx, r, recurse);
  ctx.indent -= 2;
  return [state === 2 ? `${ctx.stylize('<rejected>', 'special')} ${s}` : s];
}
function formatNamespace(ctx, v, keys, braces, recurse) {
  if (over(ctx, recurse)) return ctx.stylize('[Module]', 'special');
  ctx.seen.push(v);
  const out = keys.map((k) => {
    try { return formatProperty(ctx, v, recurse + 1, k, OBJECT); } catch { return `${formatKey(ctx, k)}: ${ctx.stylize('<uninitialized>', 'special')}`; }
  });
  ctx.seen.pop();
  return reduce(ctx, out, '', braces, OBJECT, recurse + 1, v);
}

const formatKey = (ctx, k) =>
  typeof k === 'symbol' ? `[${ctx.stylize(symbolText(k), 'symbol')}]`
    : k === '__proto__' ? "['__proto__']"
      : /^[a-zA-Z_][a-zA-Z_0-9]*$/.test(k) ? ctx.stylize(k, 'name') : ctx.stylize(quote(k), 'string');

/** What the user's own classes define besides methods. */
function inherited(ctx, v, recurse, own) {
  const out = [], seen = new Set(own);
  for (let p = Object.getPrototypeOf(v), i = 0; p && i < 3; p = Object.getPrototypeOf(p), i++) {
    const C = Object.getOwnPropertyDescriptor(p, 'constructor')?.value;
    if (typeof C !== 'function' || globalThis[C.name] === C) break;
    for (const k of Reflect.ownKeys(p)) {
      const d = Object.getOwnPropertyDescriptor(p, k);
      if (k === 'constructor' || seen.has(k) || typeof d.value === 'function') continue;
      seen.add(k);
      out.push(formatProperty(ctx, v, recurse, k, OBJECT, d));
    }
  }
  return out;
}
function formatProperty(ctx, v, recurse, key, kind, d = Object.getOwnPropertyDescriptor(v, key) ?? { value: v[key], enumerable: true }) {
  let s, sep = ' ';
  if ('value' in d) {
    const diff = ctx.compact !== true || kind !== OBJECT ? 2 : 3;
    ctx.indent += diff;
    s = formatValue(ctx, d.value, recurse);
    if (diff === 3 && ctx.breakLength < getStringWidth(s, ctx.colors)) sep = `\n${' '.repeat(ctx.indent)}`;
    ctx.indent -= diff;
  } else if (d.get !== undefined) {
    const label = d.set !== undefined ? 'Getter/Setter' : 'Getter';
    if (ctx.getters && (ctx.getters === true || (ctx.getters === 'get') === (d.set === undefined))) {
      try {
        ctx.indent += 2;
        const x = d.get.call(v);
        s = x === null || typeof x !== 'object' ? `${ctx.stylize(`[${label}:`, 'special')} ${formatPrimitive(ctx, x)}${ctx.stylize(']', 'special')}`
          : `${ctx.stylize(`[${label}]`, 'special')} ${formatValue(ctx, x, recurse)}`;
      } catch (e) {
        s = `${ctx.stylize(`[${label}: <Inspection threw (${e.message})>`, 'special')}${ctx.stylize(']', 'special')}`;
      }
      ctx.indent -= 2;
    } else s = ctx.stylize(`[${label}]`, 'special');
  } else s = ctx.stylize(d.set !== undefined ? '[Setter]' : 'undefined', d.set !== undefined ? 'special' : 'undefined');
  if (kind === ARRAY) return s;
  let name = formatKey(ctx, key);
  if (d.enumerable === false && typeof key !== 'symbol') name = `[${key}]`;
  return `${name}:${sep}${s}`;
}

function reduce(ctx, output, base, braces, kind, recurse, v) {
  if (ctx.compact !== true) {
    if (typeof ctx.compact === 'number' && ctx.compact >= 1) {
      const entries = output.length;
      if (kind === ARRAY_EXTRAS && entries > 6) output = group(ctx, output, v);
      // Short enough, and at most `compact` inner levels: all on one line.
      if (ctx.current - recurse < ctx.compact && entries === output.length) {
        const start = output.length + ctx.indent + braces[0].length + base.length + 10;
        let total = output.length + start;
        for (const s of output) {
          total += ctx.colors ? stripColors(s).length : s.length;
          if (total > ctx.breakLength) break;
        }
        if (total <= ctx.breakLength && (base === '' || !base.includes('\n'))) {
          const s = output.join(', ');
          if (!s.includes('\n')) return `${base ? `${base} ` : ''}${braces[0]} ${s} ${braces[1]}`;
        }
      }
    }
    const ind = `\n${' '.repeat(ctx.indent)}`;
    return `${base ? `${base} ` : ''}${braces[0]}${ind}  ${output.join(`,${ind}  `)}${ind}${braces[1]}`;
  }
  const total = output.reduce((n, s) => n + s.length + 1, output.length + braces[0].length + base.length);
  if (total <= ctx.breakLength && !output.some((s) => s.includes('\n'))) return `${braces[0]}${base ? ` ${base}` : ''} ${output.join(', ')} ${braces[1]}`;
  const ind = `\n${' '.repeat(ctx.indent)}`;
  return `${base ? `${base} ` : ''}${braces[0]}${ind}  ${output.join(`,${ind}  `)} ${braces[1]}`;
}

/** Lines up long arrays of short entries in columns. */
function group(ctx, output, v) {
  let total = 0, max = 0, i = 0;
  const len = v !== undefined && ctx.maxArrayLength < v.length ? output.length - 1 : output.length;
  const lens = new Array(len);
  for (; i < len; i++) {
    const n = ctx.colors ? stripColors(output[i]).length : output[i].length;
    lens[i] = n;
    total += n + 2;
    if (max < n) max = n;
  }
  const actualMax = max + 2;
  if (actualMax * 3 + ctx.indent < ctx.breakLength && (total / actualMax > 5 || max <= 6)) {
    const bias = Math.sqrt(actualMax - total / output.length);
    const columns = Math.min(Math.round(Math.sqrt(2.5 * Math.max(bias, 1) * len) / Math.max(bias, 1)), Math.floor((ctx.breakLength - ctx.indent) / actualMax), ctx.compact * 4, 15);
    if (columns <= 1) return output;
    const widths = [];
    for (let c = 0; c < columns; c++) {
      let w = 0;
      for (let j = c; j < len; j += columns) if (lens[j] > w) w = lens[j];
      widths.push(w + 2);
    }
    const right = v !== undefined && Array.prototype.every.call(v, (x) => typeof x === 'number' || typeof x === 'bigint');
    const out = [];
    for (let i = 0; i < len; i += columns) {
      const end = Math.min(i + columns, len);
      let s = '', j = i;
      for (; j < end - 1; j++) {
        const cell = `${output[j]}, `, pad = ' '.repeat(widths[j - i] - lens[j] - 2);
        s += right ? pad + cell : cell + pad;
      }
      s += right ? ' '.repeat(widths[j - i] - 2 - lens[j]) + output[j] : output[j];
      out.push(s);
    }
    if (len < output.length) out.push(output[len]);
    output = out;
  }
  return output;
}

function inspect(value, opts, ...legacy) {
  const ctx = { ...defaults, breakLength: 80, budget: {}, indent: 0, seen: [], circular: undefined, current: 0, stylize: plain, user: undefined };
  if (typeof opts === 'boolean') {
    ctx.showHidden = opts;
    if (legacy[0] !== undefined) ctx.depth = legacy[0];
    if (legacy[1] !== undefined) ctx.colors = legacy[1];
  } else if (opts) {
    for (const k of Object.keys(opts)) if (k in defaults || k === 'stylize') ctx[k] = opts[k]; else (ctx.user ??= {})[k] = opts[k];
  }
  if (ctx.colors && ctx.stylize === plain) ctx.stylize = color;
  if (ctx.maxArrayLength === null) ctx.maxArrayLength = Infinity;
  if (ctx.maxStringLength === null) ctx.maxStringLength = Infinity;
  return formatValue(ctx, value, 0);
}
inspect.custom = custom;
inspect.colors = codes;
inspect.styles = styles;
Object.defineProperty(inspect, 'defaultOptions', {
  get: () => defaults,
  set: (o) => Object.assign(defaults, o),
});

function formatWithOptions(opts, ...args) {
  const first = args[0], numbers = { stylize: plain, numericSeparator: opts?.numericSeparator ?? defaults.numericSeparator };
  let s = '', i = 0;
  if (typeof first === 'string') {
    if (args.length === 1) return first;
    i = 1;
    s = first.replace(/%[%sdifjoOc]/g, (m) => {
      if (m === '%%') return '%';
      if (i >= args.length) return m;
      const a = args[i++];
      switch (m) {
        case '%s':
          if (typeof a === 'number') return formatNumber(a, numbers);
          if (typeof a === 'bigint') return formatBigInt(a, numbers);
          if (typeof a !== 'object' || a === null) return String(a);
          return hasOwnToString(a) ? String(a) : inspect(a, { ...opts, depth: 0, colors: false, compact: 3 });
        case '%d': return typeof a === 'bigint' ? formatBigInt(a, numbers) : typeof a === 'symbol' ? 'NaN' : formatNumber(typeof a === 'object' ? NaN : Number(a), numbers);
        case '%i': return typeof a === 'bigint' ? formatBigInt(a, numbers) : typeof a === 'symbol' ? 'NaN' : formatNumber(typeof a === 'object' ? NaN : parseInt(a), numbers);
        case '%f': return typeof a === 'symbol' ? 'NaN' : formatNumber(parseFloat(a), numbers);
        case '%j':
          try { return JSON.stringify(a); } catch (e) { if (/circular|cyclic/i.test(e.message)) return '[Circular]'; throw e; }
        case '%o': return inspect(a, { ...opts, showHidden: true, showProxy: true, depth: 4 });
        case '%O': return inspect(a, opts);
        default: return '';
      }
    });
  }
  for (; i < args.length; i++) {
    const a = args[i];
    if (i > 0) s += ' ';
    s += typeof a === 'string' ? a : inspect(a, { compact: 3, colors: false, depth: 2, ...opts });
  }
  return s;
}
/** Whether a class of the user's defines how to print the object. */
function hasOwnToString(o) {
  if (raw.proxy(o) !== undefined) return false;
  if (o instanceof Error || o instanceof Date) return true;
  if (typeof o.toString !== 'function') return false;
  if (Object.hasOwn(o, 'toString')) return true;
  let p = o;
  do p = Object.getPrototypeOf(p); while (p && !Object.hasOwn(p, 'toString'));
  const C = p && Object.getOwnPropertyDescriptor(p, 'constructor')?.value;
  return typeof C === 'function' && !/\{\s*\[native code\]\s*\}\s*$/.test(Function.prototype.toString.call(C));
}

// eslint-disable-next-line no-control-regex
const stripColors = (s) => s.replace(/\x1b\][^\x07\x1b\x9c]*(?:\x07|\x1b\\|\x9c)|[\x1b\x9b][[\]()#;?]*(?:\d{1,4}(?:[;:]\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~]/g, '');
/** Columns a string takes in a terminal. */
function getStringWidth(s, strip = true) {
  if (strip) s = stripColors(s);
  if (/^[\x20-\x7e]*$/.test(s)) return s.length;
  let w = 0;
  for (const c of s.normalize('NFC')) {
    const n = c.codePointAt(0);
    if (n < 32 || (n >= 0x7f && n < 0xa0) || (n >= 0x300 && n <= 0x36f) || (n >= 0x200b && n <= 0x200f) || (n >= 0xfe00 && n <= 0xfe0f)) continue;
    w += (n >= 0x1100 && n <= 0x115f) || (n >= 0x2e80 && n <= 0xa4cf) || (n >= 0xac00 && n <= 0xd7a3) || (n >= 0xf900 && n <= 0xfaff)
      || (n >= 0xfe30 && n <= 0xfe6f) || (n >= 0xff00 && n <= 0xff60) || (n >= 0xffe0 && n <= 0xffe6) || (n >= 0x1f300 && n <= 0x1faff) || (n >= 0x20000 && n <= 0x3fffd) ? 2 : 1;
  }
  return w;
}

module.exports = {
  inspect, formatWithOptions, format: (...args) => formatWithOptions(undefined, ...args), stripVTControlCharacters: stripColors, getStringWidth, codes,
};
