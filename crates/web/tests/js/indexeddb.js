const result = r => new Promise((yes, no) => { r.onsuccess = () => yes(r.result); r.onerror = e => { e.preventDefault(); no(r.error); }; });
const over = tx => new Promise(done => { tx.oncomplete = () => done('complete'); tx.onabort = () => done('abort ' + tx.error?.name); });
const open = (name, version, upgrade) => {
  const r = indexedDB.open(name, version);
  r.onupgradeneeded = e => upgrade?.(r.result, r.transaction, e);
  return result(r);
};
const name = async p => { try { await p; } catch (e) { return e.name; } };
const thrown = f => { try { f(); } catch (e) { return e.name; } };

test('IndexedDB: records, keys and versions', async () => {
  const log = [];
  const db = await open('a', 2, (db, tx, e) => {
    log.push([e.oldVersion, e.newVersion, tx.mode, db.version]);
    const s = db.createObjectStore('notes', { keyPath: 'id', autoIncrement: true });
    s.createIndex('tag', 'tags', { multiEntry: true });
    s.createIndex('title', 'title', { unique: true });
    s.put({ title: 'first', tags: ['x', 'y'] });
    db.createObjectStore('plain');
    eq(thrown(() => db.createObjectStore('plain')), 'ConstraintError');
  });
  eq(log, [[0, 2, 'versionchange', 2]]);
  eq([db.name, db.version, [...db.objectStoreNames], db.objectStoreNames.contains('plain')], ['a', 2, ['notes', 'plain'], true]);
  const tx = db.transaction('notes', 'readwrite'), s = tx.objectStore('notes');
  eq([s.keyPath, s.autoIncrement, [...s.indexNames], s.index('tag').multiEntry], ['id', true, ['tag', 'title'], true]);
  const value = { title: 'second', tags: ['y'], when: new Date(5), data: new Map([[1, new Uint8Array([1, 2])]]), file: new File(['abc'], 'f.txt', { type: 'text/plain', lastModified: 7 }) };
  eq(await result(s.add(value)), 2);
  eq(await name(result(s.add({ title: 'second' }))), 'ConstraintError');
  eq(await result(s.put({ id: 10, title: 'ten', tags: [] })), 10);
  eq(await result(s.add({ title: 'eleven' })), 11);
  eq(thrown(() => s.put({ id: 1 }, 5)), 'DataError');
  eq(thrown(() => s.put({ f() {} })), 'DataCloneError');
  eq(await over(tx), 'complete');
  eq(thrown(() => s.get(1)), 'TransactionInactiveError');

  const read = db.transaction(['notes']).objectStore('notes');
  eq(thrown(() => read.put({})), 'ReadOnlyError');
  const two = await result(read.get(2));
  eq([two.id, two.when.getTime(), two.data.get(1).join(), two.file.name, two.file.type, two.file.lastModified, await two.file.text()], [2, 5, '1,2', 'f.txt', 'text/plain', 7, 'abc']);
  const again = db.transaction('notes').objectStore('notes');
  eq(await Promise.all([again.index('tag').getAllKeys('y'), again.index('title').getKey('ten'), again.count(IDBKeyRange.lowerBound(2, true)), again.get(99), again.getAllKeys(null, 2)].map(result)), [[1, 2], 10, 2, undefined, [1, 2]]);
  db.close();
  eq(thrown(() => db.transaction('notes')), 'InvalidStateError');
  eq(await name(open('a', 1)), 'VersionError');
  eq(JSON.stringify(await indexedDB.databases()), '[{"name":"a","version":2}]');
});

