'use strict';
const readline = require('readline');
const custom = Symbol.for('nodejs.util.promisify.custom');
class Interface extends readline.Interface {
  question(text, options) { return super.question[custom].call({ question: (...a) => super.question(...a) }, text, options); }
}
/** Collects cursor movements until `commit`. */
class Readline {
  #stream; #auto; #todo = [];
  constructor(stream, { autoCommit = false } = {}) { this.#stream = stream; this.#auto = autoCommit; }
  #add(f) { if (this.#auto) f(); else this.#todo.push(f); return this; }
  clearLine(d) { return this.#add(() => readline.clearLine(this.#stream, d)); }
  clearScreenDown() { return this.#add(() => readline.clearScreenDown(this.#stream)); }
  cursorTo(x, y) { return this.#add(() => readline.cursorTo(this.#stream, x, y)); }
  moveCursor(x, y) { return this.#add(() => readline.moveCursor(this.#stream, x, y)); }
  async commit() { for (const f of this.#todo.splice(0)) f(); }
  rollback() { this.#todo = []; return this; }
}
module.exports = { Interface, Readline, createInterface: (...args) => new Interface(...args) };
