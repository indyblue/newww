// DOMPoint, DOMMatrix and DOMQuad.
const num = v => v === undefined ? 0 : +v;
const NAMES = [];
for (let c = 1; c <= 4; c++) for (let r = 1; r <= 4; r++) NAMES.push('m' + c + r);
const FLAT = { a: 'm11', b: 'm12', c: 'm21', d: 'm22', e: 'm41', f: 'm42' };
const IDENTITY = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const is2D = m => !m[2] && !m[3] && !m[6] && !m[7] && !m[8] && !m[9] && m[10] === 1 && m[11] === 0 && !m[14] && m[15] === 1;

class DOMPointReadOnly {
  #v;
  constructor(x, y, z, w) { this.#v = [num(x), num(y), num(z), w === undefined ? 1 : +w]; }
  static fromPoint(p = {}) { return new this(p.x, p.y, p.z, p.w); }
  get x() { return this.#v[0]; }
  get y() { return this.#v[1]; }
  get z() { return this.#v[2]; }
  get w() { return this.#v[3]; }
  static set(p, i, v) { p.#v[i] = +v; }
  matrixTransform(m) { return DOMMatrixReadOnly.fromMatrix(m).transformPoint(this); }
  toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
}
const setPoint = DOMPointReadOnly.set;
delete DOMPointReadOnly.set;
class DOMPoint extends DOMPointReadOnly {
  get x() { return super.x; }
  set x(v) { setPoint(this, 0, v); }
  get y() { return super.y; }
  set y(v) { setPoint(this, 1, v); }
  get z() { return super.z; }
  set z(v) { setPoint(this, 2, v); }
  get w() { return super.w; }
  set w(v) { setPoint(this, 3, v); }
}

// Columns, as in `matrix3d()`. a * b applies b first.
function multiply(a, b) {
  const r = new Array(16);
  for (let c = 0; c < 4; c++) for (let i = 0; i < 4; i++) {
    let s = 0;
    for (let k = 0; k < 4; k++) s += a[k * 4 + i] * b[c * 4 + k];
    r[c * 4 + i] = s;
  }
  return r;
}
function invert(m) {
  // Gauss-Jordan on rows of the transposed matrix, which gives the transposed inverse.
  const a = [0, 1, 2, 3].map(r => [...m.slice(r * 4, r * 4 + 4), ...[0, 1, 2, 3].map(c => +(c === r))]);
  for (let c = 0; c < 4; c++) {
    let p = c;
    for (let r = c + 1; r < 4; r++) if (Math.abs(a[r][c]) > Math.abs(a[p][c])) p = r;
    if (!a[p][c]) return null;
    [a[c], a[p]] = [a[p], a[c]];
    const d = a[c][c];
    a[c] = a[c].map(v => v / d);
    for (let r = 0; r < 4; r++) if (r !== c && a[r][c]) { const k = a[r][c]; a[r] = a[r].map((v, i) => v - k * a[c][i]); }
  }
  return a.flatMap(r => r.slice(4)).map(v => v || 0);
}
const translation = (x, y, z) => { const m = [...IDENTITY]; m[12] = x; m[13] = y; m[14] = z; return m; };
function rotation(x, y, z, angle) {
  const l = Math.hypot(x, y, z);
  if (!l) return [...IDENTITY];
  x /= l; y /= l; z /= l;
  const s = Math.sin(angle * Math.PI / 180), c = Math.cos(angle * Math.PI / 180), t = 1 - c;
  return [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0, t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0, t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0, 0, 0, 0, 1];
}
const UNITS = { '': 1, px: 1, deg: 1, rad: 180 / Math.PI, grad: 0.9, turn: 360, '%': 0.01, in: 96, cm: 96 / 2.54, mm: 9.6 / 2.54, pt: 4 / 3, pc: 16 };
const flat = (a, b, c, d, e, f) => [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1];
const skew = (x, y) => flat(1, Math.tan(y * Math.PI / 180), Math.tan(x * Math.PI / 180), 1, 0, 0);
const scaling = (x, y, z) => { const m = flat(x, 0, 0, y, 0, 0); m[10] = z; return m; };
const CSS = {
  matrix: flat, matrix3d: (...n) => n,
  translate: (x, y = 0) => translation(x, y, 0), translatex: x => translation(x, 0, 0), translatey: y => translation(0, y, 0), translatez: z => translation(0, 0, z), translate3d: translation,
  scale: (x, y = x) => scaling(x, y, 1), scalex: x => scaling(x, 1, 1), scaley: y => scaling(1, y, 1), scalez: z => scaling(1, 1, z), scale3d: scaling,
  rotate: a => rotation(0, 0, 1, a), rotatez: a => rotation(0, 0, 1, a), rotatex: a => rotation(1, 0, 0, a), rotatey: a => rotation(0, 1, 0, a), rotate3d: rotation,
  skew: (x, y = 0) => skew(x, y), skewx: x => skew(x, 0), skewy: y => skew(0, y),
  perspective: d => { const m = [...IDENTITY]; if (d) m[11] = -1 / d; return m; },
};
function parseCss(v) {
  const bad = () => { throw new DOMException(`Failed to parse '${v}'.`, 'SyntaxError'); };
  let m = IDENTITY;
  const rest = v.replace(/\s*([a-z0-9]+)\(([^()]*)\)\s*/gi, (_, name, args) => {
    name = name.toLowerCase();
    if (!Object.hasOwn(CSS, name)) bad();
    const list = args.split(',').map(s => {
      const p = /^\s*([-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?)([a-z%]*)\s*$/i.exec(s);
      const unit = p?.[2].toLowerCase();
      return p && Object.hasOwn(UNITS, unit) && !(unit === '%' && name[0] !== 's') ? p[1] * UNITS[unit] : bad();
    });
    m = multiply(m, CSS[name](...list));
    return '';
  });
  if (rest) bad();
  return [[...m], is2D(m)];
}
function parse(v) {
  if (typeof v === 'string') {
    if (v === '' || v === 'none') return [[...IDENTITY], true];
    return parseCss(v);
  }
  const n = Array.from(v, Number);
  if (n.length === 6) return [[n[0], n[1], 0, 0, n[2], n[3], 0, 0, 0, 0, 1, 0, n[4], n[5], 0, 1], true];
  if (n.length === 16) return [n, false];
  throw new TypeError('A matrix needs 6 or 16 numbers.');
}
class DOMMatrixReadOnly {
  #m; #flat;
  constructor(init) { [this.#m, this.#flat] = init === undefined ? [[...IDENTITY], true] : parse(init); }
  static fromMatrix(o = {}) {
    const r = new this();
    if (typeof o === 'object' && o !== null && #m in o) { r.#m = [...o.#m]; r.#flat = o.#flat; return r; }
    o ??= {};
    for (const k in FLAT) if (o[k] !== undefined) r.#m[NAMES.indexOf(FLAT[k])] = +o[k];
    NAMES.forEach((k, i) => { if (o[k] !== undefined) r.#m[i] = +o[k]; });
    r.#flat = o.is2D ?? is2D(r.#m);
    return r;
  }
  static fromFloat32Array(a) { return new this(a); }
  static fromFloat64Array(a) { return new this(a); }
  static access = [o => o.#m, (o, m, flat) => { o.#m = m; o.#flat &&= flat ?? is2D(m); return o; }];
  get is2D() { return this.#flat; }
  get isIdentity() { return this.#m.every((v, i) => v === IDENTITY[i]); }
  multiply(o) { return DOMMatrix.fromMatrix(this).multiplySelf(o); }
  translate(x, y, z) { return DOMMatrix.fromMatrix(this).translateSelf(x, y, z); }
  scale(...a) { return DOMMatrix.fromMatrix(this).scaleSelf(...a); }
  scaleNonUniform(x, y) { return DOMMatrix.fromMatrix(this).scaleSelf(x, y); }
  scale3d(...a) { return DOMMatrix.fromMatrix(this).scale3dSelf(...a); }
  rotate(...a) { return DOMMatrix.fromMatrix(this).rotateSelf(...a); }
  rotateFromVector(x, y) { return DOMMatrix.fromMatrix(this).rotateFromVectorSelf(x, y); }
  rotateAxisAngle(...a) { return DOMMatrix.fromMatrix(this).rotateAxisAngleSelf(...a); }
  skewX(a) { return DOMMatrix.fromMatrix(this).skewXSelf(a); }
  skewY(a) { return DOMMatrix.fromMatrix(this).skewYSelf(a); }
  flipX() { return this.multiply(new DOMMatrix([-1, 0, 0, 1, 0, 0])); }
  flipY() { return this.multiply(new DOMMatrix([1, 0, 0, -1, 0, 0])); }
  inverse() { return DOMMatrix.fromMatrix(this).invertSelf(); }
  transformPoint(p = {}) {
    const m = this.#m, v = [num(p.x), num(p.y), num(p.z), p.w === undefined ? 1 : +p.w];
    return new DOMPoint(...[0, 1, 2, 3].map(i => m[i] * v[0] + m[4 + i] * v[1] + m[8 + i] * v[2] + m[12 + i] * v[3]));
  }
  toFloat32Array() { return new Float32Array(this.#m); }
  toFloat64Array() { return new Float64Array(this.#m); }
  toJSON() { const o = {}; for (const k in FLAT) o[k] = this[k]; for (const k of NAMES) o[k] = this[k]; return { ...o, is2D: this.is2D, isIdentity: this.isIdentity }; }
  toString() {
    if (!this.#m.every(Number.isFinite)) throw new DOMException('The matrix has values that are not finite.', 'InvalidStateError');
    return this.#flat ? `matrix(${Object.keys(FLAT).map(k => this[k]).join(', ')})` : `matrix3d(${this.#m.join(', ')})`;
  }
}
const [get, set] = DOMMatrixReadOnly.access;
delete DOMMatrixReadOnly.access;
class DOMMatrix extends DOMMatrixReadOnly {
  multiplySelf(o) { return set(this, multiply(get(this), get(DOMMatrixReadOnly.fromMatrix(o)))); }
  preMultiplySelf(o) { return set(this, multiply(get(DOMMatrixReadOnly.fromMatrix(o)), get(this))); }
  translateSelf(x, y, z) { return set(this, multiply(get(this), translation(num(x), num(y), num(z)))); }
  scaleSelf(x = 1, y = x, z = 1, ox = 0, oy = 0, oz = 0) {
    const m = [...IDENTITY]; m[0] = +x; m[5] = +y; m[10] = +z;
    return set(this, multiply(multiply(multiply(get(this), translation(+ox, +oy, +oz)), m), translation(-ox, -oy, -oz)));
  }
  scale3dSelf(k = 1, ...o) { return this.scaleSelf(k, k, k, ...o); }
  rotateSelf(x = 0, y, z) {
    if (y === undefined && z === undefined) [x, y, z] = [0, 0, x];
    return set(this, multiply(multiply(multiply(get(this), rotation(0, 0, 1, num(z))), rotation(0, 1, 0, num(y))), rotation(1, 0, 0, +x)));
  }
  rotateFromVectorSelf(x = 0, y = 0) { return this.rotateSelf(Math.atan2(y, x) * 180 / Math.PI); }
  rotateAxisAngleSelf(x = 0, y = 0, z = 0, angle = 0) { return set(this, multiply(get(this), rotation(+x, +y, +z, +angle))); }
  skewXSelf(a = 0) { return this.multiplySelf({ c: Math.tan(a * Math.PI / 180) }); }
  skewYSelf(a = 0) { return this.multiplySelf({ b: Math.tan(a * Math.PI / 180) }); }
  invertSelf() { const m = invert(get(this)); return set(this, m ?? new Array(16).fill(NaN), !!m && undefined); }
  setMatrixValue(s) { const [m, flat] = parse(String(s)); return set(this, m, flat); }
}
const define = (key, i) => {
  const d = { configurable: true, enumerable: true, get() { return get(this)[i]; } };
  Object.defineProperty(DOMMatrixReadOnly.prototype, key, d);
  Object.defineProperty(DOMMatrix.prototype, key, { ...d, set(v) { const m = get(this); m[i] = +v; set(this, m); } });
};
NAMES.forEach(define);
for (const k in FLAT) define(k, NAMES.indexOf(FLAT[k]));

class DOMQuad {
  constructor(a, b, c, d) { [this.p1, this.p2, this.p3, this.p4] = [a, b, c, d].map(p => DOMPoint.fromPoint(p)); }
  static fromRect({ x = 0, y = 0, width = 0, height = 0 } = {}) { return new DOMQuad({ x, y }, { x: x + width, y }, { x: x + width, y: y + height }, { x, y: y + height }); }
  static fromQuad(q = {}) { return new DOMQuad(q.p1, q.p2, q.p3, q.p4); }
  getBounds() {
    const p = [this.p1, this.p2, this.p3, this.p4], xs = p.map(p => p.x), ys = p.map(p => p.y), x = Math.min(...xs), y = Math.min(...ys);
    return new DOMRect(x, y, Math.max(...xs) - x, Math.max(...ys) - y);
  }
  toJSON() { return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
}
return { DOMPointReadOnly, DOMPoint, DOMMatrixReadOnly, DOMMatrix, WebKitCSSMatrix: DOMMatrix, SVGMatrix: DOMMatrix, SVGPoint: DOMPoint, DOMQuad };
