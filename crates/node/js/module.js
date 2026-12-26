'use strict';
// CommonJS: the `Module` class and `require`. Resolution itself is in Rust.
const m = native('modules');
const path = require('path');
const { codedError, invalidArgValue, checkString } = require('internal/errors');

/** Variables around a module's code that are not globals. */
const kScope = Symbol('scope');

function Module(id = '', parent) {
  this.id = id;
  this.path = path.dirname(id);
  this.exports = {};
  Object.defineProperty(this, 'parent', { value: parent, writable: true, configurable: true });
  this.filename = null;
  this.loaded = false;
  this.children = [];
  parent?.children?.push(this);
  if (parent?.[kScope]) Object.defineProperty(this, kScope, { value: parent[kScope] });
}
Module.Module = Module;
Module._cache = Object.create(null);
Module._pathCache = Object.create(null);
Module.globalPaths = [];
Module.builtinModules = m.builtins();
Module.isBuiltin = (name) => m.isBuiltin(String(name));
Module.wrapper = ['(function (exports, require, module, __filename, __dirname) { ', '\n});'];
Module.wrap = (s) => Module.wrapper[0] + s + Module.wrapper[1];
Module.syncBuiltinESMExports = () => {};
Module.findSourceMap = () => undefined;
Module.enableCompileCache = () => ({ status: 3 });
Module.register = () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'module.register() is not supported'); };

Module._nodeModulePaths = (from) => {
  const out = [];
  for (let d = path.resolve(from); ; d = path.dirname(d)) {
    if (path.basename(d) !== 'node_modules') out.push(path.join(d, 'node_modules'));
    if (d === path.dirname(d)) return out;
  }
};
Module._resolveLookupPaths = (request, parent) => (Module.isBuiltin(request) ? null : /^\.\.?(\/|$)/.test(request) ? [parent?.path ?? '.'] : parent?.paths ?? []);
Module._resolveFilename = function (request, parent, isMain, options) {
  if (options?.paths) {
    let error;
    for (const p of options.paths) {
      try { return strip(m.resolve(request, path.resolve(p, 'noop.js'), false)); } catch (e) { error = e; }
    }
    throw error;
  }
  const from = parent?.filename ?? path.join(m.cwd(), 'noop.js');
  try { return strip(m.resolve(request, from, false)); } catch (e) {
    if (e.code !== 'MODULE_NOT_FOUND' || !request.endsWith('.node')) throw e;
    const { addonError } = require('internal/addons');
    throw Object.assign(addonError(/^[./]/.test(request) ? path.resolve(path.dirname(from), request) : request, e.code), { requireStack: e.requireStack });
  }
};
// `node:` stays only where it was asked for or is required.
const strip = (name) => { const plain = name.replace(/^node:/, ''); return Module.isBuiltin(plain) ? plain : name; };

/** What `mock.module` puts in the place of modules, by file or name. */
const mocks = new Map();
/** `create(esm)` makes the stand-in for a module. Returns how to take it away again. */
Module._mock = (specifier, from, create) => {
  const name = strip(m.resolve(specifier, from, true));
  if (mocks.has(name)) throw codedError(Error, 'ERR_INVALID_STATE', `Invalid state: Cannot mock '${specifier}'. The module is already mocked.`);
  mocks.set(name, create(/\.[cm]?[jt]sx?$/.test(name) && m.format(name, m.readFile(name)) !== 'commonjs'));
  m.setMocks((name) => mocks.get(strip(name))?.resolve(), (id) => mocks.values().find((x) => id.startsWith(x.id)).import());
  return () => mocks.delete(name);
};

Module._load = function (request, parent, isMain) {
  const builtin = request.startsWith('node:');
  const filename = builtin ? strip(m.resolve(request, '', false)) : Module._resolveFilename(request, parent, isMain);
  if (mocks.has(filename)) return mocks.get(filename).require();
  if (builtin) return m.requireBuiltin(filename);
  const cached = Module._cache[filename];
  if (cached !== undefined) {
    if (parent && !parent.children.includes(cached)) parent.children.push(cached);
    return cached.exports;
  }
  if (Module.isBuiltin(filename)) return m.requireBuiltin(filename);
  const module = new Module(filename, parent);
  if (isMain) {
    module.id = '.';
    mainModule = module;
  }
  Module._cache[filename] = module;
  let ok = false;
  try {
    module.load(filename);
    ok = true;
  } finally {
    if (!ok) {
      delete Module._cache[filename];
      const siblings = parent?.children;
      if (siblings?.includes(module)) siblings.splice(siblings.indexOf(module), 1);
    }
  }
  return module.exports;
};
let mainModule;
Module._main = () => mainModule;
/** Entry point for the ES loader and the runtime. */
Module._loadFile = (filename, isMain = false) => Module._load(filename, null, isMain);

