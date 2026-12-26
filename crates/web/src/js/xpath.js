// XPath 1.0: `document.evaluate` and `XPathEvaluator`.
const fail = m => { throw new DOMException(m, 'SyntaxError'); };
const TOKEN = /\s*(?:(\.\.|::|\/\/|!=|<=|>=|[()[\]@,\/|+=<>*$-]|\.(?!\d))|(\d+(?:\.\d*)?|\.\d+)|"([^"]*)"|'([^']*)'|([\p{L}_][\p{L}\p{N}_.-]*(?::(?!:)(?:[\p{L}_][\p{L}\p{N}_.-]*|\*))?))/uy;
function tokens(src) {
  const out = [];
  TOKEN.lastIndex = 0;
  let end = 0;
  for (let m; (m = TOKEN.exec(src)); end = TOKEN.lastIndex) {
    const [, op, n, a, b, name] = m;
    const last = out.at(-1);
    // After an operand, `*` and names are operators.
    const operand = last && !(last.op && !/^(\)|\]|\.|\.\.)$/.test(last.op));
    if (op) out.push({ op: op === '*' && !operand ? undefined : op, name: op === '*' && !operand ? '*' : undefined });
    else if (n !== undefined) out.push({ value: +n });
    else if (name && operand && /^(and|or|div|mod)$/.test(name)) out.push({ op: name });
    else if (name) out.push({ name });
    else out.push({ value: a ?? b });
  }
  if (src.slice(end).trim()) fail(`'${src}' is not a valid XPath expression.`);
  return out;
}

const isSet = Array.isArray;
const text = n => n.nodeType === 9 ? n.documentElement?.textContent ?? '' : n.nodeType === 2 ? n.value : n.textContent ?? '';
const str = v => isSet(v) ? (v.length ? text(v[0]) : '') : String(Object.is(v, -0) ? 0 : v);
const number = v => typeof v === 'number' ? v : typeof v === 'boolean' ? +v : /^\s*-?(\d+(\.\d*)?|\.\d+)\s*$/.test(v = str(v)) ? +v : NaN;
const bool = v => isSet(v) ? v.length > 0 : !!v;
const before = (a, b) => {
  if (a === b) return 0;
  const [x, y] = [a, b].map(n => n.nodeType === 2 ? n.ownerElement : n);
  if (x === y) return a.nodeType === 2 ? b.nodeType === 2 ? [...x.attributes].indexOf(a) - [...x.attributes].indexOf(b) : 1 : -1;
  return x.compareDocumentPosition(y) & 4 ? -1 : 1;
};
const sorted = v => [...new Set(v)].sort(before);
const parent = n => n.nodeType === 2 ? n.ownerElement : n.parentNode;
function* down(n) { for (let c = n.firstChild; c; c = c.nextSibling) { yield c; yield* down(c); } }
function* up(n) { while ((n = parent(n))) yield n; }
const AXES = {
  *child(n) { for (let c = n.firstChild; c; c = c.nextSibling) yield c; },
  descendant: down,
  *'descendant-or-self'(n) { yield n; yield* down(n); },
  *parent(n) { if (parent(n)) yield parent(n); },
  ancestor: up,
  *'ancestor-or-self'(n) { yield n; yield* up(n); },
  *self(n) { yield n; },
  *attribute(n) { yield* n.attributes ?? []; },
  *'following-sibling'(n) { if (n.nodeType !== 2) while ((n = n.nextSibling)) yield n; },
  *'preceding-sibling'(n) { if (n.nodeType !== 2) while ((n = n.previousSibling)) yield n; },
  *following(n) { if (n.nodeType === 2) { n = n.ownerElement; yield* down(n); } for (; n; n = n.parentNode) for (let s = n; (s = s.nextSibling);) { yield s; yield* down(s); } },
  *preceding(n) { for (n = n.nodeType === 2 ? n.ownerElement : n; n; n = n.parentNode) for (let s = n; (s = s.previousSibling);) { yield* [...down(s)].reverse(); yield s; } },
  *namespace() {},
};
const FUNCTIONS = {
  last: c => c.size, position: c => c.position, count: (c, s) => s.length,
  id: (c, v) => sorted((isSet(v) ? v.map(text) : [str(v)]).join(' ').split(/\s+/).map(i => (c.node.ownerDocument ?? c.node).getElementById(i)).filter(Boolean)),
  'local-name': (c, s = [c.node]) => s[0]?.localName ?? '', 'namespace-uri': (c, s = [c.node]) => s[0]?.namespaceURI ?? '',
  name: (c, s = [c.node]) => s[0] ? s[0].nodeType === 1 ? lower(s[0]) : s[0].name ?? '' : '',
  string: (c, v = [c.node]) => str(v), concat: (c, ...v) => v.map(str).join(''),
  'starts-with': (c, a, b) => str(a).startsWith(str(b)), contains: (c, a, b) => str(a).includes(str(b)),
  'substring-before': (c, a, b) => { a = str(a); const i = a.indexOf(str(b)); return i < 0 ? '' : a.slice(0, i); },
  'substring-after': (c, a, b) => { a = str(a); b = str(b); const i = a.indexOf(b); return i < 0 ? '' : a.slice(i + b.length); },
  substring: (c, s, from, n) => { const a = round(number(from)), b = n === undefined ? Infinity : a + round(number(n)); return [...str(s)].filter((_, i) => i + 1 >= a && i + 1 < b).join(''); },
  'string-length': (c, v = [c.node]) => [...str(v)].length, 'normalize-space': (c, v = [c.node]) => str(v).trim().replace(/\s+/g, ' '),
  translate: (c, s, a, b) => { a = [...str(a)]; b = [...str(b)]; return [...str(s)].map(x => { const i = a.indexOf(x); return i < 0 ? x : b[i] ?? ''; }).join(''); },
  boolean: (c, v) => bool(v), not: (c, v) => !bool(v), true: () => true, false: () => false,
  lang: (c, l) => { const e = [c.node, ...up(c.node)].find(n => n.getAttribute?.('lang')); const v = e?.getAttribute('lang').toLowerCase(); l = str(l).toLowerCase(); return !!v && (v === l || v.startsWith(l + '-')); },
  number: (c, v = [c.node]) => number(v), sum: (c, s) => s.reduce((t, n) => t + number(text(n)), 0),
  floor: (c, v) => Math.floor(number(v)), ceiling: (c, v) => Math.ceil(number(v)), round: (c, v) => round(number(v)),
};
const round = Math.round;
const lower = n => n.namespaceURI === 'http://www.w3.org/1999/xhtml' ? n.localName : n.nodeName;
const COMPARE = { '=': (a, b) => a === b, '!=': (a, b) => a !== b, '<': (a, b) => a < b, '>': (a, b) => a > b, '<=': (a, b) => a <= b, '>=': (a, b) => a >= b };
function compare(op, a, b) {
  const f = COMPARE[op], equality = op === '=' || op === '!=';
  const test = (x, y) => equality && typeof x !== 'number' && typeof y !== 'number' ? f(str(x), str(y)) : f(number(x), number(y));
  if (typeof a === 'boolean' || typeof b === 'boolean') return equality ? f(bool(a), bool(b)) : f(number(a), number(b));
  const all = v => isSet(v) ? v.map(text) : [v];
  const right = all(b);
  return all(a).some(x => right.some(y => test(x, y)));
}