test('IndexedDB: order and ranges of keys', async () => {
  const keys = [-Infinity, -1.5, 0, 1, 1e9, new Date(0), new Date(1), '', 'a', 'a\0', 'a\x01', 'ab', 'é', '中', '\uffff', new Uint8Array([]), new Uint8Array([0]), new Uint8Array([1]), new Uint8Array([1, 0]), new Uint8Array([2]), [], [1], [1, 1], ['a'], [['a']]];
  for (let i = 0; i < keys.length; i++) for (let j = 0; j < keys.length; j++) if (indexedDB.cmp(keys[i], keys[j]) !== Math.sign(i - j)) throw new Error(`keys ${i} and ${j}`);
  const db = await open('keys', 1, db => db.createObjectStore('s'));
  const s = db.transaction('s', 'readwrite').objectStore('s');
  keys.forEach((k, i) => s.put(i, k));
  const back = await result(s.getAllKeys());
  eq(back.every((k, i) => indexedDB.cmp(k, keys[i]) === 0), true);
  eq(back.slice(7, 14).join(), keys.slice(7, 14).join());
  for (const bad of [NaN, null, undefined, {}, true, [{}], new Date(NaN)]) eq(thrown(() => indexedDB.cmp(bad, 1)), 'DataError');
  eq(await result(s.getAll(IDBKeyRange.bound('a', 'ab', true, false))), [9, 10, 11]);
  eq(await result(s.getAll(IDBKeyRange.upperBound(0, true))), [0, 1]);
  eq([IDBKeyRange.bound(1, 3).includes(3), IDBKeyRange.bound(1, 3, false, true).includes(3), thrown(() => IDBKeyRange.bound(3, 1))], [true, false, 'DataError']);
  await result(s.delete(IDBKeyRange.lowerBound('')));
  eq(await result(s.count()), 7);
  await result(s.clear());
  eq(await result(s.count()), 0);
});

test('IndexedDB: cursors', async () => {
  const db = await open('cursors', 1, db => {
    const s = db.createObjectStore('s', { keyPath: 'n' });
    s.createIndex('g', 'g');
    for (const [n, g] of [[1, 'b'], [2, 'a'], [3, 'b'], [4, 'a'], [5, 'c']]) s.add({ n, g });
  });
  const walk = (source, args, next = c => c.continue()) => new Promise((yes, no) => {
    const seen = [], r = source.openCursor(...args);
    r.onerror = () => no(r.error);
    r.onsuccess = () => { const c = r.result; if (!c) return yes(seen); seen.push(`${c.key}${c.primaryKey}`); next(c); };
  });
  const s = () => db.transaction('s').objectStore('s');
  eq(await walk(s(), []), ['11', '22', '33', '44', '55']);
  eq(await walk(s(), [IDBKeyRange.bound(2, 4), 'prev']), ['44', '33', '22']);
  eq(await walk(s().index('g'), []), ['a2', 'a4', 'b1', 'b3', 'c5']);
  eq(await walk(s().index('g'), [null, 'prev']), ['c5', 'b3', 'b1', 'a4', 'a2']);
  eq(await walk(s().index('g'), [null, 'nextunique']), ['a2', 'b1', 'c5']);
  eq(await walk(s().index('g'), [null, 'prevunique']), ['c5', 'b1', 'a2']);
  eq(await walk(s(), [], c => c.advance(2)), ['11', '33', '55']);
  eq(await walk(s().index('g'), [], c => (c.key < 'b' ? c.continue('b') : c.key < 'c' ? c.continuePrimaryKey('c', 1) : c.continue())), ['a2', 'b1', 'c5']);
  const tx = db.transaction('s', 'readwrite');
  await walk(tx.objectStore('s'), [], c => { c.key % 2 ? c.delete() : c.update({ ...c.value, g: 'z' }); c.continue(); });
  eq(thrown(() => tx.objectStore('s').openCursor(null, 'up')), 'TypeError');
  eq((await result(s().getAll())).map(v => v.n + v.g), ['2z', '4z']);
  eq(await result(s().index('g').count('z')), 2);
});

