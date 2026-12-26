// The File System Access API: handles for files and folders the user chose, and those of the
// folder that each origin has for itself. Rust checks what may be done with them.
const E = Symbol('entry');
const secret = {};
const fail = (name, message) => new DOMException(message, name);

class FileSystemHandle {
  constructor(token, entry, name, kind) {
    if (token !== secret) throw new TypeError('Illegal constructor');
    Object.defineProperty(this, E, { value: { entry, name, kind }, writable: true });
  }
  get kind() { return this[E].kind; }
  get name() { return this[E].name; }
  async isSameEntry(other) { return this.kind === other.kind && native.same(this[E].entry, other[E].entry); }
  async queryPermission({ mode = 'read' } = {}) { return mode === 'read' || native.allow(this[E].entry, false) ? 'granted' : 'prompt'; }
  async requestPermission({ mode = 'read' } = {}) { return mode === 'read' || native.allow(this[E].entry, true) ? 'granted' : 'denied'; }
  async remove({ recursive = false } = {}) {
    allow(this);
    native.remove(this[E].entry, recursive);
  }
  /** (name), (folder) or (folder, name) */
  async move(...to) {
    const folder = typeof to[0] === 'object' ? to.shift() : null, name = to.length ? String(to[0]) : this.name;
    const parent = folder ?? this[E].parent;
    if (!parent) throw fail('NotSupportedError', 'The folder of this file is not known.');
    allow(this);
    const entry = native.child(parent[E].entry, name);
    native.rename(this[E].entry, entry);
    this[E] = { entry, name, kind: this.kind, parent };
  }
  [Symbol.for('newww.clone')]() { return ['files', native.send(this[E].entry), this.name, this.kind]; }
}
function allow(handle) {
  if (!native.allow(handle[E].entry, true)) throw fail('NotAllowedError', 'The user did not allow to change it.');
}
const make = (entry, name, folder) => new (folder ? FileSystemDirectoryHandle : FileSystemFileHandle)(secret, entry, name, folder ? 'directory' : 'file');

class FileSystemFileHandle extends FileSystemHandle {
  async getFile() {
    const { entry, name } = this[E], stat = native.stat(entry);
    if (!stat) throw fail('NotFoundError', 'The file is gone.');
    return new File([await native.read(entry)], name, { type: native.type(name), lastModified: stat[2] });
  }
  async createWritable({ keepExistingData = false } = {}) {
    allow(this);
    return new FileSystemWritableFileStream(secret, native.open(this[E].entry, true, keepExistingData));
  }
}
/** In workers only. */
async function createSyncAccessHandle() {
  allow(this);
  return new FileSystemSyncAccessHandle(secret, native.open(this[E].entry, false));
}
if (typeof document === 'undefined') Object.defineProperty(FileSystemFileHandle.prototype, 'createSyncAccessHandle', { value: createSyncAccessHandle, writable: true, configurable: true });