function parse(src, resolve) {
  const list = tokens(src);
  let i = 0;
  const peek = (op, at = i) => list[at]?.op === op;
  const take = op => peek(op) && !!++i;
  const expect = op => take(op) || fail(`'${src}' is not a valid XPath expression.`);
  const LEVELS = [['or'], ['and'], ['=', '!='], ['<', '>', '<=', '>='], ['+', '-'], ['*', 'div', 'mod']];
  const MATH = { '+': (a, b) => a + b, '-': (a, b) => a - b, '*': (a, b) => a * b, div: (a, b) => a / b, mod: (a, b) => a % b };
  function binary(level) {
    if (level === LEVELS.length) return unary();
    let a = binary(level + 1);
    for (let op; LEVELS[level].includes(op = list[i]?.op);) {
      i++;
      const l = a, r = binary(level + 1);
      a = op === 'or' ? c => bool(l(c)) || bool(r(c)) : op === 'and' ? c => bool(l(c)) && bool(r(c)) : op in MATH ? c => MATH[op](number(l(c)), number(r(c))) : c => compare(op, l(c), r(c));
    }
    return a;
  }
  function unary() {
    if (take('-')) { const e = unary(); return c => -number(e(c)); }
    let a = path();
    while (take('|')) { const l = a, r = path(); a = c => sorted([...l(c), ...r(c)]); }
    return a;
  }
  const NODE_TYPES = /^(node|text|comment|processing-instruction)$/;
  function predicates() { const out = []; while (take('[')) { out.push(binary(0)); expect(']'); } return out; }
  const filter = (nodes, tests) => tests.reduce((nodes, p) => nodes.filter((node, k) => { const v = p({ node, position: k + 1, size: nodes.length }); return typeof v === 'number' ? v === k + 1 : bool(v); }), nodes);
  function step() {
    if (take('.')) return n => [n];
    if (take('..')) return n => parent(n) ? [parent(n)] : [];
    let axis = 'child';
    if (take('@')) axis = 'attribute';
    else if (peek('::', i + 1)) { axis = list[i].name; i += 2; if (!Object.hasOwn(AXES, axis)) fail(`There is no axis '${axis}'.`); }
    const name = list[i++]?.name ?? fail(`'${src}' is not a valid XPath expression.`);
    let test;
    if (peek('(') && NODE_TYPES.test(name)) {
      i++;
      const target = list[i]?.value;
      if (target !== undefined) i++;
      expect(')');
      test = { node: () => true, text: n => n.nodeType === 3 || n.nodeType === 4, comment: n => n.nodeType === 8, 'processing-instruction': n => n.nodeType === 7 && (target === undefined || n.target === target) }[name];
    } else {
      const main = axis === 'attribute' ? 2 : 1, colon = name.indexOf(':');
      const local = name.slice(colon + 1), ns = colon < 0 ? undefined : resolve(name.slice(0, colon));
      if (colon >= 0 && ns == null) throw new DOMException(`The prefix of '${name}' is unknown.`, 'NamespaceError');
      test = n => n.nodeType === main && (ns === undefined || n.namespaceURI === ns)
        && (local === '*' || n.localName === local || n.localName === local.toLowerCase() && main === 1 && n.namespaceURI === 'http://www.w3.org/1999/xhtml');
    }
    const p = predicates();
    return n => { const out = []; for (const m of AXES[axis](n)) if (test(m)) out.push(m); return filter(out, p); };
  }
  function path() {
    let start, steps = [];
    const t = list[i];
    const any = n => [n, ...down(n)];
    if (t && (t.value !== undefined || t.op === '(' || t.name && peek('(', i + 1) && !NODE_TYPES.test(t.name))) {
      let e = primary();
      const p = predicates();
      if (p.length) { const inner = e; e = c => filter(inner(c), p); }
      if (!peek('/') && !peek('//')) return e;
      start = e;
    } else if (peek('/') || peek('//')) {
      start = c => { let n = c.node; while (parent(n)) n = parent(n); return [n]; };
      if (peek('/')) { const next = list[i + 1]; if (!next || !next.name && !['.', '..', '@'].includes(next.op)) { i++; return start; } }
    } else { start = c => [c.node]; steps.push(step()); }
    while (peek('/') || peek('//')) { if (list[i++].op === '//') steps.push(any); steps.push(step()); }
    return c => steps.reduce((nodes, s) => { const out = nodes.flatMap(s); return nodes.length === 1 && s !== any ? out : sorted(out); }, start(c)).sort(before);
  }
  function primary() {
    if (take('(')) { const e = binary(0); expect(')'); return e; }
    const t = list[i++];
    if (t.value !== undefined) return () => t.value;
    const f = Object.hasOwn(FUNCTIONS, t.name) ? FUNCTIONS[t.name] : fail(`There is no function '${t.name}'.`);
    expect('(');
    const args = [];
    if (!take(')')) { do args.push(binary(0)); while (take(',')); expect(')'); }
    return c => f(c, ...args.map(a => a(c)));
  }
  const e = binary(0);
  if (i < list.length) fail(`'${src}' is not a valid XPath expression.`);
  return e;
}

