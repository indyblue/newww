'use strict';
const n = native('wasm');
const { toBytes } = require('internal/blob');

function errorClass(name) {
  const C = { [name]: class extends Error {} }[name];
  Object.defineProperty(C.prototype, 'name', { value: name, writable: true, configurable: true });
  return C;
}
const CompileError = errorClass('CompileError'), LinkError = errorClass('LinkError'), RuntimeError = errorClass('RuntimeError');
n.setErrors(CompileError, LinkError, RuntimeError);

const source = (v) => {
  if (!ArrayBuffer.isView(v) && !(v instanceof ArrayBuffer) && !(v instanceof SharedArrayBuffer)) throw new TypeError('Argument 0 must be a buffer source');
  return toBytes(v);
};
const isObject = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function';
/** An optional or required limit from a descriptor, as WebIDL's `[EnforceRange] unsigned long`. */
function limit(what, o, key, max) {
  const v = o[key];
  if (v === undefined) return undefined;
  const x = Math.trunc(Number(v));
  if (!(x >= 0 && x <= max)) throw new TypeError(`${what}: Property '${key}': value ${v} is ${x < 0 ? 'below the lower bound' : 'above the upper bound'}`);
  return x;
}
function limits(what, o, max) {
  if (!isObject(o)) throw new TypeError(`${what}: Argument 0 must be a descriptor`);
  const min = limit(what, o, 'initial', max) ?? limit(what, o, 'minimum', max), top = limit(what, o, 'maximum', max);
  if (min === undefined) throw new TypeError(`${what}: Property 'initial' is required`);
  if (top !== undefined && top < min) throw new RangeError(`${what}: Property 'maximum': value ${top} is below the lower bound ${min}`);
  return [min, top];
}
const count = (v, what) => { const x = Math.trunc(Number(v)); if (!(x >= 0 && x <= 0xFFFFFFFF)) throw new TypeError(`${what}: Argument 0 must be convertible to a valid number`); return x; };
const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: `WebAssembly.${name}`, configurable: true });

