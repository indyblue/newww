const test = require('./fixtures/harness.js');
const assert = require('node:assert');
const fs = require('fs'), path = require('path'), Module = require('module');
const write = (files) => { for (const [f, s] of Object.entries(files)) { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, s); } };
const here = Module.createRequire(path.resolve('main.js'));

test('wrapper variables', () => {
  assert.strictEqual(__filename, module.filename);
  assert.strictEqual(__dirname, path.dirname(__filename));
  assert.strictEqual(this, module.exports);
  assert.strictEqual(require.main, module);
  assert.strictEqual(module.exports, exports);
  assert.ok(module.paths[0].endsWith('node_modules'));
});
test('files, directories, json and the cache', () => {
  write({ 'a/index.js': 'exports.n = (exports.n || 0) + 1; exports.up = require("../b.json")', 'b.json': '{"v":[1]}', 'c.cjs': 'module.exports = __filename', 'pkg/package.json': '{"main":"lib/x"}', 'pkg/lib/x.js': 'module.exports="x"' });
  assert.strictEqual(here('./a').n, 1);
  assert.strictEqual(here('./a/index').n, 1);
  assert.strictEqual(here('./a').up, here('./b'));
  assert.strictEqual(here('./c.cjs'), path.resolve('c.cjs'));
  assert.strictEqual(here('./pkg'), 'x');
  delete here.cache[here.resolve('./a')];
  assert.notStrictEqual(here.cache, undefined);
});
test('cycles see partial exports', () => {
  write({ 'x.js': 'exports.a = 1; exports.y = require("./y"); exports.b = 2', 'y.js': 'const x = require("./x"); exports.seen = Object.keys(x)' });
  assert.deepStrictEqual(here('./x').y.seen, ['a']);
});
test('errors', () => {
  assert.throws(() => here('./nope'), { code: 'MODULE_NOT_FOUND', message: /Cannot find module '.\/nope'/ });
  assert.throws(() => here('nope'), { code: 'MODULE_NOT_FOUND' });
  assert.throws(() => here('node:nope'), { code: 'ERR_UNKNOWN_BUILTIN_MODULE' });
  assert.throws(() => here(5), { code: 'ERR_INVALID_ARG_TYPE' });
  write({ 'bad.js': 'exports.x = 1; throw new Error("boom")', 'syntax.js': 'let let = 1' });
  assert.throws(() => here('./bad'), /boom/);
  assert.throws(() => here('./bad'), /boom/);
  assert.throws(() => here('./syntax'), SyntaxError);
});
test('exports and imports maps', async () => {
  write({
    'node_modules/m/package.json': JSON.stringify({ name: 'm', version: '1.0.0', imports: { '#in': './in.js', '#dep': 'other' }, exports: { '.': { import: './i.mjs', require: './r.js' }, './f/*': './files/*.js', './f/secret': null, './package.json': './package.json' } }),
    'node_modules/m/i.mjs': 'export default "import"; export { default as inner } from "#in"',
    'node_modules/m/r.js': 'module.exports = ["require", require("#in"), require("#dep"), require("m/f/a")]',
    'node_modules/m/in.js': 'module.exports = "inner"', 'node_modules/m/files/a.js': 'module.exports = "file a"', 'node_modules/m/files/secret.js': '',
    'node_modules/other/index.js': 'module.exports = "other"',
  });
  assert.deepStrictEqual(here('m'), ['require', 'inner', 'other', 'file a']);
  const m = await import(path.resolve('node_modules/m/i.mjs'));
  assert.deepStrictEqual([m.default, m.inner], ['import', 'inner']);
  assert.throws(() => here('m/f/secret'), { code: 'ERR_PACKAGE_PATH_NOT_EXPORTED' });
  assert.throws(() => here('m/in.js'), { code: 'ERR_PACKAGE_PATH_NOT_EXPORTED' });
  assert.strictEqual(here('m/package.json').version, '1.0.0');
});
test('CommonJS from ES modules and back', async () => {
  write({
    'cjs.js': 'exports.named = 1; exports.default = 2; module.exports.fn = () => 3',
    'esm.mjs': 'import all, { named, fn } from "./cjs.js"; import * as ns from "./cjs.js"; export default [all.named, named, fn(), Object.keys(ns)]; export const url = import.meta.url, dir = import.meta.dirname',
    'tla.mjs': 'await new Promise((r) => setTimeout(r, 1)); export const v = 1',
    'type/package.json': '{"type":"module"}', 'type/a.js': 'export const here = import.meta.filename; export { default as fs, readFileSync } from "fs"',
    'detect.js': 'import path from "path"; export const sep = path.sep',
  });
  const m = here('./esm.mjs');
  assert.deepStrictEqual(m.default.slice(0, 3), [1, 1, 3]);
  assert.ok(m.default[3].includes('named'));
  assert.strictEqual(m.url, require('url').pathToFileURL(path.resolve('esm.mjs')).href);
  assert.strictEqual(m.dir, process.cwd());
  assert.throws(() => here('./tla.mjs'), { code: 'ERR_REQUIRE_ASYNC_MODULE' });
  assert.strictEqual((await import(path.resolve('tla.mjs'))).v, 1);
  const t = here('./type/a.js');
  assert.strictEqual(t.here, path.resolve('type/a.js'));
  assert.strictEqual(t.readFileSync, fs.readFileSync);
  assert.strictEqual(here('./detect').sep, path.sep);
  await assert.rejects(import('nothing-here'), { code: 'ERR_MODULE_NOT_FOUND' });
});
test('built-in modules', () => {
  assert.strictEqual(process.getBuiltinModule('fs'), fs);
  assert.strictEqual(process.getBuiltinModule('node:path'), path);
  assert.strictEqual(process.getBuiltinModule('nope'), undefined);
  assert.ok(Module.builtinModules.includes('fs/promises') && Module.isBuiltin('node:os') && !Module.isBuiltin('internal/errors'));
  assert.throws(() => here('internal/errors'), { code: 'MODULE_NOT_FOUND' });
  assert.deepStrictEqual(here.resolve('fs'), 'fs');
});
test('hooks libraries rely on', () => {
  Module._extensions['.txt'] = (m, f) => { m.exports = fs.readFileSync(f, 'utf8'); };
  write({ 'note.txt': 'text!' });
  assert.strictEqual(here('./note.txt'), 'text!');
  const m = new Module('virtual.js');
  m._compile('module.exports = 6 * 7', path.resolve('virtual.js'));
  assert.strictEqual(m.exports, 42);
});
