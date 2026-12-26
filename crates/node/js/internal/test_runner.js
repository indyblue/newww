'use strict';
// `node:test`: tests form a tree below a root, whose events go to a reporter.
const { AsyncLocalStorage } = require('async_hooks');
const { codedError, invalidArgType, AbortError } = require('internal/errors');
const { MockTracker } = require('internal/mock');
// Tests may replace the globals.
const { setTimeout, clearTimeout, setImmediate } = require('timers');
const now = performance.now.bind(performance);

const current = new AsyncLocalStorage();
const noop = () => {};
const places = /\(?((?:file:\/\/)?\/[^()]*?):(\d+):(\d+)\)?$/;
/** Where the test's own code called us. */
function location() {
  for (const line of String(new Error().stack).split('\n')) {
    const m = line.includes('node:') ? null : places.exec(line);
    if (m) return { file: m[1].startsWith('file:') ? require('url').fileURLToPath(m[1]) : m[1], line: +m[2], column: +m[3] };
  }
  return { file: process.argv[1], line: 1, column: 1 };
}
/** `failureType` tells reporters whether the test itself went wrong. */
const failure = (cause, failureType, message = cause?.message ?? String(cause)) => Object.assign(codedError(Error, 'ERR_TEST_FAILURE', message, { failureType }), { cause });
const cancelled = (message) => failure(message, 'cancelledByParent');
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const settings = { patterns: [], skipPatterns: [], only: false, timeout: Infinity, updateSnapshots: false };

