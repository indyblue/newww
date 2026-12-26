test('order of a click and focus', async () => {
  const root = mount('<input id=a><button id=b>x</button>');
  const log = [];
  for (const t of ['pointerdown', 'mousedown', 'focus', 'focusin', 'pointerup', 'mouseup', 'click', 'blur', 'change', 'dblclick'])
    root.addEventListener(t, e => log.push(e.type + ' ' + e.target.id), true);
  await input.click(a);
  eq(log.splice(0), ['pointerdown a', 'mousedown a', 'focus a', 'focusin a', 'pointerup a', 'mouseup a', 'click a']);
  await input.type('q');
  await input.click(b);
  eq(log.splice(0), ['pointerdown b', 'mousedown b', 'change a', 'blur a', 'focus b', 'focusin b', 'pointerup b', 'mouseup b', 'click b']);
  await input.click(b);
  eq(log.at(-1), 'dblclick b');
  b.addEventListener('mousedown', e => e.preventDefault());
  a.focus();
  await input.click(b);
  eq(document.activeElement, a, 'preventDefault on mousedown keeps focus');
});
test('order of a key', async () => {
  const root = mount('<input id=a>');
  const log = [];
  for (const t of ['keydown', 'keypress', 'beforeinput', 'input', 'keyup']) a.addEventListener(t, e => log.push(e.type + (e.inputType ? ' ' + e.inputType + ' ' + e.data : ' ' + e.key + ' ' + e.keyCode)));
  a.focus();
  await input.key('h');
  eq(log.splice(0), ['keydown h 72', 'keypress h 104', 'beforeinput insertText h', 'input insertText h', 'keyup h 72']);
  a.addEventListener('beforeinput', e => e.preventDefault(), { once: true });
  await input.key('i');
  eq(a.value, 'h');
  a.addEventListener('keydown', e => e.preventDefault(), { once: true });
  await input.key('j');
  eq(a.value, 'h');
});
test('text editing', async () => {
  mount('<input id=a value="one two three"><textarea id=t>ab\ncd</textarea>');
  a.focus();
  await input.key('End');
  await input.key('Control+Backspace');
  eq(a.value, 'one two ');
  await input.key('Control+ArrowLeft');
  eq(a.selectionStart, 4);
  await input.key('Shift+Home');
  eq([a.selectionStart, a.selectionEnd, a.selectionDirection], [0, 4, 'backward']);
  await input.key('Control+x');
  eq(a.value, 'two ');
  eq(await navigator.clipboard.readText(), 'one ');
  await input.key('End');
  await input.key('Control+v');
  eq(a.value, 'two one ');
  await input.key('Control+z');
  await input.key('Control+z');
  eq(a.value, 'one two ');
  await input.key('Control+Shift+z');
  eq(a.value, 'two ');
  await input.key('Control+a');
  await input.type('é😀');
  await input.key('Backspace');
  eq(a.value, 'é');
  await input.edit('undo');
  t.focus();
  t.setSelectionRange(1, 1);
  await input.key('ArrowDown');
  eq(t.selectionStart, 4);
  await input.key('Enter');
  eq(t.value, 'ab\nc\nd');
  a.maxLength = 3;
  a.value = '';
  a.focus();
  await input.type('12345');
  eq(a.value, '123');
  a.readOnly = true;
  await input.type('x');
  eq(a.value, '123');
});
test('tab order', async () => {
  mount('<input id=a><input id=b tabindex=-1><a id=c>no</a><a id=d href=#>y</a><button id=e disabled></button><div id=f tabindex=0></div><input id=g tabindex=1>');
  const order = [];
  for (let i = 0; i < 5; i++) {
    await input.key('Tab');
    order.push(document.activeElement.id);
  }
  eq(order, ['g', 'a', 'd', 'f', 'g']);
  await input.key('Shift+Tab');
  eq(document.activeElement.id, 'f');
});
test('clicks by scripts are not trusted', () => {
  const [label] = mount('<label><input type=checkbox></label>').children, trusted = [];
  label.addEventListener('click', e => trusted.push(e.isTrusted));
  label.addEventListener('change', e => trusted.push(e.isTrusted));
  label.click();
  eq(trusted, [false, false, true]);
});

test('unhandled rejections are reported in a task', async () => {
  const log = [], take = e => { log.push(e.reason); e.preventDefault(); };
  addEventListener('unhandledrejection', take);
  const late = Promise.reject('late');
  Promise.reject('lost');
  await null;
  await null;
  late.catch(() => log.push('caught'));
  await new Promise(r => setTimeout(r, 5));
  removeEventListener('unhandledrejection', take);
  eq(log, ['caught', 'lost']);
});

