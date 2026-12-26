const assert = require('node:assert/strict');
const http = require('node:http'), fs = require('node:fs'), path = require('node:path'), zlib = require('node:zlib'), crypto = require('node:crypto');
const { once } = require('node:events');
const { promisify } = require('node:util');
const execFile = promisify(require('node:child_process').execFile);
const test = require('./fixtures/harness');
const installer = path.join(path.dirname(process.execPath), 'npm_add');

function tar(files, plain) {
  const parts = [];
  for (const [name, body] of Object.entries(files)) {
    const h = Buffer.alloc(512), data = Buffer.from(body);
    h.write(name, 0);
    h.write('0000644\0', 100);
    h.write(`${data.length.toString(8).padStart(11, '0')}\0`, 124);
    h.write('0', 156);
    // Archives without compression are so old that they lack this too.
    if (!plain) h.write('ustar\0', 257);
    h.fill(' ', 148, 156);
    h.write(`${h.reduce((a, b) => a + b).toString(8).padStart(6, '0')}\0 `, 148);
    parts.push(h, data, Buffer.alloc((512 - (data.length % 512)) % 512));
  }
  const all = Buffer.concat([...parts, Buffer.alloc(1024)]);
  return plain ? all : zlib.gzipSync(all);
}
/** `{ name: { version: package.json fields } }`, served like the npm registry does. */
async function registry(packages, fn) {
  const files = new Map(), log = [];
  const server = http.createServer((req, res) => {
    log.push(req.url);
    const body = files.get(req.url);
    if (!body) { res.statusCode = 404; res.end('{}'); return; }
    res.end(body);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = `http://127.0.0.1:${server.address().port}/`;
  for (const [name, versions] of Object.entries(packages)) {
    const doc = { name, 'dist-tags': {}, versions: {} };
    for (const [version, { files: extra, broken, plain, junk, ...fields }] of Object.entries(versions)) {
      const file = `/${name}/-/${version}.tgz`;
      const bytes = junk ? Buffer.from('no archive') : tar({ 'package/package.json': JSON.stringify({ name, version, ...fields }), 'package/index.js': `module.exports = '${name}@${version}';`, ...extra }, plain);
      files.set(file, bytes);
      const integrity = `sha512-${crypto.createHash('sha512').update(broken ? 'other' : bytes).digest('base64')}`;
      doc.versions[version] = { name, version, ...fields, dist: { tarball: base + file.slice(1), integrity } };
      doc['dist-tags'].latest = version;
    }
    files.set(`/${name.replace('/', '%2f')}`, JSON.stringify(doc));
  }
  const dir = fs.mkdtempSync('app-');
  const add = (...args) => execFile(installer, [dir, ...args], { env: { ...process.env, NPM_CONFIG_REGISTRY: base } });
  const read = (f) => fs.readFileSync(path.join(dir, f), 'utf8');
  try { await fn({ dir: path.resolve(dir), add, read, log }); } finally { server.closeAllConnections(); server.close(); }
}

test('hoists, nests, links and locks', () => registry({
  app: { '1.0.0': {}, '1.2.0': { dependencies: { dep: '^1.0.0', '@s/scoped': '*' }, bin: './cli.js', files: { 'package/cli.js': '#!/usr/bin/env node\n' }, scripts: { postinstall: 'touch ran' }, hasInstallScript: true } },
  dep: { '1.0.0': {}, '1.5.0': {}, '2.0.0': {} },
  '@s/scoped': { '0.1.0': { optionalDependencies: { missing: '1', other: '1' } } },
  other: { '1.0.0': { os: ['plan9'] } },
}, async ({ dir, add, read, log }) => {
  fs.writeFileSync(path.join(dir, 'package.json'), '{\n    "name": "x"\n}');
  const { stdout } = await add('app', 'dep@2');
  assert.match(stdout, /\+ app@1\.2\.0/);
  assert.match(stdout, /install scripts were not run for app/);
  const load = require('node:module').createRequire(path.join(dir, 'main.js'));
  assert.equal(load('dep'), 'dep@2.0.0');
  assert.equal(load('app'), 'app@1.2.0');
  assert.equal(read('node_modules/app/node_modules/dep/index.js'), "module.exports = 'dep@1.5.0';");
  assert.equal(load('@s/scoped'), '@s/scoped@0.1.0');
  assert.equal(fs.existsSync(path.join(dir, 'node_modules/other')), false);
  assert.ok(fs.statSync(path.join(dir, 'node_modules/.bin/app')).mode & 0o100);
  assert.deepEqual(JSON.parse(read('package.json')), { name: 'x', dependencies: { app: '^1.2.0', dep: '2' } });
  assert.match(read('package.json'), /^ {4}"name"/m);

  // From the lock file, only the archives are needed.
  fs.rmSync(path.join(dir, 'node_modules'), { recursive: true });
  log.length = 0;
  await add();
  assert.equal(load.resolve('app'), path.join(dir, 'node_modules/app/index.js'));
  assert.ok(!log.includes('/app') && log.includes('/app/-/1.2.0.tgz'));
  log.length = 0;
  assert.match((await add()).stdout, /already up to date/);
  assert.ok(!log.some((u) => u.endsWith('.tgz')));
}));
test('old archives, electron, development packages', () => registry({
  old: { '1.0.0': { plain: true, dependencies: { electron: '^7' } } }, tool: { '1.0.0': {} },
}, async ({ dir, add, read, log }) => {
  fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ dependencies: { old: '1' }, devDependencies: { tool: '1', electron: '7' } }));
  const has = (name) => fs.existsSync(path.join(dir, 'node_modules', name, 'index.js'));
  await add();
  assert.deepEqual(['old', 'tool', 'electron'].map(has), [true, true, false]);
  await add('--prod');
  assert.deepEqual(['old', 'tool'].map(has), [true, false]);
  assert.match(read('newww-lock.json'), /node_modules\/tool/);
  assert.match((await add('electron')).stdout, /electron is built in/);
  assert.ok(has('tool'));
  assert.ok(!log.some((u) => u.includes('electron')));
  assert.equal(JSON.parse(read('package.json')).dependencies.electron, undefined);
}));
test('add -D', () => registry({ dep: { '1.0.0': {} }, tool: { '2.0.0': {} } }, async ({ add, read }) => {
  await add('dep', 'tool');
  await add('-D', 'tool');
  const { dependencies, devDependencies } = JSON.parse(read('package.json'));
  assert.deepEqual([dependencies, devDependencies], [{ dep: '^1.0.0' }, { tool: '^2.0.0' }]);
  await assert.rejects(add('--global', 'dep'), /unknown option --global/);
}));
test('overrides', () => registry({
  app: { '1.0.0': { dependencies: { native: '^1.0.0', dep: '^1.0.0' } } }, native: { '1.0.0': {} }, dep: { '1.0.0': {}, '2.0.0': {} }, '@s/wasm': { '1.0.0': {}, '3.0.0': {} },
}, async ({ dir, add, read, log }) => {
  await add('app');
  assert.match(read('node_modules/native/index.js'), /native@1/);
  const pkg = JSON.parse(read('package.json'));
  fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ ...pkg, overrides: { native: 'npm:@s/wasm@1', dep: '2' } }));
  const { stdout } = await add();
  assert.match(stdout, /\+ @s\/wasm@1\.0\.0\n\+ dep@2\.0\.0/);
  assert.match(read('node_modules/native/index.js'), /@s\/wasm@1/);
  log.length = 0;
  assert.match((await add()).stdout, /up to date/);
  assert.deepEqual(log, []);
}));
test('refuses bad packages and leaves nothing behind', () => registry({
  good: { '1.0.0': {} }, junk: { '1.0.0': { junk: true } }, tampered: { '1.0.0': { broken: true } }, escaping: { '1.0.0': { files: { 'package/../../evil': 'x' } } },
}, async ({ dir, add }) => {
  for (const [name, message] of [['tampered', /Integrity check failed for tampered@1\.0\.0/], ['escaping', /escaping@1\.0\.0: Unsafe path/], ['junk', /junk@1\.0\.0: Not a gzip or tar/], ['nothing', /Package not found: nothing/], ['good@9', /No version of good matches 9/], ['../x', /Invalid package/]]) {
    await assert.rejects(add('good', name), (e) => message.test(e.stderr));
    assert.deepEqual(fs.readdirSync(dir, { recursive: true }).filter((f) => f !== 'node_modules'), []);
  }
  assert.equal(fs.existsSync('evil'), false);
}));

