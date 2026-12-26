import { h, render } from 'preact';
import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from 'preact/hooks';
import htm from 'htm';

const html = htm.bind(h);

// ---------------------------------------------------------------- state

/** Remembers when something was completed, for the statistics. */
const update = (todo, values) => ({ ...todo, ...values, ...('done' in values && { completed: values.done ? Date.now() : undefined }) });
const create = (text) => ({ id: crypto.randomUUID(), text, done: false, priority: 0, created: Date.now() });

/** What a todo becomes by a change: one that repeats leaves its next one behind when it gets done. */
function change(todo, values) {
  const changed = update(todo, values);
  if (!values.done || todo.done || !todo.repeat) return [changed];
  const next = { ...create(todo.text), priority: todo.priority, repeat: todo.repeat, due: nextDue(todo) };
  return [next, { ...changed, repeat: undefined }];
}
/** The next date after today. Months count from the first date: the 31st stays that after a shorter month. */
function nextDue({ due, repeat: { every, from } }) {
  const start = Temporal.PlainDate.from(from);
  const last = due > day() ? due : day();
  for (let n = start.until(last, { largestUnit: every })[every]; ; n++) {
    const date = start.add({ [every]: n }).toString();
    if (date > last) return date;
  }
}

function reduce(todos, action) {
  switch (action.type) {
    case 'load':
      return action.todos;
    case 'add':
      return [...action.texts.map(create), ...todos];
    case 'change':
      return todos.flatMap((t) => (t.id === action.id ? change(t, action.with) : t));
    case 'remove':
      return todos.filter((t) => t.id !== action.id);
    case 'insert':
      return todos.toSpliced(action.index, 0, action.todo);
    case 'clear':
      return todos.filter((t) => !t.done);
    case 'toggle-all': {
      const done = todos.some((t) => !t.done);
      return todos.flatMap((t) => (t.done === done ? t : change(t, { done })));
    }
    case 'move': {
      const from = todos.findIndex((t) => t.id === action.id);
      const to = todos.findIndex((t) => t.id === action.before);
      if (from < 0 || to < 0 || from === to) return todos;
      const next = todos.toSpliced(from, 1);
      next.splice(to, 0, todos[from]);
      return next;
    }
  }
}

const FILTERS = {
  all: { label: 'All', test: () => true, empty: 'Nothing to do. Add something above.' },
  active: { label: 'Active', test: (t) => !t.done, empty: 'All done. Nice.' },
  done: { label: 'Done', test: (t) => t.done, empty: 'Nothing finished yet.' },
};
const PRIORITIES = ['No priority', 'Low', 'Medium', 'High'];

/** Units of `Temporal`. */
const REPEATS = { days: 'Every day', weeks: 'Every week', months: 'Every month' };

const DAY = 864e5;
/** Local date as YYYY-MM-DD, some days from now. */
const day = (offset = 0) => new Date(Date.now() + offset * DAY).toLocaleDateString('sv');
function dueLabel(due) {
  if (due === day()) return 'Today';
  if (due === day(1)) return 'Tomorrow';
  if (due === day(-1)) return 'Yesterday';
  return new Date(due + 'T12:00').toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
}

// ---------------------------------------------------------------- parts

/** A component that is only rendered again when a prop changed. Matters for long lists. */
const memo = (component) =>
  function Memo(props) {
    this.shouldComponentUpdate = (next) => Object.keys(next).some((key) => next[key] !== this.props[key]);
    return h(component, props);
  };

function Progress({ done, total }) {
  const length = 2 * Math.PI * 19;
  const part = total ? done / total : 0;
  return html`<svg class="ring" viewBox="0 0 48 48" width="48" height="48" role="img" aria-label="${done} of ${total} done">
    <circle cx="24" cy="24" r="19" />
    <circle class="value" cx="24" cy="24" r="19" stroke-dasharray=${length} stroke-dashoffset=${length * (1 - part)} />
    <text x="24" y="28.5">${Math.round(part * 100)}%</text>
  </svg>`;
}

/** The items of a list in plain text, without bullets. */
const linesOf = (text) => text.split('\n').map((l) => l.replace(/^\s*[-*]\s+(\[.\]\s*)?/, '').trim()).filter(Boolean);

