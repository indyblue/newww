'use strict';
const { write, now, stack } = native('console');
// Loaded when something other than a string is printed: it is most of what a small script has to load.
const inspect = (...args) => require('internal/inspect').inspect(...args);
const formatWithOptions = (...args) => require('internal/inspect').formatWithOptions(...args);
const DEBUG = 0, LOG = 1, INFO = 2, WARN = 3, ERROR = 4;

/** Console on top of `print(level, text)`; `colors` as in util.inspect. */
function createConsole(print, options = {}) {
  let indent = '';
  const step = ' '.repeat(options.groupIndentation ?? 2);
  const counts = new Map(), timers = new Map();
  const colors = () => (typeof options.colors === 'function' ? options.colors() : options.colors ?? false);
  const out = (level, text) => print(level, indent ? indent + text.replaceAll('\n', '\n' + indent) : text);
  const logger = (level) => (...args) => {
    if (args.length === 1 && typeof args[0] === 'string') out(level, args[0]);
    else out(level, formatWithOptions({ colors: colors(), ...options.inspectOptions }, ...args));
  };
  const elapsed = (label) => {
    const t = now() - timers.get(label);
    return t >= 1000 ? `${(t / 1000).toFixed(3)}s` : `${+t.toFixed(3)}ms`;
  };
  const c = {
    log: logger(LOG), warn: logger(WARN), dir(v, opts) { out(LOG, inspect(v, { customInspect: false, colors: colors(), ...opts })); },
    time(label = 'default') { timers.set(`${label}`, now()); },
    timeEnd(label = 'default') {
      label = `${label}`;
      if (!timers.has(label)) return c.warn(`Warning: No such label '${label}' for console.timeEnd()`);
      c.log(`${label}: ${elapsed(label)}`);
      timers.delete(label);
    },
    timeLog(label = 'default', ...args) {
      label = `${label}`;
      if (!timers.has(label)) return c.warn(`Warning: No such label '${label}' for console.timeLog()`);
      c.log(`${label}: ${elapsed(label)}`, ...args);
    },
    trace(...args) {
      const frames = stack().split('\n').filter((l) => l && !l.includes('node:internal/')).join('\n');
      c.error(`Trace${args.length ? ': ' + formatWithOptions({}, ...args) : ''}\n${frames}`);
    },
    assert(ok, ...args) {
      if (ok) return;
      if (typeof args[0] === 'string') args[0] = `Assertion failed: ${args[0]}`;
      else args.unshift('Assertion failed');
      c.warn(...args);
    },
    clear() {},
    count(label = 'default') {
      label = `${label}`;
      const n = (counts.get(label) ?? 0) + 1;
      counts.set(label, n);
      c.log(`${label}: ${n}`);
    },
    countReset(label = 'default') { counts.delete(`${label}`); },
    group(...args) {
      if (args.length) c.log(...args);
      indent += step;
    },
    groupEnd() { indent = indent.slice(0, indent.length - step.length); },
    table(data, columns) {
      if (data === null || typeof data !== 'object') return c.log(data);
      c.log(table(data, columns));
    },
    debug: logger(DEBUG), info: logger(INFO), dirxml: logger(LOG), error: logger(ERROR),
  };
  c.groupCollapsed = c.group;
  Object.defineProperty(c, Symbol.toStringTag, { value: 'console', configurable: true });
  return c;
}

function table(data, columns) {
  const show = (v) => inspect(v, { depth: v !== null && typeof v === 'object' && !Array.isArray(v) && Object.keys(v).length > 2 ? -1 : 0, maxArrayLength: 3, breakLength: Infinity });
  const isMap = data instanceof Map, isSet = data instanceof Set;
  const rows = isMap ? [...data].map(([k, v], i) => [String(i), v, k]) : isSet ? [...data].map((v, i) => [String(i), v]) : Object.keys(data).map((k) => [k, data[k]]);
  const keys = [], hasValue = [];
  for (const [, v] of rows) {
    if (v !== null && typeof v === 'object') for (const k of columns ?? Object.keys(v)) keys.includes(k) || keys.push(k);
    else hasValue.push(v);
  }
  const head = [isMap || isSet ? '(iteration index)' : '(index)', ...(isMap ? ['Key'] : []), ...keys, ...(hasValue.length ? ['Values'] : [])];
  const body = rows.map(([i, v, key]) => {
    const obj = v !== null && typeof v === 'object';
    return [i, ...(isMap ? [show(key)] : []), ...keys.map((k) => (obj && Object.hasOwn(v, k) ? show(v[k]) : '')), ...(hasValue.length ? [obj ? '' : show(v)] : [])];
  });
  const { getStringWidth } = require('internal/inspect');
  const widths = head.map((h, i) => Math.max(getStringWidth(h), ...body.map((r) => getStringWidth(r[i]))) + 2);
  const line = (cells) => `│${cells.map((c, i) => ` ${c}${' '.repeat(widths[i] - getStringWidth(c) - 1)}`).join('│')}│`;
  const rule = (a, b, c) => a + widths.map((w) => '─'.repeat(w)).join(b) + c;
  return [rule('┌', '┬', '┐'), line(head), rule('├', '┼', '┤'), ...body.map(line), rule('└', '┴', '┘')].join('\n');
}

module.exports = createConsole(write);
Object.defineProperty(module.exports, 'createConsole', { value: createConsole });
Object.defineProperty(module.exports, 'Console', { configurable: true, get: () => require('console').Console, set(value) { Object.defineProperty(module.exports, 'Console', { value, writable: true, configurable: true }); } });