const bytesOf = data => (data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
class FileSystemSyncAccessHandle {
  #file; #at = 0;
  constructor(token, file) {
    if (token !== secret) throw new TypeError('Illegal constructor');
    this.#file = file;
  }
  read(data, { at = this.#at } = {}) {
    const n = native.readAt(this.#file, bytesOf(data), at);
    this.#at = at + n;
    return n;
  }
  write(data, { at = this.#at } = {}) {
    const n = native.writeAt(this.#file, bytesOf(data), at);
    this.#at = at + n;
    return n;
  }
  truncate(size) {
    native.truncate(this.#file, size);
    this.#at = Math.min(this.#at, size);
  }
  getSize() { return native.size(this.#file); }
  flush() { native.flush(this.#file); }
  close() { native.finish(this.#file, true); }
}

class FileSystemWritableFileStream extends WritableStream {
  constructor(token, file) {
    if (token !== secret) throw new TypeError('Illegal constructor');
    let at = 0;
    super({
      async write(chunk) {
        const command = chunk !== null && typeof chunk === 'object' && !(chunk instanceof Blob || chunk instanceof ArrayBuffer || ArrayBuffer.isView(chunk)) ? chunk : { type: 'write', data: chunk };
        const { type, size, position } = command;
        if (type === 'truncate') {
          if (size === undefined) throw fail('SyntaxError', 'Invalid params passed. truncate requires a size argument');
          native.truncate(file, size);
          at = Math.min(at, size);
        } else if (type === 'seek') {
          if (position === undefined) throw fail('SyntaxError', 'Invalid params passed. seek requires a position argument');
          at = position;
        } else if (type === 'write') {
          let { data } = command;
          if (data === undefined || data === null) throw fail('SyntaxError', 'Invalid params passed. write requires a data argument');
          if (data instanceof Blob) data = await data.arrayBuffer();
          else if (typeof data !== 'object') data = new TextEncoder().encode(String(data));
          at = position ?? at;
          at += native.writeAt(file, bytesOf(data), at);
        } else throw new TypeError(`'${type}' is not a valid enum value of type WriteCommandType.`);
      },
      close: () => native.finish(file, true),
      abort: () => native.finish(file, false),
    });
  }
  async #do(chunk) {
    const writer = this.getWriter();
    try {
      await writer.write(chunk);
    } finally {
      writer.releaseLock();
    }
  }
  write(data) { return this.#do(data); }
  seek(position) { return this.#do({ type: 'seek', position }); }
  truncate(size) { return this.#do({ type: 'truncate', size }); }
}

class FileSystemDirectoryHandle extends FileSystemHandle {
  #child(name, folder, create) {
    const entry = native.child(this[E].entry, name = String(name)), stat = native.stat(entry);
    if (stat && stat[0] !== folder) throw fail('TypeMismatchError', 'The path supplied exists, but was not an entry of requested type.');
    if (!stat) {
      if (!create) throw fail('NotFoundError', 'A requested file or directory could not be found at the time an operation was processed.');
      allow(this);
      native.create(entry, folder);
    }
    const handle = make(entry, name, folder);
    handle[E].parent = this;
    return handle;
  }
  async getFileHandle(name, { create = false } = {}) { return this.#child(name, false, create); }
  async getDirectoryHandle(name, { create = false } = {}) { return this.#child(name, true, create); }
  async removeEntry(name, { recursive = false } = {}) {
    const entry = native.child(this[E].entry, String(name));
    allow(this);
    native.remove(entry, recursive);
  }
  async resolve(other) { return native.resolve(this[E].entry, other[E].entry); }
  async *entries() {
    const l = native.list(this[E].entry);
    for (let i = 0; i < l.length; i += 2) {
      const handle = make(native.child(this[E].entry, l[i]), l[i], l[i + 1]);
      handle[E].parent = this;
      yield [l[i], handle];
    }
  }
  async *keys() { for await (const [k] of this.entries()) yield k; }
  async *values() { for await (const [, v] of this.entries()) yield v; }
  [Symbol.asyncIterator]() { return this.entries(); }
}

const classes = { FileSystemHandle, FileSystemFileHandle, FileSystemDirectoryHandle, FileSystemWritableFileStream, FileSystemSyncAccessHandle };
for (const [name, c] of Object.entries(classes)) Object.defineProperty(c.prototype, Symbol.toStringTag, { value: name, configurable: true });

const accepted = types => (types ?? []).flatMap(t => Object.entries(t.accept ?? {}).flatMap(([type, extensions]) => (extensions?.length ? [].concat(extensions) : [type])));
function pick(what, types, multiple, name) {
  const l = native.pick(what, accepted(types), !!multiple, name ?? '');
  if (!l) throw fail('AbortError', 'The user aborted a request.');
  return l.map(e => make(...e));
}
/** After a clone. A handle from another run of the program leads nowhere. */
const revive = (sent, name, kind) => make(native.receive(sent), name, kind === 'directory');
class StorageManager {
  constructor(token) { if (token !== secret) throw new TypeError('Illegal constructor'); }
  async getDirectory() { return make(native.root(), '', true); }
  async estimate() { return { quota: 10 * 2 ** 30, usage: 0 }; }
  async persist() { return true; }
  async persisted() { return true; }
}
const manager = new StorageManager(secret);
return {
  ...classes, revive, dropped: async entry => make(...entry), storage: () => manager, StorageManager,
  showOpenFilePicker: async ({ types, multiple } = {}) => pick('open', types, multiple),
  showSaveFilePicker: async ({ types, suggestedName } = {}) => pick('save', types, false, suggestedName)[0],
  showDirectoryPicker: async ({ mode } = {}) => {
    const [handle] = pick('directory');
    if (mode === 'readwrite') allow(handle);
    return handle;
  },
};
