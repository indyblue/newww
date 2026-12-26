// The same apps for Preact and React. Expects `lib` with `h`, `render`, `unmount`, hooks and
// `onText`, the name of the handler that hears every keystroke.
const { h, render, unmount, useState, useEffect, useLayoutEffect, useRef, useMemo, useReducer, useContext, createContext, createPortal, Fragment } = lib;
const settle = async () => {
  await sleep(5);
  await sleep(5);
};
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];

function Item({ todo, dispatch }) {
  return h('li', { className: todo.done ? 'done' : '' },
    h('input', { type: 'checkbox', checked: todo.done, onChange: () => dispatch({ type: 'toggle', id: todo.id }) }),
    h('span', null, todo.text),
    h('button', { className: 'delete', onClick: () => dispatch({ type: 'delete', id: todo.id }) }, 'x'));
}
let nextId = 1;
function reducer(list, a) {
  switch (a.type) {
    case 'add': return [...list, { id: nextId++, text: a.text, done: false }];
    case 'toggle': return list.map(t => (t.id === a.id ? { ...t, done: !t.done } : t));
    case 'delete': return list.filter(t => t.id !== a.id);
  }
}
function Todos() {
  const [todos, dispatch] = useReducer(reducer, []);
  const [text, setText] = useState('');
  const [filter, setFilter] = useState('all');
  const shown = useMemo(() => todos.filter(t => filter === 'all' || t.done === (filter === 'done')), [todos, filter]);
  const submit = e => {
    e.preventDefault();
    if (text.trim()) dispatch({ type: 'add', text: text.trim() });
    setText('');
  };
  return h('div', { className: 'app' },
    h('form', { onSubmit: submit }, h('input', { className: 'new', value: text, [lib.onText]: e => setText(e.target.value), placeholder: 'What?' })),
    h('ul', null, shown.map(t => h(Item, { key: t.id, todo: t, dispatch }))),
    ['all', 'open', 'done'].map(f => h('button', { key: f, id: f, disabled: f === filter, onClick: () => setFilter(f) }, f)),
    h('b', null, todos.filter(t => !t.done).length, ' left'));
}

test('todo app', async () => {
  const root = mount();
  render(h(Todos), root);
  await settle();
  eq($('ul').innerHTML, '');
  await input.click($('.new'));
  eq(document.activeElement, $('.new'));
  for (const t of ['milk', 'eggs', 'tea']) {
    await input.type(t);
    eq($('.new').value, t);
    await input.key('Enter');
    eq($('.new').value, '');
  }
  eq($$('li span').map(s => s.textContent), ['milk', 'eggs', 'tea']);
  eq($('b').textContent, '3 left');
  await input.click($$('li input')[1]);
  eq($$('li').map(l => l.className), ['', 'done', '']);
  eq($$('li input').map(i => i.checked), [false, true, false]);
  await input.click($('#done'));
  eq($$('li span').map(s => s.textContent), ['eggs']);
  ok($('#done').disabled);
  await input.click($('#open'));
  eq($$('li span').map(s => s.textContent), ['milk', 'tea']);
  await input.click($('#all'));
  const last = $$('li')[2];
  await input.click($$('.delete')[0]);
  eq($$('li span').map(s => s.textContent), ['eggs', 'tea']);
  eq($$('li')[1], last, 'nodes are reused');
  eq($('b').textContent, '1 left');
  await input.click($$('li input')[0]);
  eq($$('li input').map(i => i.checked), [false, false]);
  unmount(root);
  await settle();
  eq(root.innerHTML, '');
});

test('controlled inputs', async () => {
  const root = mount();
  function Form() {
    const [name, setName] = useState('');
    const [size, setSize] = useState('m');
    const [color, setColor] = useState('red');
    const [on, setOn] = useState(false);
    return h('form', null,
      h('input', { id: 'name', value: name, [lib.onText]: e => setName(e.target.value.toUpperCase()) }),
      h('input', { id: 'fixed', value: 'fixed', [lib.onText]: () => {} }),
      h('select', { value: size, onChange: e => setSize(e.target.value) }, ['s', 'm', 'l'].map(v => h('option', { key: v, value: v }, v))),
      ['red', 'blue'].map(c => h('input', { key: c, type: 'radio', name: 'c', id: c, checked: color === c, onChange: () => setColor(c) })),
      h('input', { type: 'checkbox', id: 'on', checked: on, onChange: e => setOn(e.target.checked) }),
      h('textarea', { value: name, [lib.onText]: e => setName(e.target.value) }),
      h('output', null, [name, size, color, on].join()));
  }
  render(h(Form), root);
  await settle();
  const out = () => $('output').textContent;
  eq(out(), ',m,red,false');
  eq($('select').value, 'm');
  await input.click($('#name'));
  await input.type('abcd');
  eq($('#name').value, 'ABCD');
  eq($('textarea').value, 'ABCD');
  await input.key('Backspace');
  eq(out(), 'ABC,m,red,false');
  await input.click($('#blue'));
  eq(out(), 'ABC,m,blue,false');
  eq([$('#red').checked, $('#blue').checked], [false, true]);
  await input.click($('#on'));
  eq(out(), 'ABC,m,blue,true');
  $('select').focus();
  await input.key('ArrowDown');
  eq(out(), 'ABC,l,blue,true');
  if (lib.strictInputs) {
    await input.click($('#fixed'));
    await input.type('q');
    eq($('#fixed').value, 'fixed');
  }
  unmount(root);
});

