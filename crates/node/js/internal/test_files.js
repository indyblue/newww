'use strict';
// `newww --test`: every file runs in a process of its own, which sends its events along its output.
const process = require('process');
const path = require('path');
const fs = require('fs');
const { spawn } = require('child_process');
const { Readable, PassThrough } = require('stream');
const { invalidArgType } = require('internal/errors');
const runner = require('internal/test_runner');

// No JSON contains these, and hardly any output does.
const START = '\x1f\x02', END = '\x03\x1f';

// ---------------------------------------------------------------- errors across processes

const pack = (e) => {
  if (e === null || typeof e !== 'object') return { value: e === undefined ? 'undefined' : e };
  const { name, message, stack, code, failureType, operator, cause } = e, { inspect } = require('util');
  const o = { name, message, stack, code, failureType, operator };
  if (cause !== undefined) o.cause = pack(cause);
  if (operator) Object.assign(o, { actual: inspect(e.actual), expected: inspect(e.expected) });
  o.text = failureType ? undefined : inspect(e);
  return o;
};
const unpack = (o) => {
  if ('value' in o) return o.value;
  const e = new Error(o.message);
  for (const [k, v] of Object.entries(o)) if (v !== undefined && k !== 'text') Object.defineProperty(e, k, { value: k === 'cause' ? unpack(v) : v, configurable: true, writable: true, enumerable: k === 'code' || k === 'failureType' });
  if (o.text) Object.defineProperty(e, Symbol.for('nodejs.util.inspect.custom'), { value: () => o.text });
  return e;
};

/** In a test file's process. */
function reporter() {
  const { stdout } = process, write = stdout.write.bind(stdout);
  return (event) => write(START + JSON.stringify(event, (_, v) => (v instanceof Error ? pack(v) : v)) + END);
}
/** Splits a file's output into events and what the tests printed. */
function reader(onEvent, onText) {
  const decoder = new TextDecoder();
  let rest = '';
  return (chunk) => {
    rest += decoder.decode(chunk, { stream: true });
    for (;;) {
      const from = rest.indexOf(START), to = from < 0 ? -1 : rest.indexOf(END, from);
      if (from < 0) { if (rest && !rest.endsWith(START[0])) { onText(rest); rest = ''; } return; }
      if (from > 0) onText(rest.slice(0, from));
      if (to < 0) { rest = rest.slice(from); return; }
      const event = JSON.parse(rest.slice(from + START.length, to));
      if (event.data.details?.error) event.data.details.error = unpack(event.data.details.error);
      onEvent(event);
      rest = rest.slice(to + END.length);
    }
  };
}

// ---------------------------------------------------------------- running files

const { hasTypeScript } = native('modules');
/** Test files below `cwd`, or those that match. */
function find(globs, cwd = process.cwd()) {
  const js = `{js,mjs,cjs${hasTypeScript() ? ',ts,mts,cts' : ''}}`;
  const own = !globs?.length;
  if (own) globs = [`**/{test,test-*,*.test,*-test,*_test}.${js}`, `**/test/**/*.${js}`];
  const files = new Set();
  for (const g of globs) {
    const whole = path.resolve(cwd, g);
    if (!own && fs.existsSync(whole) && fs.statSync(whole).isFile()) files.add(whole);
    else for (const f of require('internal/glob').globSync(g, { cwd, exclude: (p) => p.split('/').includes('node_modules') })) if (fs.statSync(path.resolve(cwd, f)).isFile()) files.add(path.resolve(cwd, f));
  }
  return [...files].sort();
}

/** The events of a run: as a stream of objects, and by name. */
class TestsStream extends Readable {
  constructor() { super({ objectMode: true, read() {}, highWaterMark: 2 ** 30 }); }
  _send(e) { this.push(e); this.emit(e.type, e.data); }
}