function Composer({ onAdd, inputRef }) {
  const [text, setText] = useState('');
  const submit = (e) => {
    e.preventDefault();
    if (!text.trim()) return;
    onAdd([text.trim()]);
    setText('');
  };
  /** Several lines become several todos. */
  const paste = (e) => {
    const lines = linesOf(e.clipboardData.getData('text/plain'));
    if (lines.length < 2) return;
    e.preventDefault();
    onAdd(lines);
  };
  return html`<form class="composer" onSubmit=${submit}>
    <input ref=${inputRef} value=${text} onInput=${(e) => setText(e.target.value)} onPaste=${paste} placeholder="What needs doing?" autofocus aria-label="New todo" />
    <button disabled=${!text.trim()}>Add</button>
  </form>`;
}

const Todo = memo(({ todo, dispatch, onRemove, dragging, setDragging }) => {
  const [draft, setDraft] = useState(null);
  const input = useRef();
  const editing = draft !== null;
  useEffect(() => {
    if (!editing) return;
    input.current.focus();
    input.current.select();
  }, [editing]);

  const change = (values) => dispatch({ type: 'change', id: todo.id, with: values });
  const plan = (due, every) => change({ due, repeat: due && every ? { every, from: due } : undefined });
  const commit = () => {
    if (draft?.trim()) change({ text: draft.trim() });
    setDraft(null);
  };
  const onKeyDown = (e) => {
    if (e.key === 'Enter') commit();
    else if (e.key === 'Escape') setDraft(null);
  };
  const onContextMenu = async (e) => {
    e.preventDefault();
    const picked = await store.menu(todo);
    if (picked === 'edit') setDraft(todo.text);
    else if (picked === 'remove') onRemove(todo);
    else if (picked?.due !== undefined) plan(picked.due === null ? undefined : day(picked.due), todo.repeat?.every);
    else if (picked?.repeat !== undefined) plan(todo.due ?? day(), picked.repeat);
    else if (picked) change(picked);
  };
  const classes = ['todo', todo.done && 'done', dragging === todo.id && 'dragging'].filter(Boolean).join(' ');

  return html`<li
    class=${classes}
    onContextMenu=${onContextMenu}
    onPointerEnter=${() => dragging && dragging !== todo.id && dispatch({ type: 'move', id: dragging, before: todo.id })}
  >
    <span class="grip" title="Drag to reorder" onPointerDown=${(e) => (e.preventDefault(), setDragging(todo.id))}>⠿</span>
    <input type="checkbox" checked=${todo.done} onChange=${(e) => change({ done: e.target.checked })} aria-label="Done" />
    ${editing
      ? html`<input class="edit" ref=${input} value=${draft} onInput=${(e) => setDraft(e.target.value)} onBlur=${commit} onKeyDown=${onKeyDown} />`
      : html`<span class="text" onDblClick=${() => setDraft(todo.text)}>${todo.text}</span>`}
    ${todo.due && html`<span class=${!todo.done && todo.due < day() ? 'due late' : 'due'} title=${REPEATS[todo.repeat?.every]}>${todo.repeat && '↻ '}${dueLabel(todo.due)}</span>`}
    <button
      class="priority p${todo.priority}"
      title=${PRIORITIES[todo.priority]}
      onClick=${() => change({ priority: (todo.priority + 1) % PRIORITIES.length })}
    >
      <i /><i /><i />
    </button>
    <button class="icon" title="Edit" onClick=${() => setDraft(todo.text)}>
      <svg viewBox="0 0 16 16" width="15" height="15"><path d="M11 2.5 13.5 5 5.5 13 2.5 13.5 3 10.5Z M9.5 4 12 6.5" /></svg>
    </button>
    <button class="icon danger" title="Delete" onClick=${() => onRemove(todo)}>
      <svg viewBox="0 0 16 16" width="15" height="15"><path d="M4 4 12 12 M12 4 4 12" /></svg>
    </button>
  </li>`;
});

function Toast({ children, onAction, onClose }) {
  useEffect(() => {
    const timer = setTimeout(onClose, 5000);
    return () => clearTimeout(timer);
  }, [onClose]);
  return html`<div class="toast" role="status"><span>${children}</span><button onClick=${onAction}>Undo</button></div>`;
}