test('checkboxes, radios, labels', async () => {
  mount('<label id=l>x<input type=checkbox id=c></label><input type=radio name=r id=r1 checked><input type=radio name=r id=r2><details id=d><summary id=s>s</summary></details>');
  const log = [];
  for (const el of [c, r1, r2]) for (const t of ['click', 'input', 'change']) el.addEventListener(t, e => log.push(`${t} ${el.id} ${el.checked}`));
  await input.click(l);
  eq(log.splice(0), ['click c true', 'input c true', 'change c true']);
  await input.click(r2);
  eq(log.splice(0), ['click r2 true', 'input r2 true', 'change r2 true']);
  eq(r1.checked, false);
  r1.addEventListener('click', e => e.preventDefault(), { once: true });
  await input.click(r1);
  eq([r1.checked, r2.checked], [false, true]);
  c.focus();
  await input.key(' ');
  eq(c.checked, false);
  await input.click(s);
  eq(d.open, true);
});
test('forms', async () => {
  mount('<form id=f><input id=a name=a value=1><input type=checkbox name=c checked><select name=s><option>x<option selected value=y>z</select><button id=b name=go value=v>ok</button></form>');
  const log = [];
  f.addEventListener('submit', e => {
    e.preventDefault();
    log.push([...new FormData(f, e.submitter)].join('&'));
  });
  a.focus();
  await input.key('Enter');
  eq(log.splice(0), ['a,1&c,on&s,y&go,v']);
  await input.click(b);
  eq(log.length, 1);
  a.required = true;
  a.value = '';
  await input.click(b);
  eq(log.length, 1, 'invalid forms are not submitted');
  ok(!f.checkValidity() && a.validity.valueMissing);
  f.reset();
  eq(a.value, '1');
  eq(f.elements.length, 4);
  eq(f.elements.a, a);
  eq(f.a, a);
});
test('dispatch details', () => {
  const root = mount('<i id=x></i>');
  const e = new MouseEvent('click', { bubbles: true, clientX: 5, cancelable: true });
  ok(e instanceof UIEvent && e instanceof Event && !e.isTrusted);
  root.addEventListener('click', ev => ev.preventDefault());
  eq(x.dispatchEvent(e), false);
  eq([e.clientX, e.x], [5, 5]);
  let n = 0;
  const el = document.createElement('button');
  el.setAttribute('onclick', 'this.n = event.type');
  el.click();
  eq(el.n, 'click');
  el.onclick = () => n++;
  el.click();
  eq(n, 1);
  el.disabled = true;
  el.click();
  eq(n, 1);
});
test('contenteditable', async () => {
  mount('<div id=e contenteditable>ab<b>cd</b></div>');
  e.focus();
  getSelection().collapse(e.firstChild, 1);
  await input.type('X');
  eq(e.innerHTML, 'aXb<b>cd</b>');
  await input.key('Backspace');
  await input.key('Backspace');
  eq(e.innerHTML, 'b<b>cd</b>');
  getSelection().setBaseAndExtent(e.firstChild, 0, e.lastChild.firstChild, 1);
  await input.type('Q');
  eq(e.textContent, 'Qd');
});
test('listeners added to the target while an event is on its way', () => {
  mount('<b id=b></b>');
  const log = [];
  document.addEventListener('x', e => e.target.addEventListener('x', () => log.push('late'), { once: true }), { capture: true, once: true });
  b.dispatchEvent(new Event('x', { bubbles: true }));
  eq(log, ['late']);
});
test('the focus leaves what can no longer have it', async () => {
  mount('<div id=d><button id=b>x</button></div><input id=i>');
  for (const [el, hide] of [[b, () => { d.style.display = 'none'; }], [i, () => { i.disabled = true; }]]) {
    el.focus();
    eq(document.activeElement, el);
    hide();
    await new Promise(ok => requestAnimationFrame(() => setTimeout(ok)));
    eq(document.activeElement, document.body);
  }
});
test('window.event and flags', () => {
  const root = mount('<p></p>'), p = root.firstChild, seen = [];
  p.addEventListener('x', e => seen.push(window.event === e));
  const e = new Event('x', { cancelable: true, bubbles: true });
  p.dispatchEvent(e);
  eq([seen, window.event], [[true], undefined]);
  p.addEventListener('y', e => { e.returnValue = false; e.cancelBubble = true; });
  root.addEventListener('y', () => seen.push('bubbled'));
  eq([p.dispatchEvent(new Event('y', { cancelable: true, bubbles: true })), seen.length], [false, 1]);

  // Listeners for scrolling on the root do not hold it up, unless they ask to.
  addEventListener('wheel', e => { e.preventDefault(); seen.push(e.defaultPrevented); }, { once: true });
  dispatchEvent(new WheelEvent('wheel', { cancelable: true }));
  eq(seen.slice(1), [false]);
});
test('submitting while submitting', () => {
  let submits = 0;
  const form = mount('<form></form>').firstChild;
  form.onsubmit = e => { submits++; form.requestSubmit(); e.preventDefault(); };
  form.requestSubmit();
  form.requestSubmit();
  eq(submits, 2);
});
test('timers with code', async () => {
  setTimeout('window.timed = (window.timed ?? 0) + 1', 0);
  setTimeout((a, b) => (window.sum = a + b), 0, 1, 2);
  await sleep(10);
  eq([window.timed, window.sum], [1, 3]);
});
test('controls that share a name', () => {
  const form = mount('<form><input type=radio name=c value=red><input type=radio name=c value=blue checked><input name=one value=1></form>').firstChild;
  const { elements } = form;
  eq([elements.c instanceof RadioNodeList, elements.c.length, elements.c.value, form.c.value, elements.namedItem('c').value], [true, 2, 'blue', 'blue', 'blue']);
  elements.c.value = 'red';
  eq([form.querySelector(':checked').value, new FormData(form).get('c')], ['red', 'red']);
  eq([elements.one.value, elements.none], ['1', undefined]);
});
