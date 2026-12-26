'use strict';
const process = require('process');
const EventEmitter = require('events');
const { StringDecoder } = require('string_decoder');
const { codedError, checkFunction, checkSignal, AbortError, invalidArgValue } = require('internal/errors');
const { getStringWidth } = require('internal/inspect');
const CSI = '\x1b[';
const put = (stream, s, cb) => { if (stream == null || !s) { if (typeof cb === 'function') process.nextTick(cb, null); return true; } return stream.write(s, cb); };
const cursorTo = (stream, x, y, cb) => {
  if (typeof y === 'function') { cb = y; y = undefined; }
  if (Number.isNaN(x)) throw invalidArgValue('x', x);
  return put(stream, typeof y === 'number' ? `${CSI}${y + 1};${x + 1}H` : `${CSI}${x + 1}G`, cb);
};
const moveCursor = (stream, dx, dy, cb) => put(stream, (dx < 0 ? `${CSI}${-dx}D` : dx > 0 ? `${CSI}${dx}C` : '') + (dy < 0 ? `${CSI}${-dy}A` : dy > 0 ? `${CSI}${dy}B` : ''), cb);
const clearLine = (stream, dir, cb) => put(stream, dir < 0 ? `${CSI}1K` : dir > 0 ? `${CSI}0K` : `${CSI}2K`, cb);
const clearScreenDown = (stream, cb) => put(stream, `${CSI}0J`, cb);

// ---------------------------------------------------------------- keys