class Test {
  subtests = []; buffer = []; diagnostics = [];
  hooks = { before: [], after: [], beforeEach: [], afterEach: [] };
  #reported = 0; #running = 0; #waiting = []; #idle = []; #before; #abort = new AbortController(); #reject = noop; #done = Promise.withResolvers();
  constructor(parent, kind, name, options, fn, where) {
    const { skip, todo, only, concurrency = null, timeout, signal, plan } = options;
    this.parent = parent;
    this.kind = kind;
    this.name = name;
    this.fn = fn;
    this.where = where;
    this.nesting = parent ? parent.nesting + 1 : -1;
    this.skipped = skip !== undefined && skip !== false ? skip : undefined;
    this.todo = todo !== undefined && todo !== false ? todo : undefined;
    this.only = !!only;
    const inherited = kind === 'suite' || parent?.kind === 'suite' ? parent?.concurrency ?? 1 : 1;
    this.concurrency = concurrency === true ? (kind === 'suite' ? Infinity : Math.max(1, require('os').availableParallelism() - 1)) : concurrency === false ? 1 : concurrency ?? inherited;
    if (typeof this.concurrency !== 'number') throw invalidArgType('options.concurrency', ['boolean', 'number'], concurrency);
    this.timeout = timeout ?? (kind === 'test' ? settings.timeout : Infinity);
    if (typeof this.timeout !== 'number') throw invalidArgType('options.timeout', 'number', timeout);
    if (plan !== undefined) this.plan(plan);
    this.open = kind !== 'suite';
    signal?.addEventListener('abort', () => this.cancel(new AbortError(undefined, { cause: signal.reason })), { once: true });
    if (signal?.aborted) this.cancel(new AbortError(undefined, { cause: signal.reason }));
  }
  get fullName() { return this.parent?.parent ? `${this.parent.fullName} > ${this.name}` : this.name; }
  get signal() { return this.#abort.signal; }
  get promise() { return this.#done.promise; }
  get root() { return this.parent ? this.parent.root : this; }

  // ---------------------------------------------------------------- events, in the order of the tests

  emit(event) {
    if (!this.parent) this.sink(event);
    else if (this.parent.subtests[this.parent.#reported] === this) this.parent.emit(event);
    else this.buffer.push(event);
  }
  report(type, more) { this.emit({ type: `test:${type}`, data: { __proto__: null, name: this.name, nesting: this.nesting, ...this.where, ...more } }); }
  #childFinished() {
    for (let t; (t = this.subtests[this.#reported]);) {
      for (const e of t.buffer.splice(0)) this.emit(e);
      if (!t.finished) break;
      this.#reported++;
    }
  }

  // ---------------------------------------------------------------- subtests

  add(t) {
    this.subtests.push(t);
    t.number = this.subtests.length;
    if (this.finished) t.error = failure('test could not be started because its parent finished', 'parentAlreadyFinished');
    this.#waiting.push(t);
    if (this.open) this.pump();
    return t;
  }
  pump() {
    while (this.#running < this.concurrency && this.#waiting.length) {
      const t = this.#waiting.shift();
      this.#running++;
      t.run().finally(() => {
        this.#running--;
        this.#childFinished();
        t.#done.resolve();
        this.pump();
        if (!this.#running && !this.#waiting.length) for (const f of this.#idle.splice(0)) f();
      });
    }
  }
  /** Resolves when no subtest is left. */
  settled() { return this.#running || this.#waiting.length ? new Promise((resolve) => this.#idle.push(resolve)) : undefined; }

  // ---------------------------------------------------------------- hooks

  hook(name, fn, options = {}) {
    if (typeof fn !== 'function') throw invalidArgType('fn', 'function', fn);
    const hook = { fn, timeout: options.timeout ?? Infinity, signal: options.signal };
    this.hooks[name].push(hook);
    // A running test's own `before` runs at once.
    if (name === 'before' && this.kind === 'test') this.#before = Promise.resolve(this.#before).then(() => this.runHook(hook, 'before', this)).catch((e) => this.fail(e));
  }
  async runHook(hook, name, test) {
    try { await current.run(this, () => limited(call(hook.fn, test.context, test.context), hook.timeout, this.signal)); } catch (e) { throw failure(e, 'hookFailed', `failed running ${name} hook`); }
  }
  /** The hooks before the first subtest. */
  begin() {
    return this.#before ??= (async () => { for (const h of this.hooks.before) await this.runHook(h, 'before', this); })();
  }
  /** Those of all tests around; `afterEach` from the inside out. */
  async each(name, test) {
    if (name === 'afterEach') for (const h of this.hooks[name]) await this.runHook(h, name, test);
    await this.parent?.each(name, test);
    if (name === 'beforeEach') for (const h of this.hooks[name]) await this.runHook(h, name, test);
  }

  // ---------------------------------------------------------------- running

  /** Marks the test as failed; what it still does no longer counts. */
  fail(e, type = 'testCodeFailure') { this.error ??= e?.code === 'ERR_TEST_FAILURE' ? e : failure(e, type); this.#reject(this.error); }
  cancel(e = cancelled('test did not finish before its parent and was cancelled')) {
    if (this.finished) return;
    this.fail(e, 'cancelledByParent');
    this.#abort.abort(e);
    for (const t of this.subtests) t.cancel();
  }
  plan(count) {
    if (typeof count !== 'number') throw invalidArgType('count', 'number', count);
    this.planned = count;
    this.counted = 0;
  }
  async #body() {
    const stopped = new Promise((_, reject) => { this.#reject = reject; });
    stopped.catch(noop);
    if (this.error) throw this.error;
    const timer = this.timeout === Infinity ? undefined : setTimeout(() => this.cancel(failure(`test timed out after ${this.timeout}ms`, 'testTimeoutFailure')), this.timeout);
    const { parent } = this;
    try {
      if (parent) await parent.begin();
      if (this.kind === 'suite') {
        await this.built;
        this.open = true;
        if (this.subtests.length) await this.begin();
        this.pump();
        await Promise.race([this.settled(), stopped]);
        return;
      }
      this.began = true;
      if (parent) await parent.each('beforeEach', this);
      const run = async () => {
        await current.run(this, () => call(this.fn, this.context, this.context));
        await this.#before;
        await this.settled();
        // More may come from callbacks that the test does not wait for.
        for (const end = now() + Math.min(this.timeout, 1000); this.planned !== undefined && this.counted < this.planned && this.planWait && now() < end;) await wait(5);
        if (this.planned !== undefined && this.planned !== this.counted) throw failure(`plan expected ${this.planned} assertions but received ${this.counted}`, 'testCodeFailure');
      };
      await Promise.race([run(), stopped]);
    } finally { clearTimeout(timer); }
  }
  async run() {
    this.started = now();
    this.context ??= this.kind === 'suite' ? new SuiteContext(this) : new TestContext(this);
    this.report('start');
    const { root } = this;
    if (this.skipped === undefined) {
      root.running.add(this);
      const attempt = async (f) => { try { await f(); } catch (e) { this.fail(e); } };
      await attempt(() => this.#body());
      for (const t of this.subtests) t.cancel();
      this.open = true;
      this.pump();
      await this.settled();
      if (this.began) await attempt(() => this.parent.each('afterEach', this));
      for (const h of this.hooks.after) await attempt(() => this.runHook(h, 'after', this));
      this.mock?.reset();
      root.running.delete(this);
      this.#abort.abort();
    }
    this.finish();
  }
  finish() {
    const bad = this.subtests.filter((t) => t.error && t.todo === undefined).length;
    if (bad) this.error ??= failure(`${bad} subtest${bad > 1 ? 's' : ''} failed`, 'subtestsFailed');
    this.finished = true;
    const { error, skipped, todo, kind, root } = this;
    if (this.subtests.length) this.emit({ type: 'test:plan', data: { __proto__: null, nesting: this.nesting + 1, count: this.subtests.length, ...this.where } });
    const details = { duration_ms: Math.round((now() - this.started) * 1e4) / 1e4, type: kind };
    if (error) details.error = error;
    this.report(error ? 'fail' : 'pass', { testNumber: this.number, details, ...(skipped !== undefined && { skip: skipped }), ...(todo !== undefined && { todo }) });
    for (const message of this.diagnostics) this.report('diagnostic', { message });
    root.count(error ? 'fail' : 'pass', { details, skip: skipped, todo });
  }
}
/** Calls a test's function, which may take a callback as its second argument. */
function call(fn, self, arg) {
  if (fn.length < 2) return Reflect.apply(fn, self, [arg]);
  return new Promise((resolve, reject) => {
    let called = 0;
    const r = Reflect.apply(fn, self, [arg, (e) => (called++ ? reject(failure('callback invoked multiple times', 'multipleCallbackInvocations')) : e ? reject(e) : setImmediate(resolve))]);
    if (typeof r?.then === 'function') reject(failure('passed a callback but also returned a Promise', 'callbackAndPromisePresent'));
  });
}
async function limited(p, ms, signal) {
  if (ms === Infinity && !signal) return p;
  let timer, abort;
  const stopped = new Promise((_, reject) => {
    if (ms !== Infinity) timer = setTimeout(() => reject(new Error(`timed out after ${ms}ms`)), ms);
    signal?.addEventListener('abort', abort = () => reject(signal.reason), { once: true });
  });
  try { return await Promise.race([p, stopped]); } finally { clearTimeout(timer); signal?.removeEventListener('abort', abort); }
}

// ---------------------------------------------------------------- what tests get

const HOOKS = ['before', 'after', 'beforeEach', 'afterEach'];
class SuiteContext {
  #t;
  constructor(t) { this.#t = t; }
  get name() { return this.#t.name; }
  get fullName() { return this.#t.fullName; }
  get filePath() { return this.#t.where.file; }
  get signal() { return this.#t.signal; }
}
const customAsserts = new Map();
class TestContext {
  #t; #assert;
  constructor(t) {
    this.#t = t;
    this.test = (...args) => {
      if (t.planned !== undefined) t.counted++;
      return add(t, 'test', args);
    };
    for (const h of HOOKS) this[h] = (fn, options) => t.hook(h, fn, options);
  }
  get name() { return this.#t.name; }
  get fullName() { return this.#t.fullName; }
  get filePath() { return this.#t.where.file; }
  get signal() { return this.#t.signal; }
  get error() { return this.#t.error ?? null; }
  get passed() { return !!this.#t.finished && !this.#t.error; }
  get attempt() { return 0; }
  get mock() { return this.#t.mock ??= new MockTracker(); }
  /** The functions of `node:assert` that count towards `plan()`, and snapshots. */
  get assert() {
    if (this.#assert) return this.#assert;
    const t = this.#t, assert = require('assert'), all = { snapshot, fileSnapshot };
    for (const name of Object.keys(assert)) if (typeof assert[name] === 'function' && !['AssertionError', 'strict', 'Assert'].includes(name)) all[name] = assert[name];
    for (const [name, f] of customAsserts) all[name] = f;
    for (const [name, f] of Object.entries(all)) all[name] = { [name]: (...args) => { if (t.planned !== undefined) t.counted++; return Reflect.apply(f, this, args); } }[name];
    return this.#assert = all;
  }
  diagnostic(message) { this.#t.diagnostics.push(String(message)); }
  plan(count, { wait: waits = false } = {}) { this.#t.plan(count); this.#t.planWait = waits; }
  skip(message) { this.#t.skipped = message ?? true; }
  todo(message) { this.#t.todo = message ?? true; }
  runOnly(on) { this.#t.runOnlySubtests = !!on; }
  async waitFor(condition, { interval = 50, timeout = 1000 } = {}) {
    if (typeof condition !== 'function') throw invalidArgType('condition', 'function', condition);
    const end = now() + timeout;
    for (;;) {
      let cause;
      try { return await condition(); } catch (e) { cause = e; }
      if (now() >= end) throw new Error('waitFor() timed out', { cause });
      await wait(interval);
    }
  }
}

// ---------------------------------------------------------------- snapshots

const snapshots = new Map();
const setup = { serializers: [(v) => JSON.stringify(v, null, 2)], resolve: (file) => `${file}.snapshot` };
const escaped = (s) => s.replace(/[\\`]|\$\{/g, '\\$&');
const print = (v, serializers = setup.serializers) => String(serializers.reduce((x, f) => f(x), v));
const missing = (what) => codedError(Error, 'ERR_INVALID_STATE', `Invalid state: ${what}. Missing snapshots can be generated by rerunning the command with the --test-update-snapshots flag.`);
function snapshot(value, { serializers } = {}) {
  const file = setup.resolve(this.filePath);
  let s = snapshots.get(file);
  if (!s) {
    const { existsSync, readFileSync } = require('fs');
    s = { known: { __proto__: null }, counts: new Map() };
    if (!settings.updateSnapshots && existsSync(file)) new Function('exports', readFileSync(file, 'utf8'))(s.known);
    snapshots.set(file, s);
  }
  const n = (s.counts.get(this.fullName) ?? 0) + 1, id = `${this.fullName} ${n}`, text = `\n${print(value, serializers)}\n`;
  s.counts.set(this.fullName, n);
  if (settings.updateSnapshots) { s.known[id] = text; s.changed = true; return; }
  if (!(id in s.known)) throw missing(`Snapshot '${id}' not found in '${file}'`);
  require('assert').strictEqual(text, s.known[id]);
}
function fileSnapshot(value, file, { serializers } = {}) {
  const { mkdirSync, readFileSync, writeFileSync } = require('fs'), text = print(value, serializers);
  if (settings.updateSnapshots) { mkdirSync(require('path').dirname(file), { recursive: true }); writeFileSync(file, text); return; }
  let known;
  try { known = readFileSync(file, 'utf8'); } catch { throw missing(`Cannot read snapshot file '${file}'`); }
  require('assert').strictEqual(text, known);
}
function saveSnapshots() {
  for (const [file, s] of snapshots) {
    if (s.changed) require('fs').writeFileSync(file, Object.keys(s.known).sort().map((id) => `exports[\`${escaped(id)}\`] = \`${escaped(s.known[id])}\`;\n`).join('\n'));
  }
}

// ---------------------------------------------------------------- which tests run

const hit = (patterns, t) => patterns.some((p) => p.test(t.name) || p.test(t.fullName.replaceAll(' > ', ' ')));
const above = (t, f) => { for (; t?.parent; t = t.parent) if (f(t)) return true; return false; };
const below = (t, f) => t.subtests.some((s) => f(s) || below(s, f));
function wanted(t) {
  const { patterns, skipPatterns, only } = settings;
  if (skipPatterns.length && hit(skipPatterns, t)) return false;
  const passes = (f) => above(t, f) || (t.kind === 'suite' && below(t, f));
  if (patterns.length && !passes((x) => hit(patterns, x))) return false;
  if (only && !passes((x) => x.only)) return false;
  return !t.parent.runOnlySubtests || t.only;
}

// ---------------------------------------------------------------- the API

let root;
function add(parent, kind, args, more) {
  let [name, options, fn] = args;
  if (typeof name === 'function') { fn = name; name = undefined; options = undefined; }
  else if (name !== null && typeof name === 'object') { fn = options; options = name; name = undefined; }
  else if (typeof options === 'function') { fn = options; options = undefined; }
  options = { ...options, ...more };
  // Without a function there is only the name, often of a test to write.
  if (fn === undefined) fn = noop;
  if (typeof fn !== 'function') throw invalidArgType('fn', 'function', fn);
  name = name === undefined || name === '' ? fn.name || '<anonymous>' : String(name);
  const t = new Test(parent, kind, name, options, fn, location());
  if (kind === 'suite') {
    t.context = new SuiteContext(t);
    if (t.skipped === undefined) {
      try {
        t.built = current.run(t, () => Reflect.apply(fn, t.context, [t.context]));
        // Its tests do not exist before that.
        if (typeof t.built?.then === 'function') t.built = t.built.then(noop, (e) => t.fail(e)); else t.built = undefined;
      } catch (e) { t.fail(e); }
    }
  }
  if (!t.built && !wanted(t)) return Promise.resolve();
  parent.add(t);
  // Within a suite, the suite waits.
  return parent.kind === 'suite' ? Promise.resolve() : t.promise;
}
function rootTest() {
  if (root) return root;
  // Set by the process that runs this file for `--test`.
  if (process._test) configure(JSON.parse(process._test));
  root = createRoot(process._test ? require('internal/test_files').reporter() : printer());
  const blame = (e, type) => {
    // Errors in callbacks belong to the test that made them, as far as that is known.
    const store = current.getStore();
    const t = store && !store.finished ? store : [...root.running].at(-1);
    if (t && t !== root) t.fail(e, type);
    else {
      root.errors++;
      console.error(e);
      process.exitCode = 1;
    }
  };
  process.on('uncaughtException', (e, origin) => blame(e, origin));
  process.on('beforeExit', () => {
    if (root.ended) return;
    if (root.subtests.every((t) => t.finished)) return void end();
    // Nothing can wake them any more.
    setImmediate(noop);
    for (const t of root.running) if (t !== root && !t.subtests.some((s) => !s.finished)) t.cancel(cancelled('Promise resolution is still pending but the event loop has already resolved'));
  });
  process.on('exit', () => {
    if (root.ended) return;
    root.ended = true;
    for (const t of root.running) { t.error ??= cancelled('the process ended before the test did'); t.finish(); }
    root.summarize();
  });
  // Files start before their tests do.
  root.open = false;
  setImmediate(() => { root.open = true; root.pump(); });
  return root;
}
/** Windows keep their app running, so there the end is when no test is left. */
async function endOfApp() {
  if (!process.listenerCount('newww:tests-done')) return;
  const n = root.subtests.length;
  await wait(100);
  if (!root.ended && n === root.subtests.length && root.subtests.every((t) => t.finished)) { await end(); process.emit('newww:tests-done'); }
}
async function end() {
  if (root.ended) return;
  root.ended = true;
  for (const h of root.hooks.after) try { await root.runHook(h, 'after', root); } catch (e) { root.errors++; console.error(e.cause ?? e); }
  if (settings.updateSnapshots) saveSnapshots();
  root.summarize();
}
function createRoot(sink) {
  const r = new Test(null, 'root', '<root>', {}, noop, {});
  const counts = { tests: 0, suites: 0, passed: 0, failed: 0, cancelled: 0, skipped: 0, todo: 0, topLevel: 0 };
  const start = now();
  return Object.assign(r, {
    sink, counts, running: new Set(), errors: 0, numbered: 0,
    context: {},
    count(result, { details, skip, todo }) {
      if (details.type === 'suite') { counts.suites++; if (result === 'fail') r.errors++; return; }
      counts.tests++;
      if (skip !== undefined) counts.skipped++;
      else if (todo !== undefined) counts.todo++;
      else if (result === 'pass') counts.passed++;
      else { counts[details.error?.failureType === 'cancelledByParent' || details.error?.failureType === 'testTimeoutFailure' ? 'cancelled' : 'failed']++; r.errors++; }
      if (r === root && !r.running.size) endOfApp();
    },
    summarize() {
      const duration_ms = Math.round((now() - start) * 1e4) / 1e4, success = !r.errors;
      sink({ type: 'test:plan', data: { __proto__: null, nesting: 0, count: r.numbered || r.subtests.length } });
      for (const [name, n] of [['tests', counts.tests], ['suites', counts.suites], ['pass', counts.passed], ['fail', counts.failed], ['cancelled', counts.cancelled], ['skipped', counts.skipped], ['todo', counts.todo], ['duration_ms', duration_ms]]) sink({ type: 'test:diagnostic', data: { __proto__: null, nesting: 0, message: `${name} ${n}`, level: 'info' } });
      sink({ type: 'test:summary', data: { __proto__: null, success, counts, duration_ms } });
      if (!success) process.exitCode = 1;
    },
  });
}
/** Reports of a file that runs on its own go to the terminal. */
function printer() {
  const { Spec } = require('internal/test_reporters'), spec = new Spec(), { stdout } = process, write = stdout.write.bind(stdout);
  return (e) => {
    const s = spec.format(e) + (e.type === 'test:summary' ? spec.end() : '');
    if (s) write(s);
  };
}
/** From the command line of `--test`; patterns arrive as [source, flags]. */
function configure({ patterns = [], skipPatterns = [], ...o }) {
  Object.assign(settings, o, { patterns: patterns.map((p) => new RegExp(...p)), skipPatterns: skipPatterns.map((p) => new RegExp(...p)) });
  settings.timeout ??= Infinity;
}

const here = () => { const t = current.getStore(); return t && !t.finished ? t : rootTest(); };
function api(kind) {
  const make = (more) => (...args) => add(here(), kind, args, more);
  const f = make();
  return Object.assign(f, { skip: make({ skip: true }), todo: make({ todo: true }), only: make({ only: true }) });
}
const test = api('test'), suite = api('suite');
Object.defineProperties(test, { name: { value: 'test' } });
Object.assign(test, {
  test, it: test, suite, describe: suite,
  ...Object.fromEntries(HOOKS.map((h) => [h, (fn, options) => here().hook(h, fn, options)])),
  assert: { register(name, fn) { if (typeof fn !== 'function') throw invalidArgType('fn', 'function', fn); customAsserts.set(String(name), fn); } },
  snapshot: { setDefaultSnapshotSerializers(list) { setup.serializers = [...list]; }, setResolveSnapshotPath(f) { setup.resolve = f; } },
  run: (options) => require('internal/test_files').run(options),
});
test.mock = new MockTracker();
module.exports = { test, Test, createRoot, failure, configure, settings, location };