function run(options = {}) {
  if (options === null || typeof options !== 'object') throw invalidArgType('options', 'Object', options);
  const { files, globPatterns, cwd = process.cwd(), concurrency = false, timeout, signal, setup, only, testNamePatterns = [], testSkipPatterns = [], updateSnapshots, argv = [], execArgv = process.versions.electron ? ['--headless'] : [] } = options;
  if (files !== undefined && !Array.isArray(files)) throw invalidArgType('options.files', 'Array', files);
  const regexps = (list) => [list].flat().map((p) => { p = p instanceof RegExp ? p : /^\/(.*)\/([a-z]*)$/.exec(p) ? new RegExp(...p.slice(1).split(/\/(?=[a-z]*$)/)) : new RegExp(p); return [p.source, p.flags]; });
  const child = JSON.stringify({ only: !!only, timeout: timeout === Infinity ? undefined : timeout, patterns: regexps(testNamePatterns), skipPatterns: regexps(testSkipPatterns), updateSnapshots: !!updateSnapshots });
  const stream = new TestsStream();
  const root = runner.createRoot((e) => stream._send(e));
  root.concurrency = concurrency === true ? Math.max(1, require('os').availableParallelism() - 1) : concurrency || 1;
  const all = files?.map((f) => path.resolve(cwd, f)) ?? find(globPatterns, cwd);
  setImmediate(async () => {
    await setup?.(stream);
    for (const file of all) root.add(new FileTest(root, path.relative(process.cwd(), file), { signal }, file, { child, cwd, argv, execArgv }));
    await root.settled();
    root.summarize();
    // The result belongs to the stream, unless this is the command line.
    if (!options.cli) process.exitCode = undefined;
    stream.push(null);
  });
  return stream;
}

