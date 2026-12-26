test('MutationObserver', async () => {
  const root = mount('<p id=p>x</p>');
  const seen = [];
  const o = new MutationObserver((list, me) => {
    eq(me, o);
    seen.push(...list.map(r => r.type + (r.attributeName ? ':' + r.attributeName + ':' + r.oldValue : '')));
  });
  o.observe(root, { childList: true, subtree: true, attributes: true, attributeOldValue: true, characterData: true });
  p.id = 'q';
  root.append('t');
  root.querySelector('p').firstChild.data = 'y';
  eq(seen.length, 0);
  await null;
  eq(seen, ['attributes:id:p', 'childList', 'characterData']);
  root.append('u');
  eq(o.takeRecords().length, 1);
  o.disconnect();
  root.append('v');
  await null;
  eq(seen.length, 3);
});
test('microtasks run between listeners of real events', async () => {
  mount('<button id=b></button>');
  const log = [];
  b.addEventListener('click', () => { log.push(1); Promise.resolve().then(() => log.push('m')); });
  b.addEventListener('click', () => log.push(2));
  b.click();
  eq(log, [1, 2]);
  await null;
});
test('animation frames', async () => {
  const log = [];
  requestAnimationFrame(t => log.push(typeof t));
  cancelAnimationFrame(requestAnimationFrame(() => log.push('no')));
  await frame();
  await frame();
  eq(log, ['number']);
  const d = await new Promise(r => requestIdleCallback(r));
  ok(d.timeRemaining() >= 0);
});
test('storage', () => {
  localStorage.clear();
  localStorage.setItem('a', 1);
  localStorage.b = 'two';
  eq(localStorage.getItem('a'), '1');
  eq(localStorage.getItem('zz'), null);
  eq([localStorage.length, localStorage.key(1), localStorage.b], [2, 'b', 'two']);
  eq(Object.keys(localStorage), ['a', 'b']);
  delete localStorage.a;
  eq(localStorage.a, undefined);
  eq(sessionStorage.length, 0);
});
test('history and location', async () => {
  const start = location.href;
  const log = [];
  addEventListener('popstate', e => log.push('pop ' + JSON.stringify(e.state)));
  addEventListener('hashchange', () => log.push('hash ' + location.hash));
  history.pushState({ n: 1 }, '', '?one');
  eq(location.search, '?one');
  eq(history.state.n, 1);
  history.replaceState({ n: 2 }, '');
  history.pushState(null, '', '?two');
  history.back();
  await sleep(5);
  eq(log.splice(0), ['pop {"n":2}']);
  location.hash = 'x';
  await sleep(5);
  eq(log.splice(0).at(-1), 'hash #x');
  history.go(-2);
  await sleep(5);
  eq(location.href, start);
});
test('matchMedia and resize', async () => {
  const m = matchMedia('(max-width: 600px)');
  eq(m.matches, false);
  let changes = 0, resizes = 0;
  m.addEventListener('change', e => (changes += e.matches ? 1 : 100));
  addEventListener('resize', () => resizes++);
  await input.resize(500, 400);
  await frame();
  await frame();
  eq([innerWidth, m.matches, changes, resizes], [500, true, 1, 1]);
});
test('computed style and sheets', () => {
  const root = mount('<p class=c></p>');
  const s = document.createElement('style');
  s.textContent = '.c { color: rgb(1, 2, 3); --v: 4 }';
  document.head.append(s);
  const c = getComputedStyle(root.firstChild);
  eq(c.color, 'rgb(1, 2, 3)');
  eq(c.getPropertyValue('--v').trim(), '4');
  s.sheet.insertRule('.c { display: flex }', 0);
  eq(c.display, 'flex');
  eq(s.sheet.cssRules.length, 2);
  s.remove();
  eq(c.display, 'block');
});
test('dialogs, clipboard, errors', async () => {
  eq([confirm('yes?'), confirm('no'), prompt('q', 'a')], [true, false, 'a!']);
  let caught;
  onerror = message => { caught = message; return true; };
  setTimeout(() => { throw new Error('boom'); });
  await sleep(10);
  onerror = null;
  ok(/boom/.test(caught), String(caught));
});
test('custom elements', () => {
  const log = [];
  const root = mount('<x-a k=1></x-a>');
  customElements.define('x-a', class extends HTMLElement {
    static observedAttributes = ['k'];
    connectedCallback() { log.push('in'); }
    disconnectedCallback() { log.push('out'); }
    attributeChangedCallback(n, a, b) { log.push(n + b); }
  });
  eq(log.splice(0), ['k1', 'in']);
  root.firstChild.setAttribute('k', 2);
  root.innerHTML = '';
  root.append(document.createElement('x-a'));
  eq(log, ['k2', 'out', 'in']);
});
test(':defined', () => {
  const root = mount('<style>q-a:not(:defined) { color: rgb(1, 2, 3) } q-b { display: none }</style><q-a></q-a><q-b></q-b><b></b>');
  const [a, b] = root.querySelectorAll('q-a, q-b'), color = () => getComputedStyle(a).color;
  eq([...root.querySelectorAll(':not(:defined)')], [a, b]);
  eq(color(), 'rgb(1, 2, 3)');
  customElements.define('q-a', class extends HTMLElement {});
  ok(a.matches(':defined') && document.createElement('q-a').matches(':defined') && a.cloneNode().matches(':defined') && !b.matches(':defined'));
  ok(color() !== 'rgb(1, 2, 3)', 'the style follows');
});
test('microtasks', async () => {
  const log = [], b = document.createElement('button');
  for (const n of [1, 2]) b.addEventListener('click', () => { log.push(n); Promise.resolve().then(() => log.push(-n)); });
  b.click();
  eq(log, [1, 2], 'they wait for the script that clicked');
  await 0;
  eq(log, [1, 2, -1, -2]);
  log.length = 0;
  const { port1, port2 } = new MessageChannel();
  for (const n of [1, 2]) port2.addEventListener('message', () => { log.push(n); Promise.resolve().then(() => log.push(-n)); });
  port2.start();
  port1.postMessage(0);
  await sleep(20);
  eq(log, [1, -1, 2, -2], 'and run after each listener otherwise');
});
test('scripts and modules', async () => {
  const add = (props, text) => {
    const s = Object.assign(document.createElement('script'), props);
    if (text) s.textContent = text;
    const p = new Promise((yes, no) => { s.onload = yes; s.onerror = () => no(new Error('failed')); });
    document.head.append(s);
    return p;
  };
  add({}, 'window.inline = document.currentScript.tagName');
  eq(window.inline, 'SCRIPT');
  add({ type: 'importmap' }, '{"imports": {"lib": "./js/shared/module.js"}}');
  add({ type: 'module' }, 'import { value } from "lib"; window.fromModule = value + import.meta.url.slice(0, 5);');
  await sleep(10);
  eq(window.fromModule, 'module valuefile:');
  eq((await import('lib')).value, 'module value');
  await add({ src: 'js/shared/classic.js' });
  eq(window.classic, true);
  eq(await add({ src: '' }).catch(e => e.message), 'failed');
});
test('images', async () => {
  const load = src => new Promise(r => { const i = new Image(); i.onload = () => r([i.naturalWidth, i.naturalHeight]); i.src = src; });
  eq(await load('data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="7" height="5"/>'), [7, 5]);
});
const blobUrl = code => URL.createObjectURL(new Blob([code], { type: 'text/javascript' }));
const answer = w => new Promise((ok, no) => { w.onmessage = e => ok(e.data); w.onerror = e => { e.preventDefault(); no(e); }; });
test('performance timing', () => {
  const t = performance.timing;
  ok(t.navigationStart > 1e12 && t.domInteractive >= t.navigationStart);
  eq(performance.navigation.type, 0);
  eq(performance.measure('m', 'navigationStart').startTime, 0);
  const [n] = performance.getEntriesByType('navigation');
  eq([n.entryType, n.type, n.startTime], ['navigation', 'navigate', 0]);
});
test('text tracks', () => {
  const v = document.createElement('video');
  v.innerHTML = '<track kind=captions label=English>';
  eq([v.textTracks.length, v.textTracks[0].kind, v.textTracks[0] === v.firstChild.track, v.textTracks[0].cues, v.buffered.length], [1, 'captions', true, null, 0]);
});
test('className of SVG', () => {
  const e = document.createElementNS('http://www.w3.org/2000/svg', 'g');
  e.className.baseVal = 'a b';
  eq([e.getAttribute('class'), e.className.animVal, e.className instanceof SVGAnimatedString], ['a b', 'a b', true]);
});
test('Worker', async () => {
  const lib = blobUrl('self.twice = x => x * 2');
  const w = new Worker(blobUrl(`importScripts('${lib}'); let n = 0;
    onmessage = e => postMessage([twice(e.data.x), ++n, typeof document, typeof process, self instanceof WorkerGlobalScope, name, e.data.b.byteLength, navigator.hardwareConcurrency > 0]);`), { name: 'w1' });
  const b = new ArrayBuffer(8);
  w.postMessage({ x: 21, b }, [b]);
  eq(await answer(w), [42, 1, 'undefined', 'undefined', true, 'w1', 8, true]);
  eq(b.byteLength, 0, 'transferred');
  w.terminate();
  const gone = blobUrl('postMessage(1)'), late = new Worker(gone);
  URL.revokeObjectURL(gone);
  eq(await answer(late), 1, 'a URL taken back after the start');
  const dep = blobUrl('export default 5');
  const m = new Worker(blobUrl(`import x from '${dep}'; const r = await fetch('data:,hi'); addEventListener('message', async e => { e.ports[0].postMessage([x, await r.text(), e.data]); setTimeout(() => { throw new Error('later'); }); })`), { type: 'module' });
  const c = new MessageChannel();
  const failure = new Promise(r => m.addEventListener('error', e => { e.preventDefault(); r([e.message, e.lineno]); }));
  m.postMessage('x', [c.port2]);
  eq(await new Promise(r => (c.port1.onmessage = e => r(e.data))), [5, 'hi', 'x']);
  eq(await failure, ['Uncaught Error: later', 1]);
});
test('rules stay the same objects and can be edited', () => {
  const root = mount('<style>.r { width: 1px } @keyframes k { from { left: 1px } 50% { left: 2px } } @media all { .r { height: 1px } }</style><div class=r></div>');
  const sheet = root.firstChild.sheet, rules = sheet.cssRules, [first, k] = rules, c = getComputedStyle(root.lastChild);
  sheet.insertRule('b { color: red }', 0);
  eq([rules.length, rules === sheet.cssRules, rules[1] === first, first.style === rules[1].style], [4, true, true, true]);
  first.style.width = '7px';
  rules[3].insertRule('.r { height: 9px }', 1);
  eq([c.width, c.height, rules[3].cssRules.length], ['7px', '9px', 2]);
  sheet.deleteRule(1);
  eq([c.width === '7px', first.parentStyleSheet, rules.length], [false, null, 3]);
  k.appendRule('to { left: 3px }');
  k.findRule('50%').style.left = '5px';
  k.cssRules[0].keyText = '10%, 20%';
  k.deleteRule('to');
  k.appendRule('nonsense');
  eq([k.name, k.length, k.cssRules[0].cssText, k.cssRules[1].cssText], ['k', 2, '10%, 20% { left: 1px; }', '50% { left: 5px; }']);
  root.firstChild.remove();
  sheet.insertRule('i { color: red }', 0);
  eq([sheet.ownerNode, sheet.cssRules.length, rules.length], [null, 4, 4]);
});
test('animation frame callbacks: microtasks in between, cancelling', async () => {
  const log = [];
  let last;
  requestAnimationFrame(() => { log.push(1); Promise.resolve().then(() => log.push('micro')); cancelAnimationFrame(last) });
  requestAnimationFrame(() => log.push(2));
  last = requestAnimationFrame(() => log.push(3));
  await new Promise(r => setTimeout(r, 60));
  eq(log, [1, 'micro', 2]);
});
