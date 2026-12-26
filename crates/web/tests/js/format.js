// Formatting commands of `document.execCommand`.
const caret = (node, at) => getSelection().collapse(node, at);
const find = text => {
  const w = document.createTreeWalker(e, 4);
  while (w.nextNode()) {
    const i = w.currentNode.data.indexOf(text);
    if (i >= 0) return [w.currentNode, i];
  }
  throw new Error(`no ${text}`);
};
// `[` and `]` mark the selection, `|` the caret.
const edit = html => {
  mount(`<div id=e contenteditable>${html}</div>`);
  e.focus();
  const take = c => {
    const [n, i] = find(c);
    n.deleteData(i, 1);
    return n.data ? [n, i] : [n.parentNode, [...n.parentNode.childNodes].indexOf(n), n.remove()];
  };
  if (html.includes('|')) caret(...take('|'));
  else if (html.includes('[')) {
    const a = take('['), b = take(']');
    getSelection().setBaseAndExtent(a[0], a[1], b[0], b[1]);
  }
};
const run = (name, value) => document.execCommand(name, false, value);
const html = () => e.innerHTML;
const cases = (name, value, list) => {
  for (const [from, to] of list) {
    edit(from);
    ok(run(name, value), `${name} on ${from}`);
    eq(html(), to, `${name} on ${from}`);
  }
};

