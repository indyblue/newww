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
  eq(e.innerHTML, 'xyz<br>q');
});
