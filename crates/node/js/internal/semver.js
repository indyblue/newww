'use strict';
// Versions and ranges as npm understands them.
const RE = /^[v=\s]*(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?\s*$/;
function parse(v) {
  const m = RE.exec(v);
  return m ? { nums: [+m[1], +m[2], +m[3]], pre: m[4] ? m[4].split('.').map((x) => (/^\d+$/.test(x) ? +x : x)) : [] } : null;
}
function compareParsed(a, b) {
  for (let i = 0; i < 3; i++) if (a.nums[i] !== b.nums[i]) return a.nums[i] - b.nums[i];
  if (!a.pre.length || !b.pre.length) return b.pre.length - a.pre.length;
  for (let i = 0; ; i++) {
    const x = a.pre[i], y = b.pre[i];
    if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? -1 : 1;
    if (x === y) continue;
    if (typeof x !== typeof y) return typeof x === 'number' ? -1 : 1;
    return x < y ? -1 : 1;
  }
}
const compare = (a, b) => compareParsed(parse(a), parse(b));

const PARTIAL = /^[v=]*(\d+|[xX*])?(?:\.(\d+|[xX*]))?(?:\.(\d+|[xX*]))?(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/;
const version = (nums, pre = []) => ({ nums, pre });
/** Numbers of `1.2.x`: the given ones, up to the first wildcard. */
function partial(s) {
  const m = PARTIAL.exec(s);
  if (!m) return null;
  const given = [];
  for (const x of m.slice(1, 4)) { if (x === undefined || /[xX*]/.test(x)) break; given.push(+x); }
  return { given, low: version([0, 1, 2].map((i) => given[i] ?? 0), given.length === 3 && m[4] ? parse(`0.0.0-${m[4]}`).pre : []) };
}
/** First version after everything that starts with `given`; `-0` keeps its prereleases out. */
const after = (given) => version([0, 1, 2].map((i) => (i < given.length - 1 ? given[i] : i === given.length - 1 ? given[i] + 1 : 0)), [0]);
/** Comparators of one `op version`, or null if it is not a range. */
function comparators(op, s) {
  const p = partial(s);
  if (!p) return null;
  const { given, low } = p, full = given.length === 3;
  if (!given.length) return op === '<' || op === '>' ? [['<', version([0, 0, 0], [0])]] : [];
  switch (op) {
    case '^': {
      const i = given.findIndex((x) => x > 0);
      return [['>=', low], ['<', after(given.slice(0, i < 0 ? given.length : i + 1))]];
    }
    case '~': case '~>': return [['>=', low], ['<', after(given.slice(0, 2))]];
    case '>': return full ? [['>', low]] : [['>=', version(after(given).nums)]];
    case '<=': return full ? [['<=', low]] : [['<', after(given)]];
    case '>=': case '<': return [[op, low]];
    default: return full ? [['=', low]] : [['>=', low], ['<', after(given)]];
  }
}
/** Alternatives, each a list of comparators; null for something like a tag. */
function parseRange(range) {
  const out = [];
  for (const part of range.split('||')) {
    const list = [], hyphen = /^\s*(\S+)\s+-\s+(\S+)\s*$/.exec(part);
    const words = hyphen ? [`>=${hyphen[1]}`, `<=${hyphen[2]}`] : part.replace(/([~^<>=]+)\s+/g, '$1').trim().split(/[\s,]+/);
    for (const w of words) {
      const m = /^(~>|[~^]|[<>]=?|=)?(.*)$/.exec(w), c = comparators(m[1], m[2]);
      if (!c) return null;
      list.push(...c);
    }
    out.push(list);
  }
  return out;
}
const tests = { '>': (c) => c > 0, '>=': (c) => c >= 0, '<': (c) => c < 0, '<=': (c) => c <= 0, '=': (c) => c === 0 };
function satisfies(v, range) {
  const p = parse(v), alternatives = typeof range === 'string' ? parseRange(range) : range;
  if (!p || !alternatives) return false;
  return alternatives.some((list) => list.every(([op, w]) => tests[op](compareParsed(p, w)))
    // Prereleases only match when asked for at the same version.
    && (!p.pre.length || list.some(([, w]) => w.pre.length && w.pre[0] !== 0 && w.nums.every((x, i) => x === p.nums[i]))));
}
const maxSatisfying = (versions, range) => {
  const r = parseRange(range);
  return r && versions.filter((v) => satisfies(v, r)).sort(compare).at(-1);
};
module.exports = { parse, compare, satisfies, maxSatisfying, validRange: (r) => parseRange(r) !== null };
