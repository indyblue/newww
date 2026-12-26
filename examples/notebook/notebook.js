// The page: cells to edit, and a port to the process that runs them.

const main = document.querySelector('main');
const state = document.getElementById('state');
const escape = (text) => text.replace(/[&<]/g, (c) => `&#${c.charCodeAt()};`);

// ---------------------------------------------------------------- the runner

let port;
let nextId = 1;
/** What is asked of the runner, by number. */
const waiting = new Map();
/** Cells to run after the present one. */
let queue = [];
let current;

addEventListener('message', ({ data, ports }) => {
  if (data !== 'runner') return;
  // A new one knows nothing of what went on before.
  queue = [];
  current?.classList.remove('running');
  current = undefined;
  waiting.clear();
  showState();
  port?.close();
  port = ports[0];
  port.onmessage = ({ data }) => (data.hits ? waiting.get(data.id)?.(data) : result(data));
});

function result({ cell: id, text, error, html, done, failed }) {
  const cell = document.getElementById(`cell-${id}`);
  if (done) {
    cell?.classList.remove('running');
    cell?.classList.toggle('failed', failed);
    current = undefined;
    if (failed) queue = [];
    return next();
  }
  if (!cell) return;
  const output = cell.querySelector('.output');
  if (html !== undefined) return output.append(Object.assign(document.createElement('div'), { innerHTML: html }));
  const kind = text === undefined ? 'error' : 'text';
  let pre = output.lastElementChild;
  if (pre?.className !== kind) output.append((pre = Object.assign(document.createElement('pre'), { className: kind })));
  pre.insertAdjacentHTML('beforeend', colours(text ?? error));
}

function run(...cells) {
  queue.push(...cells.filter((c) => c.classList.contains('js') && c !== current && !queue.includes(c)));
  next();
}
function next() {
  if (!current && queue.length) {
    current = queue.shift();
    current.id = `cell-${nextId}`;
    current.querySelector('.output').replaceChildren();
    current.classList.remove('failed');
    current.classList.add('running');
    port.postMessage({ id: nextId++, run: textOf(current) });
  }
  showState();
}
function showState() {
  state.textContent = current ? `Running${queue.length ? `, ${queue.length} more to go` : '…'}` : '';
}

