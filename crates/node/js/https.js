'use strict';
const http = require('http');
const tls = require('tls');
const { setup, serve, serverMethods } = http._internal;
function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}
function Server(options, listener) {
  if (!(this instanceof Server)) return new Server(options, listener);
  if (typeof options === 'function') { listener = options; options = {}; }
  tls.Server.call(this, { ALPNProtocols: ['http/1.1'], ...options, allowHalfOpen: true, noDelay: true });
  setup(this, options ?? {}, listener);
  this.on('secureConnection', serve);
}
inherit(Server, tls.Server);
Object.assign(Server.prototype, serverMethods, {
  close(cb) { tls.Server.prototype.close.call(this, cb); this.closeIdleConnections(); return this; },
});
function Agent(options) {
  if (!(this instanceof Agent)) return new Agent(options);
  this.defaultPort = 443;
  this.protocol = 'https:';
  http.Agent.call(this, options);
}
inherit(Agent, http.Agent);
Agent.prototype.createConnection = function (options, ...rest) { return tls.connect({ ...options, ALPNProtocols: options.ALPNProtocols ?? ['http/1.1'] }, ...rest.filter((x) => typeof x !== 'function')); };
/** Connections with different security settings must not be mixed up. */
Agent.prototype.getName = function (o = {}) {
  let s = http.Agent.prototype.getName.call(this, o);
  for (const k of ['ca', 'cert', 'key', 'rejectUnauthorized', 'servername', 'ALPNProtocols']) s += `:${o[k] === undefined ? '' : Array.isArray(o[k]) ? o[k].join() : o[k]}`;
  return s;
};
let globalAgent = new Agent({ keepAlive: true, scheduling: 'lifo', timeout: 5000 });
function request(input, options, cb) {
  const own = {};
  if (typeof input === 'string' || input instanceof URL) Object.assign(own, require('url').urlToHttpOptions(new URL(input)));
  else { cb = options; options = input; }
  if (typeof options === 'function') cb = options; else Object.assign(own, options);
  own._defaultAgent = globalAgent;
  return new http.ClientRequest(own, cb);
}
module.exports = {
  Server, Agent, request, createServer: (options, listener) => new Server(options, listener),
  get(...args) { const r = request(...args); r.end(); return r; },
};
Object.defineProperty(module.exports, 'globalAgent', { configurable: true, enumerable: true, get: () => globalAgent, set(v) { globalAgent = v; } });
