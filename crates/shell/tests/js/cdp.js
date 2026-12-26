// A client of the Chrome DevTools Protocol, and a way to start an app to debug.
'use strict';
const assert = require('node:assert');
const { spawn } = require('node:child_process');

class Client {
  #id = 0;
  #calls = new Map();
  #waiting = [];
  events = [];
  static async open(url) {
    const c = new Client();
    c.ws = new WebSocket(url);
    c.ws.onmessage = (m) => c.#receive(JSON.parse(m.data));
    await new Promise((ok, no) => { c.ws.onopen = ok; c.ws.onerror = () => no(new Error(`cannot connect to ${url}`)); });
    return c;
  }
  #receive(m) {
    if (m.id) {
      const { method, ok, no } = this.#calls.get(m.id);
      this.#calls.delete(m.id);
      return m.error ? no(Object.assign(new Error(`${method}: ${m.error.message}`), { code: m.error.code })) : ok(m.result);
    }
    const i = this.#waiting.findIndex((w) => w.method === m.method && w.test(m.params));
    if (i >= 0) this.#waiting.splice(i, 1)[0].ok(m.params);
    else this.events.push(m);
  }
  send(method, params = {}) {
    const id = ++this.#id;
    this.ws.send(JSON.stringify({ id, method, params }));
    return new Promise((ok, no) => this.#calls.set(id, { method, ok, no }));
  }
  /** The next event of that kind, or one that came before and nobody waited for. */
  event(method, test = () => true) {
    const i = this.events.findIndex((e) => e.method === method && test(e.params));
    if (i >= 0) return Promise.resolve(this.events.splice(i, 1)[0].params);
    return new Promise((ok) => this.#waiting.push({ method, test, ok }));
  }
  async value(expression, more) {
    const r = await this.send('Runtime.evaluate', { expression, returnByValue: true, ...more });
    assert.equal(r.exceptionDetails, undefined, r.exceptionDetails?.exception?.description);
    return r.result.value;
  }
}

/** Starts an app and calls `main` with the address of the main process and its targets. */
module.exports = function debug(args, main) {
  const child = spawn(process.execPath, ['--headless', ...args], { stdio: ['ignore', 'ignore', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (d) => { stderr += d; });
  const timeout = setTimeout(() => finish(new Error(`timeout; the app said:\n${stderr}`)), 10_000);
  function finish(e) {
    clearTimeout(timeout);
    child.kill('SIGKILL');
    if (e) console.error(e, stderr);
    process.exit(e ? 1 : 0);
  }
  (async () => {
    while (!/listening on (ws:\S+)/.test(stderr)) await new Promise((ok) => child.stderr.once('data', ok));
    const url = /listening on (ws:\S+)/.exec(stderr)[1];
    const get = async (p) => (await fetch(`http://${new URL(url).host}${p}`)).json();
    await main(url, get);
  })().then(() => finish(), finish);
};
module.exports.Client = Client;
