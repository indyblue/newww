'use strict';
const p = native('process');
const EventEmitter = require('events');
const { checkBoolean, checkFunction, checkInteger, checkNumber, checkObject, checkString, codedError, invalidArgType, invalidArgValue, outOfRange } = require('internal/errors');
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

const env = p.env();
const option = (name) => p.execArgv().filter((a) => a.startsWith(`${name}=`)).map((a) => a.slice(name.length + 1));
/** The usage of time since `prev`, which came from an earlier call. */
function since(now, prev) {
  if (prev === undefined) return now;
  checkObject(prev, 'prevValue');
  for (const k of ['user', 'system']) {
    if (typeof prev[k] !== 'number') throw invalidArgType(`prevValue.${k}`, 'number', prev[k]);
    if (!(prev[k] >= 0 && prev[k] <= Number.MAX_SAFE_INTEGER)) throw codedError(RangeError, 'ERR_INVALID_ARG_VALUE', `The property 'prevValue.${k}' is invalid. Received ${prev[k]}`);
  }
  return { user: now.user - prev.user, system: now.system - prev.system };
}
const versions = { node: '22.12.0', newww: '0.1.0', v8: '12.4.254.21-node.33', uv: '1.49.2', modules: '127', openssl: '3.0.15' };
let exitCode;
Object.assign(self, {
  title: option('--title').at(-1) ?? 'newww',
  version: `v${versions.node}`,
  versions: Object.freeze(versions),
  release: { name: 'node', lts: 'Jod' },
  platform, arch,
  argv: p.argv(),
  execArgv: p.execArgv(),
  execPath: p.execPath(),
  pid: p.pid(),
  ppid: p.ppid(),
  features: { inspector: false, debug: false, uv: true, ipv6: true, openssl_is_boringssl: false, dtls: false, quic: false, tls_alpn: true, tls_sni: true, tls_ocsp: false, tls: true, cached_builtins: true, require_module: true, typescript: false },
  config: Object.freeze({ target_defaults: Object.freeze({}), variables: Object.freeze({}) }),
  // Values are strings, whatever is assigned, as in a real environment.
  env: new Proxy(env, {
    set(t, k, v) {
      if (typeof k === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string');
      t[k] = `${v}`;
      if (k === 'TZ') p.setTimeZone(t[k]);
      return true;
    },
    deleteProperty(t, k) { if (k === 'TZ') p.setTimeZone(); return delete t[k]; },
    defineProperty(t, k, d) {
      const fail = (what) => { throw codedError(TypeError, 'ERR_INVALID_OBJECT_DEFINE_PROPERTY', `'process.env' ${what}`); };
      if (d.get || d.set) fail('does not accept an accessor(getter/setter) descriptor');
      if (!d.configurable || !d.writable || !d.enumerable) fail('only accepts a configurable, writable, and enumerable data descriptor');
      t[k] = `${d.value}`;
      return true;
    },
  }),
  nextTick(f, ...args) { checkFunction(f); native('timers').nextTick(f, ...args); },
  cwd: () => p.cwd(),
  chdir(dir) {
    checkString(dir, 'directory');
    const path = p.cwd();
    try { p.chdir(dir); } catch (e) { throw Object.assign(e, { message: `${e.message.split(',')[0]}, chdir '${path}' -> '${dir}'`, path, dest: dir }); }
  },
  openStdin() { return self.stdin.resume(); },
  umask(mask) {
    if (typeof mask === 'string') {
      if (!/^[0-7]+$/.test(mask)) throw invalidArgValue('mask', mask, 'must be a 32-bit unsigned integer or an octal string');
      mask = parseInt(mask, 8);
    } else if (mask !== undefined) checkNumber(mask, 'mask', 0);
    return p.umask(mask);
  },
  uptime: () => p.uptime(),
  hrtime(prev) {
    let [s, n] = p.hrtime();
    if (prev !== undefined) {
      if (!Array.isArray(prev)) throw invalidArgType('time', 'Array', prev);
      if (prev.length !== 2) throw outOfRange('time', '2', prev.length);
      s -= prev[0]; n -= prev[1]; if (n < 0) { s--; n += 1e9; } }
    return [s, n];
  },
  memoryUsage() { const rss = p.rss(); return { rss, heapTotal: rss, heapUsed: rss, external: 0, arrayBuffers: 0 }; },
  constrainedMemory: () => 0,
  availableMemory: () => native('os').memory()[1],
  resourceUsage() {
    const [userCPUTime, systemCPUTime, maxRSS] = p.usage();
    return { userCPUTime, systemCPUTime, maxRSS, sharedMemorySize: 0, unsharedDataSize: 0, unsharedStackSize: 0, minorPageFault: 0, majorPageFault: 0, swappedOut: 0, fsRead: 0, fsWrite: 0, ipcSent: 0, ipcReceived: 0, signalsCount: 0, voluntaryContextSwitches: 0, involuntaryContextSwitches: 0 };
  },
  threadCpuUsage(prev) { const [user, system] = p.usage(true); return since({ user, system }, prev); },
  cpuUsage(prev) { const [user, system] = p.usage(); return since({ user, system }, prev); },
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
    // Texts of numbers are fine.
    if (pid != (pid | 0)) throw invalidArgType('pid', 'number', pid);
    const n = typeof signal === 'number' ? signal : require('os').constants.signals[signal];
    if (n === undefined) throw codedError(TypeError, 'ERR_UNKNOWN_SIGNAL', `Unknown signal: ${signal}`);
    const err = self._kill(pid | 0, n);
    if (err) throw require('util')._errnoException(err, 'kill');
    return true;
  },
  _kill: p.kill,
  ref(o) { (o?.[Symbol.for('nodejs.ref')] ?? o?.ref)?.call(o); },
  unref(o) { (o?.[Symbol.for('nodejs.unref')] ?? o?.unref)?.call(o); },
  emitWarning(warning, type, code, ctor) {
    let detail;
    if (type !== null && typeof type === 'object' && !Array.isArray(type)) ({ type, code, ctor, detail } = type);
    else if (typeof type === 'function') { ctor = type; type = code = undefined; }
    if (type) checkString(type, 'type');
    if (typeof code === 'function') { ctor = code; code = undefined; } else if (code !== undefined) checkString(code, 'code');
    if (typeof warning !== 'string' && !(warning instanceof Error)) throw invalidArgType('warning', ['string', 'Error'], warning);
    if (typeof warning === 'string') {
      const e = new Error(warning);
      e.name = String(type || 'Warning');
      if (code !== undefined) e.code = code;
      if (typeof detail === 'string') e.detail = detail;
      Error.captureStackTrace(e, ctor ?? self.emitWarning);
      warning = e;
    }
    if (warning.name === 'DeprecationWarning') {
      if (self.noDeprecation) return;
      if (self.throwDeprecation) { self.nextTick(() => { throw warning; }); return; }
    }
    self.nextTick(() => {
      self.emit('warning', warning);
      if (self.noWarnings || env.NODE_NO_WARNINGS === '1' || disabled(warning)) return;
      const trace = self.traceProcessWarnings || (warning.name === 'DeprecationWarning' && self.traceDeprecation);
      const show = redirected ? (s) => require('fs').appendFileSync(redirected, `${s}\n`) : console.error;
      show(`(node:${self.pid}) ${warning.code ? `[${warning.code}] ` : ''}${(trace && warning.stack) || `${warning.name}: ${warning.message}`}${warning.detail ? `\n${warning.detail}` : ''}`);
    });
  },
  getBuiltinModule(id) {
    checkString(id, 'id');
    const { isBuiltin, requireBuiltin } = native('modules');
    return isBuiltin(id) ? requireBuiltin(id) : undefined;
  },
  binding() { throw codedError(Error, 'ERR_INVALID_MODULE', 'No such module'); },
  setUncaughtExceptionCaptureCallback(f) {
    if (f !== null && typeof f !== 'function') throw invalidArgType('fn', ['function', 'null'], f);
    if (f && capture) throw codedError(Error, 'ERR_UNCAUGHT_EXCEPTION_CAPTURE_ALREADY_SET', '`process.setupUncaughtExceptionCapture()` was called while a capture callback was already active');
    capture = f;
  },
  hasUncaughtExceptionCaptureCallback: () => capture !== null,
  setSourceMapsEnabled(v) { checkBoolean(v, 'val'); },
  loadEnvFile(path = '.env') { for (const [k, v] of Object.entries(require('util').parseEnv(require('fs').readFileSync(path, 'utf8')))) env[k] ??= v; },
  report: { getReport: () => ({ header: { nodejsVersion: `v${versions.node}`, glibcVersionRuntime: '2.38' }, sharedObjects: [] }) },
  allowedNodeEnvironmentFlags: new Set(),
  _getActiveHandles: () => [...handles],
  _getActiveRequests: () => Array.from({ length: active()[2] }, () => ({})),
  getActiveResourcesInfo() {
    const names = ['Timeout', 'Immediate', 'FSReqCallback'].flatMap((name, i) => Array(active()[i]).fill(name));
    for (const h of handles) names.push(`${typeof h.address() === 'string' ? 'Pipe' : 'TCP'}${'listening' in h ? 'Server' : 'Socket'}Wrap`);
    return names;
  },
});
const active = () => native('timers').active();
// The open sockets and servers; `net` fills it.
const handles = new Set();
Object.defineProperty(self, Symbol.for('newww.handles'), { value: handles });
let capture = null;
self.argv0 = p.argv0();
self.hrtime.bigint = () => { const [s, n] = p.hrtime(); return BigInt(s) * 1000000000n + BigInt(n); };
self.memoryUsage.rss = () => p.rss();
if (platform !== 'win32') {
  ['getuid', 'geteuid', 'getgid', 'getegid'].forEach((k, i) => { self[k] = () => p.ids()[i]; });
  self.getgroups = () => [...new Set([...p.groups(), self.getegid()])];
  const toId = (v, name, group) => {
    if (typeof v !== 'number' && typeof v !== 'string') throw invalidArgType(name, ['number', 'string'], v);
    if (typeof v === 'number') { checkInteger(v, name, 0, 2 ** 32 - 1); return v; }
    const id = p.namedId(v, group);
    if (id === undefined) throw codedError(Error, 'ERR_UNKNOWN_CREDENTIAL', `${group ? 'Group' : 'User'} identifier does not exist: ${v}`);
    return id;
  };
  const set = (name, ids, user = '') => {
    const err = p.setIds(name, ids, user);
    if (err) throw require('util')._errnoException(err, name);
  };
  for (const name of ['setuid', 'seteuid', 'setgid', 'setegid']) self[name] = (id) => set(name, [toId(id, 'id', name.endsWith('gid'))]);
  self.setgroups = (groups) => {
    if (!Array.isArray(groups)) throw invalidArgType('groups', 'Array', groups);
    set('setgroups', groups.map((g, i) => toId(g, `groups[${i}]`, true)));
  };
  self.initgroups = (user, extraGroup) => {
    if (typeof user !== 'number' && typeof user !== 'string') throw invalidArgType('user', ['number', 'string'], user);
    const gid = toId(extraGroup, 'extraGroup', true), name = typeof user === 'string' ? user : require('os').userInfo({ uid: user }).username;
    toId(name, 'user', false);
    set('initgroups', [gid], name);
  };
  self.execve = (execPath, args = [], given = env) => {
    checkString(execPath, 'execPath');
    if (!Array.isArray(args)) throw invalidArgType('args', 'Array', args);
    args.forEach((a, i) => { if (typeof a !== 'string' || a.includes('\0')) throw invalidArgValue(`args[${i}]`, a, 'must be a string without null bytes'); });
    checkObject(given, 'env');
    const list = Object.entries(given).map(([k, v]) => {
      if (typeof v !== 'string' || `${k}${v}`.includes('\0')) throw invalidArgValue('env', given, 'must be an object with string keys and values without null bytes');
      return `${k}=${v}`;
    });
    const err = p.execve(execPath, args, list);
    throw require('util')._errnoException(err, 'execve', execPath);
  };
}
Object.defineProperty(self, 'exitCode', {
  enumerable: true, configurable: true,
  get: () => exitCode,
  set(v) {
    if (v !== undefined && v !== null) {
      const n = typeof v === 'string' && v !== '' ? Number(v) : v;
      if (typeof n !== 'number' || (typeof v === 'string' && !Number.isInteger(n))) throw invalidArgType('code', 'number', v);
      if (!Number.isInteger(n)) throw outOfRange('code', 'an integer', v);
    }
    exitCode = v ?? undefined;
    p.setExitCode(Number(v ?? 0));
  },
});
const lazy = (name, make) => require('internal/lazy')(self, name, make);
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