test('text styles', () => {
  cases('bold', undefined, [
    ['one [two] three', 'one <b>two</b> three'],
    ['one <b>[two]</b> three', 'one two three'],
    ['<b>a[b]c</b>', '<b>a</b>b<b>c</b>'],
    ['<b>a<i>x[y]</i>z</b>', '<b>a<i>x</i></b><i>y</i><b>z</b>'.replace('<b>a<i>x</i></b><i>y</i>', '<b>a</b><i><b>x</b>y</i>')],
    ['[a<i>b</i>c]', '<b>a<i>b</i>c</b>'],
    ['<p>a[b</p><p>c]d</p>', '<p>a<b>b</b></p><p><b>c</b>d</p>'],
    ['<b>a</b>[b]', '<b>ab</b>'],
    ['<strong>[a]</strong><span style="font-weight: bold; color: red">b</span>', 'a<span style="font-weight: bold; color: red">b</span>'],
    ['<span style="font-weight: bold; color: red">[a]</span>', '<span style="color: red;">a</span>'],
    ['<h1>[a]</h1>', '<h1><span style="font-weight: normal;">a</span></h1>'],
    ['[a<br>b]', '<b>a<br>b</b>'],
    ['<b>[a</b>b]', '<b>ab</b>'],
    ['<ul>\n<li>[a</li>\n<li>b]</li>\n</ul>', '<ul>\n<li><b>a</b></li>\n<li><b>b</b></li>\n</ul>'],
  ]);
  cases('italic', undefined, [['<b>[a]</b>', '<b><i>a</i></b>'], ['<em>[a]</em>', 'a']]);
  cases('underline', undefined, [['[a]b', '<u>a</u>b'], ['<u>a[b]</u>', '<u>a</u>b']]);
  cases('strikeThrough', undefined, [['[a]b', '<strike>a</strike>b'], ['<s>a[b]</s>', '<s>a</s>b']]);
  cases('subscript', undefined, [['a[b]', 'a<sub>b</sub>'], ['a<sup>[b]</sup>', 'a<sub>b</sub>']]);
  cases('superscript', undefined, [['a[b]', 'a<sup>b</sup>'], ['a<sup>[b]</sup>', 'ab']]);
  cases('foreColor', 'red', [
    ['a[b]c', 'a<font color="#ff0000">b</font>c'],
    ['<font color="#0000ff">a[b]c</font>', '<font color="#0000ff">a</font><font color="#ff0000">b</font><font color="#0000ff">c</font>'],
  ]);
  cases('hiliteColor', 'yellow', [['a[b]c', 'a<span style="background-color: yellow;">b</span>c']]);
  cases('fontName', 'Arial', [['a[b]c', 'a<font face="Arial">b</font>c'], ['<font color="red">[b]</font>', '<font color="red" face="Arial">b</font>']]);
  cases('fontSize', '5', [['a[b]c', 'a<font size="5">b</font>c'], ['<font size="2">[b]</font>', '<font size="5">b</font>']]);
  cases('removeFormat', undefined, [
    ['<b>a[b<i>c]</i></b><a href="#">d</a>', '<b>a</b>bc<a href="#">d</a>'],
    ['<p style="color: red">[x<a href="#" style="color: blue">y</a>]</p>', '<p style="color: red">x<a href="#">y</a></p>'],
  ]);
});
test('with CSS', () => {
  run('styleWithCSS', true);
  ok(document.queryCommandState('styleWithCSS'));
  cases('bold', undefined, [['a[b]', 'a<span style="font-weight: bold;">b</span>'], ['a<span style="font-weight: bold;">[b]</span>', 'ab']]);
  cases('foreColor', '#ff0000', [['<span style="font-weight: bold;">[b]</span>', '<span style="font-weight: bold; color: rgb(255, 0, 0);">b</span>']]);
  cases('underline', undefined, [['a[b]', 'a<span style="text-decoration-line: underline;">b</span>']]);
  run('styleWithCSS', false);
});
test('links', () => {
  cases('createLink', '/x', [
    ['a[b]c', 'a<a href="/x">b</a>c'],
    ['[a<b>b</b>]', '<a href="/x">a<b>b</b></a>'],
    ['<a href="/y">a[b]</a>', '<a href="/y">a</a><a href="/x">b</a>'],
    ['a|b', 'a<a href="/x">/x</a>b'],
  ]);
  cases('unlink', undefined, [['<a href="/y">[ab]</a>', 'ab'], ['<a href="/y">a[b]</a>', '<a href="/y">a</a>b']]);
  edit('a[b]');
  ok(!run('createLink', ''));
});
test('blocks', () => {
  cases('formatBlock', '<h1>', [
    ['<p class="x">a|</p><p>b</p>', '<h1 class="x">a</h1><p>b</p>'],
    ['a|b', '<h1>ab</h1>'],
    ['a<br>b|<br>c', 'a<br><h1>b</h1>c'],
    ['<ul><li>a|</li></ul>', '<ul><li><h1>a</h1></li></ul>'],
    ['|', '<h1><br></h1>'],
  ]);
  cases('formatBlock', 'blockquote', [['<p>[a</p><p>b]</p>', '<blockquote>a</blockquote><blockquote>b</blockquote>']]);
  cases('justifyCenter', undefined, [['<p>a|</p>', '<p style="text-align: center;">a</p>'], ['a|', '<div style="text-align: center;">a</div>']]);
  const q = s => `<blockquote style="margin: 0 0 0 40px; border: none; padding: 0px;">${s}</blockquote>`;
  cases('indent', undefined, [
    ['<p>[a</p><p>b]</p>', q('<p>a</p><p>b</p>')],
    ['a|', q('a')],
    ['[a<br>b]', q('a<br>b')],
    ['<ul><li>a</li><li>[b</li><li>c]</li></ul>', '<ul><li>a</li><ul><li>b</li><li>c</li></ul></ul>'],
  ]);
  cases('outdent', undefined, [
    [q('<p>a</p><p>b|</p><p>c</p>'), `${q('<p>a</p>')}<p>b</p>${q('<p>c</p>')}`],
    [q('a|'), 'a'],
    ['<ul><li>a</li><ul><li>b|</li></ul></ul>', '<ul><li>a</li><li>b</li></ul>'],
    ['<ul><li>a<ul><li>b|</li><li>c</li></ul></li></ul>', '<ul><li>a</li><li>b<ul><li>c</li></ul></li></ul>'],
    ['<ul><li>a|</li></ul>', 'a'],
  ]);
  cases('insertHorizontalRule', undefined, [
    ['<p>a|b</p>', '<p>a</p><hr><p>b</p>'],
    ['a|b', 'a<hr>b'],
    ['<p>a[b]</p>', '<p>a</p><hr>'],
  ]);
});
test('lists', () => {
  cases('insertUnorderedList', undefined, [
    ['a|', '<ul><li>a</li></ul>'],
    ['<p>[a</p><p>b]</p><p>c</p>', '<ul><li>a</li><li>b</li></ul><p>c</p>'],
    ['[a<br>b]', '<ul><li>a</li><li>b</li></ul>'],
    ['<ul><li>a</li></ul><p>b|</p>', '<ul><li>a</li><li>b</li></ul>'],
    ['<ul><li>[a</li><li>b]</li></ul>', 'a<br>b'],
    ['<ul><li>a</li><li>b|</li><li>c</li></ul>', '<ul><li>a</li></ul>b<ul><li>c</li></ul>'],
    ['<ol><li>[a</li><li>b]</li></ol>', '<ul><li>a</li><li>b</li></ul>'],
    ['|', '<ul><li><br></li></ul>'],
  ]);
  cases('insertOrderedList', undefined, [['<div>a|</div>', '<ol><li>a</li></ol>']]);
});
test('selection stays, undo and redo', async () => {
  edit('<p>one [two] three</p>');
  run('bold');
  run('italic');
  eq(html(), '<p>one <b><i>two</i></b> three</p>');
  eq(String(getSelection()), 'two');
  run('insertUnorderedList');
  eq(String(getSelection()), 'two');
  await input.key('Control+z');
  await input.key('Control+z');
  eq(html(), '<p>one <b>two</b> three</p>');
  eq(String(getSelection()), 'two');
  run('undo');
  eq(html(), '<p>one two three</p>');
  run('redo');
  eq(html(), '<p>one <b>two</b> three</p>');
  run('bold');
  eq([html(), e.firstChild.childNodes.length], ['<p>one two three</p>', 1]);
  // Also backwards.
  const t = e.firstChild.firstChild;
  getSelection().setBaseAndExtent(t, 7, t, 4);
  run('bold');
  eq([getSelection().anchorOffset, getSelection().focusOffset], [3, 0]);
});
test('styles for the text typed next', async () => {
  edit('ab|');
  const seen = [];
  e.addEventListener('beforeinput', x => seen.push(x.inputType));
  await input.key('Control+b');
  ok(document.queryCommandState('bold'));
  await input.type('cd');
  eq(html(), 'ab<b>cd</b>');
  await input.key('Control+b');
  ok(!document.queryCommandState('bold'));
  await input.key('Control+i');
  run('foreColor', '#00ff00');
  await input.type('e');
  eq(e.textContent, 'abcde');
  eq(html(), 'ab<b>cd</b><i><font color="#00ff00">e</font></i>');
  await input.type('f');
  eq(e.textContent, 'abcdef');
  eq(document.querySelector('i').textContent, 'ef');
  eq(seen.join(), 'formatBold,insertText,insertText,formatBold,formatItalic,formatFontColor,insertText,insertText');
  // Moving the caret forgets them.
  await input.key('Control+u');
  await input.key('ArrowLeft');
  await input.key('ArrowRight');
  await input.type('g');
  ok(!html().includes('<u>'), html());
  edit('<p>|<br></p>');
  await input.key('Control+u');
  await input.type('x');
  eq(html(), '<p><u>x</u></p>');
  await input.key('Enter');
  await input.type('y');
  eq(html(), '<p><u>x</u></p><p><u>y</u></p>');
});
test('events', async () => {
  edit('a[b]');
  const log = [];
  for (const t of ['beforeinput', 'input']) e.addEventListener(t, x => log.push(`${t}:${x.inputType}:${x.data}:${html()}`));
  run('foreColor', 'red');
  eq(log, ['beforeinput:formatFontColor:red:ab', 'input:formatFontColor:red:a<font color="#ff0000">b</font>']);
  e.addEventListener('beforeinput', x => x.preventDefault());
  ok(!run('bold'));
  ok(!html().includes('<b>'));

  // A page may format by itself.
  edit('a[b]');
  e.addEventListener('beforeinput', x => {
    if (x.inputType !== 'formatBold') return;
    x.preventDefault();
    run('underline');
  });
  await input.key('Control+b');
  eq(html(), 'a<u>b</u>');
  let nested;
  e.addEventListener('input', () => nested = run('italic'));
  run('strikeThrough');
  eq(nested, false);
});
test('queries', () => {
  const q = n => [document.queryCommandState(n), document.queryCommandIndeterm(n), document.queryCommandValue(n)];
  edit('<h2>[a<b>b</b></h2><p>c]</p>');
  eq(q('bold'), [false, true, 'false']);
  edit('<p style="text-align: right">x<b style="color: red; font-size: 32px; font-family: Arial">[b]</b></p>');
  eq(q('bold'), [true, false, 'true']);
  eq(q('italic'), [false, false, 'false']);
  eq(q('justifyRight'), [true, false, 'true']);
  eq(q('justifyLeft'), [false, false, 'false']);
  eq(['foreColor', 'fontSize', 'fontName', 'formatBlock'].map(n => document.queryCommandValue(n)), ['rgb(255, 0, 0)', '6', 'Arial', 'p']);
  edit('<ol><li>a|</li></ol>');
  eq([q('insertOrderedList')[0], q('insertUnorderedList')[0]], [true, false]);
  const on = n => document.queryCommandEnabled(n);
  eq([on('bold'), on('unlink'), on('copy'), on('undo'), on('nothing')], [true, false, false, false, false]);
  run('bold');
  e.contentEditable = 'plaintext-only';
  eq([on('bold'), run('bold')], [false, false]);
  ok(document.queryCommandSupported('formatBlock') && !document.queryCommandSupported('nothing'));
  mount('<p id=p>text</p><input id=i value=v>');
  getSelection().selectAllChildren(p);
  eq([on('bold'), run('bold'), p.innerHTML], [false, false, 'text']);
  i.focus();
  eq([on('bold'), run('bold'), on('insertText')], [false, false, true]);
});
test('the focus may be elsewhere', async () => {
  edit('a[b]');
  e.insertAdjacentHTML('afterend', '<button id=x>B</button>');
  x.onclick = () => run('bold');
  await input.click(x);
  eq(html(), 'a<b>b</b>');
});
test('Enter', async () => {
  const after = async (from, keys = ['Enter']) => {
    edit(from);
    for (const k of keys) await input.key(k);
    return html();
  };
  eq(await after('a|b', ['Enter', 'x']), 'a<div>xb</div>');
  eq(await after('ab|', ['Enter', 'x', 'Enter', 'y']), 'ab<div>x</div><div>y</div>');
  eq(await after('|', ['Enter', 'x']), '<div><br></div><div>x</div>');
  run('defaultParagraphSeparator', 'p');
  eq(document.queryCommandValue('defaultParagraphSeparator'), 'p');
  eq(await after('ab|', ['Enter', 'x']), 'ab<p>x</p>');
  eq(await after('<h1>ab|</h1>', ['Enter', 'x']), '<h1>ab</h1><p>x</p>');
  eq(await after('<h1>a|b</h1>', ['Enter']), '<h1>a</h1><h1>b</h1>');
  eq(await after('<ul><li>a|</li></ul>', ['Enter', 'x', 'Enter', 'Enter', 'y']), '<ul><li>a</li><li>x</li></ul><p>y</p>');
  eq(await after('<ul><li>a<ul><li>b|</li></ul></li></ul>', ['Enter', 'Enter', 'y']), '<ul><li>a<ul><li>b</li></ul></li><li>y</li></ul>');
  eq(await after('<p><a href="#">a|</a></p>', ['Enter', 'x']), '<p><a href="#">a</a></p><p>x</p>');
  run('defaultParagraphSeparator', 'div');
});
