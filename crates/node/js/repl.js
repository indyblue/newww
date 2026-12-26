'use strict';
// A console: reads code, evaluates it and prints the result.
const process = require('process');
const vm = require('vm');
const { Interface } = require('readline');
const { inspect } = require('internal/inspect');
const { codedError, invalidArgType } = require('internal/errors');
const n = native('repl');

class Recoverable extends SyntaxError {
  constructor(err) { super(); this.err = err; }
}
const REPL_MODE_SLOPPY = Symbol('repl-sloppy'), REPL_MODE_STRICT = Symbol('repl-strict');
const writer = Object.assign((v) => inspect(v, writer.options), { options: { ...inspect.defaultOptions, showProxy: true } });
/** Makes the modules of Node variables, as `node -e` does too. They load at first use. */
function defineModules(context) {
  for (const name of builtinModules) {
    if (name.includes('/') || name.startsWith('node:') || name in context) continue;
    const set = (value) => Object.defineProperty(context, name, { value, writable: true, configurable: true });
    Object.defineProperty(context, name, { configurable: true, get: () => { const m = require(name); set(m); return m; }, set });
  }
}
const builtinModules = require('module').builtinModules.filter((m) => !m.startsWith('_') && !m.startsWith('newww') && !m.startsWith('electron') && !m.startsWith('@'));
const KEYWORDS = 'async await break case catch class const continue debugger default delete do else export extends false finally for function if import in instanceof let new null return static super switch this throw true try typeof undefined var void while with yield'.split(' ');

/** Keys of an object and what it inherits, those that code can use after a dot. */
function keysOf(o) {
  const keys = new Set();
  for (let depth = 0; o != null && depth < 20; depth++, o = Object.getPrototypeOf(o)) for (const k of Object.getOwnPropertyNames(o)) if (/^[A-Za-z_$][\w$]*$/.test(k)) keys.add(k);
  return [...keys];
}

