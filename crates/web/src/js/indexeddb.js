// IndexedDB. Rust keeps the data and says whose turn it is; here are the objects, the events and
// the rules about when something may be called.
const S = Symbol('state');
const secret = {};
const fail = (name, message) => new DOMException(message, name);
const inactive = () => fail('TransactionInactiveError', 'The transaction is not active.');

const requests = new Map(), connections = new Map(), transactions = new Map();
const usable = native.listen((what, id, a, b) => {
  if (what === 'close') {
    const db = connections.get(id);
    if (!db) return;
    db.close();
    for (const tx of db[S].live) if (!tx[S].over) abort(tx, fail('AbortError', 'The database was cleared.'));
    db.dispatchEvent(new Event('close'));
  } else if (what === 'cancel') requests.get(id)?.cancel();
  else if (what === 'versionchange') {
    const db = connections.get(id);
    if (db && !db[S].closing) db.dispatchEvent(new IDBVersionChangeEvent(what, { oldVersion: a, newVersion: b || null }));
    native.answer(id);
  } else if (what === 'turn' || what === 'closed' || what === 'blocked') requests.get(id)?.[what]?.();
  else {
    const tx = transactions.get(id);
    if (tx) tx[S].active = false;
    if (tx && what !== 'idle') step(tx);
  }
});

function state(o, token, s) {
  if (token !== secret) throw new TypeError('Illegal constructor');
  Object.defineProperty(o, S, { value: s });
}
class DOMStringList {
  constructor(token, names) {
    state(this, token, names);
    names.forEach((n, i) => Object.defineProperty(this, i, { value: n, enumerable: true }));
  }
  get length() { return this[S].length; }
  item(i) { return this[S][i] ?? null; }
  contains(s) { return this[S].includes(String(s)); }
  [Symbol.iterator]() { return this[S][Symbol.iterator](); }
}
const list = names => new DOMStringList(secret, [...names].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0)));