const { isNativeError } = require('util/types');
class UnhandledPromiseRejection extends Error {}
Object.defineProperty(UnhandledPromiseRejection.prototype, 'name', { value: 'UnhandledPromiseRejection', writable: true, configurable: true });
/** The line of code that threw, with its place. */
function excerpt(error) {
  const [, file, line, column] = /\n\s+at (?:.* \()?(?:file:\/\/)?(\/.*?):(\d+):(\d+)\)?(?:\n|$)/.exec(error?.stack) ?? [];
  if (!file) return '';
  try {
    const code = require('fs').readFileSync(file, 'utf8').split('\n')[line - 1];
    return `${file}:${line}\n${code}\n${' '.repeat(column - 1)}^\n\n`;
  } catch { return ''; }
}
/** Called by the event loop. Returns true when the error was dealt with. */
p.setHooks((error, isRejection, promise) => {
  if (isRejection) {
    if (rejections !== 'strict' && self.emit('unhandledRejection', error, promise) && rejections !== 'warn') return true;
    if (rejections === 'none') return true;
    if (rejections.startsWith('warn')) {
      const note = `Unhandled promise rejection. This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch().`;
      const reason = error instanceof Error ? Object.defineProperty(new Error(error.message), 'stack', { value: error.stack }) : new Error(require('internal/inspect').inspect(error));
      reason.name = 'UnhandledPromiseRejectionWarning';
      self.emitWarning(reason);
      self.emitWarning(note, 'UnhandledPromiseRejectionWarning');
      if (rejections === 'warn-with-error-codes') self.exitCode = 1;
      return true;
    }
    if (!isNativeError(error)) {
      error = codedError(UnhandledPromiseRejection, 'ERR_UNHANDLED_REJECTION', `This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason "${require('internal/inspect').inspect(error)}".`);
    }
  }
  const origin = isRejection ? 'unhandledRejection' : 'uncaughtException';
  self.emit('uncaughtExceptionMonitor', error, origin);
  if (capture) { capture(error); return true; }
  if (self.emit('uncaughtException', error, origin)) return true;
  // Fatal: print it like Node does. A worker tells its parent.
  if (self._fatal) self._fatal(error);
  else console.error(`${excerpt(error)}${isNativeError(error) ? '' : 'Uncaught:\n'}${require('internal/inspect').inspect(error)}\n\nNode.js ${self.version}`);
  self.exitCode = 1;
  self.exit();
  return false;
}, (event) => {
  if (event === 'beforeExit') self.emit('beforeExit', self.exitCode || 0);
  else if (!self._exiting) { self._exiting = true; self.emit('exit', self.exitCode || 0); }
});
if (p.kind()) self._become(p.kind());
const redirected = option('--redirect-warnings').at(-1) ?? env.NODE_REDIRECT_WARNINGS;
const rejections = option('--unhandled-rejections').at(-1) ?? 'throw';
const quiet = option('--disable-warning');
const disabled = (w) => quiet.includes(w.name) || quiet.includes(w.code);
for (const [flag, name] of [['--trace-warnings', 'traceProcessWarnings'], ['--pending-deprecation', 'pendingDeprecation'], ['--no-deprecation', 'noDeprecation'], ['--throw-deprecation', 'throwDeprecation'], ['--trace-deprecation', 'traceDeprecation'], ['--no-warnings', 'noWarnings']]) if (self.execArgv.includes(flag)) self[name] = true;