class REPLServer extends Interface {
  #prompt; #buffer = ''; #lines = []; #busy = false; #eval; #writer; #editor; #save; #interrupt;
  commands = { __proto__: null };
  constructor(prompt, input, evaluate, useGlobal, ignoreUndefined, replMode) {
    const o = prompt !== null && typeof prompt === 'object' ? prompt : { prompt, input, output: input, eval: evaluate, useGlobal, ignoreUndefined, replMode };
    const output = o.output ?? o.input ?? process.stdout, terminal = o.terminal ?? !!output.isTTY;
    super({ input: o.input ?? process.stdin, output, terminal, historySize: o.historySize ?? 1000, prompt: o.prompt ?? '> ', completer: o.completer ?? ((line, cb) => this.complete(line, cb)) });
    this.#prompt = super.getPrompt();
    this.useColors = o.useColors ?? (terminal && (typeof output.hasColors === 'function' ? output.hasColors() : true));
    this.useGlobal = !!o.useGlobal;
    this.ignoreUndefined = !!o.ignoreUndefined;
    this.replMode = o.replMode ?? REPL_MODE_SLOPPY;
    this.editorMode = false;
    this.#eval = o.eval ?? ((...args) => this.#run(...args));
    this.eval = this.#eval;
    this.#writer = o.writer ?? ((v) => inspect(v, { ...writer.options, colors: this.useColors }));
    this.writer = this.#writer;
    this.#newContext();
    this.#defaultCommands();
    this.on('line', (line) => { this.#lines.push(line); this.#next(); });
    let pressed = false;
    this.on('SIGINT', () => {
      if (this.#interrupt) return this.#interrupt();
      const empty = !this.line && !this.#buffer && !this.editorMode;
      if (empty && pressed) return this.close();
      pressed = empty;
      this.#endEditor();
      this.clearBufferedCommand();
      this.output.write(empty ? '\n(To exit, press Ctrl+C again or Ctrl+D or type .exit)\n' : '\n');
      this.line = '';
      this.displayPrompt();
    });
    this.on('line', () => { pressed = false; });
    this.on('close', () => { this.#save?.(); if (this.#busy) this.once('idle', () => this.emit('exit')); else process.nextTick(() => this.emit('exit')); });
  }

  // ---------------------------------------------------------------- context

  #newContext() {
    if (this.useGlobal) this.context = globalThis;
    else {
      const context = vm.createContext();
      for (const k of Object.getOwnPropertyNames(globalThis)) if (vm.runInContext(`typeof ${JSON.stringify(k)}`, context) && !vm.runInContext(`${JSON.stringify(k)} in globalThis`, context)) Object.defineProperty(context, k, { ...Object.getOwnPropertyDescriptor(globalThis, k), configurable: true });
      context.global = context;
      this.context = context;
    }
    const { createRequire } = require('module'), value = (v) => ({ value: v, writable: true, configurable: true });
    const Module = require('module'), module = Object.assign(new Module('<repl>'), { paths: Module._nodeModulePaths(process.cwd()) });
    Object.defineProperties(this.context, { require: value(createRequire(`${process.cwd()}/<repl>`)), module: value(module), exports: value(module.exports) });
    defineModules(this.context);
    for (const [name, key] of [['_', 'last'], ['_error', 'lastError']]) {
      this[key] = undefined;
      let own = true;
      Object.defineProperty(this.context, name, {
        configurable: true, get: () => this[key],
        set: (v) => { if (own) this.output.write(`Expression assignment to ${name} now disabled.\n`); own = false; this[key] = v; this[`_keep_${key}`] = true; },
      });
    }
  }
  createContext() { this.#newContext(); return this.context; }
  resetContext() { this.#newContext(); this.emit('reset', this.context); }

  // ---------------------------------------------------------------- evaluating

  async #run(code, context, file, cb) {
    let r;
    try {
      const strict = this.replMode === REPL_MODE_STRICT ? "'use strict';" : '';
      let source = code.replace(/\n$/, '');
      // `{ a: 1 }` is meant as an object.
      if (/^\s*\{/.test(source) && !/;\s*$/.test(source)) try { if (!n.isIncomplete(`(${source}\n)`)) source = `(${source}\n)`; } catch { /* A block. */ }
      if (n.isIncomplete(source)) return cb(new Recoverable(new SyntaxError('Unexpected end of input')));
      const run = (s) => {
        // Otherwise Ctrl+C could not end a loop that never does.
        const raw = this.terminal && this.input.isRaw;
        if (raw) this.input.setRawMode(false);
        try { return this.useGlobal ? vm.runInThisContext(strict + s, file) : vm.runInContext(strict + s, context, file); } finally { if (raw && !this.closed) this.input.setRawMode(true); }
      };
      const wrapped = n.withAwait(source);
      if (!wrapped) r = run(source);
      else {
        const stopped = new Promise((_, reject) => { this.#interrupt = () => reject(codedError(Error, 'ERR_SCRIPT_EXECUTION_INTERRUPTED', 'Script execution was interrupted by `SIGINT`')); });
        try { r = await Promise.race([run(wrapped), stopped]); } finally { this.#interrupt = undefined; }
      }
    } catch (e) { return cb(e); }
    cb(null, r);
  }
  /** One line after the other, as each may take its time. */
  async #next() {
    if (this.#busy) return;
    this.#busy = true;
    while (this.#lines.length) await this.#line(this.#lines.shift());
    this.#busy = false;
    this.emit('idle');
  }
  async #line(line) {
    if (this.editorMode) { this.#editor.push(line); return; }
    const command = /^\s*\.(\w+)(?:\s+(.*?))?\s*$/.exec(line);
    if (command && !this.#isCode(line)) {
      const c = this.commands[command[1]];
      if (c) return c.action.call(this, command[2] ?? '');
      if (!this.#buffer) { this.output.write('Invalid REPL keyword\n'); return this.displayPrompt(); }
    }
    this.#buffer += `${line}\n`;
    await this.#evaluate();
  }
  /** `.5` and the like, or a method call that goes on from the line before. */
  #isCode(line) { return /^\s*\.\d/.test(line) || (!!this.#buffer && !/^\s*\.(break|clear|exit|help|load|save|editor)\b/.test(line)); }
  async #evaluate() {
    const code = this.#buffer;
    if (!code.trim()) { this.#buffer = ''; return this.displayPrompt(); }

    const [error, value] = await new Promise((resolve) => {
      try { Promise.resolve(Reflect.apply(this.#eval, this, [code, this.context, 'REPL', (e, v) => resolve([e, v])])).catch((e) => resolve([e])); } catch (e) { resolve([e]); }
    });
    if (error instanceof Recoverable) { if (!this.closed) return this.displayPrompt(); return this.#print(error.err); }
    this.#buffer = '';
    if (error !== null && error !== undefined) this.#print(error);
    else {
      if (!this._keep_last) this.last = value;
      if (value !== undefined || !this.ignoreUndefined) this.output.write(`${this.#writer(value)}\n`);
    }
    this.displayPrompt();
  }
  #print(e) {
    if (!this._keep_lastError) this.lastError = e;
    let text = this.#writer(e);
    // Frames of the console itself tell nothing.
    if (typeof e?.stack === 'string') text = text.split('\n').filter((l) => !/^(?:\x1b\[\d+m)*\s+at .*(node:(repl|vm|readline|events|internal|stream|async_hooks)\b|<parse>)/.test(l)).join('\n');
    this.output.write(`Uncaught ${text}\n`);
  }
  /** For errors outside of what was typed, as in callbacks. */
  _report(e) { this.output.write('\n'); this.#print(e); this.displayPrompt(true); }

  // ---------------------------------------------------------------- the prompt

  displayPrompt(keep) {
    if (this.closed || this.editorMode) return;
    super.setPrompt(this.#buffer ? '... ' : this.#prompt);
    this.prompt(keep);
  }
  setPrompt(prompt) { this.#prompt = String(prompt); super.setPrompt(this.#prompt); }
  getPrompt() { return this.#prompt; }
  clearBufferedCommand() { this.#buffer = ''; }
  setupHistory(file, cb = () => {}) {
    const fs = require('fs');
    if (typeof file === 'object') { cb = file.onHistoryFileLoaded ?? cb; file = file.filePath; }
    if (!file) return void process.nextTick(cb, null, this);
    fs.readFile(file, 'utf8', (e, text) => {
      if (e && e.code !== 'ENOENT') return cb(null, this);
      this.history = [...this.history, ...(text ?? '').split('\n').filter(Boolean)].slice(0, this.historySize);
      this.#save = () => { try { fs.mkdirSync(require('path').dirname(file), { recursive: true }); fs.writeFileSync(file, `${this.history.join('\n')}\n`, { mode: 0o600 }); } catch { /* Then there is no history next time. */ } };
      cb(null, this);
    });
  }
  complete(line, cb) {
    const done = (hits, base) => cb(null, [[...new Set(hits)].filter((h) => h.startsWith(base)).sort(), base]);
    const command = /^\s*\.(\w*)$/.exec(line);
    if (command && !this.#buffer) return done(Object.keys(this.commands), command[1]);
    const module = /\b(?:require|import)\s*\(\s*['"]([^'"]*)$/.exec(line);
    if (module) return done([...builtinModules, ...builtinModules.filter((m) => !m.startsWith('node:')).map((m) => `node:${m}`)], module[1]);
    const [, object, base] = /(?:^|[^\w$.])((?:[A-Za-z_$][\w$]*(?:\?*\.[A-Za-z_$][\w$]*)*)(?=\??\.[\w$]*$))?\??\.?([\w$]*)$/.exec(line) ?? [];
    if (object) {
      let v;
      try { v = this.useGlobal ? vm.runInThisContext(object) : vm.runInContext(object, this.context); } catch { return cb(null, [[], base]); }
      return done(v == null ? [] : keysOf(Object(v)), base);
    }
    if (!base) return cb(null, [[], '']);
    done([...keysOf(this.context), ...(this.useGlobal ? n.lexicals() : keysOf(vm.runInContext('globalThis', this.context))), ...KEYWORDS], base);
  }

  // ---------------------------------------------------------------- commands

  defineCommand(name, command) {
    if (typeof command === 'function') command = { action: command };
    else if (typeof command?.action !== 'function') throw invalidArgType('cmd.action', 'Function', command?.action);
    this.commands[name] = command;
  }
  #endEditor() { this.editorMode = false; this.#editor = []; }
  #defaultCommands() {
    const say = (s) => { this.output.write(s); this.displayPrompt(); };
    const all = {
      break: ['Sometimes you get stuck, this gets you out', () => { this.clearBufferedCommand(); this.displayPrompt(); }],
      clear: [this.useGlobal ? 'Alias for .break' : 'Break, and also clear the local context', () => {
        this.clearBufferedCommand();
        if (!this.useGlobal) { this.output.write('Clearing context...\n'); this.resetContext(); }
        this.displayPrompt();
      }],
      editor: ['Enter editor mode', () => {
        this.output.write('// Entering editor mode (Ctrl+D to finish, Ctrl+C to cancel)\n');
        this.#editor = [];
        this.editorMode = true;
      }],
      exit: ['Exit the REPL', () => this.close()],
      help: ['Print this help message', () => {
        const names = Object.keys(this.commands).sort(), width = Math.max(...names.map((x) => x.length)) + 3;
        say(`${names.map((x) => `.${x.padEnd(width)}${this.commands[x].help ?? ''}`).join('\n')}\n\nPress Ctrl+C to abort current expression, Ctrl+D to exit the REPL\n`);
      }],
      load: ['Load JS from a file into the REPL session', async (file) => {
        let text;
        try { text = require('fs').readFileSync(file, 'utf8'); } catch { return say(`Failed to load: ${file}\n`); }
        this.#buffer = text;
        await this.#evaluate();
      }],
      save: ['Save all evaluated commands in this REPL session to a file', (file) => {
        try { require('fs').writeFileSync(file, `${this.history.filter((l) => !/^\s*\.\w+/.test(l)).reverse().join('\n')}\n`); } catch { return say(`Failed to save: ${file}\n`); }
        say(`Session saved to: ${file}\n`);
      }],
    };
    for (const [name, [help, action]] of Object.entries(all)) this.defineCommand(name, { help, action });
  }
  /** Ctrl+D at an empty line: the end, or the end of what is in the editor. */
  close() {
    if (!this.editorMode) return super.close();
    const code = [...this.#editor, this.line].join('\n');
    this.#endEditor();
    this.output.write('\n');
    this.line = '';
    this.#buffer = `${code}\n`;
    this.#evaluate();
  }
}
const start = (...args) => { const r = new REPLServer(...args); r.displayPrompt(); return r; };

/** `newww` without arguments. */
async function main() {
  const { stdout, env } = process, path = require('path');
  // Closing the last window does not end this.
  Object.defineProperty(process, '_repl', { value: true });
  const state = env.XDG_STATE_HOME || path.join(require('os').homedir(), '.local/state');
  stdout.write(`Welcome to newww v${process.versions.newww}.\nType ".help" for more information.\n`);
  const r = new REPLServer({ useGlobal: true });
  await new Promise((resolve) => r.setupHistory(env.NODE_REPL_HISTORY ?? path.join(state, 'newww/repl_history'), resolve));
  process.on('uncaughtException', (e) => r._report(e));
  r.on('exit', () => process.exit());
  r.displayPrompt();
}
/** A script from a pipe. */
function run(code) {
  const Module = require('module'), module = Object.assign(new Module('[stdin]'), { paths: Module._nodeModulePaths(process.cwd()) });
  Object.assign(globalThis, { require: Module.createRequire(`${process.cwd()}/[stdin]`), module, exports: module.exports, __filename: '[stdin]', __dirname: '.' });
  vm.runInThisContext(code, '[stdin]');
}

module.exports = {
  start, REPLServer, Recoverable, writer, REPL_MODE_SLOPPY, REPL_MODE_STRICT, builtinModules,
};
/** `node` without a script. */
function open() {
  if (process.stdin.isTTY) main();
  else run(require('fs').readFileSync(0, 'utf8'));
}
Object.defineProperties(module.exports, { _defineModules: { value: defineModules }, _main: { value: main }, _run: { value: run }, _start: { value: open } });
