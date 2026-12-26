'use strict';
// Names are looked up by the system. It only gives addresses, so other record types fail.
const n = native('net');
const { codedError, invalidArgValue, checkFunction, checkString } = require('internal/errors');
const { nextTick } = native('timers');
const failure = (code, call, hostname) => Object.assign(new Error(`${call} ${code} ${hostname}`), { errno: undefined, code, syscall: call, hostname });

function addresses(host, family, cb) {
  if (!host) { nextTick(cb, null, []); return; }
  const own = n.isIP(host);
  if (own) { nextTick(cb, null, [{ address: host, family: own }]); return; }
  n.lookup(host, (e, list) => {
    if (e) { cb(e); return; }
    list = list.map((address) => ({ address, family: n.isIP(address) }));
    cb(null, family ? list.filter((a) => a.family === family) : list);
  });
}
function lookup(host, options, cb) {
  if (typeof options === 'function') { cb = options; options = {}; }
  checkFunction(cb);
  if (typeof options === 'number') options = { family: options };
  if (host) checkString(host, 'hostname');
  let { family = 0, all = false, order, verbatim } = options ?? {};
  if (family === 'IPv4') family = 4; else if (family === 'IPv6') family = 6;
  if (![0, 4, 6].includes(family)) throw invalidArgValue('family', family, 'must be one of: 0, 4, 6');
  order ??= verbatim === false ? 'ipv4first' : defaultOrder;
  addresses(host, family, (e, list) => {
    if (!e && host && !list.length) e = failure('ENOTFOUND', 'getaddrinfo', host);
    if (e) { cb(e); return; }
    if (order !== 'verbatim') { const first = order === 'ipv4first' ? 4 : 6; list = [...list.filter((a) => a.family === first), ...list.filter((a) => a.family !== first)]; }
    if (all) cb(null, list); else cb(null, list[0]?.address ?? null, list[0]?.family ?? (family || 4));
  });
  return {};
}
let defaultOrder = 'verbatim';
const byFamily = (family) => function (host, options, cb = options) {
  checkFunction(cb);
  checkString(host, 'name');
  addresses(host, family, (e, list) => {
    if (e || !list.length) cb(failure(e ? 'ENOTFOUND' : 'ENODATA', family === 4 ? 'queryA' : 'queryAaaa', host));
    else cb(null, options?.ttl ? list.map(({ address }) => ({ address, ttl: 0 })) : list.map((a) => a.address));
  });
};
const missing = (call) => (host, ...rest) => { const cb = rest.at(-1); checkFunction(cb); nextTick(cb, failure('ENOTIMP', call, host)); };
const api = {
  resolve4: byFamily(4), resolve6: byFamily(6), reverse: missing('getHostByAddr'), lookupService: missing('getnameinfo'),
  ...Object.fromEntries(['Any', 'Caa', 'Cname', 'Mx', 'Naptr', 'Ns', 'Ptr', 'Soa', 'Srv', 'Tlsa', 'Txt'].map((t) => [`resolve${t}`, missing(`query${t}`)])),
  resolve(host, type, cb) {
    if (typeof type === 'function') { cb = type; type = 'A'; }
    const f = { A: 'resolve4', AAAA: 'resolve6' }[type] ?? `resolve${type[0]}${type.slice(1).toLowerCase()}`;
    if (!Object.hasOwn(api, f)) throw invalidArgValue('rrtype', type);
    return api[f](host, cb);
  },
  getServers: () => [], setServers() {},
};
const promised = (f) => (...args) => new Promise((resolve, reject) => f(...args, (e, v) => (e ? reject(e) : resolve(v))));
const promises = Object.fromEntries(Object.entries(api).map(([k, f]) => [k, /etServers/.test(k) ? f : promised(f)]));
promises.lookup = (host, options) => new Promise((resolve, reject) => lookup(host, options ?? {}, (e, address, family) => (e ? reject(e) : resolve(Array.isArray(address) ? address : { address, family }))));
function setDefaultResultOrder(o) { if (!['verbatim', 'ipv4first', 'ipv6first'].includes(o)) throw invalidArgValue('order', o); defaultOrder = o; }
const getDefaultResultOrder = () => defaultOrder;
const codes = Object.fromEntries('NODATA FORMERR SERVFAIL NOTFOUND NOTIMP REFUSED BADQUERY BADNAME BADFAMILY BADRESP CONNREFUSED TIMEOUT EOF FILE NOMEM DESTRUCTION BADSTR BADFLAGS NONAME BADHINTS NOTINITIALIZED CANCELLED'.split(' ').map((c) => [c, `E${c}`]));
class Resolver { cancel() {} setLocalAddress() {} }
Object.assign(Resolver.prototype, api);
class PromisesResolver { cancel() {} setLocalAddress() {} }
Object.assign(PromisesResolver.prototype, promises);
Object.assign(promises, { Resolver: PromisesResolver, setDefaultResultOrder, getDefaultResultOrder, ...codes });
Object.defineProperty(lookup, Symbol.for('nodejs.util.promisify.custom'), { value: promises.lookup });
module.exports = { lookup, ...api, Resolver, promises, setDefaultResultOrder, getDefaultResultOrder, ...codes, ADDRCONFIG: 32, V4MAPPED: 8, ALL: 16 };
