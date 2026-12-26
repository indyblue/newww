const loaded = f => new Promise(r => f.addEventListener('load', r, { once: true }));
const message = () => new Promise(r => addEventListener('message', r, { once: true }));
const open = async attrs => {
  const f = document.createElement('iframe');
  Object.assign(f, attrs);
  const done = loaded(f);
  mount().append(f);
  await done;
  return f;
};

test('an empty frame is there at once', async () => {
  const f = document.createElement('iframe');
  eq([f.contentWindow, f.contentDocument], [null, null]);
  mount().append(f);
  const w = f.contentWindow, d = f.contentDocument;
  d.body.innerHTML = '<p id=p>text</p>';
  await loaded(f);
  eq([f.contentWindow === w, d.body.textContent, d.URL, d.readyState], [true, 'text', 'about:blank', 'complete']);
  eq([w.parent === window, w.top === window, w.frameElement === f, w.self === w, w.document === d, d.defaultView === w], Array(6).fill(true));
  eq([length, window[0] === w, frames[0] === w], [1, true, true]);
  // Its classes are its own.
  eq([w.Array === Array, d.body instanceof HTMLElement, d.body instanceof w.HTMLElement], [false, false, true]);
  eq([...w.eval('[1, 2]')].length, 2);
  eq(getComputedStyle(d.querySelector('p')).display, 'block');
  f.remove();
  eq([f.contentWindow, length], [null, 0]);
  await sleep(1);
  eq(w.eval('[3, 4]').map(x => x + 1).join(), '4,5', 'what was taken out of it still works');
});
test('methods of one window on nodes of another', () => {
  const f = document.createElement('iframe');
  mount().append(f);
  const d = f.contentDocument, proto = Node.prototype, before = document.documentElement.outerHTML.length;
  for (let i = 0; i < 40; i++) proto.appendChild.call(d.body, d.createElement('i'));
  eq(d.body.childNodes.length, 40);
  for (const n of [...d.body.childNodes, d.head, d.body, ...d.childNodes]) {
    eq(proto.contains.call(d, n), true);
    proto.removeChild.call(n.parentNode, n);
  }
  eq([d.childNodes.length, document.documentElement.outerHTML.length], [0, before]);
});
test('reading nodes of another window leaves them there', async () => {
  const f = document.createElement('iframe'), root = mount('<p>text</p>'), p = root.firstChild, seen = [];
  root.append(f);
  const w = f.contentWindow, d = f.contentDocument;
  const o = new w.MutationObserver(l => seen.push(l[0].target === p, l[0].addedNodes[0] === p.lastChild));
  o.observe(document.documentElement, { childList: true, subtree: true });
  p.append('more');
  await sleep(5);
  eq(seen, [true, true]);
  o.disconnect();
  p.append('more');
  await sleep(5);
  eq(seen.length, 2);
  eq([d.contains(p), d.body.isEqualNode(p), d.compareDocumentPosition(p) & 1], [false, false, 1]);
  eq(d.createTreeWalker(root).nextNode(), p);
  eq([d.importNode(p, true).textContent, p.parentNode === root], ['textmoremore', true]);
  try { d.createRange().selectNode(p); ok(false); } catch (e) { eq(e.name, 'NotFoundError'); }
  eq(p.parentNode, root);
  d.body.append(p);
  eq([d.body.textContent, p.parentNode], ['textmoremore', null]);
});
test('frameborder', () => {
  const root = mount('<iframe></iframe><iframe frameborder=0></iframe><iframe frameborder=NO></iframe><iframe frameborder=1></iframe>');
  eq([...root.children].map(f => getComputedStyle(f).borderTopWidth), ['2px', '0px', '0px', '2px']);
});
test('srcdoc', async () => {
  window.seen = [];
  const f = await open({ srcdoc: `<base><title>t</title><script>parent.seen.push(document.readyState, location.href, origin === parent.origin)</` + `script><b id=b>x</b>` });
  eq(seen, ['loading', 'about:srcdoc', true]);
  eq([f.contentDocument.title, f.contentWindow.b.textContent], ['t', 'x']);
  eq(f.contentWindow.document.baseURI, document.baseURI);
  // Once more, with timers and promises of its own.
  const next = loaded(f);
  f.srcdoc = `<script>setTimeout(async () => { await null; parent.seen.push('timer', window === globalThis, this === window) }, 1)</` + `script>`;
  await next;
  await sleep(20);
  eq(seen.slice(3), ['timer', true, true]);
});
test('src, messages and the page', async () => {
  const f = await open({ src: 'pages/inner.html', name: 'inner' });
  const w = f.contentWindow;
  eq([w.location.href, f.src], [new URL('pages/inner.html', document.baseURI).href, w.location.href]);
  eq([w.name_, frames.inner === w, w.document.title], ['inner', true, 'Inner']);
  let m = message();
  w.postMessage({ a: [1] }, '*');
  m = await m;
  eq(JSON.stringify(m.data), JSON.stringify({ echo: { a: [1] }, origin: origin, same: true }));
  ok(m.source === w);
  // Links go where their target says.
  const next = loaded(f);
  document.getElementById('root').insertAdjacentHTML('beforeend', '<a id=a target=inner href="pages/inner.html?2">x</a>');
  a.click();
  await next;
  eq(f.contentWindow.location.search, '?2');
  const again = loaded(f);
  f.contentWindow.location.search = '?3';
  await again;
  eq([f.contentWindow.location.search, f.contentWindow.history.length], ['?3', 3]);
});
test('sandbox and other sites', async () => {
  const f = document.createElement('iframe');
  f.setAttribute('sandbox', '');
  f.srcdoc = '<script>parent.postMessage("ran", "*")</' + 'script><p onclick="x()">x';
  let ran = false;
  const hear = () => ran = true;
  addEventListener('message', hear);
  const done = loaded(f);
  mount().append(f);
  await done;
  await sleep(5);
  removeEventListener('message', hear);
  eq([ran, f.contentDocument], [false, null]);

  const m = message();
  const g = await open({ src: `data:text/html,<script>
    let reach; try { reach = String(parent.document) } catch (e) { reach = e.name }
    addEventListener('message', e => parent.postMessage({ reach, got: e.data, from: e.origin, own: origin }, '*'));
    parent.postMessage('ready', '*');</` + 'script>' });
  eq((await m).data, 'ready');
  eq([g.contentDocument, g.contentWindow.document], [null, undefined]);
  const n = message();
  g.contentWindow.postMessage('hi', '*');
  const e = await n;
  eq([e.data.reach, e.data.got, e.data.own, e.origin, e.source === g.contentWindow], ['undefined', 'hi', 'null', 'null', true]);
});
test('frames of other sites come and go', async () => {
  const src = `data:text/html,<script>
    addEventListener('message', e => parent.postMessage([e.data, parent.postMessage instanceof Function], '*'))</` + 'script>';
  const root = mount(), frames = [1, 2].map(() => document.createElement('iframe'));
  frames.forEach(f => (f.src = src, root.append(f)));
  await Promise.all(frames.map(loaded));
  for (const f of frames) {
    const m = message();
    f.contentWindow.postMessage(1, '*');
    // The functions they get are not those of someone else.
    eq((await m).data, [1, true]);
    const next = message();
    f.contentWindow.postMessage(2, '*');
    await next;
    f.remove();
    await sleep(20);
  }
});
test('frames hear of changes to storage', async () => {
  const f = await open({ src: 'about:blank' }), heard = [];
  f.contentWindow.addEventListener('storage', e => heard.push([e.key, e.newValue, e.storageArea === f.contentWindow[e.key]]));
  addEventListener('storage', () => heard.push('self'));
  sessionStorage.sessionStorage = 1;
  localStorage.localStorage = 2;
  await sleep(20);
  sessionStorage.clear();
  localStorage.clear();
  eq(heard, [['sessionStorage', '1', true], ['localStorage', '2', true]]);
});
test('scripts as addresses', async () => {
  const f = await open({ src: `javascript:'<p id=p>' + (1 + 1)`, name: 'code' });
  eq(f.contentDocument.querySelector('#p').textContent, '2');
  const again = loaded(f);
  f.src = 'javascript:void(window.ran = 3)';
  await again;
  eq([f.contentWindow.ran, f.contentDocument.querySelector('#p').textContent, window.ran], [3, '2', undefined]);
  document.getElementById('root').insertAdjacentHTML('beforeend', '<a id=a target=code href="javascript:void(ran = name)">x</a><form id=form action="javascript:void(sent = 1)" method=post></form>');
  a.click();
  form.submit();
  for (let i = 0; i < 100 && !window.sent; i++) await sleep(10);
  eq([f.contentWindow.ran, window.sent], ['code', 1]);
  // Code of a page does not run in one of another site.
  const g = await open({ sandbox: 'allow-scripts', srcdoc: '<script>window.a = 1</' + 'script>' });
  g.src = 'javascript:parent.postMessage("in", "*")';
  let heard = false;
  onmessage = () => (heard = true);
  await sleep(50);
  eq(heard, false);
});
test('load waits for frames, document.write', async () => {
  window.order = [];
  const f = await open({ srcdoc: `<iframe srcdoc="<script>top.order.push('in')</` + `script>" onload="top.order.push('frame')"></iframe><script>onload = () => top.order.push('load')</` + `script>` });
  eq(order, ['in', 'frame', 'load']);
  eq(f.contentWindow[0].parent === f.contentWindow, true);
  const g = await open({});
  const d = g.contentDocument;
  d.open();
  d.write('<title>w</title><p>one');
  eq([d.readyState, d.body.textContent, d.compatMode], ['loading', 'one', 'CSS1Compat']);
  d.write(' two</p><script>window.ran = 1</' + 'script>');
  d.close();
  eq([d.title, d.body.textContent.slice(0, 7), g.contentWindow.ran], ['w', 'one two', 1]);
});
test('a page does not contain itself, nodes of other windows', async () => {
  const f = await open({ src: location.href + '#x' });
  eq(f.contentWindow.location.href, 'about:blank');
  const s = document.createElement('style');
  s.textContent = 'body { color: rgb(1, 2, 3) }';
  f.contentDocument.head.append(s);
  eq(f.contentWindow.getComputedStyle(f.contentDocument.body).color, 'rgb(1, 2, 3)');
  // Observers of this window watch elements there.
  const box = f.contentDocument.createElement('div');
  box.style.cssText = 'width: 30px; height: 40px';
  f.contentDocument.body.append(box);
  const size = await new Promise(done => new ResizeObserver((l, o) => { o.disconnect(); done(l.map(e => [e.target === box, e.contentRect.width, e.contentRect.height])); }).observe(box));
  eq(size, [[true, 30, 40]]);
  eq(await new Promise(done => new IntersectionObserver((l, o) => { o.disconnect(); done(l.map(e => [e.target === box, e.isIntersecting])); }).observe(box)), [[true, true]]);
});
test('size, mouse, wheel and keyboard', async () => {
  const f = document.createElement('iframe');
  f.src = 'pages/inner.html';
  f.style.cssText = 'position: absolute; left: 100px; top: 50px; width: 200px; height: 150px; border: 5px solid';
  const done = loaded(f);
  const root = mount('<input id=before><input id=after style="margin-left: 300px">');
  root.querySelector('#after').before(f);
  await done;
  await frame();
  const w = f.contentWindow;
  await new Promise(r => w.requestAnimationFrame(r));
  eq([w.innerWidth, w.innerHeight, w.document.documentElement.clientHeight], [200, 150, 150]);
  let resized = 0;
  w.onresize = () => resized++;
  f.style.width = '250px';
  await frame(), await frame();
  eq([w.innerWidth, resized], [250, 1]);

  const m = message();
  await input.mouse('move', 120, 80);
  await input.mouse('down', 120, 80);
  await input.mouse('up', 120, 80);
  const at = (await m).data;
  eq([at.x, at.y, w.clicks], [15, 25, 1]);
  eq([document.activeElement === f, w.document.hasFocus(), w.document.activeElement.id], [true, true, 'b']);
  await input.mouse('down', 125, 125);
  await input.mouse('up', 125, 125);
  await input.type('hey');
  eq(w.i.value, 'hey');
  await input.edit('selectAll');
  await input.edit('copy');
  eq(await navigator.clipboard.readText(), 'hey');

  await input.wheel(200, 100, 0, 100);
  eq(w.scrollY, 100);
  eq(scrollY, 0);

  // Tab leads in and out.
  before.focus();
  await input.key('Tab');
  eq([document.activeElement === f, w.document.activeElement.id], [true, 'b']);
  await input.key('Tab');
  await input.key('Tab');
  eq(document.activeElement.id, 'after');
  await input.key('Shift+Tab');
  eq([document.activeElement === f, w.document.activeElement.id], [true, 'i']);
  before.focus();
  await sleep(1);
  eq(w.document.hasFocus(), false);
  w.i.focus();
  await sleep(1);
  eq([document.activeElement === f, w.document.hasFocus()], [true, true]);
});