test('native addons', () => registry({
  'better-sqlite3': { '1.0.0': { dependencies: { bindings: '1' }, files: { 'package/index.js': "module.exports = () => require('bindings')('better_sqlite3.node');" } } },
  bindings: { '1.0.0': {} },
  addon: { '1.0.0': { dependencies: { 'node-gyp-build': '1' }, files: { 'package/index.js': "module.exports = () => require('node-gyp-build')(__dirname);" } } },
  'node-gyp-build': { '1.0.0': {} },
  '@s/fast': { '1.0.0': { optionalDependencies: { '@s/fast-linux-x64-gnu': '1' }, files: { 'package/index.js': "exports.missing = () => require('./fast.node'); exports.there = () => require('@s/fast-linux-x64-gnu');" } } },
  '@s/fast-linux-x64-gnu': { '1.0.0': { main: 'fast.node', files: { 'package/fast.node': 'ELF' } } },
}, async ({ dir, add }) => {
  const { stdout } = await add('better-sqlite3', 'addon', '@s/fast');
  assert.match(stdout, /warning: better-sqlite3 needs a native addon, .* Use node:sqlite/);
  assert.match(stdout, /warning: addon needs a native addon, .* Look for/);
  assert.equal(stdout.match(/warning: @s\/fast needs/g).length, 1);
  assert.doesNotMatch(stdout, /warning: (bindings|node-gyp-build)/);
  const load = require('node:module').createRequire(path.join(dir, 'main.js'));
  assert.throws(load('better-sqlite3'), { code: 'ERR_DLOPEN_FAILED', message: /^better-sqlite3 needs .* Use node:sqlite/ });
  assert.throws(load('addon'), { message: /^addon needs/ });
  assert.throws(load('@s/fast').missing, { code: 'MODULE_NOT_FOUND', message: /^@s\/fast needs .*fast\.node/ });
  assert.throws(load('@s/fast').there, { code: 'ERR_DLOPEN_FAILED', message: /^@s\/fast needs/ });
  assert.throws(() => load('./nothing'), { code: 'MODULE_NOT_FOUND', message: /^Cannot find module/ });
}));

test('what a killed run has left goes with the next one', () => registry({ a: { '1.0.0': {} } }, async ({ dir, add }) => {
  const { pid } = require('node:child_process').spawnSync('true');
  const temp = (id) => path.join(dir, `node_modules/.tmp-${id}`);
  // That of a process that lives may still be in use.
  for (const id of [pid, process.pid]) fs.mkdirSync(path.join(temp(id), '0/lib'), { recursive: true });
  await add('a');
  assert.deepEqual(fs.readdirSync(path.join(dir, 'node_modules')).sort(), [`.tmp-${process.pid}`, 'a']);
}));
