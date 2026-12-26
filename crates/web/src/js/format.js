// `document.execCommand` for rich text: styles of text, blocks and lists. The markup is what
// Chromium makes. The native side finds the editing host and the selection, announces changes
// and remembers them for undo.
const BLOCK = /^(ADDRESS|ARTICLE|ASIDE|BLOCKQUOTE|BODY|CAPTION|DD|DETAILS|DIALOG|DIV|DL|DT|FIELDSET|FIGCAPTION|FIGURE|FOOTER|FORM|H[1-6]|HEADER|HGROUP|HR|LI|MAIN|NAV|OL|P|PRE|SECTION|SUMMARY|TABLE|TBODY|TD|TFOOT|TH|THEAD|TR|UL)$/;
/** Blocks that keep their place; others are renamed and moved. */
const CELL = /^(BODY|CAPTION|DD|DETAILS|DIALOG|DT|FIELDSET|FIGCAPTION|FORM|LI|SUMMARY|TD|TH)$/;
const NAMED = /^(ADDRESS|ARTICLE|ASIDE|BLOCKQUOTE|DD|DIV|DL|DT|FIGCAPTION|FOOTER|H[1-6]|HEADER|HGROUP|MAIN|NAV|P|PRE|SECTION)$/;
const ATOM = /^(AUDIO|BR|BUTTON|CANVAS|HR|IFRAME|IMG|INPUT|OBJECT|SELECT|SVG|TEXTAREA|VIDEO)$/i;
const QUOTE = 'margin: 0 0 0 40px; border: none; padding: 0px;';

let host, held;
let css = false, separator = 'div';
/** Styles for the text typed next. */
const pending = new Map();

const create = name => document.createElement(name);
const isBlock = n => BLOCK.test(n.nodeName);
const isList = n => n.nodeName === 'UL' || n.nodeName === 'OL';
const isText = n => n.nodeType === 3;
const isBreak = n => n.nodeName === 'BR';
const computed = e => getComputedStyle(e);
/** Nodes that show nothing, like white space between blocks. */
const isUnseen = n => {
  if (!isText(n)) return n.nodeType === 8;
  if (!n.data) return true;
  if (/[^ \t\n\r\f]/.test(n.data)) return false;
  const edge = s => !s || isBlock(s);
  return [...n.parentNode.children].some(isBlock) && edge(n.previousSibling) && edge(n.nextSibling);
};
const near = (n, side) => {
  do n = n[side]; while (n && isUnseen(n));
  return n;
};
const before = n => near(n, 'previousSibling'), after = n => near(n, 'nextSibling');
const index = n => [...n.parentNode.childNodes].indexOf(n);
const unwrap = e => e.replaceWith(...e.childNodes);
const shell = e => {
  const c = e.cloneNode(false);
  c.removeAttribute('id');
  return c;
};
const rename = (e, name) => {
  const n = create(name);
  for (const a of e.attributes) n.setAttribute(a.name, a.value);
  n.append(...e.childNodes);
  e.replaceWith(n);
  for (const p of held ?? []) if (p[0] === e) p[0] = n;
  return n;
};

// ------------------------------------------------------------------ the selection

