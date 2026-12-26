const setup = () => {
  const root = mount('<style>#root div{width:100px;height:50px}</style><div id=a draggable=true><b>drag me</b></div><div id=b></div><div id=c>text</div>');
  document.body.style.margin = 0;
  const log = [];
  for (const type of ['dragstart', 'dragenter', 'dragleave', 'dragover', 'drop', 'dragend', 'mouseup', 'click', 'pointercancel']) {
    root.addEventListener(type, e => (e.target.id || e.target === a.firstChild) && log.push(`${type} ${e.target.id || 'b'}${type === 'dragend' ? ' ' + e.dataTransfer.dropEffect : ''}`));
  }
  return log;
};
test('dragging to a target', async () => {
  const log = setup();
  let got;
  a.ondragstart = e => { e.dataTransfer.setData('text/plain', 'hi'); e.dataTransfer.effectAllowed = 'move'; };
  b.ondragover = e => { e.preventDefault(); e.dataTransfer.dropEffect = 'move'; };
  b.ondrop = e => got = [e.dataTransfer.getData('text'), e.dataTransfer.types.join(), e.clientY];
  await input.mouse('down', 20, 10);
  await input.mouse('move', 21, 11);
  eq(log.splice(0), []);
  await input.mouse('move', 20, 20);
  eq([getSelection().toString(), ...log.splice(0)], ['', 'dragstart a', 'dragenter a', 'dragover a', 'pointercancel b']);
  await frame();
  await input.mouse('move', 20, 70);
  await input.mouse('move', 20, 71);
  await input.mouse('move', 20, 120);
  await input.mouse('move', 20, 72);
  eq(log.splice(0), ['dragenter b', 'dragleave a', 'dragover b', 'dragover b', 'dragenter c', 'dragleave b', 'dragover c', 'dragenter b', 'dragleave c', 'dragover b']);
  await input.mouse('up', 20, 73);
  eq([log, got], [['drop b', 'dragend a move'], ['hi', 'text/plain', 73]]);
});
test('no drop', async () => {
  const log = setup();
  await input.mouse('down', 20, 10);
  await input.mouse('move', 20, 70);
  await input.mouse('up', 20, 70);
  eq(log.splice(0).slice(-2), ['dragleave b', 'dragend a none']);
  b.ondragover = e => e.preventDefault();
  await input.mouse('down', 20, 10);
  await input.mouse('move', 20, 70);
  await input.key('Escape');
  await input.mouse('up', 20, 70);
  eq(log.filter(l => /drop|dragend/.test(l)), ['dragend a none']);
});
test('canceled and plain clicks', async () => {
  const log = setup();
  a.ondragstart = e => e.preventDefault();
  await input.mouse('down', 20, 10);
  await input.mouse('move', 20, 40);
  await input.mouse('up', 20, 40);
  eq(log.splice(0), ['dragstart a', 'mouseup a', 'click a']);
  a.ondragstart = null;
  await input.mouse('down', 20, 10);
  await input.mouse('up', 20, 10);
  eq(log.splice(0), ['mouseup b', 'click b']);
});

test('sliders follow the mouse', async () => {
  const i = mount('<input type=range min=10 max=20 step=2 style="position:fixed;left:0;top:0;margin:0;width:116px;height:20px">').firstChild, log = [];
  for (const e of ['input', 'change']) i.addEventListener(e, () => log.push(e[0] + i.value));
  await input.mouse('move', 28, 10);
  await input.mouse('down', 28, 10);
  eq([i.value, document.activeElement === i], ['12', true]);
  await input.mouse('move', 29, 10);
  await input.mouse('move', 500, 300);
  await input.mouse('up', 500, 300);
  await input.mouse('move', 28, 10);
  i.dir = 'rtl';
  await input.mouse('down', 40, 10);
  await input.mouse('up', 40, 10);
  eq(log.join(' '), 'i12 i20 c20 i16 c16');
  i.step = 'any';
  i.value = 99;
  eq(i.value, '20');
  i.disabled = true;
  await input.mouse('down', 28, 10);
  await input.mouse('up', 28, 10);
  eq(i.value, '20');
});
