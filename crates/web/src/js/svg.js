// The parts of the SVG DOM that libraries use: animated values, transforms and coordinates.
const { DOMMatrix, DOMPoint } = globalThis;
class Animated {
  #read; #write;
  static make(read, write) { const o = new this(); o.#read = read; o.#write = write; return o; }
  get baseVal() { return this.#read(); }
  set baseVal(v) { this.#write?.(v); }
  get animVal() { return this.#read(); }
}
class SVGAnimatedString extends Animated {}
class SVGAnimatedLength extends Animated {}
class SVGAnimatedRect extends Animated {}
class SVGAnimatedTransformList extends Animated {}
const UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'];
const PX = { '': 1, px: 1, cm: 96 / 2.54, mm: 9.6 / 2.54, in: 96, pt: 4 / 3, pc: 16 };
const VERTICAL = new Set(['y', 'height', 'cy', 'ry', 'y1', 'y2']);
class SVGLength {
  constructor(el, name, initial) { Object.defineProperties(this, { el: { value: el }, name: { value: name }, initial: { value: initial } }); }
  parts() { const m = /^\s*([-+.\deE]*?\d)\s*(%|[a-z]*)\s*$/i.exec(this.valueAsString); return m ? [+m[1], m[2].toLowerCase()] : [0, '']; }
  factor(unit) {
    if (unit in PX) return PX[unit];
    if (unit !== '%') return parseFloat(getComputedStyle(this.el).fontSize) * (unit === 'ex' ? 0.5 : 1);
    const svg = this.el.ownerSVGElement;
    const box = svg?.getAttribute('viewBox') ? svg.viewBox.baseVal : (svg ?? this.el.parentElement)?.getBoundingClientRect();
    if (!box) return 0;
    return (/^(r|fr)$/.test(this.name) ? Math.hypot(box.width, box.height) / Math.SQRT2 : VERTICAL.has(this.name) ? box.height : box.width) / 100;
  }
  get valueAsString() { return this.el.getAttribute(this.name) ?? this.initial; }
  set valueAsString(v) { this.el.setAttribute(this.name, v); }
  get unitType() { const u = this.parts()[1]; return u ? UNITS.indexOf(u) : 1; }
  get valueInSpecifiedUnits() { return this.parts()[0]; }
  set valueInSpecifiedUnits(v) { this.valueAsString = v + this.parts()[1]; }
  get value() { const [n, u] = this.parts(); return n * this.factor(u); }
  set value(v) { const u = this.parts()[1]; this.valueAsString = v / (this.factor(u) || 1) + u; }
  newValueSpecifiedUnits(type, v) { this.valueAsString = v + UNITS[type]; }
  convertToSpecifiedUnits(type) { this.valueAsString = this.value / this.factor(UNITS[type]) + UNITS[type]; }
}
const full = el => el.localName === 'svg' ? '100%' : '0';
const length = name => function () { const l = new SVGLength(this, name, name === 'width' || name === 'height' ? full(this) : '0'); return SVGAnimatedLength.make(() => l); };
const numbers = s => (s?.match(/[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi) ?? []).map(Number);

// Transform lists write themselves back into the attribute.
class SVGTransform {
  constructor(type = 1, matrix = new DOMMatrix(), angle = 0, text) { this.type = type; this.matrix = matrix; this.angle = angle; Object.defineProperty(this, 'text', { value: text, writable: true }); }
  assign(type, m, angle, text) { this.type = type; this.matrix = m; this.angle = angle; this.text = text; this.list?.save(); }
  setMatrix(m) { this.assign(1, DOMMatrix.fromMatrix(m), 0); }
  setTranslate(x, y) { this.assign(2, new DOMMatrix().translate(x, y), 0, `translate(${x} ${y})`); }
  setScale(x, y) { this.assign(3, new DOMMatrix().scale(x, y), 0, `scale(${x} ${y})`); }
  setRotate(a, x, y) { this.assign(4, new DOMMatrix().translate(x, y).rotate(a).translate(-x, -y), a, `rotate(${a} ${x} ${y})`); }
  setSkewX(a) { this.assign(5, new DOMMatrix().skewX(a), a, `skewX(${a})`); }
  setSkewY(a) { this.assign(6, new DOMMatrix().skewY(a), a, `skewY(${a})`); }
}
const TYPES = { matrix: 1, translate: 2, scale: 3, rotate: 4, skewX: 5, skewY: 6 };
class SVGTransformList {
  constructor(el, name) {
    Object.defineProperties(this, { el: { value: el }, name: { value: name }, items: { value: [], writable: true } });
    for (const [text, type, args] of (el.getAttribute(name) ?? '').matchAll(/(\w+)\s*\(([^)]*)\)/g)) {
      const m = native.transform(text), n = numbers(args);
      if (type in TYPES) this.own(new SVGTransform(TYPES[type], new DOMMatrix(m), TYPES[type] > 3 ? n[0] : 0, text));
    }
  }
  own(t) { Object.defineProperty(t, 'list', { value: this, configurable: true }); this.items.push(t); return t; }
  save() { this.el.setAttribute(this.name, this.items.map(t => t.text ?? t.matrix.toString()).join(' ')); }
  get numberOfItems() { return this.items.length; }
  get length() { return this.items.length; }
  getItem(i) { if (!(i in this.items)) throw new DOMException('There is no such item.', 'IndexSizeError'); return this.items[i]; }
  [Symbol.iterator]() { return this.items[Symbol.iterator](); }
  clear() { this.items = []; this.save(); }
  initialize(t) { this.items = []; return this.appendItem(t); }
  appendItem(t) { this.own(t); this.save(); return t; }
  insertItemBefore(t, i) { this.own(t); this.items.splice(i, 0, this.items.pop()); this.save(); return t; }
  replaceItem(t, i) { this.getItem(i); this.own(t); this.items[i] = this.items.pop(); this.save(); return t; }
  removeItem(i) { const t = this.getItem(i); this.items.splice(i, 1); this.save(); return t; }
  createSVGTransformFromMatrix(m) { return new SVGTransform(1, DOMMatrix.fromMatrix(m)); }
  consolidate() {
    if (!this.items.length) return null;
    const m = this.items.reduce((m, t) => m.multiply(t.matrix), new DOMMatrix());
    this.items = [];
    return this.appendItem(new SVGTransform(1, m));
  }
}
const transforms = name => function () { return SVGAnimatedTransformList.make(() => new SVGTransformList(this, name)); };
const matrix = (el, screen) => { const m = native.matrix(el, screen); return m && new DOMMatrix(m); };
const outline = el => { const p = native.outline(el); if (!p) throw new DOMException('The element has no outline.', 'InvalidStateError'); return p; };
const constants = (c, prefix, names) => names.forEach((n, i) => { for (const o of [c, c.prototype]) Object.defineProperty(o, prefix + n, { value: i, enumerable: true }); });
constants(SVGTransform, "SVG_TRANSFORM_", ["UNKNOWN", "MATRIX", "TRANSLATE", "SCALE", "ROTATE", "SKEWX", "SKEWY"]);
constants(SVGLength, "SVG_LENGTHTYPE_", ["UNKNOWN", "NUMBER", "PERCENTAGE", "EMS", "EXS", "PX", "CM", "MM", "IN", "PT", "PC"]);
const lengths = {};
for (const n of ['x', 'y', 'width', 'height', 'cx', 'cy', 'r', 'rx', 'ry', 'x1', 'y1', 'x2', 'y2']) lengths[n] = length(n);
return {
  SVGAnimatedString, SVGAnimatedLength, SVGAnimatedRect, SVGAnimatedTransformList, SVGLength, SVGTransform, SVGTransformList, ...lengths,
  transform: transforms('transform'), gradientTransform: transforms('gradientTransform'), patternTransform: transforms('patternTransform'),
  className() { return SVGAnimatedString.make(() => this.getAttribute('class') ?? '', v => this.setAttribute('class', v)); },
  href() { return SVGAnimatedString.make(() => this.getAttribute('href') ?? this.getAttribute('xlink:href') ?? '', v => this.setAttribute('href', v)); },
  viewBox() { return SVGAnimatedRect.make(() => { const [x = 0, y = 0, w = 0, h = 0] = numbers(this.getAttribute('viewBox')); return new DOMRect(x, y, w, h); }); },
  points() {
    const n = numbers(this.getAttribute('points')), items = [];
    for (let i = 0; i + 1 < n.length; i += 2) items.push(new DOMPoint(n[i], n[i + 1]));
    return Object.assign(items, { numberOfItems: items.length, getItem: i => items[i] });
  },
  getCTM() { return matrix(this, false); },
  getScreenCTM() { return matrix(this, true); },
  getTotalLength() { return outline(this)[0]; },
  getPointAtLength(d) { return new DOMPoint(...native.outline(this, +d) ?? outline(this)); },
  getComputedTextLength() { return this.getBBox().width; },
  getNumberOfChars() { return this.textContent.length; },
  createSVGPoint: () => new DOMPoint(), createSVGMatrix: () => new DOMMatrix(), createSVGRect: () => new DOMRect(),
  createSVGNumber: () => ({ value: 0 }), createSVGLength: () => new SVGLength(document.createElementNS('http://www.w3.org/2000/svg', 'rect'), 'x', '0'),
  createSVGTransform: () => new SVGTransform(), createSVGTransformFromMatrix: m => new SVGTransform(1, DOMMatrix.fromMatrix(m)),
};
