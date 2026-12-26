'use strict';
const process = require('process');
const path = require('path');
const fs = require('fs');
/** Alternatives of `{a,b}` and `{1..3}`. */
function braces(p) {
  const m = /^((?:[^{\\]|\\.)*)\{((?:[^{}\\]|\\.)*)\}(.*)$/s.exec(p);
  if (!m) return [p];
  const range = /^(-?\d+)\.\.(-?\d+)$/.exec(m[2]);
  const parts = range ? Array.from({ length: Math.abs(range[2] - range[1]) + 1 }, (_, i) => +range[1] + (+range[2] >= +range[1] ? i : -i)) : m[2].split(',');
  return parts.flatMap((x) => braces(`${m[1]}${x}${m[3]}`));
}
function segment(s) {
  let r = '';
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    const ext = /^[@?*+!]\(([^()]*)\)/.exec(s.slice(i));
    if (ext) {
      const alt = ext[1].split('|').map((x) => segment(x)).join('|');
      r += c === '!' ? `(?!(?:${alt})(?:$|/))[^/]*` : `(?:${alt})${c === '@' ? '' : c}`;
      i += ext[0].length - 1;
    } else if (c === '*') r += '[^/]*';
    else if (c === '?') r += '[^/]';
    else if (c === '[') {
      const end = s.indexOf(']', i + 2);
      if (end < 0) r += '\\[';
      else { r += `[${s.slice(i + 1, end).replace(/^!/, '^').replace(/\\/g, '\\\\')}]`; i = end; }
    } else r += c.replace(/[\\^$.*+?()[\]{}|]/g, '\\$&');
  }
  return r;
}
const magic = /[*?[{]|[@+!]\(/;
const segmentRe = (s, dot) => new RegExp(`^${dot || s.startsWith('.') ? '' : '(?!\\.)'}${segment(s)}$`);
/** `dot`: `*` stands for names that start with a dot too. */
const matches = (p, pattern, dot = false) => braces(pattern).some((one) => match(parts(p), parts(one), dot));
const parts = (p) => p.split('/').filter((x, i) => x !== '.' && (x !== '' || i === 0));
function match(parts, pats, dot) {
  if (!pats.length) return !parts.length;
  if (pats[0] === '**') return (pats.length > 1 ? match(parts, pats.slice(1), dot) : parts.length === 1 && (dot || !parts[0].startsWith('.'))) || (parts.length > 0 && (dot || !parts[0].startsWith('.')) && match(parts.slice(1), pats, dot));
  return parts.length > 0 && segmentRe(pats[0], dot).test(parts[0]) && match(parts.slice(1), pats.slice(1), dot);
}
function* walk(dir, base, pats, seen) {
  if (!pats.length) { if (base && !seen.has(base)) { seen.add(base); yield base; } return; }
  const [head, ...rest] = pats, join = (x) => (base === '/' ? `/${x}` : base ? `${base}/${x}` : x);
  if (head !== '**' && !magic.test(head)) {
    const next = head === '' ? '/' : join(head);
    if (fs.existsSync(path.resolve(dir, next))) yield* walk(dir, next, rest, seen);
    return;
  }
  let list;
  try { list = fs.readdirSync(path.resolve(dir, base || '.'), { withFileTypes: true }); } catch { return; }
  if (head === '**') {
    yield* walk(dir, base, rest, seen);
    for (const e of list) if (!e.name.startsWith('.')) { if (e.isDirectory()) yield* walk(dir, join(e.name), pats, seen); else if (!rest.length) yield* walk(dir, join(e.name), [], seen); }
    return;
  }
  const re = segmentRe(head);
  for (const e of list) if (re.test(e.name) && (!rest.length || !e.isFile())) yield* walk(dir, join(e.name), rest, seen);
}
function* globIter(patterns, { cwd = process.cwd(), exclude, withFileTypes = false } = {}) {
  if (cwd instanceof URL) cwd = require('url').fileURLToPath(cwd);
  const seen = new Set(), skip = typeof exclude === 'function' ? exclude : exclude ? (f) => exclude.some((p) => matches(f, p)) : () => false;
  for (const p of [].concat(patterns).flatMap(braces)) {
    for (const f of walk(cwd, '', p.split('/').filter((x) => x !== '.'), seen)) {
      if (skip(f)) continue;
      if (!withFileTypes) { yield f; continue; }
      const full = path.resolve(cwd, f), e = fs.readdirSync(path.dirname(full), { withFileTypes: true }).find((x) => x.name === path.basename(full));
      if (e) yield e;
    }
  }
}
module.exports = { matches, globSync: (p, o) => [...globIter(p, o)], glob: async function* (p, o) { yield* globIter(p, o); } };
