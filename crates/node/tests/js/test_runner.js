// `node:test`, tested with itself.
const { test, describe, it, mock, run } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('fs'), path = require('path');
const { spawnSync } = require('child_process');
const sample = path.join(__dirname, 'fixtures/sample.test.js');
const cli = (...args) => spawnSync(process.execPath, ['--test', ...args], { encoding: 'utf8', env: { ...process.env, NO_COLOR: '1' } });
const steady = (s) => s.replace(/\(\d+(\.\d+)?ms\)/g, '(ms)').replace(/duration_ms [\d.]+/, 'duration_ms');

test('modules need the prefix', () => {
  assert.throws(() => require('test'), { code: 'MODULE_NOT_FOUND' });
  assert.ok(require('module').builtinModules.includes('node:test'));
});
describe('running files', { concurrency: true }, () => {
  it('reports in the style of spec', () => {
    const r = cli(sample), out = steady(r.stdout);
    assert.equal(r.status, 1, r.stderr);
    for (const s of [
      '▶ suite\n  ✔ passes (ms)\n  ✖ fails (ms)\n  ﹣ is skipped (ms) # SKIP\n  ⚠ is to do (ms) # TODO\n  ▶ inner\n    ✔ waits (ms)\n  ✔ inner (ms)\n',
      'before,root,> passes,< passes,root,> fails,< fails,root,> is to do,< is to do,root,> waits,< waits\n✖ suite (ms)\n',
      '▶ subtests\n  ✔ one (ms)\n  ✔ callback (ms)\n✔ subtests (ms)\nℹ a note\n✖ too slow (ms)\n✖ plan (ms)\n✖ late error (ms)\n✖ snapshot (ms)\n',
      'ℹ tests 12\nℹ suites 2\nℹ pass 5\nℹ fail 4\nℹ cancelled 1\nℹ skipped 1\nℹ todo 1\nℹ duration_ms\n',
      '1 !== 2', 'test timed out after 20ms', 'plan expected 2 assertions but received 1', 'Error: late\n', "Snapshot 'snapshot 1' not found",
    ]) assert.ok(out.includes(s), `${s}\nis not in\n${out}`);
    assert.match(out, /test at .*sample\.test\.js:12:\d+\n✖ fails/);
  });
  it('runs only what is asked for', () => {
    const r = cli('--test-name-pattern=waits', '--test-name-pattern', '/^ONE$|subtests/i', '--test-reporter=tap', sample);
    assert.equal(r.status, 0, r.stdout);
    assert.match(r.stdout, /^TAP version 13\n# Subtest: suite\n {4}# Subtest: inner\n {8}# Subtest: waits\n {8}ok 1 - waits\n {8} {2}---\n/);
    assert.match(r.stdout, /\nok 2 - subtests\n[^]*\n1\.\.2\n# tests 4\n/);
    assert.ok(!r.stdout.includes('fails'));
  });
  it('writes snapshots and other reports', () => {
    const dir = fs.mkdtempSync(path.resolve('snapshots-')), file = path.join(dir, 'sample.test.js');
    fs.copyFileSync(sample, file);
    cli('--test-update-snapshots', file);
    assert.equal(fs.readFileSync(`${file}.snapshot`, 'utf8'), 'exports[`snapshot 1`] = `\n{\n  "a": "\\`\\${1}\\`"\n}\n`;\n');
    const r = cli('--test-reporter=junit', '--test-reporter-destination', path.join(dir, 'out.xml'), '--test-reporter=dot', '--test-reporter-destination=stdout', file);
    assert.match(r.stdout, /^\.X\.X\./);
    const xml = fs.readFileSync(path.join(dir, 'out.xml'), 'utf8');
    assert.match(xml, /<testsuite name="suite" .*tests="5" failures="2" skipped="1">/);
    assert.match(xml, /<testcase name="snapshot"[^>]*\/>/);
  });
  it('finds files, and counts those without tests', async () => {
    const dir = fs.mkdtempSync(path.resolve('files-'));
    for (const [name, text] of Object.entries({ 'a.test.js': "require('node:test')('a', () => {})", 'test/b.mjs': "import { it } from 'node:test'; it('b', () => {});", 'node_modules/c.test.js': '', 'lib.js': 'x', 'test-d.cjs': 'throw 1' })) {
      fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
      fs.writeFileSync(path.join(dir, name), text);
    }
    const seen = [];
    const events = run({ cwd: dir });
    events.on('test:pass', (d) => seen.push(d.name)).on('test:fail', (d) => seen.push(path.basename(d.name)));
    let summary;
    for await (const { type, data } of events) if (type === 'test:summary') summary = data;
    assert.deepEqual(seen, ['a', 'test-d.cjs', 'b']);
    assert.deepEqual([summary.success, summary.counts.tests, summary.counts.failed], [false, 3, 1]);
  });
});
describe('mocks', () => {
  it('records calls', (t) => {
    const sum = t.mock.fn((a, b) => a + b);
    assert.equal(sum(1, 2), 3);
    sum.mock.mockImplementationOnce(() => { throw new Error('no'); });
    assert.throws(() => sum.call('self', 3), /no/);
    const [first, second] = sum.mock.calls;
    assert.deepEqual([first.arguments, first.result, first.error], [[1, 2], 3, undefined]);
    assert.deepEqual([second.arguments, second.this, second.error.message], [[3], 'self', 'no']);
    sum.mock.resetCalls();
    assert.equal(sum.mock.callCount(), 0);
    class A { constructor(x) { this.x = x; } }
    const B = t.mock.fn(A), b = new B(5);
    assert.ok(b instanceof A && b.x === 5 && B.mock.calls[0].target === B);
  });
  it('replaces methods and gives them back', () => {
    class Base { get size() { return 1; } go() { return 'base'; } }
    const o = new Base();
    const go = mock.method(o, 'go', () => 'mock', { times: 1 });
    mock.getter(o, 'size', () => 2);
    assert.deepEqual([o.go(), o.go(), o.size, go.mock.callCount(), new Base().go()], ['mock', 'base', 2, 2, 'base']);
    mock.restoreAll();
    assert.deepEqual([o.go(), o.size, Object.keys(o), Object.hasOwn(o, 'go')], ['base', 1, [], false]);
    assert.throws(() => mock.method(o, 'nope'), { code: 'ERR_INVALID_ARG_VALUE' });
  });
  it('controls time', async (t) => {
    const real = Date, { timers } = t.mock, log = [];
    timers.enable({ now: 1000 });
    setTimeout(() => log.push('b'), 20);
    setTimeout((x) => log.push(x), 10, 'a');
    clearTimeout(setTimeout(() => log.push('never'), 5));
    const every = setInterval(() => log.push(Date.now()), 15);
    const promised = require('timers/promises').setTimeout(30, 'value');
    timers.tick(9);
    assert.deepEqual(log, []);
    timers.tick(21);
    clearInterval(every);
    assert.deepEqual(log, ['a', 1015, 'b', 1030]);
    assert.equal(await promised, 'value');
    assert.deepEqual([new Date().getTime(), new Date(5).getTime(), Date.now(), new Date() instanceof Date], [1030, 5, 1030, true]);
    timers.setTime(5000);
    assert.equal(Date.now(), 5000);
    timers.reset();
    assert.equal(Date, real);
  });
});
test('mocks of modules', async (t) => {
  fs.writeFileSync('dep.mjs', 'export const real = 1;');
  fs.writeFileSync('uses.mjs', 'import { real } from "./dep.mjs"; import os from "os"; export default [real, os.hostname()];');
  const dep = t.mock.module(path.resolve('dep.mjs'), { namedExports: { real: 'not' } });
  const os = t.mock.module('node:os', { defaultExport: { hostname: () => 'here' }, cache: true });
  assert.deepEqual((await import(path.resolve('uses.mjs'))).default, ['not', 'here']);
  assert.equal(require('os').hostname(), 'here');
  assert.equal(require('os'), require('node:os'));
  assert.throws(() => t.mock.module('os'), { code: 'ERR_INVALID_STATE' });
  dep.restore();
  os.restore();
  assert.equal((await import(path.resolve('dep.mjs'))).real, 1);
  assert.equal(typeof require('os').cpus, 'function');
});
test('the source of failed assertions', () => {
  const a = 1;
  assert.throws(() => assert.ok(a === 2 && 'x'), { message: "The expression evaluated to a falsy value:\n\n  assert.ok(a === 2 && 'x')\n" });
});
test('waiting', async (t) => {
  let n = 0;
  assert.equal(await t.waitFor(() => { if (++n < 3) throw new Error('not yet'); return n; }, { interval: 1 }), 3);
  assert.equal(t.fullName, 'waiting');
});
