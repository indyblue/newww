// The notes window: rich text in a contenteditable, and a bar to find something in it.

const page = document.querySelector('main');
const bar = document.getElementById('find');
const field = bar.querySelector('input');
const count = bar.querySelector('output');

notes.load().then((html) => (page.innerHTML = html));
page.focus();

// ---------------------------------------------------------------- editing

let timer;
page.addEventListener('input', () => {
  // A lone line break is what is left of a deleted text.
  if (!page.textContent && page.querySelectorAll('*').length < 2) page.replaceChildren();
  clearTimeout(timer);
  timer = setTimeout(() => notes.save(page.innerHTML), 300);
});
addEventListener('beforeunload', () => notes.save(page.innerHTML));

const commands = [...document.querySelectorAll('[data-command]')];
for (const button of commands) {
  const { command, value } = button.dataset;
  // Keeps the focus and the selection where they are.
  button.addEventListener('mousedown', (e) => e.preventDefault());
  button.addEventListener('click', () => {
    const again = value && document.queryCommandValue(command) === value;
    document.execCommand(command, false, again ? 'p' : value);
  });
}
document.addEventListener('selectionchange', () => {
  for (const button of commands) {
    const { command, value } = button.dataset;
    const on = value ? document.queryCommandValue(command) === value : document.queryCommandState(command);
    button.setAttribute('aria-pressed', on);
  }
});

const todos = document.getElementById('todos');
todos.addEventListener('mousedown', (e) => e.preventDefault());
todos.addEventListener('click', () => {
  for (const line of String(getSelection()).split('\n')) if (line.trim()) store.change({ add: line.trim() });
});

// ---------------------------------------------------------------- finding

async function find(forward = true) {
  if (!field.value) return stop();
  const { matches, activeMatchOrdinal } = await notes.find(field.value, { forward });
  count.dataset.count = matches ? `${activeMatchOrdinal} of ${matches}` : 'none';
}
function stop() {
  delete count.dataset.count;
  notes.stopFind();
}
function open() {
  bar.hidden = false;
  const selected = String(getSelection());
  if (selected && !selected.includes('\n')) field.value = selected;
  field.focus();
  field.select();
  find();
}
/** Leaves the match selected. */
function close() {
  bar.hidden = true;
  page.focus();
  stop();
}

document.getElementById('search').addEventListener('click', open);
field.addEventListener('input', () => find());
bar.addEventListener('submit', (e) => {
  e.preventDefault();
  find();
});
bar.querySelector('[data-step=back]').addEventListener('click', () => find(false));
bar.querySelector('[data-step=close]').addEventListener('click', close);
addEventListener('keydown', (e) => {
  if (e.key === 'f' && e.ctrlKey) open();
  else if (e.key === 'p' && e.ctrlKey) print();
  else if (e.key === 'Escape' && !bar.hidden) close();
  else if (e.key === 'Enter' && e.shiftKey && e.target === field) find(false);
  else return;
  e.preventDefault();
});
