'use strict';
// Installs packages from an npm registry. Never runs their scripts.
const { Buffer } = require('buffer');
const process = require('process');
const fs = require('fs'), path = require('path'), zlib = require('zlib'), crypto = require('crypto');
const semver = require('internal/semver');
const LOCK = 'newww-lock.json';
const NAME = /^(?:@[a-z0-9~_-][a-z0-9._~-]*\/)?[a-z0-9~_-][a-z0-9._~-]*$/i;

/** Runs at most `n` calls of `fn` at a time. */
function limit(n, fn) {
  let running = 0;
  const waiting = [];
  return async (...args) => {
    if (running >= n) await new Promise((r) => waiting.push(r)); else running++;
    try { return await fn(...args); } finally { const next = waiting.shift(); if (next) next(); else running--; }
  };
}
const readJson = (f) => { try { return JSON.parse(fs.readFileSync(f, 'utf8')); } catch (e) { if (e.code === 'ENOENT') return null; throw new Error(`Cannot read ${f}: ${e.message}`); } };

/** Files of a tar archive, without its top directory. Links and anything outside are refused. */
function* untar(b) {
  const text = (at, n) => { const s = b.subarray(at, at + n), end = s.indexOf(0); return s.toString('utf8', 0, end < 0 ? n : end); };
  let longName, shared = {};
  for (let at = 0; at + 512 <= b.length && b[at] !== 0;) {
    const size = b[at + 124] & 0x80 ? Number(b.readBigUInt64BE(at + 128)) : parseInt(text(at + 124, 12).trim() || '0', 8);
    const type = String.fromCharCode(b[at + 156] || 48), start = at + 512, data = b.subarray(start, start + size);
    if (data.length < size) throw new Error('Package archive is cut short');
    const prefix = text(at + 257, 5) === 'ustar' ? text(at + 345, 155) : '';
    const name = longName ?? shared.path ?? (prefix ? `${prefix}/${text(at, 100)}` : text(at, 100));
    const mode = parseInt(text(at + 100, 8).trim() || '644', 8);
    at = start + Math.ceil(size / 512) * 512;
    if (type === 'x' || type === 'g') {
      for (let i = 0; i < data.length;) {
        const space = data.indexOf(32, i), len = parseInt(data.toString('latin1', i, space), 10);
        if (!(len > 0)) break;
        const [, k, v] = /^([^=]*)=(.*)\n$/s.exec(data.toString('utf8', space + 1, i + len)) ?? [];
        if (k === 'path') { if (type === 'x') longName = v; else shared = { path: v }; }
        i += len;
      }
      continue;
    }
    if (type === 'L') { longName = data.toString().replace(/\0.*$/s, ''); continue; }
    longName = undefined;
    if (type !== '0' && type !== '7') continue;
    const parts = name.split('/').filter((p) => p !== '' && p !== '.').slice(1);
    if (!parts.length) continue;
    if (parts.includes('..') || name.includes('\\') || name.includes('\0')) throw new Error(`Unsafe path in package archive: ${name}`);
    yield { file: parts.join('/'), data, mode: mode & 0o111 ? 0o755 : 0o644 };
  }
}
function checkIntegrity(bytes, dist, what) {
  // The strongest hash that is there counts.
  const known = (dist.integrity ?? '').split(/\s+/).map((s) => /^(sha512|sha384|sha256|sha1)-([A-Za-z0-9+/=]+)/.exec(s)).filter(Boolean);
  const best = ['sha512', 'sha384', 'sha256', 'sha1'].find((a) => known.some((m) => m[1] === a));
  const ok = best
    ? known.some((m) => m[1] === best && crypto.createHash(best).update(bytes).digest('base64') === m[2])
    : dist.shasum && crypto.createHash('sha1').update(bytes).digest('hex') === dist.shasum;
  if (!ok) throw new Error(`Integrity check failed for ${what}`);
}
/** Adds to an error which package it is about. */
const about = (what, work) => work.catch((e) => { throw e.message.includes(what) ? e : new Error(`${what}: ${e.message}`, { cause: e }); });
/** Archives are gzipped, apart from a few old ones that are plain tar. */
function unpack(b) {
  if (b[0] === 0x1F && b[1] === 0x8B) return untar(zlib.gunzipSync(b));
  // A tar header has the sum of its bytes, with the sum itself counted as spaces.
  let sum = 8 * 32;
  for (let i = 0; i < 512; i++) if (i < 148 || i >= 156) sum += b[i];
  if (sum !== parseInt(b.toString('latin1', 148, 156).trim(), 8)) throw new Error('Not a gzip or tar archive');
  return untar(b);
}
/** `npm:other-package@range` */
const ALIAS = /^npm:(@?[^@]+)(?:@(.*))?$/;
const aliased = (range) => { const m = ALIAS.exec(range); return [m[1], m[2] || 'latest']; };
/** We are Electron, so nobody needs a copy of it. */
const PROVIDED = new Set(['electron']);
const matchesPlatform = (list, own) => !list?.length || (!list.includes(`!${own}`) && (list.every((x) => x.startsWith('!')) || list.includes(own)));

