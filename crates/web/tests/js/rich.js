// contenteditable
const edit = html => {
  mount(`<div id=e contenteditable>${html}</div>`);
  e.focus();
  return e;
};
const caret = (node, at) => getSelection().collapse(node, at);
test('blocks', async () => {
  const kinds = [];
  edit('<p id=a>one two</p><p>three</p>');
  e.addEventListener('beforeinput', x => kinds.push(x.inputType));
  caret(a.firstChild, 4);
  await input.key('Enter');
  eq(e.innerHTML, '<p id="a">one </p><p>two</p><p>three</p>');
  await input.type('X');
  eq(e.innerHTML, '<p id="a">one </p><p>Xtwo</p><p>three</p>');
  await input.key('Backspace');
  await input.key('Backspace');
  eq(e.innerHTML, '<p id="a">one two</p><p>three</p>', 'joined again');
  await input.type('-');
  eq(a.textContent, 'one -two');
  await input.key('End');
  await input.key('Delete');
  eq(e.innerHTML, '<p id="a">one -twothree</p>');
  eq(kinds.join(), 'insertParagraph,insertText,deleteContentBackward,deleteContentBackward,insertText,deleteContentForward');
  await input.key('End');
  await input.key('Enter');
  eq(e.innerHTML, '<p id="a">one -twothree</p><p><br></p>', 'an empty line');
  await input.type('n');
  eq(e.lastChild.outerHTML, '<p>n</p>');
  await input.key('Shift+Enter');
  await input.type('m');
  eq(e.lastChild.outerHTML, '<p>n<br>m</p>');
});
test('arrow keys stop at the start of the next block', async () => {
  const [p, q] = (edit('<p>ab</p><p>cd</p>'), e.children);
  caret(p.firstChild, 1);
  const at = [];
  for (const k of ['Right', 'Right', 'Right', 'Left', 'Left', 'Left']) {
    await input.key('Arrow' + k);
    at.push(getSelection().focusNode.data + getSelection().focusOffset);
  }
  eq(at.join(), 'ab2,cd0,cd1,cd0,ab2,ab1');
});
test('delete across blocks', async () => {
  edit('<p>one</p><ul><li>two</li><li>three</li></ul><p>four</p>');
  const [p, ul] = e.children;
  getSelection().setBaseAndExtent(p.firstChild, 1, ul.lastChild.firstChild, 2);
  await input.type('_');
  eq(e.innerHTML, '<p>o_ree</p><p>four</p>');
});
test('undo and redo', async () => {
  edit('<p>ab</p>');
  caret(e.firstChild.firstChild, 2);
  await input.type('cd');
  await input.key('Enter');
  await input.type('ef');
  eq(e.innerHTML, '<p>abcd</p><p>ef</p>');
  await input.key('Control+z');
  eq(e.innerHTML, '<p>abcd</p><p><br></p>');
  await input.key('Control+z');
  await input.key('Control+z');
  eq(e.innerHTML, '<p>ab</p>');
  await input.key('Control+Shift+z');
  eq(e.innerHTML, '<p>abcd</p>');
  await input.type('!');
  eq(e.innerHTML, '<p>abcd!</p>');
});
test('composition', async () => {
  edit('a');
  caret(e.firstChild, 1);
  const log = [];
  e.addEventListener('input', x => log.push(x.data + ':' + e.textContent));
  await __input('compose', 'n', 'に');
  eq(log.join(), 'n:an,に:aに');
});
test('commands, plain text', async () => {
  edit('one');
  document.execCommand('selectAll');
  document.execCommand('insertHTML', false, 'x<b>y</b>');
  eq(e.innerHTML, 'x<b>y</b>');
  await input.type('z');
  eq(e.textContent, 'xyz');
  await input.key('Control+a');
  await input.key('Control+x');
  eq([e.textContent, await navigator.clipboard.readText()], ['', 'xyz']);
  await input.key('Control+v');
  eq(e.textContent, 'xyz');
  e.contentEditable = 'plaintext-only';
  await input.key('Enter');
  await input.type('q');
  eq(e.innerHTML, 'x<b>y</b>z<br>q');
});
const rejects = async (promise, name) => eq(await promise.then(() => 'nothing', (e) => e.name), name);
test('rich clipboard', async () => {
  edit('one <b>two</b> three');
  document.execCommand('selectAll');
  await input.key('Control+c');
  const [item] = await navigator.clipboard.read();
  eq(item.types, ['text/plain', 'text/html']);
  eq(await (await item.getType('text/html')).text(), 'one <b>two</b> three');
  await rejects(item.getType('image/png'), 'NotFoundError');

  // Pasted HTML loses what could run.
  await navigator.clipboard.write([new ClipboardItem({
    'text/plain': 'plain', 'text/html': Promise.resolve('<!--StartFragment--><style>p{}</style><i onclick="x()">rich</i> <a href="javascript:x()">a</a><script>1</script>'),
  })]);
  await input.key('Control+v');
  eq(e.innerHTML, '<i>rich</i> <a>a</a>');
  document.execCommand('selectAll');
  await input.key('Control+Shift+v');
  eq(e.innerHTML.replace(/<\/?i>/g, ''), 'plain');

  // Pictures arrive as files, and pages can take over.
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': new Blob([new Uint8Array([1, 2, 3])], { type: 'image/png' }) })]);
  const seen = [];
  e.onpaste = (ev) => {
    const d = ev.clipboardData;
    seen.push(...d.types, d.files.length, d.files.item(0).name, d.items[0].kind, d.items[0].type, d.items[0].getAsFile().size);
    ev.preventDefault();
  };
  await input.key('Control+v');
  eq(seen, ['Files', 1, 'image.png', 'file', 'image/png', 3]);
  e.oncopy = (ev) => (ev.clipboardData.setData('text/html', '<u>own</u>'), ev.clipboardData.setData('application/x-own', 'data'), ev.preventDefault());
  await input.key('Control+c');
  e.onpaste = (ev) => ev.clipboardData.items[1].getAsString((v) => seen.push(v, ev.clipboardData.getData('application/x-own')));
  await input.key('Control+v');
  await sleep(1);
  eq(seen.slice(6), ['data', 'data']);
  e.onpaste = e.oncopy = null;
  await rejects(navigator.clipboard.write([new ClipboardItem({ 'image/gif': '' })]), 'NotAllowedError');
});
test('focus places the caret', async () => {
  edit('<p>one</p>');
  eq([getSelection().anchorNode === e.firstChild.firstChild, getSelection().anchorOffset], [true, 0]);
  caret(e.firstChild.firstChild, 2);
  e.blur();
  e.focus();
  eq(getSelection().anchorOffset, 2, 'or leaves it');
  edit('');
  await input.key('Control+b');
  await input.type('x');
  eq(e.innerHTML, '<b>x</b>');
});
