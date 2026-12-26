// Only runs in full with the `sqlite` feature.
const test = require('./fixtures/harness.js');
const assert = require('assert'), fs = require('fs'), { isBuiltin, builtinModules } = require('module');

if (!isBuiltin('node:sqlite')) {
  test('says why it is missing', () => {
    assert.throws(() => require('node:sqlite'), { code: 'ERR_UNKNOWN_BUILTIN_MODULE', message: /cargo feature `sqlite`/ });
    assert.ok(!builtinModules.includes('node:sqlite'));
  });
  return;
}
const { DatabaseSync, StatementSync } = require('node:sqlite');
const plain = (v) => JSON.parse(JSON.stringify(v));

test('only with the prefix', () => {
  assert.throws(() => require('sqlite'), { code: 'MODULE_NOT_FOUND' });
  assert.ok(builtinModules.includes('node:sqlite'));
});
test('files and reading back', () => {
  const db = new DatabaseSync('a.db');
  db.exec('CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, n REAL, b BLOB); CREATE TABLE empty (x)');
  const add = db.prepare('INSERT INTO t (name, n, b) VALUES (?, ?, ?)');
  assert.deepStrictEqual(add.run('é\u{1F600}', 1.5, new Uint8Array([1, 2, 255])), { changes: 1, lastInsertRowid: 1 });
  assert.deepStrictEqual(add.run(null, 7, Buffer.alloc(0)), { changes: 1, lastInsertRowid: 2 });
  const row = db.prepare('SELECT * FROM t WHERE id = ?').get(1);
  assert.strictEqual(Object.getPrototypeOf(row), null);
  assert.deepStrictEqual({ ...row }, { id: 1, name: 'é\u{1F600}', n: 1.5, b: new Uint8Array([1, 2, 255]) });
  assert.strictEqual(db.prepare('SELECT * FROM t WHERE id = ?').get(99), undefined);
  assert.deepStrictEqual(db.prepare('SELECT * FROM empty').all(), []);
  assert.ok(db.location().endsWith('a.db'));
  db.close();
  assert.strictEqual(db.isOpen, false);
  assert.throws(() => add.run(1, 2, 3), { code: 'ERR_INVALID_STATE' });
  assert.throws(() => db.exec('SELECT 1'), /database is not open/);
  const again = new DatabaseSync(new URL('file://' + process.cwd() + '/a.db'), { readOnly: true });
  assert.strictEqual(again.prepare('SELECT count(*) AS n FROM t').get().n, 2);
  assert.throws(() => again.exec('DELETE FROM t'), { code: 'ERR_SQLITE_ERROR', errcode: 8, errstr: 'attempt to write a readonly database' });
  assert.throws(() => new DatabaseSync('no/such/dir.db'), { errcode: 14 });
  fs.writeFileSync('bad.db', 'x'.repeat(5000));
  assert.throws(() => new DatabaseSync('bad.db').exec('SELECT * FROM t'), { errcode: 26, message: 'file is not a database' });
});
test('parameters', () => {
  const db = new DatabaseSync(':memory:');
  const s = db.prepare('SELECT $a AS a, :b AS b, ? AS c');
  assert.deepStrictEqual(plain(s.get({ a: 1, ':b': 'x' }, 'pos')), { a: 1, b: 'x', c: 'pos' });
  assert.deepStrictEqual(plain(s.get({ $a: 1 })), { a: 1, b: null, c: null });
  assert.throws(() => s.get({ nope: 1 }), { code: 'ERR_INVALID_STATE', message: "Unknown named parameter 'nope'" });
  s.setAllowUnknownNamedParameters(true);
  assert.strictEqual(s.get({ nope: 1 }).a, null);
  s.setAllowUnknownNamedParameters(false);
  s.setAllowBareNamedParameters(false);
  assert.throws(() => s.get({ a: 1 }), /Unknown named/);
  assert.throws(() => db.prepare('SELECT $k, :k').get({ k: 1 }), /conflicting names '\$k' and ':k'/);
  assert.deepStrictEqual(plain(db.prepare('SELECT ?2 AS x, ?1 AS y').get('one', 'two')), { x: 'two', y: 'one' });
  assert.throws(() => db.prepare('SELECT ?').get(1, 2), { code: 'ERR_SQLITE_ERROR', errcode: 25 });
  for (const bad of [undefined, true, Symbol('x'), () => {}]) assert.throws(() => db.prepare('SELECT ?').get(bad), { code: 'ERR_INVALID_ARG_TYPE' });
  const e = db.prepare('SELECT :v');
  e.get({ v: "it's" });
  assert.strictEqual(e.expandedSQL, "SELECT 'it''s'");
  assert.strictEqual(e.sourceSQL, 'SELECT :v');
});
test('large integers', () => {
  const db = new DatabaseSync(':memory:');
  const s = db.prepare('SELECT ? AS n');
  assert.throws(() => s.get(2n ** 60n), { code: 'ERR_OUT_OF_RANGE' });
  s.setReadBigInts(true);
  assert.strictEqual(s.get(2n ** 60n).n, 2n ** 60n);
  assert.strictEqual(s.get(-(2n ** 63n)).n, -(2n ** 63n));
  assert.throws(() => s.get(2n ** 63n), { code: 'ERR_INVALID_ARG_VALUE' });
  assert.strictEqual(db.prepare('SELECT 9007199254740991 AS n').get().n, Number.MAX_SAFE_INTEGER);
});
test('iterate, columns, arrays', () => {
  const db = new DatabaseSync(':memory:', { returnArrays: true });
  db.exec('CREATE TABLE t (n INTEGER, s TEXT)');
  const add = db.prepare('INSERT INTO t VALUES (?, ?)');
  for (let i = 0; i < 5; i++) add.run(i, 's' + i);
  const s = db.prepare('SELECT n, s AS label, n + 1 FROM t WHERE n >= ? ORDER BY n');
  const seen = [];
  for (const [n] of s.iterate(1)) {
    seen.push(n);
    if (n === 3) break;
  }
  assert.deepStrictEqual(seen, [1, 2, 3]);
  assert.deepStrictEqual(s.iterate(3).toArray(), [[3, 's3', 4], [4, 's4', 5]]);
  assert.deepStrictEqual(plain(s.columns()), [
    { column: 'n', database: 'main', name: 'n', table: 't', type: 'INTEGER' },
    { column: 's', database: 'main', name: 'label', table: 't', type: 'TEXT' },
    { column: null, database: null, name: 'n + 1', table: null, type: null },
  ]);
  const open = s.iterate(0);
  open.next();
  db.close();
  assert.deepStrictEqual(open.next(), { done: true, value: null });
});
test('errors and transactions', () => {
  const db = new DatabaseSync(':memory:');
  db.exec('CREATE TABLE p (id INTEGER PRIMARY KEY); CREATE TABLE c (p REFERENCES p(id), u UNIQUE)');
  assert.throws(() => db.prepare('SELEC 1'), { code: 'ERR_SQLITE_ERROR', errcode: 1, message: 'near "SELEC": syntax error' });
  assert.throws(() => db.prepare(' -- nothing'), { code: 'ERR_INVALID_STATE' });
  assert.throws(() => db.exec('INSERT INTO c VALUES (9, 1)'), { errcode: 787, message: 'FOREIGN KEY constraint failed', errstr: 'constraint failed' });
  assert.throws(() => db.exec('SELECT "no such column"'), { code: 'ERR_SQLITE_ERROR' });
  assert.strictEqual(db.isTransaction, false);
  db.exec('BEGIN; INSERT INTO p VALUES (1)');
  assert.strictEqual(db.isTransaction, true);
  db.exec('ROLLBACK');
  assert.strictEqual(db.prepare('SELECT count(*) AS n FROM p').get().n, 0);
  assert.throws(() => new StatementSync(), { code: 'ERR_ILLEGAL_CONSTRUCTOR' });
  { using other = new DatabaseSync(':memory:'); other.exec('SELECT 1'); }
});
test('functions', () => {
  const db = new DatabaseSync(':memory:');
  db.function('add2', (a, b) => a + b);
  db.function('count', { varargs: true }, (...a) => a.length);
  db.function('big', { useBigIntArguments: true, deterministic: true }, (a) => a * 2n);
  db.function('bytes', () => new Uint8Array([1]));
  db.function('fail', () => { throw new RangeError('from JS'); });
  db.function('odd', () => ({}));
  db.function('nested', (n) => db.prepare('SELECT ? * 10 AS r').get(n).r);
  const one = (sql) => Object.values(db.prepare(sql).get())[0];
  assert.strictEqual(one('SELECT add2(1, 2)'), 3);
  assert.strictEqual(one("SELECT add2('a', 'b')"), 'ab');
  assert.strictEqual(one('SELECT count(1, 2, 3)'), 3);
  assert.strictEqual(one('SELECT big(21)'), 42);
  assert.deepStrictEqual(one('SELECT bytes()'), new Uint8Array([1]));
  assert.strictEqual(one('SELECT nested(4)'), 40);
  assert.throws(() => one('SELECT fail()'), { name: 'RangeError', message: 'from JS' });
  assert.throws(() => one('SELECT odd()'), { code: 'ERR_INVALID_ARG_TYPE' });
  assert.throws(() => one('SELECT add2(1)'), /wrong number of arguments/);
  db.function('closes', () => db.close());
  assert.throws(() => one('SELECT closes()'), /database is in use/);
  let self;
  db.function('again', () => self.get());
  self = db.prepare('SELECT again()');
  assert.throws(() => self.get(), { code: 'ERR_INVALID_STATE', message: 'statement is already running' });
});
