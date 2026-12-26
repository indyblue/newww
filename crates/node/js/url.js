'use strict';
const process = require('process');
const native_ = native('url');
const { codedError, invalidArgType, checkString } = require('internal/errors');
const { URL, URLSearchParams } = require('internal/url');
const querystring = require('querystring');

function Url() {
  this.protocol = this.slashes = this.auth = this.host = this.port = this.hostname = this.hash = this.search = this.query = this.pathname = this.path = this.href = null;
}
const slashed = new Set(['http:', 'https:', 'ftp:', 'gopher:', 'file:', 'ws:', 'wss:']);
function parse(s, parseQuery = false, slashesDenoteHost = false) {
  if (s instanceof Url) return s;
  checkString(s, 'url');
  const u = new Url();
  let rest = s.trim();
  const i = rest.search(/[?#]/);
  rest = (i === -1 ? rest : rest.slice(0, i)).replace(/\\/g, '/') + (i === -1 ? '' : rest.slice(i));
  let m = /^([a-z0-9.+-]+:)/i.exec(rest);
  if (m) { u.protocol = m[1].toLowerCase(); rest = rest.slice(m[1].length); }
  if ((slashesDenoteHost || m || /^\/\/[^@/]+@[^@/]+/.test(rest)) && rest.startsWith('//') && u.protocol !== 'javascript:') {
    rest = rest.slice(2);
    u.slashes = true;
  }
  if (u.slashes) {
    const end = rest.search(/[/?#]/), at = (end === -1 ? rest : rest.slice(0, end)).lastIndexOf('@');
    if (at !== -1) { u.auth = decodeURIComponent(rest.slice(0, at)); rest = rest.slice(at + 1); }
    const e = rest.search(/[/?#\s"<>\\^`{|}']/);
    let host = e === -1 ? rest : rest.slice(0, e);
    rest = e === -1 ? '' : rest.slice(e);
    m = /:(\d*)$/.exec(host);
    if (m && !(host.startsWith('[') && !host.includes(']:'))) { if (m[1]) u.port = m[1]; host = host.slice(0, m.index); }
    u.hostname = (host.startsWith('[') ? host.slice(1, -1) : /[^\0-\x7f]/.test(host) ? native_.domainToASCII(host) : host).toLowerCase();
    if ((host && !u.hostname) || /[\0\t\n\r #%/:<>?@[\\\]^|]/.test(host.startsWith('[') ? u.hostname.replaceAll(':', '') : u.hostname)) throw codedError(TypeError, 'ERR_INVALID_URL', 'Invalid URL', { input: s });
    u.host = (host.startsWith('[') ? host.toLowerCase() : u.hostname) + (u.port ? `:${u.port}` : '');
    if (rest && !/^[/?#]/.test(rest)) rest = `/${rest}`;
  }
  rest = rest.replace(/[\s"<>`{}|\\^']/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase().padStart(2, '0')}`);
  const h = rest.indexOf('#');
  if (h !== -1) { u.hash = rest.slice(h); rest = rest.slice(0, h); }
  const q = rest.indexOf('?');
  if (q !== -1) { u.search = rest.slice(q); u.query = rest.slice(q + 1); rest = rest.slice(0, q); }
  if (parseQuery) u.query = querystring.parse(u.query ?? '');
  if (rest) u.pathname = rest;
  if (slashed.has(u.protocol) && u.hostname && !u.pathname) u.pathname = '/';
  if (u.pathname || u.search) u.path = (u.pathname ?? '') + (u.search ?? '');
  u.href = u.format();
  return u;
}
Url.prototype.format = function () {
  const auth = this.auth ? `${encodeURIComponent(this.auth).replace(/%3A/i, ':')}@` : '';
  let protocol = this.protocol ?? '', pathname = this.pathname ?? '', hash = this.hash ?? '', host = false;
  if (this.host) host = auth + this.host;
  else if (this.hostname) host = auth + (this.hostname.includes(':') && !this.hostname.startsWith('[') ? `[${this.hostname}]` : this.hostname) + (this.port ? `:${this.port}` : '');
  const query = this.query !== null && typeof this.query === 'object' ? querystring.stringify(this.query) : '';
  let search = this.search || (query && `?${query}`) || '';
  if (protocol && !protocol.endsWith(':')) protocol += ':';
  if (this.slashes || ((!protocol || slashed.has(protocol)) && host !== false)) {
    host = `//${host || ''}`;
    if (pathname && pathname[0] !== '/') pathname = `/${pathname}`;
  } else if (!host) host = '';
  if (hash && hash[0] !== '#') hash = `#${hash}`;
  if (search && search[0] !== '?') search = `?${search}`;
  return protocol + host + pathname.replace(/[?#]/g, encodeURIComponent) + search.replace('#', '%23') + hash;
};
function format(u, options) {
  if (typeof u === 'string') return parse(u).format();
  if (u instanceof URL) {
    const { auth = true, fragment = true, search = true, unicode = false } = options ?? {};
    const c = new URL(u.href);
    if (!auth) c.username = c.password = '';
    if (!fragment) c.hash = '';
    if (!search) c.search = '';
    return unicode ? c.href.replace(c.hostname, domainToUnicode(c.hostname)) : c.href;
  }
  if (u === null || typeof u !== 'object') throw invalidArgType('urlObject', ['Object', 'string'], u);
  return Url.prototype.format.call(u);
}
function resolve(from, to) {
  // Relative bases go through a stand-in origin.
  const base = new URL(from, 'resolve://x');
  const r = new URL(to, base);
  return r.protocol === 'resolve:' ? (/^\//.test(from) || /^\//.test(to) ? r.pathname : r.pathname.slice(1)) + r.search + r.hash : r.href;
}
Url.prototype.resolve = function (to) { return resolve(this.format(), to); };
Url.prototype.parse = function (s, q, h) { Object.assign(this, parse(s, q, h)); };

function domainToUnicode(d) {
  return String(d).split('.').map((l) => (l.startsWith('xn--') ? require('punycode').decode(l.slice(4)) : l)).join('.');
}
function fileURLToPath(u) {
  if (typeof u === 'string') u = new URL(u);
  else if (!(u instanceof URL)) throw invalidArgType('path', ['string', 'URL'], u);
  if (u.protocol !== 'file:') throw codedError(TypeError, 'ERR_INVALID_URL_SCHEME', 'The URL must be of scheme file');
  if (u.hostname && process.platform !== 'win32') throw codedError(TypeError, 'ERR_INVALID_FILE_URL_HOST', `File URL host must be "localhost" or empty on ${process.platform}`);
  if (/%2f/i.test(u.pathname)) throw codedError(TypeError, 'ERR_INVALID_FILE_URL_PATH', 'File URL path must not include encoded / characters', { input: u });
  return native_.fileURLToPath(u.href);
}
function pathToFileURL(p, { windows = process.platform === 'win32' } = {}) {
  checkString(p, 'path');
  if (windows) {
    const path = require('path').win32, share = /^\\\\([^\\]+)(\\.*)$/s.exec(p);
    const encode = (s) => s.replaceAll('%', '%25').replaceAll('\\', '/').replace(/[\n\r\t]/g, encodeURIComponent);
    if (share && !/^[.?]$/.test(share[1])) {
      const host = share[1].replace(/[\n\r\t]/g, '');
      if (/[ @:[\]]/.test(host)) throw codedError(TypeError, 'ERR_INVALID_URL', 'Invalid URL', { input: `file://${host}` });
      return new URL(`file://${host.split(/[/?#]/)[0]}${encode(share[2])}`);
    }
    let r = path.resolve(p.replace(/^\\\\\?\\/, ''));
    if (/[\\/]$/.test(p) && !r.endsWith('\\')) r += '\\';
    return new URL(`file:///${encode(r).replace(/[?#]/g, encodeURIComponent)}`);
  }
  let r = require('path').resolve(p);
  if (p.endsWith('/') && !r.endsWith('/')) r += '/';
  return new URL(native_.pathToFileURL(r));
}
module.exports = {
  Url, parse, format, resolve, resolveObject: (a, b) => (a ? parse(resolve(a, b)) : b), URL, URLSearchParams, domainToUnicode, domainToASCII: (d) => native_.domainToASCII(`${d}`), fileURLToPath, pathToFileURL,
  urlToHttpOptions(u) {
    const o = { __proto__: null, ...u, protocol: u.protocol, hostname: u.hostname?.replace(/^\[|\]$/g, ''), hash: u.hash, search: u.search, pathname: u.pathname, path: `${u.pathname ?? ''}${u.search ?? ''}`, href: u.href };
    if (u.port !== '') o.port = Number(u.port);
    if (u.username || u.password) o.auth = `${decodeURIComponent(u.username)}:${decodeURIComponent(u.password)}`;
    return o;
  },
};
