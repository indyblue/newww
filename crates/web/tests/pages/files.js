const eq = (a, b) => { if (String(a) !== String(b)) throw new Error(`got ${a}, expected ${b}`); };
const name = async p => { try { await p; } catch (e) { return e.name; } };
const list = async o => { const l = []; for await (const v of o) l.push(v); return l; };
(async () => {
  // Files
  const file = await showSaveFilePicker({ suggestedName: 'new.txt', types: [{ accept: { 'text/plain': ['.txt'] } }] });
  eq([file.kind, file.name, file instanceof FileSystemHandle, await file.queryPermission({ mode: 'readwrite' })], ['file', 'new.txt', true, 'granted']);
  let w = await file.createWritable();
  await w.write('hello');
  await w.write(new Blob([' there!']));
  await w.write({ type: 'write', position: 0, data: new Uint8Array([72, 69]) });
  eq((await file.getFile()).size, 0);
  await w.truncate(11);
  await w.close();
  const read = await file.getFile();
  eq([await read.text(), read.type, read.name], ['HEllo there', 'text/plain', 'new.txt']);
  w = await file.createWritable({ keepExistingData: true });
  await w.write('lost');
  await w.abort();
  eq(await name(showSaveFilePicker()), 'AbortError');
  const [only] = await showOpenFilePicker();
  eq([await (await only.getFile()).text(), await only.queryPermission({ mode: 'readwrite' }), await name(only.createWritable())], ['read me', 'prompt', 'NotAllowedError']);
  // Folders. Links are not followed.
  const folder = await showDirectoryPicker();
  eq(await list(folder.keys()), ['b.json', 'inner']);
  eq([await name(folder.getFileHandle('inner')), await name(folder.getFileHandle('../read.txt')), await name(folder.getFileHandle('none')), await name(folder.getDirectoryHandle('link'))], ['TypeMismatchError', 'TypeError', 'NotFoundError', 'NotFoundError']);
  const inner = await folder.getDirectoryHandle('inner');
  const c = await inner.getFileHandle('c', { create: true });
  w = await c.createWritable();
  await new Response('c').body.pipeTo(w);
  eq(await folder.resolve(c), ['inner', 'c']);
  eq(await inner.resolve(folder), null);
  eq(await name(folder.removeEntry('inner')), 'InvalidModificationError');
  await folder.removeEntry('b.json');
  eq((await list(folder)).map(([n, h]) => n + h.kind), ['innerdirectory']);
  const copy = structuredClone(c);
  eq([await c.isSameEntry(copy), await c.isSameEntry(inner), copy.name], [true, false, 'c']);
  // The origin's own folder, also in workers.
  const root = await navigator.storage.getDirectory();
  await root.getFileHandle('data', { create: true });
  const code = `navigator.storage.getDirectory().then(async root => {
    const data = await root.getFileHandle('data'), f = await data.createSyncAccessHandle();
    const second = await data.createSyncAccessHandle().catch(e => e.name);
    f.write(new Uint8Array([1, 2, 3, 4]));
    f.write(new Uint8Array([9]), { at: 2 });
    f.truncate(3);
    f.flush();
    const b = new Uint8Array(5);
    const n = f.read(b, { at: 1 });
    f.close();
    postMessage([n, b.join(), f2 = second, 'createSyncAccessHandle' in FileSystemFileHandle.prototype]);
  }).catch(e => postMessage(e.stack));`;
  const worker = new Worker(URL.createObjectURL(new Blob([code])));
  eq(await new Promise(r => (worker.onmessage = e => r(e.data))), [2, '2,9,0,0,0', 'NoModificationAllowedError', true]);
  // Nobody makes a handle by hand.
  eq(await name((async () => structuredClone({ [Symbol.for('newww.clone')]: () => ['files', '/etc/passwd', 'x', 'file'] }).getFile())()), 'NotFoundError');
  document.title = 'done';
})().catch(e => (document.title = e.stack));
