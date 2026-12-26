'use strict';
const n = native('child');
const p = native('process');
const EventEmitter = require('events');
const { codedError, invalidArgType, invalidArgValue, checkFunction, checkSignal, checkString, AbortError } = require('internal/errors');
const { signals } = require('os').constants;
const signalName = (num) => (num == null ? null : Object.keys(signals).find((k) => signals[k] === num) ?? null);
function toSignal(s) {
  if (s === 0 || (typeof s === 'number' && signalName(s))) return s;
  const num = signals[s] ?? signals[String(s).toUpperCase()];
  if (num === undefined) throw codedError(TypeError, 'ERR_UNKNOWN_SIGNAL', `Unknown signal: ${s}`);
  return num;
}

/** Sorts out the optional arguments of `spawn` and its relatives. */
function normalize(file, args, options) {
  checkString(file, 'file');
  if (file === '') throw invalidArgValue('file', file, 'cannot be empty');
  if (args != null && !Array.isArray(args)) { if (typeof args !== 'object') throw invalidArgType('args', 'object', args); options = args; args = []; }
  if (options !== undefined && (options === null || typeof options !== 'object')) throw invalidArgType('options', 'object', options);
  const o = { ...options };
  args = (args ?? []).map(String);
  if (o.cwd instanceof URL) o.cwd = require('url').fileURLToPath(o.cwd);
  if (o.shell) {
    args = ['-c', [file, ...args].join(' ')];
    file = typeof o.shell === 'string' ? o.shell : '/bin/sh';
  }
  for (const s of [file, ...args]) if (s.includes('\0')) throw invalidArgValue('args', s, 'must be a string without null bytes');
  let stdio = o.stdio ?? 'pipe';
  if (typeof stdio === 'string') stdio = [stdio, stdio, stdio];
  else if (!Array.isArray(stdio)) throw invalidArgValue('stdio', stdio);
  const ipc = stdio.includes('ipc');
  if (![undefined, 'json', 'advanced'].includes(o.serialization)) throw invalidArgValue('options.serialization', o.serialization);
  stdio = [0, 1, 2].map((i) => {
    const s = stdio[i];
    if (s == null || s === 'pipe' || s === 'overlapped') return 'pipe';
    if (s === 'ignore' || s === 'ipc') return 'ignore';
    if (s === 'inherit') return i;
    if (typeof s === 'number') return s;
    if (typeof s?.fd === 'number') return s.fd;
    throw invalidArgValue('stdio', s);
  });
  return { ...o, ipc, native: { file, args, argv0: o.argv0, cwd: o.cwd, env: { ...(o.env ?? process.env) }, uid: o.uid, gid: o.gid, detached: !!o.detached, stdio } };
}

