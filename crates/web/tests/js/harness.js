// Loaded before every test file.
const tests = [];
function test(name, f) {
  tests.push([name, f]);
}
function show(v) {
  if (typeof v === 'string') return JSON.stringify(v);
  if (v && typeof v === 'object' && !(v instanceof Node)) {
    try {
      return JSON.stringify(v);
    } catch {}
  }
  return String(v);
}
function ok(v, message = 'expected a true value') {
  if (!v) throw new Error(message);
}
function same(a, b) {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((x, i) => same(x, b[i]));
  return false;
}
function eq(actual, expected, message = '') {
  if (!same(actual, expected)) throw new Error(`${message ? message + ': ' : ''}got ${show(actual)}, expected ${show(expected)}`);
}
function throws(f, name) {
  try {
    f();
  } catch (e) {
    if (name && e.name !== name) throw new Error(`threw ${e.name}, expected ${name}`);
    return e;
  }
  throw new Error('did not throw');
}
const sleep = (ms = 0) => new Promise(r => setTimeout(r, ms));
const frame = () => new Promise(r => requestAnimationFrame(r));
// User input, performed by the test runner between tasks.
const input = {
  click: (el, options) => __input('click', el, options?.count ?? 1),
  down: el => __input('down', el),
  up: el => __input('up', el),
  move: el => __input('move', el),
  // 'Enter', 'a', 'Shift+Tab', 'Control+z'
  key: k => __input('key', k),
  type: async text => {
    for (const c of text) await __input('key', c);
  },
  edit: c => __input('edit', c),
  resize: (w, h) => __input('resize', w, h),
  // At a place in the window: 'down', 'move' or 'up'.
  mouse: (kind, x, y) => __input('mouse', kind, x, y),
  wheel: (x, y, dx, dy) => __input('wheel', x, y, dx, dy),
};
function mount(html = '') {
  document.body.innerHTML = `<div id="root">${html}</div>`;
  return document.getElementById('root');
}
let currentTest = '';
async function runTests() {
  const failures = [];
  for (const [name, f] of tests) {
    currentTest = name;
    try {
      await f();
    } catch (e) {
      failures.push(`${name}: ${e && e.stack ? e.stack : e}`);
    }
  }
  if (!tests.length) failures.push('no tests');
  __done(failures);
}