class Installer {
  constructor(dir, { registry = process.env.NPM_CONFIG_REGISTRY || process.env.npm_config_registry || 'https://registry.npmjs.org/', log = () => {}, prod = false, dev = false } = {}) {
    this.dir = path.resolve(dir);
    this.prod = prod;
    this.dev = dev;
    this.registry = registry.endsWith('/') ? registry : `${registry}/`;
    this.log = log;
    this.meta = new Map();
    this.get = limit(12, async (url, headers) => {
      for (let attempt = 0; ; attempt++) {
        try {
          const r = await fetch(url, { headers });
          if (r.ok) return Buffer.from(await r.arrayBuffer());
          await r.body?.cancel();
          if (r.status < 500 && r.status !== 429) throw Object.assign(new Error(`${r.status} ${r.statusText}: ${url}`), { final: true, status: r.status });
          throw new Error(`${r.status} ${r.statusText}: ${url}`);
        } catch (e) {
          if (e.final || attempt >= 2) throw e.cause ? new Error(`${e.message}: ${e.cause.message} (${url})`) : e;
          await new Promise((r) => setTimeout(r, 500 * 2 ** attempt));
        }
      }
    });
    /** What goes where: path below the project, such as `node_modules/a/node_modules/b`. */
    this.tree = new Map();
    this.old = {};
    /** Versions to use wherever a package is needed. */
    this.overrides = {};
    this.temp = path.join(dir, 'node_modules', `.tmp-${process.pid}`);
    this.unpacked = 0;
  }
  metadata(name) {
    if (!NAME.test(name)) throw new Error(`Invalid package name: ${name}`);
    let m = this.meta.get(name);
    if (!m) {
      m = about(name, this.get(this.registry + name.replace('/', '%2f'), { accept: 'application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8' })
        .then((b) => JSON.parse(b), (e) => { throw e.status === 404 ? new Error(`Package not found: ${name}`) : e; }));
      this.meta.set(name, m);
    }
    return m;
  }
  /** The version of a package to use for `range`, with its details. */
  async pick(name, range) {
    if (ALIAS.test(range)) return this.pick(...aliased(range));
    range = range.trim() || '*';
    if (/^[a-z+]+:|\//i.test(range)) throw new Error(`Unsupported source for ${name}: ${range}`);
    const m = await this.metadata(name), tags = m['dist-tags'] ?? {}, versions = Object.keys(m.versions ?? {});
    let v;
    if (Object.hasOwn(tags, range)) v = tags[range];
    else if (tags.latest && semver.satisfies(tags.latest, range)) v = tags.latest;
    else v = semver.maxSatisfying(versions.filter((x) => !m.versions[x].deprecated), range) ?? semver.maxSatisfying(versions, range);
    if (!v || !Object.hasOwn(m.versions, v)) throw new Error(`No version of ${name} matches ${range}`);
    const p = m.versions[v];
    return {
      name: p.name, version: v, resolved: p.dist.tarball, integrity: p.dist.integrity, shasum: p.dist.integrity ? undefined : p.dist.shasum,
      dependencies: p.dependencies, optionalDependencies: p.optionalDependencies, peerDependencies: p.peerDependencies, peerDependenciesMeta: p.peerDependenciesMeta,
      os: p.os, cpu: p.cpu, bin: typeof p.bin === 'string' ? { [name.split('/').pop()]: p.bin } : p.bin, hasInstallScript: p.hasInstallScript,
    };
  }
  /** The entry that `name` resolves to from inside `at`, and where. */
  find(name, at) {
    for (let d = at; ; d = d.slice(0, Math.max(0, d.lastIndexOf('node_modules/') - 1))) {
      const p = `${d ? `${d}/` : ''}node_modules/${name}`;
      if (this.tree.has(p)) return p;
      if (!d) return null;
    }
  }
  /** Highest place where `name` can go without hiding it from others that found another one. */
  place(name, at) {
    let best = at;
    for (let d = at; ; d = d.slice(0, Math.max(0, d.lastIndexOf('node_modules/') - 1))) {
      if (this.tree.has(`${d ? `${d}/` : ''}node_modules/${name}`)) break;
      best = d;
      if (!d) break;
    }
    return `${best ? `${best}/` : ''}node_modules/${name}`;
  }
  async resolve(root) {
    let level = [{ at: '', deps: root }];
    while (level.length) {
      const wanted = level.flatMap(({ at, deps }) => deps.map((d) => ({ at, ...d })));
      // Fetched together, placed one after another, so that the result does not depend on timing.
      const picks = await Promise.all(wanted.map(async (w) => {
        const locked = this.locked(w);
        if (locked) return locked;
        try { return await this.pick(w.name, w.range); } catch (e) { if (w.optional) return null; throw e; }
      }));
      level = [];
      wanted.forEach((w, i) => {
        const found = this.find(w.name, w.at), pick = picks[i];
        if (found) {
          const { version } = this.tree.get(found);
          if (!semver.validRange(w.range) ? pick && version === pick.version : semver.satisfies(version, w.range)) return;
          if (w.peer) { this.log(`warning: ${w.at} wants ${w.name}@${w.range}, found ${version}`); return; }
        }
        if (!pick) return;
        if (!matchesPlatform(pick.os, process.platform) || !matchesPlatform(pick.cpu, process.arch)) {
          if (w.optional) return;
          throw new Error(`${w.name}@${pick.version} does not support ${process.platform} ${process.arch}`);
        }
        const p = this.place(w.name, w.peer ? w.at.slice(0, Math.max(0, w.at.lastIndexOf('node_modules/') - 1)) : w.at);
        this.tree.set(p, pick);
        level.push({ at: p, deps: this.needs(pick) });
      });
    }
  }
  needs(p) {
    const optional = p.optionalDependencies ?? {}, meta = p.peerDependenciesMeta ?? {};
    const own = Object.entries(p.dependencies ?? {}).filter(([k]) => !Object.hasOwn(optional, k)).map(([name, range]) => ({ name, range }));
    return [
      ...own,
      ...Object.entries(optional).map(([name, range]) => ({ name, range, optional: true })),
      ...Object.entries(p.peerDependencies ?? {}).filter(([k]) => !meta[k]?.optional).map(([name, range]) => ({ name, range, peer: true })),
    ].filter((d) => !PROVIDED.has(d.name)).map((d) => (Object.hasOwn(this.overrides, d.name) ? { ...d, range: this.overrides[d.name] } : d)).sort((a, b) => (a.name < b.name ? -1 : 1));
  }
  /** Entry of the lock file that would be used here, if it still fits. */
  locked({ name, range, at, fresh }) {
    if (fresh) return null;
    const [real, wanted] = ALIAS.test(range) ? aliased(range) : [name, range];
    for (let d = at; ; d = d.slice(0, Math.max(0, d.lastIndexOf('node_modules/') - 1))) {
      const p = this.old[`${d ? `${d}/` : ''}node_modules/${name}`];
      if (p) return p.resolved && (p.integrity || p.shasum) && p.name === real && semver.satisfies(p.version, wanted) ? p : null;
      if (!d) return null;
    }
  }
  installed(p, entry) {
    const old = this.old[p];
    return old?.name === entry.name && old.version === entry.version && old.integrity === entry.integrity && fs.existsSync(path.join(this.dir, p, 'package.json'));
  }
  download(p, entry) {
    const what = `${entry.name}@${entry.version}`;
    return about(what, this.fetchTo(path.join(this.dir, p), entry, what));
  }
  /** Folders of runs that were killed. Process ids are used again, so one like ours is not ours either. */
  sweep() {
    const modules = path.join(this.dir, 'node_modules');
    const lives = (pid) => { try { process.kill(pid, 0); return true; } catch (e) { return e.code === 'EPERM'; } };
    for (const f of fs.existsSync(modules) ? fs.readdirSync(modules) : []) {
      const pid = +/^\.tmp-(\d+)$/.exec(f)?.[1];
      if (pid && (pid === process.pid || !lives(pid))) fs.rmSync(path.join(modules, f), { recursive: true });
    }
  }
  /** Unpacks into the temporary folder. The function returned puts it in place. */
  async fetchTo(target, entry, what) {
    const url = new URL(entry.resolved);
    if (url.protocol !== 'https:' && url.origin !== new URL(this.registry).origin) throw new Error(`Refusing insecure download of ${what}: ${url}`);
    const bytes = await this.get(url.href);
    checkIntegrity(bytes, entry, what);
    const temp = path.join(this.temp, String(this.unpacked++));
    const dirs = new Set();
    for (const { file, data, mode } of unpack(bytes)) {
      const full = path.join(temp, file), dir = path.dirname(full);
      if (!dirs.has(dir)) { fs.mkdirSync(dir, { recursive: true }); dirs.add(dir); }
      fs.writeFileSync(full, data, { mode });
    }
    return () => {
      // Packages nested in the old copy are put back by their own entries.
      const nested = path.join(target, 'node_modules');
      if (fs.existsSync(nested) && !fs.existsSync(path.join(temp, 'node_modules'))) fs.renameSync(nested, path.join(temp, 'node_modules'));
      fs.rmSync(target, { recursive: true, force: true });
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.renameSync(temp, target);
    };
  }
  linkBins() {
    const bin = path.join(this.dir, 'node_modules/.bin');
    for (const [p, { bin: list }] of this.tree) {
      if (p.lastIndexOf('node_modules/') !== 0) continue;
      for (const [name, file] of Object.entries(list ?? {})) {
        const target = path.join(this.dir, p, file), link = path.join(bin, name);
        if (/[/\\]|^\.+$/.test(name) || !target.startsWith(path.join(this.dir, p) + path.sep) || !fs.existsSync(target)) continue;
        fs.mkdirSync(bin, { recursive: true });
        fs.rmSync(link, { force: true });
        fs.symlinkSync(path.relative(bin, target), link);
        fs.chmodSync(target, 0o755);
      }
    }
  }
  async add(specs) {
    const file = path.join(this.dir, 'package.json'), text = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
    const pkg = text ? readJson(file) : {};
    this.old = readJson(path.join(this.dir, LOCK))?.packages ?? {};
    for (const [name, range] of Object.entries(pkg.overrides ?? {})) {
      if (typeof range === 'string') this.overrides[name] = range[0] === '$' ? pkg.dependencies?.[range.slice(1)] ?? pkg.devDependencies?.[range.slice(1)] ?? '*' : range;
      else this.log(`warning: overrides that are only for packages inside ${name} are ignored`);
    }
    const added = specs.map((s) => {
      const m = /^(@?[^@]+)(?:@(.*))?$/.exec(s);
      if (!m || !NAME.test(m[1])) throw new Error(`Invalid package: ${s}`);
      return { name: m[1], range: m[2] || 'latest', fresh: true };
    }).filter(({ name }) => {
      if (PROVIDED.has(name)) this.log(`note: ${name} is built in, so it was not added`);
      return !PROVIDED.has(name);
    });
    const names = new Set(added.map((a) => a.name));
    const root = this.needs({ ...pkg, dependencies: { ...(this.prod ? {} : pkg.devDependencies), ...pkg.dependencies } }).filter((d) => !names.has(d.name));
    await this.resolve([...added, ...root]);

    this.sweep();
    const todo = [...this.tree].filter(([p, e]) => !this.installed(p, e));
    const downloads = todo.map(([p, e]) => this.download(p, e));
    try {
      const placed = await Promise.all(downloads);
      // Outer packages first: they bring the directory the inner ones go into.
      todo.map(([p], i) => [p, placed[i]]).sort((a, b) => a[0].length - b[0].length).forEach(([, put]) => put());
    } finally {
      await Promise.allSettled(downloads);
      fs.rmSync(this.temp, { recursive: true, force: true });
    }
    for (const p of Object.keys(this.old)) {
      if (!this.tree.has(p) && /^node_modules\//.test(p) && !p.split('/').includes('..')) fs.rmSync(path.join(this.dir, p), { recursive: true, force: true });
    }
    this.linkBins();

    if (added.length) {
      const [list, other] = this.dev ? ['devDependencies', 'dependencies'] : ['dependencies', 'devDependencies'];
      const deps = { ...pkg[list] };
      for (const { name, range } of added) {
        const { version } = this.tree.get(`node_modules/${name}`);
        deps[name] = range === 'latest' || !semver.validRange(range) ? `^${version}` : range;
        if (pkg[other]) delete pkg[other][name];
      }
      pkg[list] = Object.fromEntries(Object.entries(deps).sort(([a], [b]) => (a < b ? -1 : 1)));
      fs.writeFileSync(file, `${JSON.stringify(pkg, null, /^[ \t]+/m.exec(text)?.[0] ?? 2)}\n`);
    }
    // Without the development packages, what is known about them stays for the next full install.
    const known = new Map([...(this.prod ? Object.entries(this.old) : []), ...this.tree]);
    const packages = Object.fromEntries([...known].sort(([a], [b]) => (a < b ? -1 : 1)));
    fs.writeFileSync(path.join(this.dir, LOCK), `${JSON.stringify({ lockfileVersion: 1, packages }, null, 2)}\n`);
    const scripts = todo.filter(([, e]) => e.hasInstallScript).map(([, e]) => e.name);
    if (scripts.length) this.log(`note: install scripts were not run for ${scripts.join(', ')}`);
    const { needsAddon, packageOf, advice } = require('internal/addons');
    const native = todo.filter(([p, e]) => needsAddon(e, path.join(this.dir, p))).map(([p]) => packageOf(`/${p}`));
    for (const name of new Set(native)) this.log(`warning: ${advice(name)}`);
    return { installed: todo.map(([p, e]) => ({ path: p, name: e.name, version: e.version })), total: this.tree.size };
  }
}
module.exports = { add: (dir, specs = [], options) => new Installer(dir, options).add(specs), untar };
