'use strict';
// `BlockList` and `SocketAddress` of `net`.
const { checkInteger, checkObject, checkString, codedError, invalidArgType, invalidArgValue } = require('internal/errors');
const n = native('net');
const LABEL = { ipv4: 'IPv4', ipv6: 'IPv6' }, V4 = 0xffff00000000n;
function checkFamily(v) {
  checkString(v, 'family');
  if (!/^ipv[46]$/i.test(v)) throw invalidArgValue('family', v, "must be one of: 'ipv4', 'ipv6'");
  return v.toLowerCase();
}

/** An address as a number. IPv4 ones are where IPv6 has them too: ::ffff:0:0/96. Undefined if it is none of that family. */
function number(text, family) {
  if (n.isIP(text) !== +family.at(-1)) return undefined;
  const four = (s) => s.split('.').reduce((x, y) => (x << 8n) | BigInt(y), 0n);
  if (family === 'ipv4') return V4 | four(text);
  text = text.replace(/%.*/, '').replace(/[\d.]+$/, (s) => (s.includes('.') ? `${(four(s) >> 16n).toString(16)}:${(four(s) & 0xffffn).toString(16)}` : s));
  const [head, tail] = text.split('::').map((p) => (p ? p.split(':') : []));
  const all = tail ? [...head, ...Array(8 - head.length - tail.length).fill('0'), ...tail] : head;
  return all.reduce((x, y) => (x << 16n) | BigInt(`0x${y}`), 0n);
}

