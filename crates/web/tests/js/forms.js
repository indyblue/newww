// Values, limits and validation of controls.
const field = (type, more = '') => mount(`<input type=${type} ${more}>`).firstChild;
const failed = e => { for (const k in e.validity) if (k !== 'valid' && e.validity[k]) return k; };

test('dates and times', () => {
  const d = field('date', 'min=2024-02-01 max=2024-03-05 step=2');
  d.value = '2023-02-29';
  eq(d.value, '');
  d.value = '2024-02-28';
  eq([d.valueAsNumber, d.valueAsDate.toISOString(), failed(d)], [Date.UTC(2024, 1, 28), '2024-02-28T00:00:00.000Z', 'stepMismatch']);
  d.stepUp();
  eq(d.value, '2024-02-29');
  d.stepUp(5);
  eq(d.value, '2024-03-04', 'stops at the last step');
  d.value = '2024-03-06';
  eq(failed(d), 'rangeOverflow');
  d.valueAsDate = new Date(0);
  eq([d.value, failed(d)], ['1970-01-01', 'rangeUnderflow']);
  throws(() => d.valueAsDate = 5, 'TypeError');
  throws(() => d.valueAsNumber = Infinity, 'TypeError');

  const t = field('time', 'min=22:00 max=06:00');
  t.value = '23:30';
  eq([t.valueAsNumber, t.validity.valid], [84600000, true], 'over midnight');
  t.value = '12:00';
  eq(t.validity.valid, false);
  t.value = '';
  t.stepUp();
  eq(field('time', 'step=1 value=10:00').valueAsNumber, 36000000);

  const w = field('week', 'value=2020-W53');
  w.stepUp();
  eq([w.value, w.valueAsDate.toISOString().slice(0, 10)], ['2021-W01', '2021-01-04']);
  const m = field('month', 'value=1969-12');
  eq([m.valueAsNumber, m.valueAsDate.toISOString().slice(0, 7)], [-1, '1969-12']);
  m.stepUp(2);
  eq(m.value, '1970-02');
  const l = field('datetime-local');
  l.value = '2022-04-19 12:34:56.010';
  eq([l.value, l.valueAsDate], ['2022-04-19T12:34:56.01', null]);
  throws(() => field('text').stepUp(), 'InvalidStateError');
  throws(() => field('number', 'step=any').stepUp(), 'InvalidStateError');
  const n = field('number', 'min=5 value=3');
  n.stepDown();
  eq(n.value, '3', 'does not step up to the limit');
});

test('validity of controls that are not checked', () => {
  const e = field('text', 'pattern=[a-z]+ required disabled value=12');
  eq([failed(e), e.willValidate, e.checkValidity(), e.validationMessage], ['patternMismatch', false, true, '']);
  e.value = '';
  eq(failed(e), undefined);
  const long = field('text', 'maxlength=2');
  long.value = 'abc';
  eq(long.validity.valid, true, 'scripts may exceed the limit');
  mount('<input type=radio name=r id=r1><input type=radio name=r required>');
  eq(failed(r1), 'valueMissing');
  const file = field('file', 'required');
  eq(failed(file), 'valueMissing');
  const chosen = new DataTransfer();
  chosen.items.add(new File(['a'], 'a.txt'));
  file.files = chosen.files;
  eq(failed(file), undefined);
  eq(failed(field('email', 'multiple pattern=".+@b.c" value="a@b.c, d@b.c"')), undefined);
});

test('one checked radio button in a group', () => {
  const on = root => [...root.querySelectorAll('input')].filter(r => r.checked).map(r => r.id).join();
  const root = mount('<form id=f><input type=radio name=r id=a checked><input type=radio name=r id=b checked></form><input type=radio name=r id=c checked>');
  eq(on(root), 'b,c');
  f.append(c);
  eq(on(root), 'c');
  a.name = 'other';
  a.checked = true;
  eq(on(root), 'a,c');
  a.name = 'r';
  eq(on(root), 'a');
  b.removeAttribute('checked');
  b.setAttribute('checked', '');
  eq(on(root), 'b');
});

