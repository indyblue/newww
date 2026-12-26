'use strict';
const p = native('process');
const EventEmitter = require('events');
const { codedError, invalidArgType, checkFunction } = require('internal/errors');
const { platform, arch } = native('os');

// `Object.prototype.toString.call(process)` is how libraries detect Node.
function process() {}
const proto = Object.create(EventEmitter.prototype, {
  constructor: { value: process, writable: true, configurable: true },
  [Symbol.toStringTag]: { value: 'process', configurable: true },
});
process.prototype = proto;
const self = module.exports = Object.create(proto);
EventEmitter.call(self);

/** Makes this a process of an app. The versions tell libraries which of Electron's functions to expect. */
Object.defineProperty(self, '_become', {
  value(type) {
    self.type = type;
    self.resourcesPath = require('path').join(p.execPath(), '../resources');
    self.versions = Object.freeze({ ...versions, electron: '37.0.0', chrome: '138.0.7204.35' });
  },
});

const env = Object.assign(Object.create(null), p.env());
const versions = { node: '22.12.0', newww: '0.1.0', v8: '12.4.254.21-node.33', uv: '1.49.2', modules: '127', openssl: '3.0.15' };
let exitCode;
Object.assign(self, {
  title: 'newww',
  version: `v${versions.node}`,
  versions: Object.freeze(versions),
  release: { name: 'node', lts: 'Jod' },
  platform, arch,
  argv: p.argv(),
  execArgv: p.execArgv(),
  execPath: p.execPath(),
  pid: p.pid(),
  ppid: p.ppid(),
  features: { inspector: false, ipv6: true, tls: true, typescript: false, require_module: true },
  config: { target_defaults: {}, variables: {} },
  // Values are strings, whatever is assigned, as in a real environment.
  env: new Proxy(env, {
    set(t, k, v) { if (typeof k === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string'); t[k] = `${v}`; return true; },
    defineProperty(t, k, d) { return Reflect.defineProperty(t, k, 'value' in d ? { value: `${d.value}`, writable: true, enumerable: true, configurable: true } : d); },
  }),
  nextTick(f, ...args) { checkFunction(f); native('timers').nextTick(f, ...args); },
  cwd: () => p.cwd(),
  chdir(dir) { if (typeof dir !== 'string') throw invalidArgType('directory', 'string', dir); p.chdir(dir); },
  umask: (mask) => p.umask(typeof mask === 'string' ? parseInt(mask, 8) : mask),
  uptime: () => p.uptime(),
  hrtime(prev) {
    let [s, n] = p.hrtime();
    if (prev) { s -= prev[0]; n -= prev[1]; if (n < 0) { s--; n += 1e9; } }
    return [s, n];
  },
  memoryUsage() { const rss = p.rss(); return { rss, heapTotal: rss, heapUsed: rss, external: 0, arrayBuffers: 0 }; },
  constrainedMemory: () => 0,
  availableMemory: () => native('os').memory()[1],
  resourceUsage() {
    const [userCPUTime, systemCPUTime, maxRSS] = p.usage();
    return { userCPUTime, systemCPUTime, maxRSS, sharedMemorySize: 0, unsharedDataSize: 0, unsharedStackSize: 0, minorPageFault: 0, majorPageFault: 0, swappedOut: 0, fsRead: 0, fsWrite: 0, ipcSent: 0, ipcReceived: 0, signalsCount: 0, voluntaryContextSwitches: 0, involuntaryContextSwitches: 0 };
  },
  cpuUsage(prev) { const [user, system] = p.usage(); return prev ? { user: user - prev.user, system: system - prev.system } : { user, system }; },
  exit(code) {
    if (code !== undefined) self.exitCode = code;
    if (!self._exiting) {
      self._exiting = true;
      self.emit('exit', self.exitCode || 0);
    }
    self.reallyExit(self.exitCode || 0);
  },
  reallyExit: (code) => p.exit(code),
  abort() { p.exit(134); },
  kill(pid, signal = 'SIGTERM') {
    if (typeof pid !== 'number') throw invalidArgType('pid', 'number', pid);
    const n = typeof signal === 'number' ? signal : require('os').constants.signals[signal];
    if (n === undefined) throw codedError(TypeError, 'ERR_UNKNOWN_SIGNAL', `Unknown signal: ${signal}`);
    p.kill(pid, n);
    return true;
  },
  emitWarning(warning, type, code, ctor) {
    let detail;
    if (type !== null && typeof type === 'object') ({ type, code, detail } = type);
    if (typeof warning === 'string') {
      const e = new Error(warning);
      e.name = String(type || 'Warning');
      if (code !== undefined) e.code = code;
      if (detail !== undefined) e.detail = detail;
      Error.captureStackTrace(e, ctor ?? self.emitWarning);
      warning = e;
    }
    if (warning.name === 'DeprecationWarning' && self.noDeprecation) return;
    self.nextTick(() => {
      self.emit('warning', warning);
      if (!self.noWarnings && env.NODE_NO_WARNINGS !== '1') console.error(`(newww:${self.pid}) ${warning.code ? `[${warning.code}] ` : ''}${warning.name}: ${warning.message}${warning.detail ? `\n${warning.detail}` : ''}`);
    });
  },
  getBuiltinModule(id) {
    const { isBuiltin, requireBuiltin } = native('modules');
    return isBuiltin(String(id)) ? requireBuiltin(String(id)) : undefined;
  },
  binding() { throw codedError(Error, 'ERR_INVALID_MODULE', 'No such module'); },
  setUncaughtExceptionCaptureCallback(f) { capture = f; },
  hasUncaughtExceptionCaptureCallback: () => capture !== null,
  setSourceMapsEnabled() {},
  loadEnvFile(path = '.env') { for (const [k, v] of Object.entries(require('util').parseEnv(require('fs').readFileSync(path, 'utf8')))) env[k] ??= v; },
  report: { getReport: () => ({ header: { nodejsVersion: `v${versions.node}`, glibcVersionRuntime: '2.38' }, sharedObjects: [] }) },
  allowedNodeEnvironmentFlags: new Set(),
  getActiveResourcesInfo: () => [],
});
let capture = null;
self.argv0 = self.argv[0];
self.hrtime.bigint = () => { const [s, n] = p.hrtime(); return BigInt(s) * 1000000000n + BigInt(n); };
self.memoryUsage.rss = () => p.rss();
if (platform !== 'win32') {
  const ids = p.ids();
  ['getuid', 'geteuid', 'getgid', 'getegid'].forEach((k, i) => { self[k] = () => ids[i]; });
  self.getgroups = () => [ids[2]];
}
Object.defineProperty(self, 'exitCode', {
  enumerable: true, configurable: true,
  get: () => exitCode,
  set(v) {
    if (v !== undefined && v !== null && !Number.isInteger(typeof v === 'string' && v !== '' ? Number(v) : v)) throw invalidArgType('code', 'integer', v);
    exitCode = v ?? undefined;
    p.setExitCode(Number(v ?? 0));
  },
});
const lazy = (name, make) => Object.defineProperty(self, name, {
  enumerable: true, configurable: true,
  get() { const value = make(); Object.defineProperty(self, name, { value, writable: true, enumerable: true, configurable: true }); return value; },
  set(value) { Object.defineProperty(self, name, { value, writable: true, enumerable: true, configurable: true }); },
});
lazy('stdout', () => { const s = require('internal/stdio').output(1); p.setStdio(1, s); return s; });
lazy('stderr', () => { const s = require('internal/stdio').output(2); p.setStdio(2, s); return s; });
lazy('stdin', () => require('internal/stdio').input());
lazy('mainModule', () => require('module')._main());

// Signals are only intercepted while someone listens.
const watched = new Map();
self.on('newListener', (name) => {
  const n = typeof name === 'string' && name.startsWith('SIG') ? require('os').constants.signals[name] : undefined;
  if (n !== undefined && !watched.has(name)) watched.set(name, p.watchSignal(n, () => self.emit(name, name, n)));
});
self.on('removeListener', (name) => {
  if (watched.has(name) && self.listenerCount(name) === 0) { p.unwatchSignal(watched.get(name)); watched.delete(name); }
});

// Started by `fork`. Children of this process must not find it.
if (env.NEWWW_TEST_CHILD) {
  Object.defineProperty(self, '_test', { value: env.NEWWW_TEST_CHILD });
  delete env.NEWWW_TEST_CHILD;
}
if (env.NEWWW_IPC) {
  const file = env.NEWWW_IPC;
  delete env.NEWWW_IPC;
  require('internal/ipc').child(self, file);
}

/** Called by the event loop. Returns true when the error was dealt with. */
p.setHooks((error, isRejection, promise) => {
  if (isRejection) {
    if (self.emit('unhandledRejection', error, promise)) return true;
    if (!(error instanceof Error)) {
      error = codedError(Error, 'ERR_UNHANDLED_REJECTION', `This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason "${require('internal/inspect').inspect(error)}".`);
    }
  }
  const origin = isRejection ? 'unhandledRejection' : 'uncaughtException';
  self.emit('uncaughtExceptionMonitor', error, origin);
  if (capture) { capture(error); return true; }
  if (self.emit('uncaughtException', error, origin)) return true;
  // Fatal: print it like Node does. A worker tells its parent.
  if (self._fatal) self._fatal(error);
  else console.error(`Uncaught ${require('internal/inspect').inspect(error)}`);
  self.exitCode = 1;
  self.exit();
  return false;
}, (event) => {
  if (event === 'beforeExit') self.emit('beforeExit', self.exitCode || 0);
  else if (!self._exiting) { self._exiting = true; self.emit('exit', self.exitCode || 0); }
});
if (p.kind()) self._become(p.kind());
for (const [flag, name] of [['--no-deprecation', 'noDeprecation'], ['--throw-deprecation', 'throwDeprecation'], ['--trace-deprecation', 'traceDeprecation'], ['--no-warnings', 'noWarnings']]) if (self.execArgv.includes(flag)) self[name] = true;