class ChildProcess extends EventEmitter {
  constructor() {
    super();
    Object.assign(this, { connected: false, signalCode: null, exitCode: null, killed: false, spawnfile: null, spawnargs: [], pid: undefined, stdin: null, stdout: null, stderr: null, stdio: [] });
  }
  spawn(o) {
    const { native: opt } = o;
    this.spawnfile = opt.file;
    this.spawnargs = [opt.argv0 ?? opt.file, ...opt.args];
    let open = 1;
    const afterMessages = o.ipc ? require('internal/ipc').parent(this, opt.env, o.serialization === 'advanced') : (f) => f();
    const closed = () => { if (--open === 0) this.emit('close', this.exitCode, this.signalCode); };
    try {
      this._handle = n.spawn(opt, (code, signal) => {
        this.exitCode = code;
        this.signalCode = signalName(signal);
        this.stdin?.destroy();
        this._handle = null;
        afterMessages(() => {
          this.emit('exit', this.exitCode, this.signalCode);
          // Nobody will read these; without this, `close` would never come.
          process.nextTick(() => { for (const s of [this.stdout, this.stderr]) if (s && !s.readableFlowing && s.listenerCount('readable') === 0 && !s.readableDidRead) s.resume(); });
          closed();
        });
      });
    } catch (e) {
      afterMessages(() => {});
      if (e.syscall === undefined) throw e;
      this.exitCode = e.errno;
      this._failed = true;
      if (opt.stdio.includes('pipe')) this.#fakeStreams(opt.stdio);
      process.nextTick(() => { this.emit('error', e); this.emit('close', this.exitCode, null); });
      return;
    }
    this.pid = this._handle.pid;
    const { readable, writable } = this._handle.stdio.some(Boolean) ? require('internal/pipe') : {};
    this.stdio = this._handle.stdio.map((pipe, i) => (pipe ? (i === 0 ? writable(pipe) : readable(pipe)) : null));
    [this.stdin, this.stdout, this.stderr] = this.stdio;
    // A child that does not read its input is not our error unless someone looks.
    for (const s of this.stdio.slice(1)) if (s) { open++; s.once('close', closed); }
    process.nextTick(() => this.emit('spawn'));
  }
  #fakeStreams(stdio) {
    const { Readable, Writable } = require('stream');
    this.stdio = stdio.map((s, i) => (s !== 'pipe' ? null : i === 0 ? new Writable({ write(c, e, cb) { cb(); } }) : new Readable({ read() { this.push(null); } })));
    [this.stdin, this.stdout, this.stderr] = this.stdio;
  }
  kill(signal = 'SIGTERM') {
    const num = toSignal(signal);
    if (!this._handle) return false;
    try { p.kill(this.pid, num); } catch (e) { if (e.code === 'ESRCH') return false; this.emit('error', e); return false; }
    if (num !== 0) this.killed = true;
    return true;
  }
  ref() { this._handle?.setRef(true); }
  unref() { this._handle?.setRef(false); }
  [Symbol.dispose]() { if (!this.killed) this.kill(); }
}
function spawn(file, args, options) {
  const o = normalize(file, args, options);
  checkSignal(o.signal);
  const child = new ChildProcess();
  child.spawn(o);
  if (o.timeout > 0) {
    const timer = setTimeout(() => child.kill(o.killSignal ?? 'SIGTERM'), o.timeout);
    child.once('exit', () => clearTimeout(timer));
    child.once('error', () => clearTimeout(timer));
  }
  if (o.signal) {
    const abort = () => { if (child.kill(o.killSignal ?? 'SIGTERM')) child.emit('error', new AbortError(undefined, { cause: o.signal.reason })); };
    if (o.signal.aborted) process.nextTick(abort);
    else { o.signal.addEventListener('abort', abort, { once: true }); child.once('exit', () => o.signal.removeEventListener('abort', abort)); }
  }
  return child;
}
function execFile(file, args, options, cb) {
  if (typeof args === 'function') { cb = args; args = undefined; options = undefined; } else if (typeof options === 'function') { cb = options; options = undefined; }
  if (args != null && !Array.isArray(args)) { options = args; args = undefined; }
  if (cb != null) checkFunction(cb);
  const o = { encoding: 'utf8', timeout: 0, maxBuffer: 1024 * 1024, killSignal: 'SIGTERM', ...options };
  const child = spawn(file, args, { ...o, stdio: undefined, timeout: 0 });
  const text = o.encoding && o.encoding !== 'buffer' && Buffer.isEncoding(o.encoding) ? o.encoding : null;
  const cmd = [file, ...(args ?? [])].join(' ');
  let error = null, killed = false, done = false, timer;
  const collect = (s, name) => {
    const parts = [];
    let size = 0;
    s?.on('data', (c) => {
      if (size + c.length > o.maxBuffer) {
        parts.push(c.subarray(0, o.maxBuffer - size));
        size = o.maxBuffer;
        error ??= codedError(RangeError, 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER', `${name} maxBuffer length exceeded`);
        stop();
        return;
      }
      size += c.length;
      parts.push(c);
    });
    return () => { const b = Buffer.concat(parts); return text ? b.toString(text) : b; };
  };
  const out = collect(child.stdout, 'stdout'), err = collect(child.stderr, 'stderr');
  const stop = () => { killed = true; child.stdout?.destroy(); child.stderr?.destroy(); child.kill(o.killSignal); };
  const finish = (code, signal) => {
    if (done) return;
    done = true;
    clearTimeout(timer);
    if (!cb) return;
    const stdout = out(), stderr = err();
    if (!error && code === 0 && signal === null) { cb(null, stdout, stderr); return; }
    if (!error) {
      error = new Error(`Command failed: ${cmd}\n${stderr}`);
      Object.assign(error, { code: code ?? null, killed: child.killed || killed, signal });
    }
    error.cmd = cmd;
    Object.assign(error, { stdout, stderr });
    cb(error, stdout, stderr);
  };
  if (o.timeout > 0) timer = setTimeout(stop, o.timeout);
  child.on('close', finish);
  child.on('error', (e) => { error = e; child.stdout?.destroy(); child.stderr?.destroy(); finish(null, null); });
  return child;
}
const exec = (command, options, cb) => {
  if (typeof options === 'function') { cb = options; options = undefined; }
  checkString(command, 'command');
  return execFile(command, undefined, { ...options, shell: typeof options?.shell === 'string' ? options.shell : true }, cb);
};
const custom = Symbol.for('nodejs.util.promisify.custom');
for (const f of [exec, execFile]) {
  Object.defineProperty(f, custom, { value: (...args) => {
    let child;
    const promise = new Promise((resolve, reject) => { child = f(...args, (e, stdout, stderr) => (e ? reject(Object.assign(e, { stdout, stderr })) : resolve({ stdout, stderr }))); });
    promise.child = child;
    return promise;
  } });
}

function spawnSync(file, args, options) {
  const o = normalize(file, args, options);
  const input = o.input == null ? undefined : typeof o.input === 'string' ? Buffer.from(o.input, o.encoding && o.encoding !== 'buffer' ? o.encoding : 'utf8') : o.input;
  if (input !== undefined) o.native.stdio[0] = 'pipe';
  const r = { pid: 0, output: null, stdout: null, stderr: null, status: null, signal: null };
  let res;
  try { res = n.spawnSync(o.native, input, o.timeout ?? 0, o.maxBuffer ?? 1024 * 1024, toSignal(o.killSignal ?? 'SIGTERM')); } catch (e) {
    if (e.syscall === undefined) throw e;
    e.syscall = `spawnSync ${file}`;
    e.message = `${e.syscall} ${e.code}`;
    r.error = e;
    return r;
  }
  const [pid, status, signal, out, err, error] = res;
  const wrap = (b, i) => { if (o.native.stdio[i] !== 'pipe') return null; b = Buffer.from(b.buffer); return o.encoding && o.encoding !== 'buffer' ? b.toString(o.encoding) : b; };
  Object.assign(r, { pid, status, signal: signalName(signal), stdout: wrap(out, 1), stderr: wrap(err, 2) });
  r.output = [null, r.stdout, r.stderr];
  if (error) r.error = codedError(Error, error, `spawnSync ${file} ${error}`, { errno: error === 'ETIMEDOUT' ? -110 : -105, syscall: `spawnSync ${file}`, path: file, spawnargs: o.native.args });
  return r;
}
function checkSync(r, cmd, inheritStderr) {
  if (inheritStderr && r.stderr?.length) process.stderr.write(r.stderr);
  if (r.error) throw Object.assign(r.error, r);
  if (r.status !== 0) {
    const e = new Error(`Command failed: ${cmd}${r.stderr?.length ? `\n${r.stderr}` : ''}`);
    throw Object.assign(e, r);
  }
  return r.stdout;
}
function execFileSync(file, args, options) {
  if (args != null && !Array.isArray(args)) { options = args; args = undefined; }
  return checkSync(spawnSync(file, args, options), [file, ...(args ?? [])].join(' '), !options?.stdio);
}
const execSync = (command, options) => checkSync(spawnSync(command, [], { ...options, shell: typeof options?.shell === 'string' ? options.shell : true }), command, !options?.stdio);
function fork(file, args, options) {
  if (args != null && !Array.isArray(args)) { options = args; args = undefined; }
  const o = { ...options };
  let stdio = o.stdio ?? (o.silent ? 'pipe' : 'inherit');
  if (typeof stdio === 'string') stdio = [stdio, stdio, stdio, 'ipc'];
  else if (!stdio.includes('ipc')) throw codedError(Error, 'ERR_CHILD_PROCESS_IPC_REQUIRED', "Forked processes must have an IPC channel, missing value 'ipc' in options.stdio");
  if (file instanceof URL) file = require('url').fileURLToPath(file);
  // In an app our own program would start the app again.
  if (process.versions.electron) o.env = { ...(o.env ?? process.env), ELECTRON_RUN_AS_NODE: '1' };
  return spawn(o.execPath ?? process.execPath, [...(o.execArgv ?? process.execArgv), String(file), ...(args ?? [])], { ...o, shell: false, stdio });
}
module.exports = { ChildProcess, spawn, exec, execFile, spawnSync, execSync, execFileSync, fork, _forkChild() {} };