test('options of a select', () => {
  const s = mount('<select required><option value="">choose<optgroup disabled><option>a</optgroup><option>b<option>c</select>').firstChild;
  eq([s.selectedIndex, s.selectedOptions.length, failed(s)], [0, 1, 'valueMissing']);
  s.selectedIndex = -1;
  eq([s.selectedIndex, s.value, s.selectedOptions.length], [-1, '', 0]);
  s.value = 'c';
  eq([s.selectedIndex, failed(s), s.options[0].selected], [3, undefined, false]);
  s.value = 'nothing';
  eq(s.selectedIndex, -1);
  const t = mount('<select><option selected>a<option selected>b<option>c</select>').firstChild;
  eq([t.value, t.options[0].selected, t.selectedOptions.length], ['b', false, 1]);
  t.options[0].removeAttribute('selected');
  t.options[0].setAttribute('selected', '');
  eq(t.value, 'a', 'the last one to be selected');
  eq(mount('<select size=3><option>a</select>').firstChild.selectedIndex, -1);
});

test('forms: outputs, directions, submit buttons', () => {
  const f = mount('<form id=f><output name=o for="a b">1</output><textarea name=t dirname=dir dir=auto>ש</textarea><button type=button></button></form><label form=x><input form=f></label>').firstChild;
  const o = f.elements.o;
  o.value = '2';
  eq([o.value, o.defaultValue, o.htmlFor.contains('b')], ['2', '1', true]);
  f.reset();
  eq(o.value, '1');
  eq([...new FormData(f)], [['t', 'ש'], ['dir', 'rtl']]);
  throws(() => f.requestSubmit(f.lastChild), 'TypeError');
  eq(f.nextSibling.form, f);
});

test('dialog and details tell when they open', async () => {
  const p = mount('<input id=before><dialog>text</dialog><details name=x open>1</details><details name=x>2</details>');
  const [d, a, b] = [p.querySelector('dialog'), ...p.querySelectorAll('details')], log = [];
  for (const t of ['beforetoggle', 'toggle', 'close']) p.addEventListener(t, e => log.push(`${e.type} ${e.target.localName} ${e.oldState}-${e.newState}`), true);
  before.focus();
  d.showModal();
  eq(document.activeElement, d, 'without anything to focus, the dialog itself');
  d.close();
  eq([document.activeElement, log.splice(0)], [before, ['beforetoggle dialog closed-open', 'beforetoggle dialog open-closed']]);
  b.open = true;
  eq(a.open, false);
  await new Promise(r => setTimeout(r, 5));
  eq(log, ['toggle dialog closed-closed', 'close dialog undefined-undefined', 'toggle details closed-open', 'toggle details open-closed']);
  d.addEventListener('beforetoggle', e => e.preventDefault(), { once: true });
  d.show();
  eq(d.open, false);
});
test('buttons with a command, clicks on labels, forms outside of the page', async () => {
  const root = mount('<form id=f><button id=a command=show-popover commandfor=x>a</button><button id=b>b</button></form><label><i tabindex=0>t</i><video controls></video><input type=checkbox></label>');
  const log = [];
  const form = root.querySelector('form');
  form.addEventListener('submit', e => { e.preventDefault(); log.push(e.submitter.id) });
  for (const b of form.elements) b.click();
  eq([log, form.elements[0].type, form.elements[1].type], [['b'], 'button', 'submit']);
  const box = root.querySelector('input');
  root.querySelector('video').click();
  eq(box.checked, false);
  root.querySelector('i').click();
  eq(box.checked, true);
  form.remove();
  form.elements[1].click();
  eq(log, ['b']);
  ok(/^\d\d\/\d\d\/\d{4} \d\d:\d\d:\d\d$/.test(document.lastModified));
  performance.addEventListener('x', () => log.push('x'));
  performance.dispatchEvent(new Event('x'));
  eq(log, ['b', 'x']);
});