const wrong = () => { throw new TypeError('The result has another type.'); };
class XPathResult {
  #v; #i = 0;
  constructor(v, type) {
    if (!type) type = isSet(v) ? 4 : typeof v === 'number' ? 1 : typeof v === 'string' ? 2 : 3;
    if (type > 3 && !isSet(v)) wrong();
    this.#v = type === 1 ? number(v) : type === 2 ? str(v) : type === 3 ? bool(v) : v;
    Object.defineProperty(this, 'resultType', { value: type, enumerable: true });
  }
  #as(...types) { return types.includes(this.resultType) ? this.#v : wrong(); }
  get numberValue() { return this.#as(1); }
  get stringValue() { return this.#as(2); }
  get booleanValue() { return this.#as(3); }
  get singleNodeValue() { return this.#as(8, 9)[0] ?? null; }
  get snapshotLength() { return this.#as(6, 7).length; }
  get invalidIteratorState() { return false; }
  iterateNext() { return this.#as(4, 5)[this.#i++] ?? null; }
  snapshotItem(i) { return this.#as(6, 7)[i] ?? null; }
}
['ANY_TYPE', 'NUMBER_TYPE', 'STRING_TYPE', 'BOOLEAN_TYPE', 'UNORDERED_NODE_ITERATOR_TYPE', 'ORDERED_NODE_ITERATOR_TYPE', 'UNORDERED_NODE_SNAPSHOT_TYPE', 'ORDERED_NODE_SNAPSHOT_TYPE', 'ANY_UNORDERED_NODE_TYPE', 'FIRST_ORDERED_NODE_TYPE']
  .forEach((k, i) => { for (const o of [XPathResult, XPathResult.prototype]) Object.defineProperty(o, k, { value: i, enumerable: true }); });
class XPathExpression {
  #run;
  constructor(run) { this.#run = run; }
  evaluate(node, type = 0) { return new XPathResult(this.#run({ node, position: 1, size: 1 }), type); }
}
const createExpression = (src, resolver) => new XPathExpression(parse(String(src), p => typeof resolver === 'function' ? resolver(p) : resolver?.lookupNamespaceURI(p)));
const evaluate = (src, node, resolver, type) => createExpression(src, resolver).evaluate(node, type);
const createNSResolver = node => node;
class XPathEvaluator {
  createExpression(src, resolver) { return createExpression(src, resolver); }
  createNSResolver(node) { return node; }
  evaluate(src, node, resolver, type) { return evaluate(src, node, resolver, type); }
}
return { XPathEvaluator, XPathExpression, XPathResult, createExpression, createNSResolver, evaluate };
