'use strict';
const { fromString } = native('encoding');
const inspect = Symbol.for('nodejs.util.inspect.custom');

function toBytes(part) {
  if (part instanceof Blob) return bytesOf(part);
  if (part instanceof ArrayBuffer || (typeof SharedArrayBuffer === 'function' && part instanceof SharedArrayBuffer)) return new Uint8Array(part.slice(0));
  if (ArrayBuffer.isView(part)) return new Uint8Array(part.buffer.slice(part.byteOffset, part.byteOffset + part.byteLength));
  return fromString(String(part), 'utf8');
}
function concat(parts) {
  if (parts.length === 1) return parts[0];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) { out.set(p, at); at += p.length; }
  return out;
}
let bytesOf;
class Blob {
  #bytes;
  #type;
  static { bytesOf = (b) => b.#bytes; }
  constructor(parts = [], options = {}) {
    if (parts === null || typeof parts !== 'object' || typeof parts[Symbol.iterator] !== 'function') throw new TypeError('The "sources" argument must be a sequence');
    const endings = options?.endings === undefined ? 'transparent' : String(options.endings);
    if (endings !== 'transparent' && endings !== 'native') throw new TypeError(`'${endings}' is not a valid enum value of type EndingType.`);
    const part = (p) => (endings === 'transparent' || typeof p !== 'string' ? toBytes(p) : toBytes(p.replace(/\r\n?/g, '\n')));
    this.#bytes = concat([...parts].map(part));
    const type = options?.type === undefined ? '' : String(options.type);
    this.#type = /[^\x20-\x7e]/.test(type) ? '' : type.toLowerCase();
  }
  get size() { return this.#bytes.length; }
  get type() { return this.#type; }
  slice(start = 0, end = this.size, type = '') { return new Blob([this.#bytes.slice(start, end)], { type }); }
  async arrayBuffer() { return this.#bytes.slice().buffer; }
  async bytes() { return this.#bytes.slice(); }
  async text() { return new TextDecoder().decode(this.#bytes); }
  stream() {
    const bytes = this.#bytes;
    return new ReadableStream({
      type: 'bytes',
      start(c) { for (let i = 0; i < bytes.length; i += 65536) c.enqueue(bytes.slice(i, i + 65536)); c.close(); },
    });
  }
  [Symbol.for('newww.clone')]() { return ['blob', this.#bytes, this.#type]; }
  get [Symbol.toStringTag]() { return 'Blob'; }
  [inspect](d, opts, f) { return `${this.constructor.name} ${f({ size: this.size, type: this.type }, opts)}`; }
}
class File extends Blob {
  #name;
  #lastModified;
  constructor(parts, name, options = {}) {
    if (arguments.length < 2) throw new TypeError('The "fileName" argument is required');
    super(parts, options);
    this.#name = String(name);
    this.#lastModified = options?.lastModified === undefined ? Date.now() : Number(options.lastModified);
  }
  get name() { return this.#name; }
  get lastModified() { return this.#lastModified; }
  get webkitRelativePath() { return ''; }
  [Symbol.for('newww.clone')]() { return [...super[Symbol.for('newww.clone')](), this.#name, this.#lastModified]; }
  get [Symbol.toStringTag]() { return 'File'; }
}

class FormData {
  #list = [];
  constructor(form, submitter) { if (form !== undefined) module.exports.formEntries(this, form, submitter); }
  static #entry(k, v, name) {
    if (v instanceof Blob) {
      if (!(v instanceof File) || name !== undefined) v = new File([v], name ?? 'blob', { type: v.type, lastModified: v.lastModified });
    } else v = String(v).toWellFormed();
    return [String(k).toWellFormed(), v];
  }
  append(k, v, name) { this.#list.push(FormData.#entry(k, v, name)); }
  delete(k) { this.#list = this.#list.filter((e) => e[0] !== String(k)); }
  get(k) { return this.#list.find((e) => e[0] === String(k))?.[1] ?? null; }
  getAll(k) { return this.#list.filter((e) => e[0] === String(k)).map((e) => e[1]); }
  has(k) { return this.#list.some((e) => e[0] === String(k)); }
  set(k, v, name) {
    const entry = FormData.#entry(k, v, name), i = this.#list.findIndex((e) => e[0] === entry[0]);
    if (i === -1) this.#list.push(entry);
    else this.#list = [...this.#list.slice(0, i), entry, ...this.#list.slice(i + 1).filter((e) => e[0] !== entry[0])];
  }
  forEach(f, self) { for (const [k, v] of this) f.call(self, v, k, this); }
  *entries() { for (const [k, v] of this.#list) yield [k, v]; }
  *keys() { for (const e of this.#list) yield e[0]; }
  *values() { for (const e of this.#list) yield e[1]; }
  [Symbol.iterator]() { return this.entries(); }
  get [Symbol.toStringTag]() { return 'FormData'; }
}

/** [bytes, content type] of a multipart body. */
function encodeForm(form) {
  const boundary = `----formdata-${crypto.randomUUID().replaceAll('-', '')}`;
  const esc = (s) => s.replace(/\r?\n|\r/g, '%0D%0A').replaceAll('"', '%22');
  const parts = [];
  for (const [k, v] of form) {
    let head = `--${boundary}\r\nContent-Disposition: form-data; name="${esc(k)}"`;
    if (typeof v === 'string') parts.push(toBytes(`${head}\r\n\r\n${v.replace(/\r?\n|\r/g, '\r\n')}\r\n`));
    else parts.push(toBytes(`${head}; filename="${esc(v.name)}"\r\nContent-Type: ${v.type || 'application/octet-stream'}\r\n\r\n`), bytesOf(v), toBytes('\r\n'));
  }
  parts.push(toBytes(`--${boundary}--\r\n`));
  return [concat(parts), `multipart/form-data; boundary=${boundary}`];
}
function decodeForm(bytes, type) {
  const form = new FormData();
  const boundary = /boundary="?([^";]+)"?/i.exec(type)?.[1];
  if (!boundary) throw new TypeError('Missing boundary in multipart/form-data');
  const { indexOf, toString } = native('encoding');
  const sep = fromString(`\r\n--${boundary}`, 'utf8');
  let at = indexOf(bytes, sep.subarray(2), 0);
  if (at === -1) throw new TypeError('Failed to parse body as FormData.');
  at += sep.length - 2;
  while (toString(bytes, 'latin1', at, at + 2) !== '--') {
    const headEnd = indexOf(bytes, fromString('\r\n\r\n', 'utf8'), at), end = indexOf(bytes, sep, at);
    if (headEnd === -1 || end === -1) throw new TypeError('Failed to parse body as FormData.');
    const head = toString(bytes, 'utf8', at, headEnd), body = bytes.slice(headEnd + 4, end);
    const param = (n) => new RegExp(`[; ]${n}="([^"]*)"`, 'i').exec(head)?.[1].replaceAll('%22', '"').replaceAll('%0D%0A', '\r\n');
    const file = param('filename'), ctype = /content-type:\s*([^\r\n]+)/i.exec(head)?.[1];
    form.append(param('name') ?? '', file === undefined ? toString(body, 'utf8') : new File([body], file, { type: ctype ?? 'text/plain' }));
    at = end + sep.length;
  }
  return form;
}

const urls = native('blob_urls');
function createObjectURL(blob) {
  if (!(blob instanceof Blob)) throw new TypeError('The argument must be a Blob');
  const { origin } = globalThis.location ?? {};
  const id = `blob:${origin === undefined ? 'nodedata:' : origin + '/'}${crypto.randomUUID()}`;
  urls.add(id, bytesOf(blob), blob.type);
  return id;
}
module.exports = {
  Blob, File, FormData, revive: (bytes, type, name, lastModified) => (name === undefined ? new Blob([bytes], { type }) : new File([bytes], name, { type, lastModified })), toBytes, concat, bytesOf, encodeForm, decodeForm, createObjectURL,
  revokeObjectURL: (id) => { urls.remove(String(id)); },
  resolveObjectURL: (id) => { const b = urls.get(String(id)); return b && new Blob([b[0]], { type: b[1] }); },
  /** Fills `new FormData(form, submitter)`; the DOM replaces it. */
  formEntries() { throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."); },
};
