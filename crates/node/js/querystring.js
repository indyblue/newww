'use strict';
const { Buffer } = require('buffer');
const { codedError } = require('internal/errors');
function qsEscape(s) {
  s = typeof s === 'object' ? String(s) : `${s}`;
  try { return encodeURIComponent(s); } catch {
    // The first half of a pair takes whatever follows; at the end there is nothing.
    if (/[\ud800-\udfff]$/.test(s)) throw codedError(URIError, 'ERR_INVALID_URI', 'URI malformed');
    return encodeURIComponent(s.replace(/([\ud800-\udfff])(.)/gsu, (_, a, b) => String.fromCodePoint(0x10000 + ((a.charCodeAt(0) & 0x3ff) << 10 | b.charCodeAt(0) & 0x3ff))));
  }
}
const unescapeBuffer = (s, plusIsSpace = false) => {
  if (plusIsSpace) s = s.replaceAll('+', ' ');
  const out = [];
  for (let i = 0; i < s.length; i++) {
    const h = s[i] === '%' ? parseInt(s.slice(i + 1, i + 3), 16) : NaN;
    if (/^[0-9a-f]{2}$/i.test(s.slice(i + 1, i + 3)) && s[i] === '%') { out.push(h); i += 2; } else out.push(s.charCodeAt(i) & 255);
  }
  return Buffer.from(out);
};
function qsUnescape(s) { try { return decodeURIComponent(s); } catch { return unescapeBuffer(s).toString(); } }
const primitive = (v) => (typeof v === 'string' ? v : (typeof v === 'number' && Number.isFinite(v)) || typeof v === 'bigint' || typeof v === 'boolean' ? `${v}` : '');
function stringify(o, sep, eq, options) {
  sep ||= '&';
  eq ||= '=';
  const enc = options?.encodeURIComponent ?? module.exports.escape;
  if (o === null || typeof o !== 'object') return '';
  return Object.keys(o).flatMap((k) => [].concat(o[k]).map((v) => `${enc(primitive(k))}${eq}${enc(primitive(v))}`)).join(sep);
}
function parse(s, sep = '&', eq = '=', { maxKeys = 1000, decodeURIComponent: dec = module.exports.unescape } = {}) {
  const out = Object.create(null);
  if (typeof s !== 'string' || !s) return out;
  let parts = s.split(sep || '&');
  if (typeof maxKeys !== 'number') maxKeys = 1000;
  if (maxKeys > 0) parts = parts.slice(0, maxKeys);
  const d = (x) => { x = x.replace(/\+/g, ' '); try { return dec(x); } catch { return qsUnescape(x); } };
  for (const p of parts) {
    if (!p) continue;
    const i = p.indexOf(eq || '='), k = d(i === -1 ? p : p.slice(0, i)), v = i === -1 ? '' : d(p.slice(i + (eq || '=').length));
    if (!(k in out)) out[k] = v; else if (Array.isArray(out[k])) out[k].push(v); else out[k] = [out[k], v];
  }
  return out;
}
module.exports = { stringify, encode: stringify, parse, decode: parse, escape: qsEscape, unescape: qsUnescape, unescapeBuffer };
