'use strict';
const { invalidArgType } = require('internal/errors');
const check = (s, name) => { if (typeof s !== 'string') throw invalidArgType(name, 'string', s); };
const isWindows = native('os').platform === 'win32';
const cwd = () => require('process').cwd();

function normalizeParts(p, absolute, sep) {
  const out = [];
  for (const s of p.split(sep)) {
    if (s === '' || s === '.') continue;
    if (s !== '..') out.push(s);
    else if (out.length && out.at(-1) !== '..') out.pop();
    else if (!absolute) out.push('..');
  }
  return out.join(sep === '/' ? '/' : '\\');
}
/** `CON:` and the like, which name a device wherever they stand. */
const DEVICE = /^(?:con|prn|aux|nul|(?:com|lpt)[1-9]):/i;
/** Functions that only depend on what a separator and a root are. */
function common(sepRe, sep, rootOf) {
  const trimEnd = (p, root) => {
    let e = p.length;
    while (e > root && sepRe.test(p[e - 1])) e--;
    return e;
  };
  const lastSep = (p, from) => { for (let i = from - 1; i >= 0; i--) if (sepRe.test(p[i])) return i; return -1; };
  const api = {
    sep,
    delimiter: sep === '/' ? ':' : ';',
    dirname(p) {
      check(p, 'path');
      const root = rootOf(p).length, end = trimEnd(p, root);
      const i = lastSep(p, end);
      if (i < root) return root ? p.slice(0, root) : '.';
      return root && i === 1 && sep === '/' ? '//' : p.slice(0, i);
    },
    basename(p, suffix) {
      check(p, 'path');
      if (suffix !== undefined) check(suffix, 'suffix');
      if (p === suffix) return '';
      const root = sep === '/' ? 0 : /^[a-z]:/i.test(p) ? 2 : 0;
      const end = trimEnd(p, root);
      const b = p.slice(Math.max(root, lastSep(p, end) + 1), end);
      return suffix && b !== suffix && b.endsWith(suffix) ? b.slice(0, -suffix.length) : b;
    },
    extname(p) {
      const b = api.basename(p), i = b.lastIndexOf('.');
      return i <= 0 || b === '..' ? '' : b.slice(i);
    },
    parse(p) {
      check(p, 'path');
      const root = rootOf(p), base = p.length > root.length ? api.basename(p) : '', ext = api.extname(base);
      const dir = p.length > root.length ? api.dirname(p) : root;
      return { root, dir: dir === '.' && !/^\./.test(p) ? '' : dir === '.' && base === p ? '' : dir, base, ext, name: ext ? base.slice(0, -ext.length) : base };
    },
    format(o) {
      if (o === null || typeof o !== 'object') throw invalidArgType('pathObject', 'Object', o);
      const dir = o.dir || o.root, ext = o.ext ? (o.ext[0] === '.' ? o.ext : `.${o.ext}`) : '';
      const base = o.base || `${o.name || ''}${ext}`;
      return !dir ? base : dir === o.root ? dir + base : dir + sep + base;
    },
    join(...parts) {
      parts.forEach((p) => check(p, 'path'));
      parts = parts.filter((p) => p !== '');
      let s = parts.join(sep);
      // Only a first part that is the start of a share makes the result one.
      if (sep === '\\' && !/^[\\/]{2}(?:[^\\/]|$)/.test(parts[0])) s = s.replace(/^[\\/]{2,}/, '\\');
      if (sep === '\\' && s.split(/[\\/]/).some((x) => DEVICE.test(x))) return s.replaceAll('/', '\\');
      return s ? api.normalize(s) : '.';
    },
    matchesGlob(p, pattern) {
      check(p, 'path'); check(pattern, 'pattern');
      if (sep === '\\') { p = p.replaceAll('\\', '/'); pattern = pattern.replaceAll('\\', '/'); }
      return require('internal/glob').matches(p, pattern);
    },
  };
  return api;
}