test('keyed reorder keeps nodes', async () => {
  const root = mount();
  const list = keys => h('ul', null, keys.split('').map(k => h('li', { key: k }, k)));
  render(list('abcdef'), root);
  await settle();
  const before = Object.fromEntries($$('li').map(l => [l.textContent, l]));
  for (const order of ['fedcba', 'acebdf', 'xbayf', 'abcdef']) {
    render(list(order), root);
    await settle();
    eq($('ul').textContent, order);
    for (const l of $$('li')) if (order !== 'abcdef' && before[l.textContent]) eq(l, before[l.textContent]);
  }
  unmount(root);
});

test('effects, refs, context', async () => {
  const root = mount();
  const log = [];
  const Theme = createContext('light');
  function Child({ n }) {
    const theme = useContext(Theme);
    const ref = useRef(null);
    useLayoutEffect(() => {
      log.push('layout ' + ref.current.textContent);
      return () => log.push('undo layout ' + n);
    }, [n]);
    useEffect(() => {
      log.push('effect ' + n);
      return () => log.push('undo ' + n);
    }, [n]);
    return h('p', { ref }, theme + n);
  }
  const app = (theme, n) => h(Theme.Provider, { value: theme }, h(Child, { n }));
  render(app('light', 1), root);
  await frame();
  await settle();
  render(app('dark', 2), root);
  await frame();
  await settle();
  eq($('p').textContent, 'dark2');
  unmount(root);
  await settle();
  eq(log.slice(0, 2), ['layout light1', 'effect 1']);
  eq(log.slice(2, 6).sort(), ['effect 2', 'layout dark2', 'undo 1', 'undo layout 1']);
  eq(log.slice(6).sort(), ['undo 2', 'undo layout 2']);
});

test('portals and event bubbling', async () => {
  const root = mount();
  const other = document.createElement('aside');
  document.body.append(other);
  let clicks = 0;
  render(h('div', { onClick: () => clicks++ }, h('i'), createPortal(h('button', { id: 'far' }, 'far'), other)), root);
  await settle();
  eq(other.innerHTML, '<button id="far">far</button>');
  await input.click($('i'));
  eq(clicks, 1);
  if (lib.portalEventsBubble) {
    await input.click($('#far'));
    eq(clicks, 2);
  }
  unmount(root);
  await settle();
  eq(other.innerHTML, '');
  other.remove();
});

test('svg, raw HTML, styles and attributes', async () => {
  const root = mount();
  render(h(Fragment, null,
    h('svg', { viewBox: '0 0 10 10', className: 'icon' }, h('path', { d: 'M0 0', 'stroke-width': 2 }), h('foreignObject', null, h('div'))),
    h('section', { dangerouslySetInnerHTML: { __html: '<b>raw</b>&amp;' } }),
    h('label', { htmlFor: 'x', style: { color: 'red', marginTop: 4, opacity: 0.5 }, tabIndex: 3, 'data-a': 1, 'aria-label': 'l', hidden: true }, 't')), root);
  await settle();
  eq($('svg').namespaceURI, 'http://www.w3.org/2000/svg');
  eq($('path').namespaceURI, 'http://www.w3.org/2000/svg');
  eq($('foreignObject div').namespaceURI, 'http://www.w3.org/1999/xhtml');
  eq($('svg').getAttribute('class'), 'icon');
  eq($('path').getAttribute('stroke-width'), '2');
  eq($('section').innerHTML, '<b>raw</b>&amp;');
  const l = $('label');
  eq([l.htmlFor, l.tabIndex, l.dataset.a, l.getAttribute('aria-label'), l.hidden], ['x', 3, '1', 'l', true]);
  eq(l.getAttribute('style'), 'color: red; margin-top: 4px; opacity: 0.5;');
  render(h('label', { style: { color: 'blue' } }), root);
  await settle();
  eq($('label').getAttribute('style'), 'color: blue;');
  unmount(root);
});

test('events', async () => {
  const root = mount();
  const log = [];
  const on = name => e => log.push(name + ':' + e.type + (e.key ? ':' + e.key : ''));
  render(h('div', { onClickCapture: on('outer capture'), onClick: on('outer') },
    h('input', { onKeyDown: on('i'), onFocus: on('i'), onBlur: on('i'), onMouseEnter: on('i') }),
    h('button', { onClick: e => { on('inner')(e); e.stopPropagation(); } }, 'go')), root);
  await settle();
  await input.click($('input'));
  await input.key('a');
  await input.click($('button'));
  const kinds = log.map(l => l.replace('focusin', 'focus').replace('focusout', 'blur'));
  eq(kinds.filter(k => /focus|blur|key|enter/.test(k)), ['i:mouseenter', 'i:focus', 'i:keydown:a', 'i:blur']);
  eq(kinds.filter(k => /click/.test(k)), ['outer capture:click', 'outer:click', 'outer capture:click', 'inner:click']);
  unmount(root);
});

test('ten thousand rows', async () => {
  const root = mount();
  const rows = Array.from({ length: 10000 }, (_, i) => i);
  const start = performance.now();
  render(h('table', null, h('tbody', null, rows.map(i => h('tr', { key: i }, h('td', null, i))))), root);
  await settle();
  const time = performance.now() - start;
  eq($$('tr').length, 10000);
  console.log(`${lib.name}: 10k rows in ${time.toFixed()} ms`);
  unmount(root);
});