Module.prototype.load = function (filename) {
  this.filename = filename;
  this.paths = Module._nodeModulePaths(path.dirname(filename));
  const ext = path.extname(filename);
  (Module._extensions[ext] ?? Module._extensions['.js'])(this, filename);
  this.loaded = true;
};
Module.prototype.require = function (id) {
  checkString(id, 'id');
  if (id === '') throw invalidArgValue('id', id, 'must be a non-empty string');
  return Module._load(id, this, false);
};
// What packages in pages see as `process` when the page has none.
const pageScope = {
  process: {
    env: { NODE_ENV: m.nodeEnv() }, browser: true, platform: 'browser', argv: [], version: '', versions: {},
    cwd: () => '/', nextTick: (f, ...args) => queueMicrotask(() => f(...args)),
  },
};
function privateRoot(filename) {
  const root = new Module(filename);
  root[kScope] = require('newww/node-globals');
  return root;
}
/** Runs a script whose globals of Node, and those of what it requires, stay out of the page. */
Module._loadPrivate = (filename) => Module._load(filename, privateRoot(filename), false);
/** What an ES module sees of CommonJS. */
Module._scope = (filename, isPrivate, isMain) => {
  let module = Module._cache[filename] ?? (mainModule?.filename === filename ? mainModule : undefined);
  if (!module) {
    module = new Module(filename, isPrivate ? privateRoot(filename) : undefined);
    module.filename = filename;
    module.paths = Module._nodeModulePaths(module.path);
    if (isMain) {
      module.id = '.';
      mainModule = module;
    }
  }
  return { require: makeRequire(module), module, exports: module.exports, __filename: filename, __dirname: module.path };
};
Module.prototype._compile = function (content, filename) {
  const scope = this[kScope] ?? ('process' in globalThis ? undefined : pageScope);
  const f = scope ? m.compile(content, filename, Object.keys(scope))(...Object.values(scope)) : m.compile(content, filename);
  return Reflect.apply(f, this.exports, [this.exports, makeRequire(this), this, filename, path.dirname(filename)]);
};
Module._extensions = {
  __proto__: null,
  '.js'(module, filename) {
    if (LOADER_FILE.test(filename)) { module.exports = require('internal/addons').loader(module); return; }
    const src = m.readFile(filename);
    const format = m.format(filename, src, !!module[kScope]);
    if (format === 'commonjs') return module._compile(src, filename);
    const names = m.importSync(filename, !!module[kScope], format === 'mixed');
    if (format === 'module') module.exports = names;
  },
  '.json'(module, filename) {
    try { module.exports = JSON.parse(m.readFile(filename)); } catch (e) { e.message = `${filename}: ${e.message}`; throw e; }
  },
  '.node'(_, filename) { throw require('internal/addons').addonError(filename); },
};
const LOADER_FILE = /[\\/]node_modules[\\/](bindings|node-gyp-build(-optional-packages)?)[\\/]/;
// An ES module that default-exports for CommonJS users says so with this export.
const importSync = m.importSync;
m.importSync = (...args) => { const ns = importSync(...args); return Object.hasOwn(ns, 'module.exports') ? ns['module.exports'] : ns; };

function makeRequire(module) {
  const require = (id) => module.require(id);
  require.resolve = (request, options) => { checkString(request, 'request'); return Module._resolveFilename(request, module, false, options); };
  require.resolve.paths = (request) => Module._resolveLookupPaths(request, module);
  require.main = mainModule;
  require.extensions = Module._extensions;
  require.cache = Module._cache;
  return require;
}
Module.createRequire = (filename) => {
  if (filename instanceof URL || (typeof filename === 'string' && filename.startsWith('file:'))) filename = require('url').fileURLToPath(filename);
  else if (typeof filename !== 'string' || !path.isAbsolute(filename)) throw invalidArgValue('filename', filename, 'must be a file URL object, file URL string, or absolute path string');
  const module = new Module(filename);
  module.filename = filename;
  module.paths = Module._nodeModulePaths(module.path);
  return makeRequire(module);
};
Module.runMain = (main = require('process').argv[1]) => Module._load(path.resolve(main), null, true);
module.exports = Module;