const posix = common(/\//, '/', (p) => (p[0] === '/' ? '/' : ''));
Object.assign(posix, {
  isAbsolute(p) { check(p, 'path'); return p[0] === '/'; },
  normalize(p) {
    check(p, 'path');
    if (p === '') return '.';
    const abs = p[0] === '/';
    let s = normalizeParts(p, abs, '/');
    if (s && p.endsWith('/')) s += '/';
    return abs ? `/${s}` : s || (p.endsWith('/') ? './' : '.');
  },
  resolve(...parts) {
    let s = '';
    for (let i = parts.length - 1; i >= 0 && s[0] !== '/'; i--) {
      check(parts[i], `paths[${i}]`);
      if (parts[i] !== '') s = s ? `${parts[i]}/${s}` : parts[i];
    }
    if (s[0] !== '/') { const dir = cwd(); s = dir ? `${dir}/${s}` : s; }
    const abs = s[0] === '/';
    return `${abs ? '/' : ''}${normalizeParts(s, abs, '/')}` || '.';
  },
  relative(from, to) {
    check(from, 'from'); check(to, 'to');
    const a = posix.resolve(from).split('/').filter(Boolean), b = posix.resolve(to).split('/').filter(Boolean);
    let i = 0;
    while (i < a.length && i < b.length && a[i] === b[i]) i++;
    return [...a.slice(i).fill('..'), ...b.slice(i)].join('/');
  },
  toNamespacedPath: (p) => p,
});

/** `C:\`, `C:`, `\\server\share\` or `\`. */
const winRoot = (p) => /^(?:[a-z]:[\\/]?|[\\/]{2}[^\\/]+[\\/]+[^\\/]+[\\/]?|[\\/])/i.exec(p)?.[0] ?? '';
/** The same, but `\\.\` and `\\?\`, the spaces of devices, are roots too. */
const winSpace = (p) => /^[\\/]{2}[.?][\\/]/.exec(p)?.[0] ?? winRoot(p);
const win32 = common(/[\\/]/, '\\', winRoot);
/** The root of a share as `\\server\share`; others stay. */
const share = (root) => (/^[\\/]{2}/.test(root) ? `\\\\${root.split(/[\\/]+/).filter(Boolean).join('\\')}` : root);
Object.assign(win32, {
  isAbsolute(p) { check(p, 'path'); return /^(?:[a-z]:)?[\\/]/i.test(p); },
  normalize(p) {
    check(p, 'path');
    if (p === '') return '.';
    let root = winSpace(p);
    const abs = win32.isAbsolute(p);
    let s = normalizeParts(p.slice(root.length), abs, /[\\/]+/);
    if (s && /[\\/]$/.test(p)) s += '\\';
    root = share(root).replace(/\//g, '\\');
    if (root.startsWith('\\\\') && !root.endsWith('\\')) root += '\\';
    if (!s && !abs) s = /[\\/]$/.test(p) ? '.\\' : '.';
    // What was a name below another directory does not become a drive.
    else if (!abs && !root && (/^[a-z]:/i.test(s) || /:(?:[\\/]|$)/.test(p))) s = `.\\${s}`;
    return root + s;
  },
  resolve(...parts) {
    let drive = '', tail = '', abs = false;
    for (let i = parts.length - 1; i >= -1 && !(drive && abs); i--) {
      const p = i >= 0 ? parts[i] : isWindows ? cwd() : cwd().replaceAll('/', '\\');
      check(p, `paths[${i}]`);
      if (p === '') continue;
      const root = winSpace(p), d = /^[a-z]:/i.exec(root)?.[0] ?? (root.length > 1 ? share(root) : '');
      if (d && drive && d.toLowerCase() !== drive.toLowerCase()) continue;
      drive ||= d;
      if (!abs) {
        tail = `${p.slice(root.length)}\\${tail}`;
        abs = win32.isAbsolute(p);
      }
    }
    return `${drive}${abs ? '\\' : ''}${normalizeParts(tail, abs, /[\\/]+/)}` || '.';
  },
  relative(from, to) {
    check(from, 'from'); check(to, 'to');
    const f = win32.resolve(from), t = win32.resolve(to), rf = winRoot(f), rt = winRoot(t);
    const isShare = f.startsWith('\\\\') && t.startsWith('\\\\');
    if (!isShare && rf.toLowerCase() !== rt.toLowerCase()) return t;
    const a = f.slice(isShare ? 2 : rf.length).split('\\').filter(Boolean), b = t.slice(isShare ? 2 : rt.length).split('\\').filter(Boolean);
    if (isShare && a[0].toLowerCase() !== b[0].toLowerCase()) return t;
    let i = 0;
    while (i < a.length && i < b.length && a[i].toLowerCase() === b[i].toLowerCase()) i++;
    return [...a.slice(i).fill('..'), ...b.slice(i)].join('\\');
  },
  toNamespacedPath(p) {
    if (typeof p !== 'string' || !p) return p;
    const r = win32.resolve(p);
    if (/^\\\\[^.?\\]/.test(r)) return `\\\\?\\UNC\\${r.slice(2)}`;
    return /^[a-z]:\\/i.test(r) ? `\\\\?\\${r}` : r;
  },
});
for (const api of [posix, win32]) { api.posix = posix; api.win32 = win32; api._makeLong = api.toNamespacedPath; }
module.exports = isWindows ? win32 : posix;