class SocketAddress {
  #address; #port; #family; #flowlabel;
  constructor(options = {}) {
    checkObject(options, 'options');
    const { family = 'ipv4', address = family === 'ipv6' ? '::' : '127.0.0.1', port = 0, flowlabel = 0 } = options;
    if (typeof family !== 'string' || !/^ipv[46]$/i.test(family)) throw invalidArgValue('options.family', family);
    checkString(address, 'options.address');
    if (typeof port === 'boolean' || typeof port === 'object' || !(+port >= 0 && +port < 65536)) throw codedError(RangeError, 'ERR_SOCKET_BAD_PORT', `options.port should be >= 0 and < 65536. Received ${String(port)}.`);
    checkInteger(flowlabel, 'options.flowlabel', 0, 2 ** 20 - 1);
    this.#family = family.toLowerCase();
    if (number(address, this.#family) === undefined) throw codedError(Error, 'ERR_INVALID_ADDRESS', 'Invalid address');
    this.#address = address;
    this.#port = port | 0;
    this.#flowlabel = this.#family === 'ipv6' ? flowlabel : 0;
  }
  get address() { return this.#address; }
  get port() { return this.#port; }
  get family() { return this.#family; }
  get flowlabel() { return this.#flowlabel; }
  toJSON() { return { address: this.#address, port: this.#port, family: this.#family, flowlabel: this.#flowlabel }; }
  [Symbol.for('nodejs.util.inspect.custom')](depth, options, inspect) { return depth < 0 ? this : `SocketAddress ${inspect(this.toJSON(), options)}`; }
  static isSocketAddress(v) { return v !== null && typeof v === 'object' && #address in v; }
  static parse(input) {
    checkString(input, 'input');
    const { hostname, port } = URL.parse(`http://${input}`) ?? {};
    if (hostname?.startsWith('[')) return new SocketAddress({ address: hostname.slice(1, -1), port: +port, family: 'ipv6' });
    return hostname && n.isIP(hostname) === 4 ? new SocketAddress({ address: hostname, port: +port }) : undefined;
  }
}

class BlockList {
  /** What the rules say in words, with the first and the last address. */
  #rules = new Map();
  /** An address given as text or object, as `[text, family, number]`. */
  #parse(v, family, name = 'address', strict = true) {
    if (SocketAddress.isSocketAddress(v)) ({ address: v, family } = v);
    else checkString(v, name);
    family = checkFamily(family);
    const x = number(v, family);
    if (x === undefined && strict) throw codedError(Error, 'ERR_INVALID_ADDRESS', 'Invalid address');
    return [v, family, x];
  }
  // Each kind of rule as an entry of the map.
  #address(address, family = 'ipv4') {
    const [text, f, x] = this.#parse(address, family);
    return [`Address: ${LABEL[f]} ${text}`, [x, x]];
  }
  #range(start, end, family = 'ipv4') {
    const [a, f, x] = this.#parse(start, family, 'start'), [b,, y] = this.#parse(end, family, 'end');
    if (x > y) throw invalidArgValue('start', start, 'must come before end');
    return [`Range: ${LABEL[f]} ${a}-${b}`, [x, y]];
  }
  #subnet(network, prefix, family = 'ipv4') {
    if (!SocketAddress.isSocketAddress(network)) { checkString(network, 'network'); checkFamily(family); }
    const bits = /4$/.test(network.family ?? family) ? 32 : 128;
    checkInteger(prefix, 'prefix', 0, bits);
    const [text, f, x] = this.#parse(network, family, 'network'), host = BigInt(bits - prefix), first = (x >> host) << host;
    return [`Subnet: ${LABEL[f]} ${text}/${prefix}`, [first, first | ((1n << host) - 1n)]];
  }
  addAddress(...args) { this.#rules.set(...this.#address(...args)); }
  addRange(...args) { this.#rules.set(...this.#range(...args)); }
  addSubnet(...args) { this.#rules.set(...this.#subnet(...args)); }
  removeAddress(...args) { this.#rules.delete(this.#address(...args)[0]); }
  removeRange(...args) { this.#rules.delete(this.#range(...args)[0]); }
  removeSubnet(...args) { this.#rules.delete(this.#subnet(...args)[0]); }
  addAddresses(addresses, family = 'ipv4') {
    if (!Array.isArray(addresses)) throw invalidArgType('addresses', 'Array', addresses);
    for (const a of addresses) this.addAddress(a, family);
  }
  addCIDR(cidr) {
    checkString(cidr, 'cidr');
    const [net, prefix] = cidr.split('/'), v = n.isIP(net);
    if (!v || !/^\d+$/.test(prefix) || +prefix > (v === 6 ? 128 : 32)) throw invalidArgValue('cidr', cidr);
    this.addSubnet(net, +prefix, `ipv${v}`);
  }
  addCIDRs(cidrs) {
    if (!Array.isArray(cidrs)) throw invalidArgType('cidrs', 'Array', cidrs);
    for (const c of cidrs) this.addCIDR(c);
  }
  check(address, family = 'ipv4') {
    const x = this.#parse(address, family, 'address', false)[2];
    return x !== undefined && this.#rules.values().some(([first, last]) => x >= first && x <= last);
  }
  clear() { this.#rules.clear(); }
  get rules() { return [...this.#rules.keys()].reverse(); }
  toJSON() { return this.rules; }
  fromJSON(data) {
    if (typeof data === 'string') data = JSON.parse(data);
    if (!Array.isArray(data) || data.some((r) => typeof r !== 'string')) throw invalidArgType('data', ['string', 'string[]'], data);
    for (const rule of data) {
      const [, kind, family, first, sign, second] = /^(Address|Range|Subnet): (IPv[46]) ([^-/]+)(?:([-/])(.+))?$/.exec(rule) ?? [];
      if (kind === 'Address' && !sign) this.addAddress(first, family);
      else if (kind === 'Range' && sign === '-') this.addRange(first, second, family);
      else if (kind === 'Subnet' && sign === '/') this.addSubnet(first, +second, family);
    }
  }
  [Symbol.for('nodejs.util.inspect.custom')](depth, options, inspect) { return depth < 0 ? this : `BlockList ${inspect({ rules: this.rules }, options)}`; }
  static isBlockList(v) { return v !== null && typeof v === 'object' && #rules in v; }
}
module.exports = { BlockList, SocketAddress };
