// Run by ../test_runner.js; some of these are meant to fail.
const { test, describe, it, before, after, beforeEach, afterEach } = require('node:test');
const assert = require('node:assert');
const log = [];
beforeEach(() => log.push('root'));
describe('suite', () => {
  before(() => log.push('before'));
  beforeEach((t) => log.push(`> ${t.name}`));
  afterEach((t) => log.push(`< ${t.name}`));
  after(() => console.log(log.join()));
  it('passes', () => {});
  it('fails', () => assert.strictEqual(1, 2));
  it.skip('is skipped', () => assert.fail());
  it.todo('is to do', () => assert.fail());
  describe('inner', () => it('waits', () => new Promise((r) => setTimeout(r, 2))));
});
test('subtests', async (t) => {
  t.diagnostic('a note');
  await t.test('one', () => {});
  await t.test('callback', (_t, done) => setTimeout(done, 1));
});
test('too slow', { timeout: 20 }, () => new Promise(() => {}));
test('plan', (t) => { t.plan(2); t.assert.ok(true); });
test('late error', () => { setTimeout(() => { throw new Error('late'); }, 1); return new Promise((r) => setTimeout(r, 20)); });
test('snapshot', (t) => t.assert.snapshot({ a: '`${1}`' }));
