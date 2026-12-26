test('view transitions without a layout', async () => {
  let n = 0;
  const t = document.startViewTransition(async () => { n++; });
  eq(n, 0);
  await t.updateCallbackDone;
  eq(n, 1);
  await t.ready;
  const a = document.documentElement.animate({ opacity: [0, 1] }, { duration: 20, pseudoElement: '::view-transition-new(root)' });
  await a.finished;
  await t.finished;
  let e;
  await document.startViewTransition(() => { throw new RangeError('x'); }).updateCallbackDone.catch(x => e = x.name);
  eq(e, 'RangeError');
});
test('locks and permissions', async () => {
  const log = [];
  let release;
  const first = navigator.locks.request('a', () => new Promise(r => release = r));
  const second = navigator.locks.request('a', async l => { log.push(l.name, l.mode); return 7; });
  eq(await navigator.locks.request('a', { ifAvailable: true }, l => l), null);
  await 0;
  const q = await navigator.locks.query();
  eq([q.held.length, q.pending.length, log.length], [1, 1, 0]);
  release();
  await first;
  eq([await second, log.join(), (await navigator.locks.query()).held.length], [7, 'a,exclusive', 0]);
  eq((await navigator.permissions.query({ name: 'clipboard-read' })).state, 'granted');
});
test('performance marks are observed', async () => {
  const seen = new Promise(r => new PerformanceObserver(l => r(l.getEntries().map(e => e.name))).observe({ type: 'mark', buffered: true }));
  performance.mark('here');
  ok((await seen).includes('here'));
});
test('CSS.supports', () => {
  eq([CSS.supports('display', 'grid'), CSS.supports('(display: flex) and (color: red)'), CSS.supports('nope', '1'), CSS.supports('selector(:has(a))')], [true, true, false, true]);
});