const range = () => getSelection().getRangeAt(0);
/** A position as text and offset, or as a node and the side of it, to survive changes around it. */
const pin = (n, i, end) => {
  if (isText(n)) return [n, i];
  const edge = (c, last) => {
    while (!isText(c) && !ATOM.test(c.nodeName) && c.firstChild) c = last ? c.lastChild : c.firstChild;
    return isText(c) ? [c, last ? c.length : 0] : [c, ATOM.test(c.nodeName) ? last ? 'after' : 'before' : 'in'];
  };
  const next = n.childNodes[i], prev = n.childNodes[i - 1];
  if (prev && (end || !next || isBreak(next) && !isBlock(prev) && !isBreak(prev))) return edge(prev, true);
  return next ? edge(next, false) : [n, 'in'];
};
const unpin = ([n, i]) => {
  if (!host.contains(n)) return [host, 0];
  if (i === 'in') return [n, 0];
  return isText(n) ? [n, Math.min(i, n.length)] : [n.parentNode, index(n) + (i === 'after')];
};
const hold = () => {
  const s = getSelection(), r = range();
  const back = !r.collapsed && s.anchorNode === r.endContainer && s.anchorOffset === r.endOffset;
  held = [pin(r.startContainer, r.startOffset, false)];
  held.push(r.collapsed ? [...held[0]] : pin(r.endContainer, r.endOffset, true));
  held.back = back;
};
const release = () => {
  mend(host);
  const [a, b] = held.map(unpin);
  const s = getSelection();
  held.back ? s.setBaseAndExtent(...b, ...a) : s.setBaseAndExtent(...a, ...b);
  held = null;
};
/** Joins text that was split. */
const mend = e => {
  for (let c = e.firstChild; c; c = c.nextSibling) {
    if (!isText(c)) {
      mend(c);
      continue;
    }
    for (let n; (n = c.nextSibling) && isText(n);) {
      for (const p of held) if (p[0] === n) p[0] = c, p[1] += c.length;
      c.appendData(n.data);
      n.remove();
    }
  }
};
/** Text and other content in the range, in order. */
const leaves = r => {
  const out = [];
  const visit = n => {
    if (!r.intersectsNode(n)) return;
    if (isText(n)) {
      const from = n === r.startContainer ? r.startOffset : 0, to = n === r.endContainer ? r.endOffset : n.length;
      if (from < to && !isUnseen(n)) out.push(n);
    } else if (n.nodeType === 1 && n.getAttribute('contenteditable') !== 'false') {
      ATOM.test(n.nodeName) ? out.push(n) : n.childNodes.forEach(visit);
    }
  };
  host.childNodes.forEach(visit);
  return out;
};

// ------------------------------------------------------------------ styles of text

const up = function* (n) {
  for (; n && n !== host; n = n.parentNode) yield n;
};
const decorated = word => e => {
  for (const a of [...up(e), host]) if (computed(a).textDecorationLine.includes(word)) return true;
  return false;
};
const raised = v => e => {
  for (const a of up(e)) {
    if (isBlock(a)) return false;
    if (computed(a).verticalAlign === v) return true;
  }
  return false;
};
const background = e => {
  for (; e; e = e.parentElement) {
    const c = computed(e).backgroundColor;
    if (native.color(c) !== native.color('transparent')) return c;
  }
  return 'rgba(0, 0, 0, 0)';
};
const PIXELS = [10, 13, 16, 18, 24, 32, 48];
const SIZES = ['x-small', 'small', 'medium', 'large', 'x-large', 'xx-large', 'xxx-large'];
const color = v => native.color(v) === null ? null : v;

// `tags`, `attr` (of <font>) and `css` say how a style can be written. Styles with `is` are on or
// off, the others have a value that `get` reads and `parse` checks.
const style = {
  bold: { type: 'formatBold', tags: ['B', 'STRONG'], css: 'fontWeight', on: 'bold', off: 'normal', is: e => computed(e).fontWeight >= 600 },
  italic: { type: 'formatItalic', tags: ['I', 'EM'], css: 'fontStyle', on: 'italic', off: 'normal', is: e => computed(e).fontStyle !== 'normal' },
  underline: { type: 'formatUnderline', tags: ['U', 'INS'], css: 'textDecorationLine', on: 'underline', is: decorated('underline') },
  strikethrough: { type: 'formatStrikeThrough', tags: ['STRIKE', 'S', 'DEL'], css: 'textDecorationLine', on: 'line-through', is: decorated('line-through') },
  subscript: { type: 'formatSubscript', tags: ['SUB', 'SUP'], tag: 'sub', css: 'verticalAlign', on: 'sub', is: raised('sub') },
  superscript: { type: 'formatSuperscript', tags: ['SUB', 'SUP'], tag: 'sup', css: 'verticalAlign', on: 'super', is: raised('super') },
  forecolor: { type: 'formatFontColor', attr: 'color', css: 'color', parse: color, get: e => computed(e).color, same: (a, b) => native.color(a) === native.color(b) },
  backcolor: { type: 'formatBackColor', css: 'backgroundColor', parse: color, get: background, same: (a, b) => native.color(a) === native.color(b) },
  fontname: { type: 'formatFontName', attr: 'face', css: 'fontFamily', parse: v => v || null, get: e => computed(e).fontFamily },
  fontsize: {
    type: '', attr: 'size', css: 'fontSize',
    parse(v) {
      const n = /^\s*([+-]?)(\d+)/.exec(v);
      return n && String(Math.min(7, Math.max(1, n[1] ? 3 + Number(n[1] + n[2]) : Number(n[2]))));
    },
    get(e) {
      const px = parseFloat(computed(e).fontSize), far = PIXELS.map(p => Math.abs(p - px));
      return String(far.indexOf(Math.min(...far)) + 1);
    },
  },
};
style.hilitecolor = style.backcolor;
const LINK = { type: 'insertLink', tags: ['A'], whole: true };
const TAGS = 'ACRONYM B BDO BIG CITE CODE DFN EM FONT I INS KBD MARK NOBR Q S SAMP SMALL SPAN STRIKE STRONG SUB SUP TT U VAR DEL'.split(' ');
const PLAIN = [{ tags: TAGS, whole: true }, { css: 'cssText', inline: true }];

