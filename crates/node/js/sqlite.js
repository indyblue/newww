'use strict';
const { Buffer } = require('buffer');
const n = native('sqlite');
const { codedError, invalidArgType, checkFunction, checkString, checkInteger } = require('internal/errors');
const invalidState = (msg) => codedError(Error, 'ERR_INVALID_STATE', msg);
const make = Symbol('make');
const BIGINTS = 1, ARRAYS = 2;

function checkOptions(o, defaults) {
  if (o === undefined) return defaults;
  if (o === null || typeof o !== 'object') throw invalidArgType('options', 'object', o);
  const out = { ...defaults };
  for (const k in defaults) {
    if (o[k] === undefined) continue;
    if (typeof o[k] !== typeof defaults[k]) throw invalidArgType(`options.${k}`, typeof defaults[k], o[k]);
    out[k] = o[k];
  }
  return out;
}
function checkPath(path) {
  if (path instanceof URL) return path.protocol === 'file:' ? path.href : (() => { throw codedError(TypeError, 'ERR_INVALID_URL_SCHEME', 'The URL must be of scheme file:'); })();
  if (path instanceof Uint8Array) path = Buffer.from(path).toString();
  if (typeof path !== 'string' || path.includes('\0')) throw invalidArgType('path', ['string', 'Uint8Array', 'URL'], path);
  return path;
}

class DatabaseSync {
  #path;
  #options;
  #db = null;
  constructor(path, options) {
    this.#path = checkPath(path);
    this.#options = checkOptions(options, {
      open: true, readOnly: false, enableForeignKeyConstraints: true, enableDoubleQuotedStringLiterals: false, timeout: 0,
      readBigInts: false, returnArrays: false, allowBareNamedParameters: true, allowUnknownNamedParameters: false,
    });
    if (options?.allowExtension) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'SQLite extensions are not supported');
    checkInteger(this.#options.timeout, 'options.timeout', 0, 2 ** 31 - 1);
    if (this.#options.open) this.open();
  }
  open() {
    if (this.#db) throw invalidState('database is already open');
    const o = this.#options;
    this.#db = n.open(this.#path, o.readOnly, o.enableForeignKeyConstraints, o.enableDoubleQuotedStringLiterals, o.timeout);
  }
  close() {
    n.close(this.#db);
    this.#db = null;
  }
  get isOpen() { return this.#db !== null; }
  get isTransaction() { return n.inTransaction(this.#db); }
  location(name = 'main') {
    checkString(name, 'dbName');
    if (name === 'main') return n.location(this.#db);
    return this.prepare('SELECT file FROM pragma_database_list WHERE name = ?').get(name)?.file || null;
  }
  exec(sql) {
    checkString(sql, 'sql');
    n.exec(this.#db, sql);
  }
  prepare(sql, options) {
    checkString(sql, 'sql');
    return new StatementSync(make, this.#db, sql, checkOptions(options, this.#options));
  }
  function(name, options, fn) {
    checkString(name, 'name');
    if (typeof options === 'function') [options, fn] = [undefined, options];
    checkFunction(fn, 'function');
    const o = checkOptions(options, { useBigIntArguments: false, varargs: false, deterministic: false, directOnly: false });
    n.function(this.#db, name, fn, o.varargs ? -1 : fn.length, o.useBigIntArguments, o.deterministic, o.directOnly);
  }
  [Symbol.dispose]() { if (this.#db) this.close(); }
}

class StatementSync {
  #db;
  #s;
  #sql;
  #flags;
  #bare;
  #unknown;
  /** Names by position, or null if no parameter has one. */
  #names;
  constructor(token, db, sql, options) {
    if (token !== make) throw codedError(TypeError, 'ERR_ILLEGAL_CONSTRUCTOR', 'Illegal constructor');
    this.#db = db;
    this.#sql = sql;
    this.#s = n.prepare(db, sql);
    this.#flags = (options.readBigInts && BIGINTS) | (options.returnArrays && ARRAYS);
    this.#bare = options.allowBareNamedParameters;
    this.#unknown = options.allowUnknownNamedParameters;
    const names = n.parameters(this.#s);
    this.#names = names.some((p) => p !== null && p[0] !== '?') ? names : null;
  }
  /** Values by position from the arguments: named ones in an object first, then the others. */
  #values(args) {
    const first = args[0];
    const named = typeof first === 'object' && first !== null && !ArrayBuffer.isView(first) && !(first instanceof ArrayBuffer);
    if (!named && !this.#names) return args;
    const names = this.#names ?? [], out = names.map(() => null);
    if (named) {
      for (const key of Object.keys(first)) {
        let at = names.indexOf(key);
        if (at < 0 && this.#bare) {
          const found = names.filter((p) => p?.slice(1) === key && p[0] !== '?');
          if (found.length > 1) throw invalidState(`Cannot create bare named parameter '${key}' because of conflicting names '${found[0]}' and '${found[1]}'.`);
          at = names.indexOf(found[0]);
        }
        if (at >= 0) out[at] = first[key];
        else if (!this.#unknown) throw invalidState(`Unknown named parameter '${key}'`);
      }
    }
    let at = 0;
    for (const v of named ? args.slice(1) : args) {
      while (at < names.length && names[at] !== null && names[at][0] !== '?') at++;
      out[at++] = v;
    }
    return out;
  }
  run(...args) {
    const [changes, lastInsertRowid] = n.run(this.#s, this.#values(args), this.#flags);
    return { changes, lastInsertRowid };
  }
  get(...args) { return n.get(this.#s, this.#values(args), this.#flags); }
  all(...args) { return n.all(this.#s, this.#values(args), this.#flags); }
  iterate(...args) {
    const cursor = n.cursor(this.#db, this.#sql, this.#values(args)), flags = this.#flags;
    return Object.setPrototypeOf({
      next() {
        const value = n.next(cursor, flags);
        return value === undefined ? { done: true, value: null } : { done: false, value };
      },
      return() {
        n.closeCursor(cursor);
        return { done: true, value: null };
      },
    }, Iterator.prototype);
  }
  columns() { return n.columns(this.#s); }
  get sourceSQL() { return this.#sql; }
  get expandedSQL() { return n.expanded(this.#s); }
  #set(bit, on) {
    if (typeof on !== 'boolean') throw invalidArgType('enabled', 'boolean', on);
    this.#flags = on ? this.#flags | bit : this.#flags & ~bit;
  }
  setReadBigInts(on) { this.#set(BIGINTS, on); }
  setReturnArrays(on) { this.#set(ARRAYS, on); }
  setAllowBareNamedParameters(on) { this.#bare = !!on; }
  setAllowUnknownNamedParameters(on) { this.#unknown = !!on; }
}

module.exports = { DatabaseSync, StatementSync, constants: {} };
