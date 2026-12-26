// Shadow DOM
const host = (html, options = { mode: 'open' }, light = '') => {
  mount(`<div id=host>${light}</div>`);
  const h = document.getElementById('host'), root = h.attachShadow(options);
  root.innerHTML = html;
  return [h, root];
};
const stage = () => document.getElementById('root');
const tick = () => new Promise(r => setTimeout(r));
test('shadow roots', () => {
  const [h, root] = host('<p id=in>text</p>');
  ok(root instanceof ShadowRoot && root instanceof DocumentFragment);
  eq([h.shadowRoot === root, root.host === h, root.mode, root.nodeType, root.nodeName].join(), 'true,true,open,11,#document-fragment');
  eq(h.innerHTML, '');
  eq(root.innerHTML, '<p id="in">text</p>');
  const p = root.getElementById('in');
  eq([document.getElementById('in'), document.querySelector('#in'), root.querySelector('p') === p].join(), ',,true');
  ok(p.isConnected && !h.contains(p) && !document.contains(p));
  eq(p.getRootNode(), root);
  eq(p.getRootNode({ composed: true }), document);
  eq(p.parentNode.parentNode, root.parentNode, null);
  eq(p.closest('div'), null);
  eq(p.matches(':host p'), true);
  throws(() => h.attachShadow({ mode: 'open' }), 'NotSupportedError');
  throws(() => document.createElement('input').attachShadow({ mode: 'open' }), 'NotSupportedError');
  throws(() => document.createElement('p').attachShadow({}), 'TypeError');
  throws(() => root.append(h), 'HierarchyRequestError');
  const closed = document.createElement('x-closed');
  eq(closed.attachShadow({ mode: 'closed' }).mode, 'closed');
  eq(closed.shadowRoot, null);
});
test('slots', async () => {
  const [h, root] = host('<slot id=a name=a>none</slot><slot id=b></slot>', { mode: 'open' }, 'text<i slot=a>1</i><b>2</b>');
  const [a, b] = root.querySelectorAll('slot');
  const names = l => l.map(n => n.data ?? n.localName).join();
  const seen = [];
  root.addEventListener('slotchange', e => seen.push(e.target.id));
  ok(a instanceof HTMLSlotElement);
  eq([names(a.assignedNodes()), names(b.assignedNodes()), names(b.assignedElements())].join('|'), 'i|text,b|b');
  eq(h.querySelector('i').assignedSlot, a);
  eq(h.firstChild.assignedSlot, b);
  await tick();
  eq(seen.join(), 'a,b', 'filled at first');
  h.querySelector('i').slot = 'other';
  eq(names(a.assignedNodes()), '');
  eq(names(a.assignedNodes({ flatten: true })), 'none');
  h.append(document.createElement('u'));
  h.append(document.createElement('s'));
  eq(names(b.assignedNodes()), 'text,b,u,s');
  await tick();
  eq(seen.join(), 'a,b,a,b', 'once for several changes');
  const [, manual] = host('<slot></slot><slot></slot>', { mode: 'open', slotAssignment: 'manual' }, '<i>1</i><b>2</b>');
  const [one, two] = manual.querySelectorAll('slot'), kids = [...manual.host.children];
  eq(one.assignedNodes().length, 0);
  one.assign(...kids);
  two.assign(kids[0]);
  eq([names(one.assignedNodes()), names(two.assignedNodes())].join('|'), 'b|i');
});
test('event retargeting', () => {
  const [h, root] = host('<button id=btn><slot></slot></button>', { mode: 'open' }, '<i id=light></i>');
  const btn = root.getElementById('btn'), light = h.querySelector('#light');
  const log = [];
  const name = n => n === window ? 'window' : n === document ? 'document' : n === root ? 'root' : n?.id || n?.localName;
  const note = where => e => log.push(`${name(where)}:${name(e.target)}:${e.eventPhase}`);
  for (const n of [btn, root, h, document]) n.addEventListener('ping', note(n));
  btn.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
  eq(log.join(' '), 'btn:btn:2 root:btn:3 host:host:2 document:host:3');
  log.length = 0;
  btn.dispatchEvent(new Event('ping', { bubbles: true }));
  eq(log.join(' '), 'btn:btn:2 root:btn:3', 'stays inside');
  log.length = 0;
  btn.dispatchEvent(new Event('ping', { composed: true }));
  eq(log.join(' '), 'btn:btn:2 host:host:2', 'without bubbling');
  log.length = 0;
  light.dispatchEvent(new Event('ping', { bubbles: true }));
  eq(log.join(' '), 'btn:light:3 root:light:3 host:light:3 document:light:3', 'through the slot');
  let path, after;
  document.addEventListener('ping', e => ((path = e.composedPath().map(name).slice(0, 5).join()), (after = e)), { once: true });
  btn.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
  eq(path, 'btn,root,host,root,body');
  eq(after.target, h);
  const [c, shut] = host('<b></b>', { mode: 'closed' });
  document.addEventListener('ping', e => (path = e.composedPath().map(name).slice(0, 3).join()), { once: true });
  let inside;
  shut.addEventListener('ping', e => (inside = e.composedPath().map(n => n.localName ?? n.nodeName).slice(0, 3).join()));
  shut.firstChild.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
  eq([path, inside].join('|'), 'host,root,body|b,#document-fragment,div');
  // Moving between two nodes of a shadow tree is nobody else's business.
  const [o, r] = host('<b></b><i></i>');
  let outside = 0;
  o.addEventListener('mouseout', () => outside++);
  r.firstChild.dispatchEvent(new MouseEvent('mouseout', { bubbles: true, composed: true, relatedTarget: r.lastChild }));
  eq(outside, 0);
  r.firstChild.dispatchEvent(new MouseEvent('mouseout', { bubbles: true, composed: true, relatedTarget: document.body }));
  eq(outside, 1);
});
test('styles', () => {
  const [h, root] = host('<style>:host { color: rgb(1, 2, 3) } p { color: red } ::slotted(i) { color: rgb(4, 5, 6) }</style><p part=x>in</p><slot></slot>', { mode: 'open' }, '<i>light</i>');
  const p = document.createElement('p');
  stage().append(p);
  const color = e => getComputedStyle(e).color;
  eq([color(h), color(root.querySelector('p')), color(p), color(h.firstChild)].join('|'), 'rgb(1, 2, 3)|rgb(255, 0, 0)|rgb(0, 0, 0)|rgb(4, 5, 6)');
  eq(root.styleSheets.length, 1);
  const before = document.styleSheets.length;
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('p { color: rgb(7, 7, 7) !important }');
  root.adoptedStyleSheets = [sheet];
  eq([color(root.querySelector('p')), color(p)].join('|'), 'rgb(7, 7, 7)|rgb(0, 0, 0)');
  root.adoptedStyleSheets.pop();
  eq(color(root.querySelector('p')), 'rgb(255, 0, 0)');
  document.adoptedStyleSheets.push(sheet);
  eq(color(p), 'rgb(7, 7, 7)');
  document.adoptedStyleSheets = [];
  eq(color(p), 'rgb(0, 0, 0)');
  eq(document.styleSheets.length, before);
  throws(() => root.adoptedStyleSheets.push({}), 'TypeError');
  throws(() => (root.adoptedStyleSheets = [root.styleSheets[0]]), 'NotAllowedError');
});
test('focus', async () => {
  const [h, root] = host('<button id=x></button><input id=y>', { mode: 'open', delegatesFocus: true }, '');
  const before = document.createElement('input');
  h.before(before);
  const seen = [];
  document.addEventListener('focusin', e => seen.push(e.target.id), { signal: AbortSignal.timeout(1000) });
  h.focus();
  eq([document.activeElement === h, root.activeElement?.id, h.matches(':focus')].join(), 'true,x,true');
  await input.key('Tab');
  eq(root.activeElement.id, 'y');
  await input.type('hi');
  eq(root.activeElement.value, 'hi');
  await input.key('Shift+Tab');
  await input.key('Shift+Tab');
  eq(document.activeElement, before);
  eq(root.activeElement, null);
  eq(seen[0], 'host');
});
test('declarative shadow roots', () => {
  mount('<div id=d><template shadowrootmode=open><p>x</p></template>y</div>');
  eq(d.shadowRoot, null, 'not through innerHTML');
  stage().setHTMLUnsafe('<div id=d><template shadowrootmode=open shadowrootdelegatesfocus><p>x</p><slot></slot></template>y</div>');
  eq([d.shadowRoot.innerHTML, d.innerHTML, d.shadowRoot.delegatesFocus].join('|'), '<p>x</p><slot></slot>|y|true');
  const root = d.shadowRoot;
  eq(d.attachShadow({ mode: 'open' }), root, 'taken over');
  eq(root.innerHTML, '');
  ok('shadowRootMode' in HTMLTemplateElement.prototype);
});
test('shadow roots as HTML', () => {
  const host = mount('<div><b>x</b></div>').firstChild;
  const root = host.attachShadow({ mode: 'closed', slotAssignment: 'manual', serializable: true });
  root.innerHTML = '<i>y</i>';
  eq(host.getHTML(), '<b>x</b>');
  const all = '<template shadowrootmode="closed" shadowrootslotassignment="manual" shadowrootserializable=""><i>y</i></template><b>x</b>';
  eq([host.getHTML({ serializableShadowRoots: true }), host.getHTML({ shadowRoots: [root] })], [all, all]);
});
test('custom elements in shadow trees', () => {
  const log = [];
  customElements.define('s-inner', class extends HTMLElement {
    connectedCallback() { log.push('in'); }
    disconnectedCallback() { log.push('out'); }
  });
  const [h] = host('<div><s-inner></s-inner></div>');
  h.remove();
  stage().append(h);
  eq(log.join(), 'in,out,in');
});
test('form-associated custom elements', () => {
  const log = [];
  customElements.define('s-field', class extends HTMLElement {
    static formAssociated = true;
    #i = this.attachInternals();
    get i() { return this.#i; }
    set value(v) { this.#i.setFormValue(v); this.#i.setValidity(v ? {} : { valueMissing: true }, 'Say something'); }
    formAssociatedCallback(f) { log.push('form ' + f?.id); }
    formDisabledCallback(d) { log.push('disabled ' + d); }
    formResetCallback() { log.push('reset'); }
  });
  mount('<form id=f><fieldset id=fs><label for=s>L</label><s-field id=s name=n></s-field></fieldset></form>');
  eq([s.i.form === f, f.elements.length, f.elements.n === s, s.i.labels.length, s.i.willValidate].join(), 'true,2,true,1,true');
  s.value = 'v';
  eq([...new FormData(f)].join(), 'n,v');
  s.value = '';
  eq([f.checkValidity(), s.i.validity.valueMissing, s.i.validationMessage].join(), 'false,true,Say something');
  fs.disabled = true;
  ok(s.matches(':disabled'));
  eq([...new FormData(f)].join(), '');
  fs.disabled = false;
  f.reset();
  eq(log.join(), 'form f,disabled true,disabled false,reset');
  throws(() => s.attachInternals(), 'NotSupportedError');
  throws(() => document.createElement('div').attachInternals(), 'NotSupportedError');
  s.i.states.add('busy');
  ok(s.matches(':state(busy)'));
  s.i.states.delete('busy');
  ok(!s.matches(':state(busy)'));
  log.length = 0;
  const field = s;
  fs.disabled = true;
  field.remove();
  f.append(field);
  eq(log.join(), 'disabled true,form undefined,disabled false,form f');
});
test('elements that never were in the document do not leave it', () => {
  const log = [];
  customElements.define('s-loose', class extends HTMLElement {
    connectedCallback() { log.push('in'); }
    disconnectedCallback() { log.push('out'); }
  });
  const root = document.createElement('div').attachShadow({ mode: 'open' }), e = document.createElement('s-loose');
  root.append(e);
  e.remove();
  eq(log, []);
  mount('').append(e);
  e.remove();
  eq(log, ['in', 'out']);
});
test('Custom elements in other documents hear when they come and go', () => {
  const log = [];
  customElements.define('in-other', class extends HTMLElement { connectedCallback() { log.push('in') } disconnectedCallback() { log.push('out') } });
  const other = document.implementation.createHTMLDocument('');
  const e = document.createElement('in-other');
  other.body.append(e);
  e.remove();
  other.createElement('div').append(e);
  eq(log, ['in', 'out']);
});