const NAMES = { A: 'up', B: 'down', C: 'right', D: 'left', E: 'clear', F: 'end', H: 'home', P: 'f1', Q: 'f2', R: 'f3', S: 'f4', Z: 'tab', '1~': 'home', '2~': 'insert', '3~': 'delete', '4~': 'end', '5~': 'pageup', '6~': 'pagedown', '7~': 'home', '8~': 'end', '11~': 'f1', '12~': 'f2', '13~': 'f3', '14~': 'f4', '15~': 'f5', '17~': 'f6', '18~': 'f7', '19~': 'f8', '20~': 'f9', '21~': 'f10', '23~': 'f11', '24~': 'f12', '200~': 'paste-start', '201~': 'paste-end' };
/** Splits terminal input into keys: [text, { sequence, name, ctrl, meta, shift }]. */
function* parseKeys(s) {
  for (let i = 0; i < s.length;) {
    const key = { sequence: '', name: undefined, ctrl: false, meta: false, shift: false };
    const m = /^\x1b*\x1b(?:\[\[?|O)(\d*)(?:;(\d+))?([~A-Za-z^$])/.exec(s.slice(i));
    if (m) {
      const mod = (m[2] ?? (m[3] !== '~' && m[1] > 1 ? m[1] : 1)) - 1;
      key.sequence = m[0];
      key.name = NAMES[m[3] === '~' || /[\^$]/.test(m[3]) ? `${m[1]}~` : m[3]] ?? 'undefined';
      Object.assign(key, { shift: !!(mod & 1) || m[3] === 'Z', meta: !!(mod & 2) || m[0].startsWith('\x1b\x1b'), ctrl: !!(mod & 4), code: m[0].slice(1) });
      i += m[0].length;
      yield [undefined, key];
      continue;
    }
    let c = String.fromCodePoint(s.codePointAt(i));
    if (c === '\x1b' && i + 1 < s.length) { key.meta = true; i++; key.sequence = c; c = String.fromCodePoint(s.codePointAt(i)); }
    i += c.length;
    key.sequence += c;
    const code = c.charCodeAt(0);
    if (c === '\r') key.name = 'return';
    else if (c === '\n') key.name = 'enter';
    else if (c === '\t') key.name = 'tab';
    else if (c === '\b' || c === '\x7f') key.name = 'backspace';
    else if (c === '\x1b') key.name = 'escape';
    else if (c === ' ') key.name = 'space';
    else if (code <= 26) { key.name = String.fromCharCode(code + 96); key.ctrl = true; }
    else if (/^[0-9A-Za-z]$/.test(c)) { key.name = c.toLowerCase(); key.shift = /[A-Z]/.test(c); }
    yield [key.name === 'escape' || key.meta ? undefined : c, key];
  }
}
const kKeys = Symbol('keypress');
function emitKeypressEvents(stream) {
  if (stream[kKeys]) return;
  const decoder = stream[kKeys] = new StringDecoder('utf8');
  const onData = (d) => {
    if (stream.listenerCount('keypress') === 0) { stream.removeListener('data', onData); stream.on('newListener', onNew); return; }
    for (const [s, key] of parseKeys(typeof d === 'string' ? d : decoder.write(d))) stream.emit('keypress', s, key);
  };
  const onNew = (ev) => { if (ev === 'keypress') { stream.on('data', onData); stream.removeListener('newListener', onNew); } };
  if (stream.listenerCount('keypress') > 0) stream.on('data', onData); else stream.on('newListener', onNew);
}

// ---------------------------------------------------------------- interface

class Interface extends EventEmitter {
  #decoder = new StringDecoder('utf8'); #rest = ''; #sawCR = false; #question = null; #prompt; #onEnd; #onData; #onKey; #savedLine = ''; #at = -1;
  constructor(input, output, completer, terminal) {
    super();
    const o = input?.input ? input : { input, output, completer, terminal };
    this.input = o.input;
    this.output = o.output;
    this.terminal = !!(o.terminal ?? o.output?.isTTY);
    this.completer = o.completer;
    this.crlfDelay = o.crlfDelay ? Math.max(100, o.crlfDelay) : 100;
    this.history = o.history?.slice() ?? [];
    this.historySize = o.historySize ?? 30;
    this.#prompt = o.prompt ?? '> ';
    this.line = '';
    this.cursor = 0;
    this.closed = false;
    this.paused = false;
    checkSignal(o.signal);
    if (o.signal?.aborted) process.nextTick(() => this.close());
    else o.signal?.addEventListener('abort', () => this.close(), { once: true });
    this.#onEnd = () => { this.#flush(); this.close(); };
    this.input.on('error', (e) => this.emit('error', e));
    if (this.terminal) {
      emitKeypressEvents(this.input);
      this.#onKey = (s, key) => this._ttyWrite(s, key);
      this.input.on('keypress', this.#onKey);
      this.input.setRawMode?.(true);
    } else {
      this.#onData = (d) => this.#data(typeof d === 'string' ? d : this.#decoder.write(d));
      this.input.on('data', this.#onData);
    }
    this.input.on('end', this.#onEnd);
    this.input.resume();
  }
  #data(s) {
    if (this.#sawCR && s.startsWith('\n')) s = s.slice(1);
    if (!s) return;
    this.#sawCR = s.endsWith('\r');
    const lines = (this.#rest + s).split(/\r\n|\n|\r|\u2028|\u2029/);
    this.#rest = lines.pop();
    for (const l of lines) this.#onLine(l);
  }
  #flush() { const s = this.#rest + this.#decoder.end(); this.#rest = ''; if (s) this.#onLine(s); }
  #onLine(line) {
    if (this.#question) { const q = this.#question; this.#question = null; this.#prompt = q.prompt; q.cb(line); } else this.emit('line', line);
  }
  // Not documented, but packages call these or put their own in place, as to hide a password.
  _writeToOutput(s) { this.output?.write(s); }
  clearLine() { this._writeToOutput('\r\n'); this.line = ''; this.cursor = 0; }
  _ttyWrite(s, key) {
    const { name, ctrl, meta } = key, set = (line, cursor) => { this.line = line; this.cursor = cursor; this._refreshLine(); };
    const before = this.line.slice(0, this.cursor), after = this.line.slice(this.cursor);
    if (ctrl && name === 'c') { if (this.listenerCount('SIGINT') > 0) this.emit('SIGINT'); else { this.close(); process.kill(process.pid, 'SIGINT'); } return; }
    if (ctrl && name === 'd') { if (!this.line) this.close(); else set(before + after.slice(1), this.cursor); return; }
    if (name === 'return' || name === 'enter') {
      const { line } = this;
      this._writeToOutput('\r\n');
      if (line && this.historySize && this.history[0] !== line) { this.history.unshift(line); this.history.splice(this.historySize); this.emit('history', this.history); }
      this.line = ''; this.cursor = 0; this.#at = -1;
      this.#onLine(line);
      return;
    }
    // The word before the cursor and the one after it.
    const back = /(?:[^\w\s]+|\w+)?\s*$/.exec(before)[0].length, ahead = /^(?:\s+|[^\w\s]+|\w+)?\s*/.exec(after)[0].length;
    if (name === 'backspace' || (ctrl && name === 'h')) { if (before) { const n = meta ? back : [...before].at(-1).length; set(before.slice(0, -n) + after, this.cursor - n); } }
    else if (((ctrl || meta) && name === 'left') || (meta && name === 'b')) set(this.line, this.cursor - back);
    else if (((ctrl || meta) && name === 'right') || (meta && name === 'f')) set(this.line, this.cursor + ahead);
    else if (meta && (name === 'd' || name === 'delete')) set(before + after.slice(ahead), this.cursor);
    else if (name === 'delete') set(before + after.slice(1), this.cursor);
    else if (name === 'home' || (ctrl && name === 'a')) set(this.line, 0);
    else if (name === 'end' || (ctrl && name === 'e')) set(this.line, this.line.length);
    else if (name === 'left' || (ctrl && name === 'b')) set(this.line, this.cursor - ([...before].at(-1)?.length ?? 0));
    else if (name === 'right' || (ctrl && name === 'f')) set(this.line, this.cursor + ([...after][0]?.length ?? 0));
    else if (ctrl && name === 'u') set(after, 0);
    else if (ctrl && name === 'k') set(before, this.cursor);
    else if (ctrl && name === 'w') set(before.slice(0, before.length - back) + after, this.cursor - back);
    else if (ctrl && name === 'l') { cursorTo(this.output, 0, 0); clearScreenDown(this.output); this._refreshLine(); }
    else if (name === 'up' || name === 'down') {
      const to = this.#at + (name === 'up' ? 1 : -1);
      if (to < -1 || to >= this.history.length) return;
      if (this.#at === -1) this.#savedLine = this.line;
      this.#at = to;
      const l = to === -1 ? this.#savedLine : this.history[to];
      set(l, l.length);
    } else if (name === 'tab' && this.completer) this.#complete(before, after);
    else if (s && !ctrl && !meta) set(before + s + after, this.cursor + s.length);
  }
  #complete(before, after) {
    const done = (e, r) => {
      if (e || !r?.[0]?.length) return;
      const [hits, base] = r;
      let common = hits[0];
      for (const h of hits) while (!h.startsWith(common)) common = common.slice(0, -1);
      if (hits.length > 1 && common.length <= base.length) this.output.write(`\r\n${hits.join('  ')}\r\n`);
      const add = common.slice(base.length);
      this.line = before + add + after;
      this.cursor += add.length;
      this._refreshLine();
    };
    if (this.completer.length === 2) this.completer(before, done);
    else Promise.resolve(this.completer(before)).then((r) => done(null, r), done);
  }
  _refreshLine() {
    if (!this.terminal) return;
    cursorTo(this.output, 0);
    this._writeToOutput(this.#prompt + this.line);
    clearLine(this.output, 1);
    cursorTo(this.output, getStringWidth(this.#prompt + this.line.slice(0, this.cursor)));
  }
  setPrompt(p) { this.#prompt = p; }
  getPrompt() { return this.#prompt; }
  prompt(keep) {
    if (this.paused) this.resume();
    if (this.terminal) { if (!keep) this.cursor = 0; this._refreshLine(); } else this.output?.write(this.#prompt);
  }
  question(text, options, cb) {
    if (typeof options === 'function') { cb = options; options = {}; }
    checkFunction(cb);
    if (this.closed) throw codedError(Error, 'ERR_USE_AFTER_CLOSE', 'readline was closed');
    const { signal } = options ?? {};
    if (signal?.aborted) return;
    if (this.#question) { this.prompt(); return; }
    const q = this.#question = { cb, prompt: this.#prompt };
    signal?.addEventListener('abort', () => { if (this.#question === q) { this.#question = null; this.#prompt = q.prompt; } }, { once: true });
    this.#prompt = text;
    this.prompt();
  }
  write(s, key) {
    if (this.closed) throw codedError(Error, 'ERR_USE_AFTER_CLOSE', 'readline was closed');
    if (this.paused) this.resume();
    if (this.terminal) { if (key) this._ttyWrite(s, key); else for (const [c, k] of parseKeys(s)) this._ttyWrite(c, k); } else this.#data(String(s));
  }
  pause() { if (!this.paused) { this.input.pause(); this.paused = true; this.emit('pause'); } return this; }
  resume() { if (this.paused) { this.input.resume(); this.paused = false; this.emit('resume'); } return this; }
  close() {
    if (this.closed) return;
    this.pause();
    if (this.#onKey) { this.input.removeListener('keypress', this.#onKey); this.input.setRawMode?.(false); }
    if (this.#onData) this.input.removeListener('data', this.#onData);
    this.input.removeListener('end', this.#onEnd);
    this.closed = true;
    this.emit('close');
  }
  getCursorPos() { const cols = this.output?.columns ?? Infinity, w = getStringWidth(this.#prompt + this.line.slice(0, this.cursor)); return { rows: Math.floor(w / cols) || 0, cols: cols === Infinity ? w : w % cols }; }
  [Symbol.dispose]() { this.close(); }
}
function lines(rl) {
  const it = EventEmitter.on(rl, 'line', { close: ['close'], highWaterMark: 1024 });
  return { next: async () => { const { value, done } = await it.next(); return { value: value?.[0], done }; }, return() { rl.close(); return it.return(); }, [Symbol.asyncIterator]() { return this; } };
}
const kLines = Symbol('kLines');
Interface.prototype[Symbol.asyncIterator] = function () { return this[kLines] ??= lines(this); };
Object.defineProperty(Interface.prototype.question, Symbol.for('nodejs.util.promisify.custom'), {
  value: function question(text, { signal } = {}) {
    return new Promise((resolve, reject) => {
      const fail = () => reject(new AbortError(undefined, { cause: signal.reason }));
      if (signal?.aborted) { fail(); return; }
      signal?.addEventListener('abort', fail, { once: true });
      this.question(text, { signal }, (a) => { signal?.removeEventListener('abort', fail); resolve(a); });
    });
  },
});
/** Callable without `new`, as old code does. */
const Callable = new Proxy(Interface, { apply: (_, __, args) => new Interface(...args) });
module.exports = { Interface: Callable, createInterface: (...args) => new Interface(...args), cursorTo, moveCursor, clearLine, clearScreenDown, emitKeypressEvents };
Object.defineProperty(module.exports, 'promises', { enumerable: true, configurable: true, get: () => require('readline/promises') });