test('IndexedDB: a transaction is over with its task', async () => {
  const db = await open('active', 1, db => db.createObjectStore('s'));
  const tx = db.transaction('s', 'readwrite'), s = tx.objectStore('s');
  await result(s.put(1, 1));
  s.put(2, 2);
  const next = new Promise(ok => (s.get(1).onsuccess = () => (setTimeout(() => ok(thrown(() => s.get(1)))), s.get(2))));
  eq(await next, 'TransactionInactiveError');
  // After commit() errors in listeners change nothing.
  const other = db.transaction('s', 'readwrite'), done = new Promise(ok => (other.oncomplete = ok));
  other.objectStore('s').put(3, 3);
  other.commit();
  await done;
  eq(await result(db.transaction('s').objectStore('s').getAllKeys()), [1, 2, 3]);
  db.close();
});
test('IndexedDB: an aborted upgrade takes everything back', async () => {
  (await open('back', 1, db => db.createObjectStore('s').createIndex('i', 'a'))).close();
  const r = indexedDB.open('back', 2), seen = [];
  await new Promise(ok => {
    r.onerror = ok;
    r.onupgradeneeded = () => {
      const db = r.result, tx = r.transaction, s = tx.objectStore('s'), i = s.index('i'), made = db.createObjectStore('new');
      s.name = 'renamed';
      s.deleteIndex('i');
      seen.push(db.version, [...db.objectStoreNames], [...s.indexNames], thrown(() => i.get(1)));
      tx.abort();
      seen.push(db.version, [...db.objectStoreNames], [...s.indexNames], thrown(() => i.get(1)), thrown(() => made.get(1)));
    };
  });
  eq(seen, [2, ['new', 'renamed'], [], 'InvalidStateError', 1, ['s'], ['i'], 'TransactionInactiveError', 'InvalidStateError']);
});
test('IndexedDB: getAllRecords and options', async () => {
  const db = await open('records', 1, db => db.createObjectStore('s'));
  const s = db.transaction('s', 'readwrite').objectStore('s');
  for (const k of [1, 2, 3]) s.put('v' + k, k);
  const l = await result(s.getAllRecords({ direction: 'prev', count: 2 }));
  eq([l.map(r => [r.key, r.primaryKey, r.value]), l[0] instanceof IDBRecord], [[[3, 3, 'v3'], [2, 2, 'v2']], true]);
  eq(await result(s.getAll({ query: IDBKeyRange.lowerBound(2), direction: 'prev' })), ['v3', 'v2']);
  throws(() => s.getAll(null, -1), 'TypeError');
  db.close();
});
test('IndexedDB: transactions', async () => {
  const db = await open('tx', 1, db => { db.createObjectStore('a'); db.createObjectStore('b', { autoIncrement: true }); });
  // An error that nobody prevents takes everything back.
  let tx = db.transaction(['a', 'b'], 'readwrite');
  const log = [];
  db.onabort = e => log.push('db ' + e.target.constructor.name);
  tx.onerror = e => log.push('tx ' + e.target.error.name);
  tx.objectStore('a').put(1, 'k');
  tx.objectStore('b').add('x');
  tx.objectStore('a').add(2, 'k');
  tx.objectStore('a').put(3, 'l').onerror = e => log.push('late ' + e.target.error.name);
  eq(await over(tx), 'abort ConstraintError');
  eq(log, ['tx ConstraintError', 'late AbortError', 'tx AbortError', 'db IDBTransaction']);
  eq(await result(db.transaction('a').objectStore('a').count()), 0);
  // Writers wait for each other; readers of other stores do not.
  const order = [];
  const one = db.transaction('a', 'readwrite'), two = db.transaction('a', 'readwrite'), three = db.transaction('b');
  let turns = 3;
  const more = () => { order.push('one'); if (--turns) one.objectStore('a').get(1).onsuccess = more; };
  one.objectStore('a').put(1, 1).onsuccess = more;
  two.objectStore('a').get(1).onsuccess = e => order.push('two ' + e.target.result);
  three.objectStore('b').count().onsuccess = () => order.push('three');
  await over(two);
  eq(order.filter(o => o !== 'three'), ['one', 'one', 'one', 'two 1']);
  eq(order.indexOf('three') < 3, true);
  tx = db.transaction('b', 'readwrite');
  tx.objectStore('b').add('y');
  tx.abort();
  eq(await over(tx), 'abort undefined');
  eq(await result(db.transaction('b', 'readwrite').objectStore('b').add('z')), 1);
  // Promises keep a transaction going.
  const s = db.transaction('a', 'readwrite').objectStore('a');
  for (let i = 0; i < 20; i++) await result(s.put(i, i));
  eq((await result(s.getAll())).length, 20);
  db.close();
});

