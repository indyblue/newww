// Runs with real layout.
const box = (h, more = '') => `<div style="height:${h}px;${more}"></div>`;

test('geometry', async () => {
  const root = mount(`<div id=o style="position:absolute;left:10px;top:20px;width:100px;height:50px;border:5px solid;padding:3px"><i id=n style="position:absolute;left:4px;top:6px;width:9px;height:9px"></i></div>`);
  const r = o.getBoundingClientRect();
  eq([r.x, r.y, r.width, r.height, r.right], [10, 20, 116, 66, 126]);
  eq([o.offsetLeft, o.offsetTop, o.offsetWidth, o.clientWidth, o.clientLeft], [10, 20, 116, 106, 5]);
  eq([n.offsetParent, n.offsetLeft, n.offsetTop], [o, 4, 6]);
  eq(document.elementFromPoint(20, 32), n);
  o.style.width = '200px';
  eq(o.offsetWidth, 216, 'layout is up to date after a change');
  eq(getComputedStyle(o).width, '200px');
  o.style.display = 'none';
  eq([o.offsetWidth, o.offsetParent, o.getClientRects().length], [0, null, 0]);
});
test('ResizeObserver', async () => {
  mount(box(10, 'width:50px'));
  const el = root.firstChild, seen = [];
  const ro = new ResizeObserver(list => seen.push(...list.map(e => [e.target === el, e.contentRect.width, e.contentRect.height, e.contentBoxSize[0].blockSize].join())));
  ro.observe(el);
  await frame();
  await frame();
  eq(seen.splice(0), ['true,50,10,10']);
  await frame();
  await frame();
  eq(seen.length, 0);
  el.style.width = '70px';
  await frame();
  await frame();
  eq(seen.splice(0), ['true,70,10,10']);
  ro.disconnect();
  el.style.width = '80px';
  await frame();
  await frame();
  eq(seen.length, 0);
});
test('IntersectionObserver and scrolling', async () => {
  mount(`<div id=s style="height:100px;overflow:auto">${box(500)}<p id=t style="height:20px;margin:0"></p>${box(500)}</div>`);
  const seen = [];
  const io = new IntersectionObserver(list => seen.push(...list.map(e => e.isIntersecting)), { root: s });
  io.observe(t);
  await frame();
  await frame();
  eq(seen.splice(0), [false]);
  let scrolls = 0;
  s.addEventListener('scroll', () => scrolls++);
  t.scrollIntoView();
  eq(s.scrollTop, 500);
  await frame();
  await frame();
  eq([scrolls, ...seen], [1, true]);
  s.scrollTo({ top: 1e6 });
  eq([s.scrollTop, s.scrollHeight, s.clientHeight], [920, 1020, 100]);
  t.scrollIntoView({ block: 'nearest' });
  eq(s.scrollTop, 500);
  s.scrollTop = 0;
  t.scrollIntoView({ block: 'end' });
  eq(s.scrollTop, 420);
  t.scrollIntoViewIfNeeded();
  eq(s.scrollTop, 420, 'already visible');
  s.scrollTop = 0;
  t.scrollIntoViewIfNeeded();
  eq(s.scrollTop, 460);
  io.disconnect();
});
test('page scrolling', async () => {
  mount(box(5000) + '<button id=b>x</button>');
  scrollTo(0, 300);
  eq([scrollY, pageYOffset, document.documentElement.scrollTop], [300, 300, 300]);
  eq(Math.round(root.getBoundingClientRect().top), -300 + root.offsetTop);
  scrollBy(0, -100);
  eq(scrollY, 200);
  b.focus();
  ok(scrollY > 4000, 'focus scrolls into view');
  scrollTo(0, 0);
});
test('text ranges', () => {
  mount('<p id=t style="font:20px monospace;margin:0">abcd<br>efgh</p>');
  const r = document.createRange();
  r.setStart(t.firstChild, 1);
  r.setEnd(t.firstChild, 3);
  const all = document.createRange();
  all.selectNodeContents(t);
  const one = r.getBoundingClientRect();
  ok(one.width > 10 && one.left > t.getBoundingClientRect().left, 'width of two letters');
  eq(all.getClientRects().length >= 2, true);
  getSelection().selectAllChildren(t);
  eq(getSelection().toString(), 'abcd\nefgh');
});
test('transitions and animations', async () => {
  mount('<style>#a{width:10px;height:10px;transition:width 30ms}@keyframes k{from{opacity:0}}#c{animation:k 30ms}</style><div id=a></div><div id=c></div>');
  const log = [];
  for (const e of ['transitionrun', 'transitionstart', 'transitionend', 'animationstart', 'animationend']) root.addEventListener(e, x => log.push(e + (x.propertyName ?? x.animationName)));
  a.offsetWidth;
  a.style.width = '50px';
  ok(a.offsetWidth < 50, 'starts from the old value');
  for (const end = performance.now() + 5000; performance.now() < end && log.length < 5; ) await frame();
  eq(log.sort(), ['animationendk', 'animationstartk', 'transitionendwidth', 'transitionrunwidth', 'transitionstartwidth']);
  eq(a.offsetWidth, 50);
});
test('content from an attribute that changes', async () => {
  mount('<style>span::after{content:attr(data-c)}</style><span id=a></span>');
  eq(a.offsetWidth, 0);
  a.dataset.c = 'hello';
  ok(a.offsetWidth > 10, 'shown');
  delete a.dataset.c;
  eq(a.offsetWidth, 0);
});
test('a disabled link has no effect', async () => {
  mount('<link rel=stylesheet id=l><p id=p>x');
  l.href = 'data:text/css,p{width:77px}';
  for (let i = 0; i < 50 && p.offsetWidth !== 77; i++) await frame();
  eq(p.offsetWidth, 77);
  l.disabled = true;
  ok(p.offsetWidth !== 77, 'off');
  l.disabled = false;
  eq(p.offsetWidth, 77);
});
test('mouse position', async () => {
  mount('<div style="height:30px"></div><button id=b style="width:100px;height:40px;padding:0;border:0">x</button>');
  let e;
  b.onclick = x => (e = x);
  await input.click(b);
  ok(e, 'clicked');
});
test('images change layout', async () => {
  mount('<img id=i>');
  i.src = 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="70" height="50"/>';
  await i.decode();
  eq([i.offsetWidth, i.offsetHeight, i.complete], [70, 50, true]);
  i.src = 'data:image/png,broken';
  await new Promise(r => (i.onerror = r));
  eq(i.naturalWidth, 0);
});
test('up and down in contenteditable', async () => {
  mount('<div id=e contenteditable style="font:20px monospace"><p>abcd</p><p>ef</p><p>ghij</p></div>');
  e.focus();
  const at = () => getSelection().focusNode.data + getSelection().focusOffset;
  getSelection().collapse(e.firstChild.firstChild, 3);
  await input.key('ArrowDown');
  eq(at(), 'ef2');
  await input.key('ArrowDown');
  eq(at(), 'ghij3', 'keeps the column');
  await input.key('ArrowUp');
  await input.key('ArrowUp');
  eq(at(), 'abcd3');
});
test('svg geometry', async () => {
  mount(`<div style="position:absolute;left:10px;top:20px"><svg id=s width=200 height=100 viewBox="0 0 100 50" style="display:block">
    <g id=g transform="translate(10,5)"><rect id=r x=0 y=0 width=20 height=10 stroke=red stroke-width=2></rect><circle id=c cx=40 cy=10 r=5></circle></g>
    <path id=p d="M0 40h30v5" fill=none stroke=blue></path><rect id=over width=100 height=50 fill=none></rect></svg></div>`);
  const box = e => { const b = e.getBoundingClientRect(); return [b.x, b.y, b.width, b.height].map(Math.round); };
  eq(box(s), [10, 20, 200, 100]);
  eq(box(r), [28, 28, 44, 24], 'with the stroke');
  const b = g.getBBox();
  eq([b.x, b.y, b.width, b.height], [0, 0, 45, 15], 'without');
  eq(box(c), [100, 40, 20, 20]);
  eq([[40, 40], [110, 50], [101, 41], [40, 100], [40, 90], [205, 115]].map(p => document.elementFromPoint(...p).id), ['r', 'c', 's', 'p', 's', 's']);
  const m = r.getScreenCTM();
  eq([m.a, m.d, m.e, m.f], [2, 2, 30, 30]);
  eq([r.getCTM().e, r.getCTM().f], [20, 10]);
  const at = Object.assign(s.createSVGPoint(), { x: 40, y: 40 }).matrixTransform(m.inverse());
  eq([at.x, at.y], [5, 5]);
  let hit;
  c.addEventListener('click', e => (hit = e.target));
  await input.click(c);
  eq(hit, c);
  over.setAttribute('pointer-events', 'all');
  eq(document.elementFromPoint(40, 40), over);
});
test('Selection.modify and lines', async () => {
  mount('<div id=e contenteditable style="font:20px monospace;width:130px"><p>aaaa bbbb cccc dddd</p><p>next</p></div>');
  const sel = getSelection(), text = e.firstChild.firstChild;
  sel.collapse(text, 7);
  sel.modify('move', 'backward', 'lineboundary');
  eq(sel.focusOffset, 0);
  sel.modify('extend', 'forward', 'word');
  eq(sel.toString().trim(), 'aaaa');
  sel.modify('move', 'forward', 'character');
  ok(sel.isCollapsed && sel.focusOffset >= 4, 'collapses to the end');
  sel.modify('move', 'forward', 'line');
  ok(sel.focusOffset > 9 && sel.focusNode === text, 'next line');
  sel.modify('move', 'forward', 'documentboundary');
  eq([sel.focusNode.data, sel.focusOffset], ['next', 4]);
  sel.collapse(text, 12);
  e.focus();
  sel.collapse(text, 12);
  await input.key('Home');
  eq(sel.focusOffset, 10, 'start of the wrapped line');
});
test('buttons leave the selection alone', async () => {
  mount('<button id=x style="display:block"><b>B</b></button><div id=e contenteditable>some text</div>');
  e.focus();
  getSelection().setBaseAndExtent(e.firstChild, 0, e.firstChild, 4);
  x.onclick = () => document.execCommand('bold');
  const r = x.getBoundingClientRect();
  await input.mouse('down', r.x + r.width / 2, r.y + r.height / 2);
  await input.mouse('up', r.x + r.width / 2, r.y + r.height / 2);
  eq(e.innerHTML, '<b>some</b> text');
  eq(String(getSelection()), 'some');
});
test('Computed grid tracks are sizes', () => {
  const g = mount('<div style="display:grid;width:300px;gap:10px;grid-template-columns:repeat(2,1fr) 50px"><i>a</i><i style="height:20px">b</i></div>').firstChild;
  eq([getComputedStyle(g).gridTemplateColumns, getComputedStyle(g).gridTemplateRows], ['115px 115px 50px', '20px']);
  g.style.display = 'block';
  eq(getComputedStyle(g).gridTemplateColumns, 'repeat(2, 1fr) 50px');
});
test('Boxes with a ratio in flex and grid containers', () => {
  const size = (html) => {
    const r = mount(html).querySelector('#x').getBoundingClientRect();
    return [r.width, r.height];
  };
  eq(size('<div style="display:flex;height:50px;width:300px"><div id=x style="aspect-ratio:2"></div></div>'), [100, 50], 'stretched height');
  eq(size('<div style="display:flex;width:300px"><div id=x style="aspect-ratio:2;width:60px"></div></div>'), [60, 30]);
  eq(size('<div style="display:flex;align-items:start;width:300px"><div id=x style="aspect-ratio:2;height:100px;max-height:40px"></div></div>'), [80, 40], 'limits count through the ratio');
  eq(size('<div style="display:grid;width:300px"><div id=x style="aspect-ratio:3"></div></div>'), [300, 100]);
  eq(size('<div style="width:200px"><div id=x style="display:flex;aspect-ratio:4"></div></div>'), [200, 50], 'the container itself');
});
test('Positioned boxes without insets in a grid container', () => {
  const g = mount('<div style="display:grid;grid-template-columns:50px 50px;height:40px;width:100px;position:relative;justify-items:end;align-items:end"><i id=x style="position:absolute;width:10px;height:10px"></i></div>').firstChild;
  const [a, b] = [g.getBoundingClientRect(), x.getBoundingClientRect()];
  eq([b.x - a.x, b.y - a.y], [90, 30]);
});
test('Clipped boxes do not scroll, the text of fields does', async () => {
  mount(`<div id=c style="overflow:clip;width:50px;height:20px">${box(100)}</div><input id=f style="width:50px" value="much longer than the field is">`);
  c.scrollTop = 10;
  eq(c.scrollTop, 0);
  f.focus();
  await input.key('End');
  ok(f.scrollLeft > 0);
  await input.key('Home');
  eq(f.scrollLeft, 0);
});
test('Inert elements are not hit', () => {
  const root = mount('<div style="position: relative"><div id=under style="height: 50px"></div><p inert style="position: absolute; inset: 0; margin: 0"><b>some</b></p></div>');
  const r = root.querySelector('b').getBoundingClientRect();
  eq(document.elementFromPoint(r.x + 5, r.y + 5).id, 'under');
});
test('innerText is the text that shows', () => {
  const root = mount(`<style>.h { display: none } .u { text-transform: uppercase } .v { visibility: hidden } .w { white-space: pre }</style>
    <div id=t>  a <b>b</b>  c<i class=h>no</i><p class=u>up</p><span class=v>no<i style="visibility: visible">yes</i></span><br>x <input> y
    <pre> p  q
</pre><div class=w>1  2</div><table><tr><td>k<td>l<tr><td>m</table><select><option>o<option>n</select></div>`);
  eq(root.querySelector('#t').innerText, 'a b c\n\nUP\n\nyes\nx  y\n p  q\n\n1  2\nk\tl\nm\no\nn');
  eq(root.querySelector('.h').innerText, 'no');
  getSelection().selectAllChildren(root.querySelector('p'));
  eq(String(getSelection()), 'UP');
});