/** Objects by the number the binding knows them under, so that each has only one. */
const objects = new Map();
const existing = Symbol('existing');
let idOf;
class Item {
  #id;
  constructor(id) { this.#id = id; objects.set(id, this); }
  static { idOf = (o) => (isObject(o) && #id in o ? o.#id : undefined); }
}
const find = (C, id) => objects.get(id) ?? new C(existing, id);
const own = (o) => { const id = idOf(o); if (id === undefined) throw new TypeError('Receiver is not a WebAssembly object'); return id; };

class Memory extends Item {
  constructor(o, id) { super(o === existing ? id : n.memory(...limits('WebAssembly.Memory()', o, 65536))); }
  get buffer() { return n.memoryBuffer(own(this)); }
  grow(pages) { return n.memoryGrow(own(this), count(pages, 'WebAssembly.Memory.grow()')); }
}
class Table extends Item {
  constructor(o, value) {
    if (o === existing) { super(value); return; }
    const [min, max] = limits('WebAssembly.Table()', o, 0xFFFFFFFF), element = String(o.element);
    if (element !== 'anyfunc' && element !== 'funcref' && element !== 'externref') throw new TypeError("WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type");
    super(n.table(element, min, max, arguments.length > 1 || element === 'externref' ? value : null));
  }
  get length() { return n.tableSize(own(this)); }
  get(i) { return n.tableGet(own(this), count(i, 'WebAssembly.Table.get()')); }
  set(i, value) { n.tableSet(own(this), count(i, 'WebAssembly.Table.set()'), arguments.length > 1 ? value : null); }
  grow(by, value) { return n.tableGrow(own(this), count(by, 'WebAssembly.Table.grow()'), arguments.length > 1 ? value : null); }
}
class Global extends Item {
  constructor(o, value) {
    if (o === existing) { super(value); return; }
    if (!isObject(o)) throw new TypeError('WebAssembly.Global(): Argument 0 must be a global descriptor');
    super(n.global(o.value, !!o.mutable, value));
  }
  get value() { return n.globalGet(own(this)); }
  set value(v) { n.globalSet(own(this), v); }
  valueOf() { return this.value; }
}
const CLASSES = { memory: Memory, table: Table, global: Global };

/** Modules are objects of the binding with this prototype. */
const Module = function Module(bytes) {
  if (!new.target) throw new TypeError("WebAssembly.Module must be invoked with 'new'");
  return Object.setPrototypeOf(n.compile(source(bytes)), new.target.prototype);
};
const checkModule = (m) => { if (!n.isModule(m)) throw new TypeError('Argument 0 must be a WebAssembly.Module'); return m; };
for (const [name, f] of Object.entries({
  exports: (m) => n.exports(checkModule(m)).map(([name, kind]) => ({ name, kind })),
  imports: (m) => n.imports(checkModule(m)).map(([module, name, kind]) => ({ module, name, kind })),
  customSections: (m, name) => { if (name === undefined) throw new TypeError('WebAssembly.Module.customSections(): Argument 1 is required'); return n.customSections(checkModule(m), String(name)); },
})) Object.defineProperty(Module, name, { value: f, enumerable: true, configurable: true, writable: true });

function exportsOf(module, imports) {
  const wanted = n.imports(checkModule(module));
  if (imports !== undefined && !isObject(imports)) throw new TypeError('WebAssembly.Instance(): Argument 1 must be an object');
  if (wanted.length && imports === undefined) throw new TypeError('WebAssembly.Instance(): Imports argument must be present and must be an object');
  const given = wanted.map(([from, name, kind]) => {
    const group = imports[from];
    if (!isObject(group)) throw new TypeError(`WebAssembly.Instance(): Import "${from}": module is not an object or function`);
    const v = group[name], id = idOf(v);
    // Objects that are not ours are refused by the binding, except as references.
    return id === undefined || !(v instanceof CLASSES[kind]) ? (kind === 'function' || kind === 'global' ? v : null) : [id];
  });
  const out = Object.create(null);
  for (const [name, kind, v] of n.instantiate(module, given)) out[name] = kind === 'function' ? v : find(CLASSES[kind], v);
  return Object.freeze(out);
}
class Instance {
  #exports;
  constructor(module, imports) { this.#exports = exportsOf(module, imports); }
  get exports() { return this.#exports; }
}

const compile = async (bytes) => {
  bytes = source(bytes);
  return new Promise((resolve, reject) => n.compile(bytes, (e, m) => (e ? reject(e) : resolve(Object.setPrototypeOf(m, Module.prototype)))));
};
async function instantiate(what, imports) {
  if (n.isModule(what)) return new Instance(what, imports);
  const module = await compile(what);
  return { module, instance: new Instance(module, imports) };
}
async function streamed(response) {
  const r = await response;
  if (!(r instanceof Response)) throw new TypeError('Argument 0 must be a Response or a Promise resolving to one');
  if (!r.ok) throw new TypeError(`HTTP status code is not ok: ${r.status}`);
  return r.arrayBuffer();
}

const WebAssembly = {};
for (const [name, value] of Object.entries({
  Module, Instance, Memory, Table, Global, CompileError, LinkError, RuntimeError,
  validate: (bytes) => n.validate(source(bytes)),
  compile, instantiate,
  compileStreaming: async (r) => compile(await streamed(r)),
  instantiateStreaming: async (r, imports) => instantiate(await streamed(r), imports),
})) Object.defineProperty(WebAssembly, name, { value, writable: true, configurable: true });
Object.defineProperty(WebAssembly, Symbol.toStringTag, { value: 'WebAssembly', configurable: true });
for (const [name, C] of Object.entries({ Module, Instance, Memory, Table, Global })) tag(C, name);
module.exports = WebAssembly;