/** Takes text files dropped anywhere: every line becomes a todo. */
function DropZone({ onLines }) {
  const [over, setOver] = useState(false);
  useEffect(() => {
    const listeners = {
      dragover: (e) => (e.preventDefault(), setOver(true)),
      dragleave: (e) => e.relatedTarget || setOver(false),
      drop: async (e) => {
        e.preventDefault();
        setOver(false);
        const texts = await Promise.all([...e.dataTransfer.files].map((f) => f.text()));
        const lines = linesOf(texts.join('\n'));
        onLines(lines);
      },
    };
    for (const type in listeners) addEventListener(type, listeners[type]);
    return () => {
      for (const type in listeners) removeEventListener(type, listeners[type]);
    };
  }, []);
  return over && html`<div class="dropzone">Drop a text file to add its lines</div>`;
}

// ---------------------------------------------------------------- app

function App({ initial }) {
  const [todos, dispatch] = useReducer(reduce, initial.todos);
  const [filter, setFilter] = useState('all');
  const [query, setQuery] = useState('');
  const [theme, setTheme] = useState(initial.theme ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));
  const [removed, setRemoved] = useState(null);
  const [dragging, setDragging] = useState(null);
  const input = useRef();

  const first = useRef(true);
  useEffect(() => {
    if (first.current) first.current = false;
    else store.save({ todos, theme });
  }, [todos, theme]);
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);
  useEffect(
    () =>
      store.onCommand((command, data) => {
        if (command === 'new') input.current.focus();
        else if (command === 'search') document.querySelector('[type=search]').focus();
        else if (command === 'theme') setTheme((t) => (t === 'dark' ? 'light' : 'dark'));
        else if (command === 'remote') dispatch(data.add ? { type: 'add', texts: [data.add] } : { type: 'change', id: data.id, with: { done: data.done } });
        else if (command === 'import') dispatch({ type: 'load', todos: data });
        else setFilter(command);
      }),
    [],
  );
  useEffect(() => {
    if (!dragging) return;
    const stop = () => setDragging(null);
    addEventListener('pointerup', stop);
    return () => removeEventListener('pointerup', stop);
  }, [dragging]);

  const done = todos.filter((t) => t.done).length;
  const left = todos.length - done;
  const visible = useMemo(
    () => todos.filter((t) => FILTERS[filter].test(t) && t.text.toLowerCase().includes(query.toLowerCase())),
    [todos, filter, query],
  );
  const latest = useRef();
  latest.current = todos;
  const remove = useCallback((todo) => {
    setRemoved({ todo, index: latest.current.indexOf(todo) });
    dispatch({ type: 'remove', id: todo.id });
  }, []);
  const undo = () => {
    dispatch({ type: 'insert', ...removed });
    setRemoved(null);
  };
  const closeToast = useCallback(() => setRemoved(null), []);

  return html`
    <header>
      <div>
        <h1>Todo</h1>
        <p>${new Date().toLocaleDateString('en-US', { weekday: 'long', month: 'long', day: 'numeric' })}</p>
      </div>
      <${Progress} done=${done} total=${todos.length} />
    </header>
    <${Composer} inputRef=${input} onAdd=${(texts) => dispatch({ type: 'add', texts })} />
    <div class="tools">
      <nav>
        ${Object.entries(FILTERS).map(
          ([key, f]) => html`<button key=${key} class=${filter === key ? 'on' : ''} onClick=${() => setFilter(key)}>
            ${f.label}<small>${todos.filter(f.test).length}</small>
          </button>`,
        )}
      </nav>
      <input type="search" placeholder="Search" value=${query} onInput=${(e) => setQuery(e.target.value)} />
    </div>
    <ul class=${dragging ? 'list sorting' : 'list'}>
      ${visible.map(
        (todo) => html`<${Todo} key=${todo.id} ...${{ todo, dispatch, onRemove: remove, dragging, setDragging }} />`,
      )}
      ${!visible.length && html`<li class="empty">${query ? `No todos match “${query}”.` : FILTERS[filter].empty}</li>`}
    </ul>
    <${DropZone} onLines=${(texts) => dispatch({ type: 'add', texts })} />
    <footer>
      <span><b>${left}</b> ${left === 1 ? 'item' : 'items'} left</span>
      <button onClick=${() => dispatch({ type: 'toggle-all' })} disabled=${!todos.length}>${left ? 'Complete all' : 'Reopen all'}</button>
      <button onClick=${() => dispatch({ type: 'clear' })} disabled=${!done}>Clear done</button>
    </footer>
    ${removed && html`<${Toast} key=${removed.todo.id} onAction=${undo} onClose=${closeToast}>Deleted “${removed.todo.text}”</${Toast}>`}
  `;
}

render(html`<${App} initial=${await store.load()} />`, document.getElementById('app'));