const has = (e, s, v) => {
  if (s === LINK) return v === null ? !e.closest('a') : e.closest('a')?.getAttribute('href') === v;
  return s.is ? s.is(e) === v : !!s.same?.(s.get(e), v);
};
const make = (s, v) => {
  if (s === LINK) {
    if (v === null) return null;
    const a = create('a');
    a.setAttribute('href', v);
    return a;
  }
  if (s.is && !v && !s.off) return null;
  const hex = s === style.forecolor && native.color(v);
  if (!css && (s.is ? v : s.attr && (!hex || hex[0] === '#'))) {
    const e = create(s.is ? s.tag ?? (s === style.strikethrough ? 'strike' : s.tags[0]) : 'font');
    if (!s.is) e.setAttribute(s.attr, hex || v);
    return e;
  }
  const e = create('span');
  e.style[s.css] = s.is ? v ? s.on : s.off : s === style.fontsize ? SIZES[v - 1] : v;
  return e;
};

const isSource = (e, s) => {
  if (s.tags?.includes(e.nodeName) || s.attr && e.nodeName === 'FONT' && e.hasAttribute(s.attr)) return true;
  if (!s.css || s.inline && isBlock(e)) return false;
  const v = e.style[s.css];
  return s.css === 'textDecorationLine' ? v.includes(s.on) : v !== '';
};
/** Takes a style off an element. Returns an element with that style alone. */
const strip = (e, s) => {
  let c;
  const tidy = () => {
    if (!e.getAttribute('style')) e.removeAttribute('style');
    if (/^(SPAN|FONT)$/.test(e.nodeName) && !e.attributes.length) unwrap(e);
  };
  if (s.tags?.includes(e.nodeName)) {
    c = s.whole ? shell(e) : create(e.localName);
    s.whole || !e.attributes.length ? unwrap(e) : rename(e, 'span');
  } else if (s.attr && e.nodeName === 'FONT' && e.hasAttribute(s.attr)) {
    c = create('font');
    c.setAttribute(s.attr, e.getAttribute(s.attr));
    e.removeAttribute(s.attr);
    tidy();
  } else {
    c = create('span');
    const v = e.style[s.css], words = s.css === 'textDecorationLine';
    c.style[s.css] = words ? s.on : v;
    e.style[s.css] = words ? v.split(' ').filter(w => w !== s.on).join(' ') : '';
    tidy();
  }
  return c;
};
const twins = (a, b) => a?.nodeName === b.nodeName && a.cloneNode(false).isEqualNode(b.cloneNode(false));
const wrap = (nodes, e) => {
  const p = nodes[0].parentNode;
  if (/^(SPAN|FONT)$/.test(e.nodeName)) {
    const only = nodes.length === 1 && nodes[0].nodeName === e.nodeName ? nodes[0]
      : p !== host && p.nodeName === e.nodeName && p.childNodes.length === nodes.length ? p : null;
    if (only) {
      for (const a of e.attributes) if (a.name !== 'style') only.setAttribute(a.name, a.value);
      for (const k of e.style) only.style.setProperty(k, e.style.getPropertyValue(k));
      return;
    }
  }
  p.insertBefore(e, nodes[0]);
  e.append(...nodes);
  const prev = e.previousSibling, next = e.nextSibling;
  if (twins(prev, e)) {
    e.prepend(...prev.childNodes);
    prev.remove();
  }
  if (twins(next, e)) {
    e.append(...next.childNodes);
    next.remove();
  }
};
/** Gives a style back to everything without selected leaves. */
const spare = (nodes, selected, part) => {
  let run = [];
  const flush = () => {
    if (run.some(n => !isUnseen(n))) wrap(run, part.cloneNode(false));
    run = [];
  };
  for (const n of nodes) {
    const inside = selected.has(n);
    if (!inside && !isBlock(n) && !n.querySelector?.('p,div,ul,ol,li,table')) {
      run.push(n);
      continue;
    }
    flush();
    if (n.hasChildNodes()) spare([...n.childNodes], selected, part);
  }
  flush();
};
const clear = (list, s) => {
  const selected = new Set();
  for (const l of list) for (const a of up(l)) selected.add(a);
  for (const l of list) {
    for (let source; (source = [...up(l.parentNode)].findLast(a => isSource(a, s)));) {
      const kids = [...source.childNodes];
      spare(kids, selected, strip(source, s));
    }
  }
};
const apply = (list, s, v) => {
  list = list.filter(l => !has(l.parentNode, s, v));
  clear(list, s);
  list = list.filter(l => !has(l.parentNode, s, v));
  if (!list.length || !make(s, v)) return;
  // Elements that are in the selection as a whole go into the new one, unless it starts inside.
  const full = new Set(list);
  for (const l of list) {
    for (const p of up(l.parentNode)) {
      if (isBlock(p) || s !== LINK && p.contains(list[0]) || ![...p.childNodes].every(c => full.has(c) || isUnseen(c))) break;
      full.add(p);
    }
  }
  let run = [];
  const flush = () => {
    if (run.some(n => !isBreak(n))) wrap(run, make(s, v));
    run = [];
  };
  for (let n of list) {
    while (full.has(n.parentNode)) n = n.parentNode;
    if (run.at(-1) === n) continue;
    if (run.length && run.at(-1).nextSibling !== n) flush();
    run.push(n);
  }
  flush();
};
/** Selected leaves, with text cut off where the selection starts and ends. */
const cut = () => {
  const { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = range();
  const [start, end] = held;
  if (isText(b) && j > 0 && j < b.length) b.splitText(j);
  if (isText(a) && i > 0 && i < a.length) {
    const rest = a.splitText(i);
    if (end[0] === a) end[0] = rest, end[1] -= i;
    start[0] = rest;
    start[1] = 0;
  }
  const r = document.createRange();
  r.setStart(...unpin(start));
  r.setEnd(...unpin(end));
  const list = leaves(r);
  if (list.length) {
    const last = list.at(-1);
    held[0] = pin(list[0].parentNode, index(list[0]), false);
    held[1] = isText(last) ? [last, last.length] : [last, 'after'];
  }
  return list;
};

const caret = () => {
  const r = range(), [n, side] = pin(r.startContainer, r.startOffset, false);
  return side === 'in' ? n : n.parentNode;
};
const waiting = () => {
  if (!native.pending()) pending.clear();
  return pending;
};
/** Whether all, some or none of the selected text has a style: true, null or false. */
const state = s => {
  const r = range();
  const list = r.collapsed ? [] : leaves(r).filter(isText);
  if (!list.length) return waiting().get(s) ?? s.is(caret());
  const on = list.filter(l => s.is(l.parentNode)).length;
  return on === list.length || on > 0 && null;
};

// ------------------------------------------------------------------ blocks and lists

/** The line a leaf is on: all of a block, or part of one that has other blocks or breaks. */
const line = n => {
  if (n === host) return { parent: host, nodes: [] };
  let box = n;
  while (box !== host && !isBlock(box)) box = box.parentNode;
  if (box !== host && ![...box.children].some(isBlock)) return { box, parent: box, nodes: [...box.childNodes] };
  const inline = c => c && !isBlock(c) && !isBreak(c) && !isUnseen(c);
  while (n.parentNode !== box) n = n.parentNode;
  if (isBreak(n)) {
    if (!inline(n.previousSibling)) return { parent: box, nodes: [], br: n };
    n = n.previousSibling;
  }
  while (inline(n.previousSibling)) n = n.previousSibling;
  const nodes = [];
  for (; inline(n); n = n.nextSibling) nodes.push(n);
  return { parent: box, nodes, br: n && isBreak(n) ? n : null };
};
const lines = () => {
  const r = range(), out = [];
  for (const n of r.collapsed ? [pin(r.startContainer, r.startOffset, false)[0]] : leaves(r)) {
    const last = out.at(-1);
    if (n.nodeName === 'HR' || last && (last.br === n || last.nodes.some(x => x.contains(n)))) continue;
    out.push(line(n));
  }
  return out;
};
/** Puts a line that has no block of its own into one. */
const enclose = ({ parent, nodes, br }, e) => {
  parent.insertBefore(e, nodes[0] ?? br ?? null);
  e.append(...nodes);
  if (!nodes.length) e.append(br ?? create('br'));
  else br?.remove();
  return e;
};
/** Splits an element so that it keeps only the children from `a` to `b`. */
const isolate = (e, a, b) => {
  const kids = [...e.childNodes];
  const move = (nodes, side) => {
    if (nodes.every(isUnseen)) return;
    const c = shell(e);
    c.append(...nodes);
    e[side](c);
  };
  move(kids.slice(0, kids.indexOf(a)), 'before');
  move(kids.slice(kids.indexOf(b) + 1), 'after');
};
/** Replaces a block with its content; line breaks keep bare lines apart. */
const dissolve = e => {
  const kids = [...e.childNodes].filter(n => !isUnseen(n)), prev = before(e), next = after(e);
  if (kids.length && prev && !isBlock(prev) && !isBreak(prev) && !isBlock(kids[0])) e.before(create('br'));
  if (kids.length && next && !isBlock(next) && !isBlock(kids.at(-1)) && !isBreak(kids.at(-1))) e.after(create('br'));
  unwrap(e);
};
const itemOf = ({ parent }) => {
  for (const n of up(parent)) if (n.nodeName === 'LI' && n.parentNode !== host && isList(n.parentNode)) return n;
  return null;
};
/** Moves a list item one level up, out of the outermost list in the end. */
const liftItem = li => {
  const list = li.parentNode, outer = list.parentNode;
  isolate(list, li, li);
  if (outer !== host && isList(outer)) {
    list.replaceWith(li);
  } else if (outer !== host && outer.nodeName === 'LI') {
    // What follows stays below the item.
    const rest = [];
    for (let n = list.nextSibling; n; n = n.nextSibling) rest.push(n);
    outer.after(li);
    list.remove();
    li.append(...rest);
  } else {
    dissolve(li);
    dissolve(list);
  }
};
const join = list => {
  const prev = before(list), next = after(list);
  if (prev?.nodeName === list.nodeName) {
    list.prepend(...prev.childNodes);
    prev.remove();
  }
  if (next?.nodeName === list.nodeName) {
    list.append(...next.childNodes);
    next.remove();
  }
};
const inList = (l, name) => itemOf(l)?.parentNode.nodeName === name;
const itemsOf = all => new Set(all.map(itemOf).filter(Boolean));
const toggleList = (all, tag) => {
  const name = tag.toUpperCase();
  if (all.every(l => inList(l, name))) {
    itemsOf(all).forEach(liftItem);
    return;
  }
  for (const l of all) {
    const li = itemOf(l), { box } = l;
    if (li) {
      const list = li.parentNode;
      if (list.nodeName === name) continue;
      isolate(list, li, li);
      join(rename(list, tag));
      continue;
    }
    let item = create('li');
    if (!box) enclose(l, item);
    else if (/^(P|DIV)$/.test(box.nodeName)) {
      const look = box.getAttribute('style');
      item = rename(box, 'li');
      for (const a of [...item.attributes]) item.removeAttribute(a.name);
      if (look) item.setAttribute('style', look);
    } else if (CELL.test(box.nodeName)) {
      item.append(...box.childNodes);
      box.append(item);
    } else {
      box.before(item);
      item.append(box);
    }
    const list = create(tag);
    item.before(list);
    list.append(item);
    join(list);
  }
};
const indent = all => {
  let last;
  for (const li of itemsOf(all)) {
    const list = shell(li.parentNode);
    li.before(list);
    list.append(li);
    join(list);
  }
  for (const l of all.filter(l => !itemOf(l))) {
    const { box } = l, q = create('blockquote');
    q.setAttribute('style', QUOTE);
    if (!box) enclose(l, q);
    else if (CELL.test(box.nodeName)) {
      q.append(...box.childNodes);
      box.append(q);
    } else {
      box.before(q);
      q.append(box);
    }
    if (last && before(q) === last) {
      last.append(q);
      dissolve(q);
    } else {
      last = q;
    }
  }
};
const outdent = all => {
  const items = itemsOf(all);
  items.forEach(liftItem);
  for (const l of all) {
    if ([...items].some(i => i.contains(l.parent)) || !host.contains(l.parent)) continue;
    const q = [...up(l.parent)].find(n => n.nodeName === 'BLOCKQUOTE');
    if (!q) continue;
    let a = l.nodes[0] ?? l.br ?? l.box, b = l.br ?? l.nodes.at(-1) ?? a;
    if (a === q) a = b = null;
    while (a && a.parentNode !== q) a = a.parentNode;
    while (b && b.parentNode !== q) b = b.parentNode;
    if (a) isolate(q, a, b);
    dissolve(q);
  }
};
const justify = (all, v) => {
  for (const l of all) {
    const box = l.box ?? enclose(l, create('div'));
    box.removeAttribute('align');
    box.style.textAlign = v;
  }
};
const nameBlocks = (all, tag) => {
  for (const l of all) {
    const { box } = l;
    if (!box) enclose(l, create(tag));
    else if (box.localName === tag) continue;
    else if (!CELL.test(box.nodeName)) rename(box, tag);
    else {
      const e = create(tag);
      e.append(...box.childNodes);
      box.append(e);
    }
  }
};
const rule = id => {
  if (!range().collapsed) native.clear();
  const r = range(), hr = create('hr');
  if (id) hr.id = id;
  const { box } = line(pin(r.startContainer, r.startOffset, false)[0]);
  if (!box || CELL.test(box.nodeName)) {
    r.insertNode(hr);
  } else {
    r.setEnd(box, box.childNodes.length);
    const next = shell(box), holds = e => e.textContent || e.querySelector('img');
    next.append(r.extractContents());
    box.after(hr);
    if (holds(next) || !holds(box)) {
      hr.after(next);
      if (!next.hasChildNodes()) next.append(create('br'));
      if (!holds(box)) box.remove();
      held = [pin(next, 0), pin(next, 0)];
      return;
    }
  }
  held = [[hr, 'after'], [hr, 'after']];
};

// ------------------------------------------------------------------ commands

const ALIGN = { justifyleft: 'left', justifycenter: 'center', justifyright: 'right', justifyfull: 'justify' };
const blocks = {
  insertunorderedlist: ['insertUnorderedList', all => toggleList(all, 'ul')],
  insertorderedlist: ['insertOrderedList', all => toggleList(all, 'ol')],
  indent: ['formatIndent', indent],
  outdent: ['formatOutdent', outdent],
  justifyleft: ['formatJustifyLeft', all => justify(all, 'left')],
  justifycenter: ['formatJustifyCenter', all => justify(all, 'center')],
  justifyright: ['formatJustifyRight', all => justify(all, 'right')],
  justifyfull: ['formatJustifyFull', all => justify(all, 'justify')],
};
const edit = (type, data, f) => {
  if (!native.begin(host, type, data)) return false;
  hold();
  try {
    f();
  } finally {
    release();
    native.end(host, type, data);
  }
  return true;
};

/** Runs a command on the selection, which is in `h`. */
function exec(h, name, value) {
  host = h;
  const s = style[name], { collapsed } = range();
  if (s) {
    const v = s.is ? !state(s) : s.parse(value);
    if (v === null) return false;
    const data = s.is || s === style.fontsize ? null : value;
    if (!collapsed) return edit(s.type, data, () => apply(cut(), s, v));
    if (!native.announce(host, s.type, data)) return false;
    waiting().set(s, v);
    if (s === style.subscript) pending.delete(style.superscript);
    if (s === style.superscript) pending.delete(style.subscript);
    native.pend();
    return true;
  }
  if (blocks[name]) return edit(blocks[name][0], null, () => blocks[name][1](lines()));
  switch (name) {
    case 'formatblock': {
      const tag = value.replace(/^<|>$/g, '').toLowerCase();
      return NAMED.test(tag.toUpperCase()) && edit('', null, () => nameBlocks(lines(), tag));
    }
    case 'createlink':
      if (!value) return false;
      return edit(LINK.type, value, () => {
        if (!collapsed) return apply(cut(), LINK, value);
        const a = make(LINK, value);
        a.textContent = value;
        range().insertNode(a);
        held = [[a.firstChild, value.length], [a.firstChild, value.length]];
      });
    case 'unlink':
      return collapsed || edit('', null, () => apply(cut(), LINK, null));
    case 'removeformat':
      if (!collapsed) return edit('formatRemove', null, () => { const list = cut(); PLAIN.forEach(s => clear(list, s)); });
      if (!native.announce(host, 'formatRemove', null)) return false;
      waiting();
      for (const s of Object.values(style)) if (s.is?.(caret())) pending.set(s, false);
      native.pend();
      return true;
    case 'inserthorizontalrule':
      return edit('insertHorizontalRule', null, () => rule(value));
    case 'stylewithcss':
      css = !/^false$/i.test(value);
      return true;
    case 'defaultparagraphseparator':
      if (!/^(p|div)$/i.test(value)) return false;
      separator = value.toLowerCase();
      return true;
  }
  return false;
}

/** `queryCommandState`; null when it is on in parts of the selection. */
function query(h, name) {
  if (name === 'stylewithcss') return css;
  host = h;
  if (!host) return false;
  if (style[name]?.is) return state(style[name]);
  const all = lines(), some = f => {
    const n = all.filter(f).length;
    return n > 0 && (n === all.length || null);
  };
  if (name === 'insertunorderedlist') return some(l => inList(l, 'UL'));
  if (name === 'insertorderedlist') return some(l => inList(l, 'OL'));
  if (ALIGN[name]) return some(l => computed(l.parent).textAlign.replace('start', 'left').replace('end', 'right') === ALIGN[name]);
  return false;
}
/** `queryCommandValue` */
function read(h, name) {
  if (name === 'defaultparagraphseparator') return separator;
  host = h;
  if (!host) return '';
  const s = style[name];
  if (s?.get) {
    const v = range().collapsed && waiting().get(s);
    return v || s.get(range().collapsed ? caret() : leaves(range()).find(isText)?.parentNode ?? caret());
  }
  if (name === 'formatblock') return [...up(caret())].find(n => NAMED.test(n.nodeName))?.localName ?? '';
  return s || blocks[name] || name === 'stylewithcss' ? String(!!query(h, name)) : '';
}

/** Styles text that was just typed into a node. Returns where the caret goes. */
function typed(h, node, from, to) {
  host = h;
  held = [[node, to], [node, to]];
  if (to < node.length) node.splitText(to);
  if (from > 0) {
    node = node.splitText(from);
    held = [[node, to - from], [node, to - from]];
  }
  for (const [s, v] of pending) apply([node], s, v);
  pending.clear();
  mend(host);
  const at = unpin(held[0]);
  held = null;
  return at;
}
/** Enter outside of blocks and in an empty list item, with the caret at a point. Returns the
 * new caret, or the block made for the line, which is still to be split. */
function enter(h, node, offset) {
  host = h;
  const at = pin(node, offset, false), l = line(at[0]), li = itemOf(l);
  if (!li) {
    held = [at];
    const box = enclose(l, create(separator));
    const point = at[1] === 'before' || at[1] === 'in' ? [box, 0] : unpin(at);
    held = null;
    return [box, ...point];
  }
  const list = li.parentNode, outer = list.parentNode;
  if (outer !== host && (isList(outer) || outer.nodeName === 'LI')) {
    liftItem(li);
    return [null, li, 0];
  }
  isolate(list, li, li);
  const box = create(separator);
  box.append(create('br'));
  list.replaceWith(box);
  return [null, box, 0];
}
/** The empty line after a heading is an ordinary one. */
function plain(e) { return rename(e, separator); }

return { exec, query, read, typed, enter, plain, unwrap };