/** The colours of a terminal, as `util.inspect` uses them. */
function colours(text) {
  const names = { 31: 'red', 32: 'green', 33: 'yellow', 34: 'blue', 35: 'magenta', 36: 'cyan', 90: 'grey' };
  return escape(text).replace(/\x1b\[(\d+)m/g, (_, n) => (names[n] ? `<span class="${names[n]}">` : n === '39' ? '</span>' : ''));
}

// ---------------------------------------------------------------- cells

const TOKENS =
  /(?<comment>\/\/.*|\/\*[^]*?(?:\*\/|$))|(?<string>`(?:\\[^]|[^`\\])*`?|'(?:\\.|[^'\\\n])*'?|"(?:\\.|[^"\\\n])*"?)|(?<number>\b\d[\w.]*)|(?<keyword>\b(?:async|await|break|case|catch|class|const|continue|default|delete|do|else|export|extends|false|finally|for|from|function|if|import|in|instanceof|let|new|null|of|return|static|super|switch|this|throw|true|try|typeof|undefined|var|void|while|with|yield)\b)|(?<call>[A-Za-z_$][\w$]*(?=\())|[\w$]+/g;
function highlight(code) {
  let html = '';
  let end = 0;
  for (const match of code.matchAll(TOKENS)) {
    const kind = Object.keys(match.groups).find((k) => match.groups[k] !== undefined);
    html += escape(code.slice(end, match.index)) + (kind ? `<span class="${kind}">${escape(match[0])}</span>` : match[0]);
    end = match.index + match[0].length;
  }
  return html + escape(code.slice(end));
}

/** As much of Markdown as notes need. */
function markdown(text) {
  const inline = (s) =>
    escape(s)
      .replace(/`([^`]+)`/g, '<code>$1</code>')
      .replace(/\*\*(.+?)\*\*/g, '<b>$1</b>')
      .replace(/\*(.+?)\*/g, '<i>$1</i>')
      .replace(/\[([^\]]+)\]\((https?:[^)"]+)\)/g, '<a href="$2" target="_blank">$1</a>');
  const blocks = text.trim().split(/\n\s*\n|\n(?=#|- )|(?<=^#.*)\n/m);
  return blocks
    .map((block) => {
      const [, marks, title] = /^(#{1,4}) (.*)/.exec(block) ?? [];
      if (marks) return `<h${marks.length}>${inline(title)}</h${marks.length}>`;
      return block.startsWith('- ') ? `<li>${inline(block.slice(2))}</li>` : `<p>${inline(block)}</p>`;
    })
    .join('')
    .replace(/(<li>.*?<\/li>)+/gs, '<ul>$&</ul>');
}

const textOf = (cell) => cell.querySelector('textarea').value;
function draw(cell) {
  // The last line needs something in it to have a height.
  const code = textOf(cell);
  cell.querySelector('pre').innerHTML = (cell.classList.contains('js') ? highlight(code) : escape(code)) + '\n';
  if (cell.classList.contains('markdown')) cell.querySelector('.output').innerHTML = markdown(code) || '<p class="grey">Empty text</p>';
}
function edit(cell) {
  cell.classList.add('editing');
  cell.querySelector('textarea').focus();
  cell.scrollIntoView({ block: 'nearest' });
}

function create(kind, text = '', after) {
  const cell = document.getElementById('cell').content.cloneNode(true).firstElementChild;
  cell.classList.add(kind);
  const area = cell.querySelector('textarea');
  area.value = text;
  draw(cell);
  area.addEventListener('input', () => {
    draw(cell);
    notebook.edited();
    if (!hits.hidden) complete(area);
  });
  area.addEventListener('keydown', (e) => keydown(e, cell, area));
  area.addEventListener('blur', () => {
    hits.hidden = true;
    if (textOf(cell).trim()) cell.classList.remove('editing');
  });
  cell.addEventListener('dblclick', () => kind === 'markdown' && edit(cell));
  cell.querySelector('.run').addEventListener('click', () => run(cell));
  cell.querySelector('nav').addEventListener('click', ({ target: { dataset } }) => {
    if (dataset.do === 'up') cell.previousElementSibling?.before(cell);
    else if (dataset.do === 'down') cell.nextElementSibling?.after(cell);
    else if (dataset.do === 'remove') {
      queue = queue.filter((c) => c !== cell);
      cell.remove();
    } else return;
    notebook.edited();
  });
  if (after) after.after(cell);
  else main.append(cell);
  return cell;
}

function keydown(e, cell, area) {
  if (!hits.hidden && choose(e, area)) return e.preventDefault();
  const before = area.value.slice(0, area.selectionStart);
  if (e.key === 'Enter' && e.shiftKey && !e.ctrlKey) {
    run(cell);
    let next = cell.nextElementSibling;
    while (next?.matches('.markdown')) next = next.nextElementSibling;
    edit(next ?? create('js'));
  } else if (e.key === 'Enter' && e.ctrlKey && !e.shiftKey) run(cell);
  else if (e.key === 'Enter' && !e.ctrlKey) {
    // Goes on where the line began, or further in after a bracket.
    const indent = /[^\S\n]*(?=[^\n]*$)/.exec(before)[0];
    document.execCommand('insertText', false, `\n${indent}${/[{([]$/.test(before) ? '  ' : ''}`);
  } else if (e.key === 'Tab' && !e.shiftKey) {
    if (cell.classList.contains('js') && /[\w$.]$/.test(before)) complete(area, true);
    else document.execCommand('insertText', false, '  ');
  } else if (e.key === ' ' && e.ctrlKey) complete(area);
  else return;
  e.preventDefault();
}

// ---------------------------------------------------------------- completion

const hits = document.getElementById('hits');
/** Asks the runner, which knows the values. With `take`, a single answer is put in at once. */
async function complete(area, take) {
  const line = area.value.slice(0, area.selectionStart).split('\n').pop();
  const id = nextId++;
  const { hits: all, base } = await new Promise((resolve) => {
    waiting.set(id, resolve);
    port.postMessage({ id, complete: line });
  });
  waiting.delete(id);
  const names = all.filter((name) => base.startsWith('_') || !name.startsWith('__'));
  hits.dataset.base = base;
  if (take && names.length === 1) return insert(area, names[0]);
  hits.hidden = !names.length || (names.length === 1 && names[0] === base);
  if (hits.hidden) return;
  hits.replaceChildren(...names.slice(0, 200).map((name) => Object.assign(document.createElement('li'), { textContent: name, role: 'option' })));
  hits.firstElementChild.ariaSelected = 'true';
  const { left, top, bottom } = caret(area, area.selectionStart - base.length);
  hits.style.left = `${left + scrollX - 15}px`;
  // Above the line where there is no room below.
  const below = bottom + hits.offsetHeight + 8 < innerHeight;
  hits.style.top = `${scrollY + (below ? bottom + 4 : top - hits.offsetHeight - 4)}px`;
}
/** Where a character is, by the copy of the text below the area. */
function caret(area, offset) {
  const texts = document.createTreeWalker(area.previousElementSibling, NodeFilter.SHOW_TEXT);
  let node;
  while ((node = texts.nextNode()) && offset > node.length) offset -= node.length;
  const range = document.createRange();
  range.setStart(node, offset);
  return range.getBoundingClientRect();
}
function insert(area, name) {
  hits.hidden = true;
  document.execCommand('insertText', false, name.slice(hits.dataset.base.length));
}
/** Keys for the list. */
function choose(e, area) {
  const selected = hits.querySelector('[aria-selected=true]');
  const to = { ArrowDown: selected.nextElementSibling, ArrowUp: selected.previousElementSibling }[e.key];
  if (to) {
    selected.ariaSelected = 'false';
    to.ariaSelected = 'true';
    to.scrollIntoView({ block: 'nearest' });
  } else if (e.key === 'Enter' || e.key === 'Tab') insert(area, selected.textContent);
  else if (e.key === 'Escape') hits.hidden = true;
  else if (!e.key.startsWith('Arrow')) return false;
  return true;
}
hits.addEventListener('mousedown', (e) => {
  e.preventDefault();
  if (e.target.role === 'option') insert(document.activeElement, e.target.textContent);
});

// ---------------------------------------------------------------- the file

/** Cells start with `// %%`, as in other editors. Text is in comments, so the file stays a script. */
function parse(text) {
  const [start, ...rest] = text.split(/^\/\/ %%(.*)\n?/m);
  if (start.trim()) create('js', start.trim());
  for (let i = 0; i < rest.length; i += 2) {
    const isText = rest[i].trim() === '[markdown]';
    const body = rest[i + 1].trim();
    create(isText ? 'markdown' : 'js', isText ? body.replace(/^\/\/ ?/gm, '') : body);
  }
  if (!main.children.length) create('js');
}
function serialize() {
  return [...main.children]
    .map((cell) => (cell.classList.contains('js') ? `// %%\n${textOf(cell).trim()}\n` : `// %% [markdown]\n${textOf(cell).trim().replace(/^/gm, '// ').replace(/ $/gm, '')}\n`))
    .join('\n');
}
/** Called by the menu too. */
globalThis.save = (as) => notebook.save(serialize(), as);

for (const button of document.querySelectorAll('[data-add]')) {
  // Below the cell that was edited last.
  button.addEventListener('mousedown', (e) => e.preventDefault());
  button.addEventListener('click', () => {
    edit(create(button.dataset.add, '', document.activeElement.closest('section')));
    notebook.edited();
  });
}
const runAll = () => run(...main.children);
document.getElementById('run-all').addEventListener('click', runAll);
document.getElementById('stop').addEventListener('click', notebook.restart);
notebook.onRunAll(runAll);

parse(await notebook.load());
main.querySelector('.js textarea').focus();