test('IndexedDB: an exception in a listener aborts', async () => {
  const seen = [], report = e => { seen.push(e.error.message); e.preventDefault(); };
  addEventListener('error', report);
  const db = await open('throws', 1, db => db.createObjectStore('s'));
  const read = () => result(db.transaction('s').objectStore('s').count());
  let tx = db.transaction('s', 'readwrite');
  tx.objectStore('s').put(1, 1).onsuccess = () => { throw new Error('success'); };
  eq([await over(tx), await read()], ['abort AbortError', 0]);
  tx = db.transaction('s', 'readwrite');
  tx.objectStore('s').add(1, 1);
  tx.objectStore('s').add(1, 1).onerror = e => { e.preventDefault(); throw new Error('error'); };
  eq([await over(tx), await read()], ['abort AbortError', 0]);
  db.close();
  eq(await name(open('throws', 2, db => { db.createObjectStore('t'); throw new Error('upgrade'); })), 'AbortError');
  const again = await open('throws');
  eq([again.version, [...again.objectStoreNames]], [1, ['s']]);
  eq(seen, ['success', 'error', 'upgrade']);
  removeEventListener('error', report);
});

test('IndexedDB: upgrades wait for others', async () => {
  const first = await open('up', 1, db => { const s = db.createObjectStore('s'); s.put({ v: 1 }, 1); s.put({ v: 1 }, 2); });
  const log = [];
  first.onversionchange = e => log.push(['change', e.oldVersion, e.newVersion]);
  const r = indexedDB.open('up', 2);
  await new Promise(done => (r.onblocked = done));
  eq(log, [['change', 1, 2]]);
  // This index cannot be, so the version stays.
  r.onupgradeneeded = () => r.transaction.objectStore('s').createIndex('v', 'v', { unique: true });
  first.close();
  eq(await name(result(r)), 'AbortError');
  const db = await open('up', 3, (db, tx, e) => {
    log.push(e.oldVersion);
    const s = tx.objectStore('s');
    s.createIndex('v', 'v');
    s.name = 'renamed';
    db.createObjectStore('gone');
    db.deleteObjectStore('gone');
  });
  eq([log.at(-1), [...db.objectStoreNames], [...db.transaction('renamed').objectStore('renamed').indexNames]], [1, ['renamed'], ['v']]);
  eq(await result(db.transaction('renamed').objectStore('renamed').index('v').count(1)), 2);
  db.onversionchange = () => db.close();
  await result(indexedDB.deleteDatabase('up'));
  eq((await indexedDB.databases()).some(d => d.name === 'up'), false);
});

test('IndexedDB in a worker, together with the page', async () => {
  const db = await open('shared', 1, db => db.createObjectStore('s'));
  const code = `indexedDB.open('shared').onsuccess = e => {
    const tx = e.target.result.transaction('s', 'readwrite'), s = tx.objectStore('s');
    s.get('n').onsuccess = e => s.put(e.target.result + 1, 'n');
    tx.oncomplete = () => postMessage('done');
  };`;
  await result(db.transaction('s', 'readwrite').objectStore('s').put(1, 'n'));
  const w = new Worker(URL.createObjectURL(new Blob([code])));
  await new Promise((yes, no) => { w.onmessage = yes; w.onerror = e => no(new Error(e.message)); });
  eq(await result(db.transaction('s').objectStore('s').get('n')), 2);
});