class IDBVersionChangeEvent extends Event {
  #old; #new;
  constructor(type, init = {}) {
    super(type, init);
    this.#old = init.oldVersion ?? 0;
    this.#new = init.newVersion ?? null;
  }
  get oldVersion() { return this.#old; }
  get newVersion() { return this.#new; }
}

// ---------------------------------------------------------------- keys

class IDBKeyRange {
  constructor(token, lower, upper, lowerOpen, upperOpen) { state(this, token, { lower, upper, lowerOpen: !!lowerOpen, upperOpen: !!upperOpen }); }
  get lower() { return this[S].lower; }
  get upper() { return this[S].upper; }
  get lowerOpen() { return this[S].lowerOpen; }
  get upperOpen() { return this[S].upperOpen; }
  includes(v) {
    const k = key(v), { lower, upper, lowerOpen, upperOpen } = this[S];
    return (lower === undefined || native.compare(k, lower) >= (lowerOpen ? 1 : 0)) && (upper === undefined || native.compare(k, upper) <= (upperOpen ? -1 : 0));
  }
  static only(v) { const k = key(v); return new IDBKeyRange(secret, k, k); }
  static lowerBound(v, open = false) { return new IDBKeyRange(secret, key(v), undefined, open, true); }
  static upperBound(v, open = false) { return new IDBKeyRange(secret, undefined, key(v), true, open); }
  static bound(lower, upper, lowerOpen = false, upperOpen = false) {
    const [a, b] = [key(lower), key(upper)], c = native.compare(a, b);
    if (c > 0 || (c === 0 && (lowerOpen || upperOpen))) throw fail('DataError', 'The lower key is greater than the upper key.');
    return new IDBKeyRange(secret, a, b, lowerOpen, upperOpen);
  }
}
function key(v) {
  const k = native.key(v);
  if (k === undefined) throw fail('DataError', 'The parameter is not a valid key.');
  return k;
}
/** Range arguments of the native functions for a query. */
function range(query, needed) {
  if (query === undefined || query === null) {
    if (needed) throw fail('DataError', 'No key or key range specified.');
    return [undefined, false, undefined, false];
  }
  const { lower, upper, lowerOpen, upperOpen } = query instanceof IDBKeyRange ? query[S] : IDBKeyRange.only(query)[S];
  return [lower === undefined ? undefined : [lower], lowerOpen, upper === undefined ? undefined : [upper], upperOpen];
}
const identifier = /^[\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*$/u;
function keyPath(path) {
  const ok = p => p === '' || p.split('.').every(s => identifier.test(s));
  path = Array.isArray(path) ? path.map(String) : String(path);
  if (!(Array.isArray(path) ? path.length && path.every(ok) : ok(path))) throw fail('SyntaxError', 'The keyPath argument contains an invalid key path.');
  return path;
}
function at(value, path) {
  if (path === '') return value;
  for (const p of path.split('.')) {
    if (typeof value === 'string' && p === 'length') value = value.length;
    else if (value === null || typeof value !== 'object') return undefined;
    else if (Object.hasOwn(value, p) || (value instanceof Blob && ['size', 'type', 'name', 'lastModified'].includes(p))) value = value[p];
    else return undefined;
  }
  return value;
}
/** The key at a path, undefined if it is none. */
function keyAt(value, path) {
  if (!Array.isArray(path)) return native.key(at(value, path));
  const l = path.map(p => native.key(at(value, p)));
  return l.includes(undefined) ? undefined : l;
}
/** Whether a generated key can be stored at a path where there is none. */
function takesKey(value, path) {
  for (const p of path.split('.')) {
    if (typeof value !== 'object' || value === null) return false;
    if (!Object.hasOwn(value, p)) return true;
    value = value[p];
  }
  return true;
}
function indexKeys(value, { keyPath, multiEntry }) {
  const found = multiEntry && !Array.isArray(keyPath) ? at(value, keyPath) : undefined;
  const keys = Array.isArray(found) ? found.map(v => native.key(v)) : [keyAt(value, keyPath)];
  return keys.filter(k => k !== undefined);
}
const allKeys = (value, indexes) => indexes.map(i => [i.name, ...indexKeys(value, i)]);

// ---------------------------------------------------------------- requests

class IDBRequest extends EventTarget {
  constructor(token, source, tx) {
    super();
    state(this, token, { source, tx, done: false, result: undefined, error: null });
    if (tx) native.parent(this, tx);
  }
  get #done() {
    if (!this[S].done) throw fail('InvalidStateError', 'The request has not finished.');
    return this[S];
  }
  get result() { return this.#done.result; }
  get error() { return this.#done.error; }
  get source() { return this[S].source; }
  get transaction() { return this[S].tx; }
  get readyState() { return this[S].done ? 'done' : 'pending'; }
}
class IDBOpenDBRequest extends IDBRequest {}

/** Dispatches an event. Returns why the transaction is to be aborted, if a listener failed. The
 * transaction stays active until the task is over, as promise callbacks run after this. */
function tell(target, event) {
  const tx = target[S].tx?.[S];
  if (tx) tx.active = !tx.over && !tx.ending;
  target.dispatchEvent(event);
  return native.failed(event) && !tx?.ending ? fail('AbortError', 'A listener ended with an exception.') : undefined;
}
/** Fires the event for how a request ended. Returns why the transaction is to be aborted, if so. */
function settle(request, result, error) {
  Object.assign(request[S], { done: true, result: error ? undefined : result, error: error ?? null });
  const event = error ? new Event('error', { bubbles: true, cancelable: true }) : new Event('success');
  return tell(request, event) ?? (event.defaultPrevented ? undefined : error);
}

// ---------------------------------------------------------------- transactions

/** New requests are only taken while a transaction is active: in the task that made it, and in listeners of its requests. */
class IDBTransaction extends EventTarget {
  constructor(token, db, names, mode, durability, begin) {
    super();
    const upgrade = mode === 'versionchange';
    const id = native.begin(db.name, upgrade ? undefined : names, mode !== 'readonly');
    state(this, token, { id, db, names, mode, durability, begin, queue: [], stores: new Map(), error: null, active: true, over: false });
    native.parent(this, db);
    db[S].live.add(this);
    transactions.set(id, this);
  }
  get db() { return this[S].db; }
  get mode() { return this[S].mode; }
  get durability() { return this[S].durability; }
  get error() { return this[S].error; }
  get objectStoreNames() { return this[S].mode === 'versionchange' ? this[S].db.objectStoreNames : list(this[S].names); }
  objectStore(name) {
    const t = this[S], info = t.db[S].stores.get(name = String(name));
    if (t.over) throw fail('InvalidStateError', 'The transaction has finished.');
    if (!info || (t.mode !== 'versionchange' && !t.names.includes(name))) throw fail('NotFoundError', 'The specified object store was not found.');
    if (!t.stores.has(info)) t.stores.set(info, new IDBObjectStore(secret, this, info));
    return t.stores.get(info);
  }
  commit() {
    if (!this[S].active) throw fail('InvalidStateError', 'The transaction is not active.');
    this[S].active = false;
    this[S].ending = true;
  }
  abort() {
    if (this[S].over || this[S].ending) throw fail('InvalidStateError', 'The transaction has finished.');
    abort(this, null);
  }
}
/** One request at a time, each in a task of its own, so that its callbacks can ask for more. */
function step(tx) {
  const t = tx[S];
  if (t.over) return end(tx);
  if (t.begin) {
    native.step(t.id);
    const { begin } = t;
    t.begin = null;
    const why = begin();
    if (why && !t.over) abort(tx, why);
    return;
  }
  while (t.queue.length) {
    const { request, op } = t.queue.shift();
    let result, error;
    try {
      result = op();
    } catch (e) {
      error = e;
    }
    if (!request) {
      if (error) return abort(tx, error);
      continue;
    }
    native.step(t.id);
    const why = settle(request, result, error);
    if (why && !t.over) abort(tx, why);
    return;
  }
  const why = native.end(t.id, true, t.durability === 'strict');
  if (why !== undefined) t.error = fail('QuotaExceededError', `The database could not be written: ${why}`);
  t.over = true;
  end(tx);
}
function abort(tx, error) {
  const t = tx[S];
  t.over = true;
  t.active = false;
  t.aborted = true;
  t.error = error;
  t.undo?.();
  native.end(t.id, false);
  native.step(t.id);
}
/** What is left to tell once the data is as it should be. */
function end(tx) {
  const t = tx[S], { db } = t;
  if (!transactions.delete(t.id)) return;
  const failed = t.aborted || t.error;
  db[S].live.delete(tx);
  if (t.mode === 'versionchange') {
    db[S].upgrade = null;
    db[S].closing ||= !!failed;
  }
  for (const { request } of t.queue.splice(0)) if (request) settle(request, undefined, fail('AbortError', 'The transaction was aborted, so the request cannot be fulfilled.'));
  tx.dispatchEvent(new Event(failed ? 'abort' : 'complete', { bubbles: !!failed }));
  release(db);
  t.after?.(failed);
}
/** Puts something into the line of a transaction. */
function ask(source, tx, op, request = new IDBRequest(secret, source, tx)) {
  if (!tx[S].active) throw inactive();
  tx[S].queue.push({ request, op });
  return request;
}

// ---------------------------------------------------------------- stores and indexes

function writable(tx) {
  if (!tx[S].active) throw inactive();
  if (tx[S].mode === 'readonly') throw fail('ReadOnlyError', 'The transaction is read-only.');
}
function upgrading(tx, gone) {
  if (tx?.[S].mode !== 'versionchange') throw fail('InvalidStateError', 'The database is not running a version change transaction.');
  if (gone?.()) throw deleted();
  if (!tx[S].active) throw inactive();
}
const deleted = () => fail('InvalidStateError', 'It has been deleted.');
/** What stores there are, or indexes of one, to go back to if a version change is aborted. */
const remember = infos => [...infos].map(([name, info]) => [name, info, info.indexes && remember(info.indexes)]);
function restore(infos, saved) {
  for (const info of infos.values()) {
    info.gone = true;
    if (info.indexes) restore(info.indexes, []);
  }
  infos.clear();
  for (const [name, info, indexes] of saved) {
    infos.set(name, info);
    Object.assign(info, { name, gone: false });
    if (indexes) restore(info.indexes, indexes);
  }
}
/** What stores and indexes have in common. */
class Source {
  constructor(token, tx, info, store) { state(this, token, { tx, info, store, gone: () => info.gone || store?.[S].info.gone }); }
  _scan(needed, query, values, count, pick, direction = 'next') {
    const { tx } = known(this), r = range(query, needed), names = place(this);
    return ask(this, tx, () => pick(native.scan(tx[S].id, ...names, ...r, direction.startsWith('prev'), direction.endsWith('unique'), count, values)));
  }
  get(query) { return this._scan(true, query, true, 1, l => l[2]); }
  getKey(query) { return this._scan(true, query, false, 1, l => l[1]); }
  _all(what, values, count, pick) {
    const { query, count: n, direction = 'next' } = isOptions(what) ? what : { query: what, count };
    if (!DIRECTIONS.includes(direction)) throw badDirection(direction);
    return this._scan(false, query, values, n === undefined ? 0 : whole(n, 0), pick, direction);
  }
  getAll(query, count) { return this._all(query, true, count, l => l.filter((_, i) => i % 3 === 2)); }
  getAllKeys(query, count) { return this._all(query, false, count, l => l.filter((_, i) => i % 2 === 1)); }
  getAllRecords(options = {}) {
    return this._all(options, true, undefined, l => Array.from({ length: l.length / 3 }, (_, i) => new IDBRecord(secret, l.slice(i * 3, i * 3 + 3))));
  }
  count(query) {
    const { tx } = known(this), r = range(query), names = place(this);
    return ask(this, tx, () => native.count(tx[S].id, ...names, ...r));
  }
  openCursor(query, direction = 'next') { return cursor(this, query, direction, true); }
  openKeyCursor(query, direction = 'next') { return cursor(this, query, direction, false); }
}
for (const name of ['_scan', '_all']) Object.defineProperty(Source.prototype, name, { enumerable: false });
class IDBRecord {
  constructor(token, s) { state(this, token, s); }
  get key() { return this[S][0]; }
  get primaryKey() { return this[S][1]; }
  get value() { return this[S][2]; }
}
const DIRECTIONS = ['next', 'nextunique', 'prev', 'prevunique'];
const badDirection = d => new TypeError(`'${d}' is not a valid enum value of type IDBCursorDirection.`);
/** Whether an argument is a dictionary and not a key, valid or not, or a range of them. */
const isOptions = o => o !== null && typeof o === 'object' && !(o instanceof IDBKeyRange || o instanceof Date || o instanceof ArrayBuffer || ArrayBuffer.isView(o) || Array.isArray(o));
function known(source) {
  const s = source[S];
  if (s.gone()) throw deleted();
  if (!s.tx[S].active) throw inactive();
  return s;
}
/** The names of a store and its index as they are now. They may change before a request is up. */
const place = source => (source[S].store ? [source[S].store.name, source.name] : [source.name, undefined]);
function whole(n, least) {
  n = Math.trunc(Number(n));
  if (!(n >= least && n <= 0xffffffff)) throw new TypeError('The count is out of range.');
  return n;
}

class IDBObjectStore extends Source {
  get name() { return this[S].info.name; }
  set name(to) {
    const { tx, info, gone } = this[S], { stores } = tx[S].db[S], from = info.name;
    upgrading(tx, gone);
    if ((to = String(to)) === from) return;
    if (stores.has(to)) throw fail('ConstraintError', `An object store named '${to}' exists already.`);
    ask(null, tx, () => native.renameStore(tx[S].id, from, to), null);
    stores.delete(from);
    stores.set(to, info);
    info.name = to;
  }
  get keyPath() { return this[S].info.keyPath; }
  get autoIncrement() { return this[S].info.auto; }
  get transaction() { return this[S].tx; }
  get indexNames() { return list(this[S].info.indexes.keys()); }
  put(value, k) { return put(this, value, k, false, this); }
  add(value, k) { return put(this, value, k, true, this); }
  delete(query) {
    const { tx, info: { name } } = known(this);
    writable(tx);
    const r = range(query, true);
    return ask(this, tx, () => native.remove(tx[S].id, name, ...r));
  }
  clear() {
    const { tx, info: { name } } = known(this);
    writable(tx);
    return ask(this, tx, () => native.remove(tx[S].id, name));
  }
  index(name) {
    const { tx, info, gone } = this[S];
    if (gone() || tx[S].over) throw fail('InvalidStateError', 'The transaction has finished.');
    const i = info.indexes.get(String(name));
    if (!i) throw fail('NotFoundError', 'The specified index was not found.');
    const made = (this[S].made ??= new Map());
    if (!made.has(i)) made.set(i, new IDBIndex(secret, tx, i, this));
    return made.get(i);
  }
  createIndex(name, path, { unique = false, multiEntry = false } = {}) {
    const { tx, info, gone } = this[S];
    upgrading(tx, gone);
    name = String(name);
    if (info.indexes.has(name)) throw fail('ConstraintError', `An index named '${name}' exists already.`);
    path = keyPath(path);
    if (multiEntry && Array.isArray(path)) throw fail('InvalidAccessError', 'The key path of a multiEntry index cannot be an array.');
    const i = { name, keyPath: path, unique: !!unique, multiEntry: !!multiEntry };
    const store = info.name, { id } = tx[S];
    ask(null, tx, () => {
      native.createIndex(id, store, name, JSON.stringify(path), i.unique, i.multiEntry);
      const l = native.scan(id, store, undefined, undefined, false, undefined, false, false, false, 0, true);
      for (let n = 0; n < l.length; n += 3) {
        const why = native.addKeys(id, store, name, l[n + 1], indexKeys(l[n + 2], i));
        if (why) throw fail(why, `Records with the same key keep the index '${name}' from being unique.`);
      }
    }, null);
    info.indexes.set(name, i);
    return this.index(name);
  }
  deleteIndex(name) {
    const { tx, info, gone } = this[S];
    upgrading(tx, gone);
    const i = info.indexes.get(name = String(name));
    if (!i) throw fail('NotFoundError', 'The specified index was not found.');
    const store = info.name;
    ask(null, tx, () => native.deleteIndex(tx[S].id, store, name), null);
    info.indexes.delete(name);
    i.gone = true;
  }
}
function put(store, value, k, add, source) {
  const { tx, info } = known(store), { id } = tx[S], { name } = info;
  writable(tx);
  const inline = info.keyPath !== null;
  if (inline && k !== undefined) throw fail('DataError', 'The object store uses in-line keys and the key parameter was provided.');
  if (!inline && !info.auto && k === undefined) throw fail('DataError', 'The object store uses out-of-line keys and has no key generator and the key parameter was not provided.');
  if (k !== undefined) k = key(k);
  let bytes = native.pack(value);
  if (inline) {
    k = keyAt(value, info.keyPath);
    const missing = k === undefined && info.auto && at(value, info.keyPath) === undefined && takesKey(value, info.keyPath);
    if (k === undefined && !missing) throw fail('DataError', "Evaluating the object store's key path did not yield a value.");
  }
  const indexes = [...info.indexes.values()];
  const copy = k === undefined && inline ? native.unpack(bytes) : value;
  let keys = allKeys(copy, indexes);
  return ask(source, tx, () => {
    if (info.auto) {
      const next = native.generator(id, name);
      if (k === undefined) {
        if (next > 2 ** 53) throw fail('ConstraintError', 'The key generator has reached its end.');
        k = next;
        if (inline) {
          const path = info.keyPath.split('.'), last = path.pop();
          path.reduce((o, p) => (o[p] ??= {}), copy)[last] = k;
          bytes = native.pack(copy);
          keys = allKeys(copy, indexes);
        }
      }
      if (typeof k === 'number' && k >= next) native.generator(id, name, k < 2 ** 53 ? Math.floor(k) + 1 : Infinity);
    }
    const why = native.put(id, name, k, bytes, add, keys);
    if (why) throw fail(why, 'A record with the same key exists already.');
    return k;
  });
}
class IDBIndex extends Source {
  get name() { return this[S].info.name; }
  set name(to) {
    const { tx, info, store, gone } = this[S], { indexes } = store[S].info, from = info.name, name = store.name;
    upgrading(tx, gone);
    if ((to = String(to)) === from) return;
    if (indexes.has(to)) throw fail('ConstraintError', `An index named '${to}' exists already.`);
    ask(null, tx, () => native.renameIndex(tx[S].id, name, from, to), null);
    indexes.delete(from);
    indexes.set(to, info);
    info.name = to;
  }
  get objectStore() { return this[S].store; }
  get keyPath() { return this[S].info.keyPath; }
  get unique() { return this[S].info.unique; }
  get multiEntry() { return this[S].info.multiEntry; }
}

// ---------------------------------------------------------------- cursors

class IDBCursor {
  constructor(token, s) { state(this, token, s); }
  get source() { return this[S].source; }
  get direction() { return this[S].direction; }
  get key() { return this[S].key; }
  get primaryKey() { return this[S].primaryKey; }
  get request() { return this[S].request; }
  advance(n) { move(this, whole(n, 1)); }
  continue(k) {
    if (k === undefined) return move(this, 1);
    const c = ready(this), way = native.compare(k = key(k), c.key);
    if (c.back ? way >= 0 : way <= 0) throw fail('DataError', 'The key is not beyond the position of the cursor.');
    move(this, 1, [k]);
  }
  continuePrimaryKey(k, primary) {
    const c = this[S];
    here(this);
    if (!(c.source instanceof IDBIndex) || c.unique) throw fail('InvalidAccessError', 'The cursor is not one of an index with a direction of next or prev.');
    ready(this);
    [k, primary] = [key(k), key(primary)];
    const way = native.compare(k, c.key) || native.compare(primary, c.primaryKey);
    if (c.back ? way >= 0 : way <= 0) throw fail('DataError', 'The key is not beyond the position of the cursor.');
    move(this, 1, [k, primary]);
  }
  update(value) {
    const c = ready(this, true), store = c.source instanceof IDBIndex ? c.source.objectStore : c.source, { keyPath } = store;
    if (!(this instanceof IDBCursorWithValue)) throw fail('InvalidStateError', 'The cursor is a key cursor.');
    if (keyPath === null) return put(store, value, c.primaryKey, false, this);
    const k = keyAt(value, keyPath);
    if (k === undefined || native.compare(k, c.primaryKey)) throw fail('DataError', 'The effective object store of this cursor uses in-line keys and evaluating the key path yields a different value.');
    return put(store, value, undefined, false, this);
  }
  delete() {
    const c = ready(this, true), store = c.source instanceof IDBIndex ? c.source.objectStore : c.source;
    if (!(this instanceof IDBCursorWithValue)) throw fail('InvalidStateError', 'The cursor is a key cursor.');
    const { tx, info: { name } } = store[S], k = c.primaryKey;
    return ask(this, tx, () => native.remove(tx[S].id, name, [k], false, [k], false));
  }
}
class IDBCursorWithValue extends IDBCursor {
  get value() { return this[S].value; }
}
/** That the transaction is active, and the store or index still there. */
function here(cursor, write) {
  const { tx, gone } = cursor[S].source[S];
  if (write) writable(tx);
  else if (!tx[S].active) throw inactive();
  if (gone()) throw deleted();
}
function ready(cursor, write) {
  const c = cursor[S];
  here(cursor, write);
  if (!c.got) throw fail('InvalidStateError', 'The cursor is being iterated or has iterated past its end.');
  return c;
}
function cursor(source, query, direction, values) {
  const { tx } = known(source), r = range(query);
  if (!DIRECTIONS.includes(direction)) throw badDirection(direction);
  const request = new IDBRequest(secret, source, tx);
  const c = { source, direction, range: r, back: direction.startsWith('prev'), unique: direction.endsWith('unique'), values, request, got: false };
  const cursor = new (values ? IDBCursorWithValue : IDBCursor)(secret, c);
  return ask(source, tx, fetch(cursor, 1, r), request);
}
const fetch = (cursor, n, r, names = place(cursor.source)) => () => {
  const c = cursor[S], width = c.values ? 3 : 2;
  const l = native.scan(c.source[S].tx[S].id, ...names, ...r, c.back, c.unique, n, c.values);
  [c.key, c.primaryKey, c.value] = l.length < n * width ? [] : l.slice(-width);
  c.got = l.length >= n * width;
  return c.got ? cursor : null;
};
/** On by `n`, or to the key `to`. */
function move(cursor, n, to) {
  const c = ready(cursor), r = [...c.range], pair = c.source instanceof IDBIndex && !c.unique;
  r.splice(c.back ? 2 : 0, 2, to ?? (pair ? [c.key, c.primaryKey] : [c.key]), !to);
  c.got = false;
  c.request[S].done = false;
  ask(null, c.source[S].tx, fetch(cursor, n, r), c.request);
}

// ---------------------------------------------------------------- databases

class IDBDatabase extends EventTarget {
  constructor(token, name) {
    super();
    const stores = new Map(native.schema(name).map(([n, path, auto, indexes]) => [n, {
      name: n, keyPath: JSON.parse(path), auto,
      indexes: new Map(indexes.map(([i, p, unique, multiEntry]) => [i, { name: i, keyPath: JSON.parse(p), unique, multiEntry }])),
    }]));
    state(this, token, { id: native.connect(name), name, version: native.version(name), stores, live: new Set(), closing: false });
    connections.set(this[S].id, this);
  }
  get name() { return this[S].name; }
  get version() { return this[S].version; }
  get objectStoreNames() { return list(this[S].stores.keys()); }
  createObjectStore(name, options) {
    const d = this[S], tx = d.upgrade, auto = !!options?.autoIncrement;
    upgrading(tx);
    name = String(name);
    const path = options?.keyPath === undefined || options.keyPath === null ? null : keyPath(options.keyPath);
    if (d.stores.has(name)) throw fail('ConstraintError', 'An object store with the specified name already exists.');
    if (auto && (path === '' || Array.isArray(path))) throw fail('InvalidAccessError', 'The autoIncrement option was set but the keyPath option was empty or an array.');
    d.stores.set(name, { name, keyPath: path, auto, indexes: new Map() });
    ask(null, tx, () => native.createStore(tx[S].id, name, JSON.stringify(path), auto), null);
    return tx.objectStore(name);
  }
  deleteObjectStore(name) {
    const d = this[S], tx = d.upgrade;
    upgrading(tx);
    const info = d.stores.get(name = String(name));
    if (!info) throw fail('NotFoundError', 'The specified object store was not found.');
    ask(null, tx, () => native.deleteStore(tx[S].id, name), null);
    d.stores.delete(name);
    info.gone = true;
    restore(info.indexes, []);
  }
  transaction(names, mode = 'readonly', { durability = 'default' } = {}) {
    const d = this[S];
    if (d.upgrade || d.closing) throw fail('InvalidStateError', d.closing ? 'The database connection is closing.' : 'A version change transaction is running.');
    names = typeof names === 'object' && names?.[Symbol.iterator] ? [...new Set([...names].map(String))] : [String(names)];
    if (!names.every(n => d.stores.has(n))) throw fail('NotFoundError', 'One of the specified object stores was not found.');
    if (!names.length) throw fail('InvalidAccessError', 'The storeNames parameter was empty.');
    if (mode !== 'readonly' && mode !== 'readwrite') throw new TypeError(`The provided value '${mode}' is not a valid enum value of type IDBTransactionMode.`);
    if (!['default', 'strict', 'relaxed'].includes(durability)) throw new TypeError(`The provided value '${durability}' is not a valid enum value of type IDBTransactionDurability.`);
    return new IDBTransaction(secret, this, names, mode, durability);
  }
  close() {
    this[S].closing = true;
    release(this);
  }
}
/** A connection that is to close does so when its last transaction is over. */
function release(db) {
  if (db[S].closing && !db[S].live.size && connections.delete(db[S].id)) native.disconnect(db[S].id);
}

/** Waits until others are done with the database and calls `then` when all connections are closed. */
function alone(request, wait, name, from, to, then) {
  if (!native.askClose(name, from, to)) return then();
  wait.closed = () => {
    wait.closed = wait.blocked = null;
    then();
  };
  wait.blocked = () => request.dispatchEvent(new IDBVersionChangeEvent('blocked', { oldVersion: from, newVersion: to || null }));
}
function line(name, turn) {
  if (!usable) throw fail('SecurityError', 'Access to databases is denied in this context.');
  const request = new IDBOpenDBRequest(secret, null, null), id = native.enter(name), wait = {};
  const leave = () => {
    if (requests.delete(id)) native.leave(name, id);
  };
  wait.cancel = () => {
    if (request[S].tx) return; // Its abort completes the request.
    requests.delete(id);
    settle(request, null, fail('AbortError', 'The database was cleared.'));
  };
  wait.turn = () => {
    wait.turn = null;
    turn(request, wait, leave);
  };
  requests.set(id, wait);
  return request;
}

class IDBFactory {
  constructor(token) { state(this, token, {}); }
  open(name, version) {
    if (!arguments.length) throw new TypeError("Failed to execute 'open' on 'IDBFactory': 1 argument required, but only 0 present.");
    name = String(name);
    if (version !== undefined) {
      version = Math.floor(Number(version));
      if (!(version >= 1 && version < 2 ** 53)) throw new TypeError('The version provided must not be 0 or out of range.');
    }
    return line(name, (request, wait, leave) => {
      const old = native.version(name), to = version ?? (old || 1);
      if (to < old) {
        leave();
        return void settle(request, null, fail('VersionError', `The requested version (${to}) is less than the existing version (${old}).`));
      }
      if (to === old) {
        const db = new IDBDatabase(secret, name);
        leave();
        return void settle(request, db);
      }
      alone(request, wait, name, old, to, () => {
        const db = new IDBDatabase(secret, name), d = db[S], r = request[S], saved = remember(d.stores);
        const tx = r.tx = d.upgrade = new IDBTransaction(secret, db, null, 'versionchange', 'default', () => {
          native.setVersion(tx[S].id, to);
          d.version = to;
          Object.assign(r, { done: true, result: db });
          return tell(request, new IDBVersionChangeEvent('upgradeneeded', { oldVersion: old, newVersion: to }));
        });
        tx[S].undo = () => {
          d.version = old;
          restore(d.stores, saved);
        };
        tx[S].after = failed => {
          r.tx = null;
          leave();
          settle(request, db, failed || d.closing ? fail('AbortError', failed ? 'Version change transaction was aborted in upgradeneeded event handler.' : 'The connection was closed.') : undefined);
        };
      });
    });
  }
  deleteDatabase(name) {
    name = String(name);
    return line(name, (request, wait, leave) => {
      const old = native.version(name);
      alone(request, wait, name, old, 0, () => {
        native.drop(name);
        leave();
        Object.assign(request[S], { done: true });
        request.dispatchEvent(new IDBVersionChangeEvent('success', { oldVersion: old }));
      });
    });
  }
  async databases() {
    if (!usable) throw fail('SecurityError', 'Access to databases is denied in this context.');
    const l = native.names();
    return l.flatMap((name, i) => (i % 2 ? [] : [{ name, version: l[i + 1] }]));
  }
  cmp(a, b) { return native.compare(a, b); }
}

const out = {
  IDBFactory, IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBCursor, IDBCursorWithValue, IDBKeyRange, IDBRecord, IDBRequest, IDBOpenDBRequest, IDBVersionChangeEvent, DOMStringList,
};
native.handlers(IDBRequest.prototype, 'success error');
native.handlers(IDBOpenDBRequest.prototype, 'blocked upgradeneeded');
native.handlers(IDBTransaction.prototype, 'abort complete error');
native.handlers(IDBDatabase.prototype, 'abort close error versionchange');
return { ...out, indexedDB: new IDBFactory(secret) };