class FileTest extends runner.Test {
  #children = 0; #o; #reports = false;
  constructor(root, name, options, file, o) {
    super(root, 'test', name, options, () => {}, { file, line: 1, column: 1 });
    this.#o = o;
    this.fn = () => this.#spawn(file);
  }
  /** Only for files without tests, or which went wrong outside of them. */
  report(type, more) {
    if (type !== 'start' && (!this.#children || this.error)) { this.#reports = true; super.report(type, more); }
  }
  finish() {
    const { count } = this.root;
    this.root.count = (...args) => this.#reports && count(...args);
    super.finish();
    this.root.count = count;
  }
  #spawn(file) {
    const { child, cwd, argv, execArgv } = this.#o, { root } = this;
    const env = { ...process.env, NEWWW_TEST_CHILD: child };
    delete env.ELECTRON_RUN_AS_NODE;
    const p = spawn(process.execPath, [...execArgv, file, ...argv], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'], signal: this.signal });
    let failed = 0;
    const text = (type) => (message) => this.emit({ type, data: { __proto__: null, file, message } });
    const onEvent = (e) => {
      const { data } = e;
      if (e.type === 'test:summary') return;
      if (data.nesting === 0) {
        if (e.type === 'test:plan' || (e.type === 'test:diagnostic' && data.name === undefined)) return;
        if (data.testNumber) { data.testNumber = ++root.numbered; this.#children++; }
      }
      if (e.type === 'test:pass' || e.type === 'test:fail') {
        if (e.type === 'test:fail') failed++;
        root.count(e.type.slice(5), data);
      }
      this.emit(e);
    };
    p.stdout.on('data', reader(onEvent, text('test:stdout')));
    p.stderr.setEncoding('utf8').on('data', text('test:stderr'));
    return new Promise((resolve, reject) => {
      p.on('error', reject);
      p.on('close', (code, signal) => {
        if (code === 0 || (failed && signal === null)) resolve();
        else reject(runner.failure(signal ? `test failed: ${signal}` : 'test failed', 'testCodeFailure'));
      });
    });
  }
}

// ---------------------------------------------------------------- the command line

const HELP = `newww --test [options] [files or patterns]

Runs test files, each in a process of its own: those given, or else *.test.js, *-test.js, *_test.js,
test-*.js, test.js and all in folders named test. Windows that tests open are not shown.

  --test-name-pattern <regexp>       only tests with such names; can be repeated
  --test-skip-pattern <regexp>       leaves tests with such names out
  --test-only                        only tests with the option \`only\`
  --test-concurrency <n>             files at the same time
  --test-timeout <ms>                for each test
  --test-reporter <name or file>     spec, tap, dot, junit or a module; can be repeated
  --test-reporter-destination <to>   stdout, stderr or a file, for each reporter
  --test-update-snapshots            writes the snapshots that tests compare with
  --watch                            runs again when files change
`;
async function load(name) {
  const { reporters } = require('internal/test_reporters');
  if (Object.hasOwn(reporters, name)) return reporters[name];
  const m = await import(name.startsWith('.') || path.isAbsolute(name) ? require('url').pathToFileURL(path.resolve(name)).href : name);
  return m.default?.default ?? m.default;
}
/** `args` follow `--test`. */
async function main(args, execArgv) {
  const values = { 'name-pattern': [], 'skip-pattern': [], reporter: [], 'reporter-destination': [] }, globs = [];
  for (let i = 0; i < args.length; i++) {
    const [, name, value] = /^--(?:experimental-)?(?:test-)?([\w-]+)(?:=(.*))?$/s.exec(args[i]) ?? [];
    if (args[i] === '--') { globs.push(...args.slice(i + 1)); break; }
    if (!name) globs.push(args[i]);
    else if (name === 'help') return void process.stdout.write(HELP);
    else if (['only', 'update-snapshots', 'watch', 'force-exit', 'test'].includes(name)) values[name] = true;
    else if (name in values || ['concurrency', 'timeout', 'isolation'].includes(name)) {
      const v = value ?? args[++i];
      if (Array.isArray(values[name])) values[name].push(v); else values[name] = v;
    } else { console.error(`newww: unknown option ${args[i]}\n\n${HELP}`); process.exitCode = 9; return; }
  }
  const names = values.reporter.length ? values.reporter : ['spec'], to = values['reporter-destination'];
  if (to.length && to.length !== names.length) { console.error('newww: each --test-reporter needs a --test-reporter-destination'); process.exitCode = 9; return; }
  const once = async () => {
    const stream = run({
      cli: true, globPatterns: globs, only: values.only, timeout: values.timeout && +values.timeout, concurrency: values.concurrency ? +values.concurrency : true,
      testNamePatterns: values['name-pattern'], testSkipPatterns: values['skip-pattern'], updateSnapshots: values['update-snapshots'], execArgv,
    });
    const outputs = await Promise.all(names.map(async (name, i) => {
      const make = await load(name), source = stream.pipe(new PassThrough({ objectMode: true, highWaterMark: 2 ** 30 }));
      const isStream = typeof make?.pipe === 'function' || make?.prototype?.pipe || make === require('internal/test_reporters').reporters.spec;
      const out = isStream ? source.pipe(typeof make === 'function' ? new make() : make) : Readable.from(make(source));
      const target = { stdout: process.stdout, stderr: process.stderr }[to[i] ?? 'stdout'] ?? fs.createWriteStream(to[i]);
      out.pipe(target, { end: target !== process.stdout && target !== process.stderr });
      return new Promise((resolve) => out.once('end', resolve));
    }));
    await Promise.all(outputs);
  };
  if (!values.watch) return once();
  let running = false, again = false, timer;
  const go = async () => {
    if (running) { again = true; return; }
    running = true;
    await once();
    process.exitCode = 0;
    running = false;
    if (again) { again = false; go(); }
  };
  fs.watch(process.cwd(), { recursive: true }, (_, file) => {
    if (/(^|\/)(node_modules|\.git)(\/|$)|\.snapshot$/.test(file ?? '')) return;
    clearTimeout(timer);
    timer = setTimeout(go, 100);
  });
  await go();
}
module.exports = { run, main, reporter };
