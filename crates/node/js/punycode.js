'use strict';
// RFC 3492.
const adapt = (delta, points, first) => {
  let k = 0;
  delta = first ? Math.floor(delta / 700) : delta >> 1;
  delta += Math.floor(delta / points);
  for (; delta > 455; k += 36) delta = Math.floor(delta / 35);
  return Math.floor(k + (36 * delta) / (delta + 38));
};
const threshold = (k, bias) => Math.min(Math.max(k - bias, 1), 26);
function decode(s) {
  const cut = s.lastIndexOf('-'), out = cut > 0 ? [...s.slice(0, cut)].map((c) => c.codePointAt(0)) : [];
  let n = 128, i = 0, bias = 72;
  for (let at = cut > 0 ? cut + 1 : 0; at < s.length;) {
    const old = i;
    for (let w = 1, k = 36; ; k += 36) {
      const d = parseInt(s[at++] ?? '', 36), digit = Number.isNaN(d) ? 36 : d < 10 ? d + 26 : d - 10;
      if (digit >= 36) throw new RangeError('Invalid input');
      i += digit * w;
      const t = threshold(k, bias);
      if (digit < t) break;
      w *= 36 - t;
    }
    bias = adapt(i - old, out.length + 1, old === 0);
    n += Math.floor(i / (out.length + 1));
    i %= out.length + 1;
    out.splice(i++, 0, n);
  }
  return String.fromCodePoint(...out);
}
function encode(s) {
  const points = [...s].map((c) => c.codePointAt(0)), basic = points.filter((c) => c < 128);
  let out = String.fromCodePoint(...basic), done = basic.length, n = 128, delta = 0, bias = 72;
  const first = done;
  if (done) out += '-';
  for (; done < points.length; delta++, n++) {
    const next = Math.min(...points.filter((c) => c >= n));
    delta += (next - n) * (done + 1);
    n = next;
    for (const c of points) {
      if (c < n) delta++;
      if (c !== n) continue;
      let q = delta;
      const digit = (d) => { out += String.fromCharCode(d < 26 ? d + 97 : d + 22); };
      for (let k = 36; ; k += 36) { const t = threshold(k, bias); if (q < t) break; digit(t + ((q - t) % (36 - t))); q = Math.floor((q - t) / (36 - t)); }
      digit(q);
      bias = adapt(delta, done + 1, done === first);
      delta = 0;
      done++;
    }
  }
  return out;
}
const labels = (s, f) => { const at = s.lastIndexOf('@') + 1; return s.slice(0, at) + s.slice(at).split(/[.\u3002\uff0e\uff61]/).map(f).join('.'); };
module.exports = {
  version: '2.1.0', decode, encode,
  toASCII: (s) => labels(s, (l) => (/[^\0-\x7f]/.test(l) ? `xn--${encode(l)}` : l)),
  toUnicode: (s) => labels(s, (l) => (l.startsWith('xn--') ? decode(l.slice(4).toLowerCase()) : l)),
  ucs2: { decode: (s) => [...s].map((c) => c.codePointAt(0)), encode: (l) => String.fromCodePoint(...l) },
};
