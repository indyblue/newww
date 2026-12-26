// `FontFace` and `document.fonts`. Fonts of style sheets load when text needs them; the engine sees
// to that and calls `changed` when one has arrived.
const NAMES = {
  style: ['font-style', 'normal'], weight: ['font-weight', 'normal'], stretch: ['font-stretch', 'normal'], unicodeRange: ['unicode-range', 'U+0-10FFFF'],
  variant: ['font-variant', 'normal'], featureSettings: ['font-feature-settings', 'normal'], variationSettings: ['font-variation-settings', 'normal'],
  display: ['font-display', 'auto'], ascentOverride: ['ascent-override', 'normal'], descentOverride: ['descent-override', 'normal'],
  lineGapOverride: ['line-gap-override', 'normal'], sizeAdjust: ['size-adjust', '100%'],
};
const secret = {};
const plain = name => name.replace(/^(['"])(.*)\1$/, '$2').toLowerCase();

class FontFace {
  #family; #source; #values = {}; #loaded = Promise.withResolvers();
  // What the engine read from the rule: weights, slant, ranges and URLs.
  #facts; #id; #rule = false;
  constructor(family, source, descriptors = {}, token) {
    if (arguments.length < 2) throw new TypeError("Failed to construct 'FontFace': 2 arguments required");
    this.#loaded.promise.catch(() => {});
    for (const k in NAMES) this.#values[k] = String(descriptors?.[k] ?? NAMES[k][1]);
    this.#family = String(family);
    Object.defineProperty(this, '_status', { value: 'unloaded', writable: true });
    // Place among the rules of style sheets.
    Object.defineProperty(this, '_index', { value: -1, writable: true });
    Object.defineProperty(this, '_given', { value: this.#values });
    if (token === secret) {
      this.#rule = true;
      this.#facts = source;
      return;
    }
    const bytes = typeof source === 'object' && (source instanceof ArrayBuffer || ArrayBuffer.isView(source));
    this.#source = bytes ? 'url()' : String(source);
    this.#facts = native.parse(this.#css());
    if (!this.#facts) return this.#fail(new DOMException('The font could not be parsed.', 'SyntaxError'));
    if (bytes && !this.#take(source)) this.#fail(new DOMException('The bytes are no font.', 'SyntaxError'));
  }
  #css() {
    const family = /^['"]/.test(this.#family) ? this.#family : JSON.stringify(this.#family);
    return `@font-face{font-family:${family};src:${this.#source};${Object.keys(NAMES).filter(k => this.#values[k] !== NAMES[k][1]).map(k => `${NAMES[k][0]}:${this.#values[k]}`).join(';')}}`;
  }
  get family() { return this.#family; }
  get status() { if (this.#rule) fonts._sync(); return this._status; }
  get loaded() { return this.#loaded.promise; }
  get _facts() { return this.#facts; }
  #fail(e) { this._status = 'error'; this.#loaded.reject(e); fonts._settle(); }
  /** Registered fonts are used, so only what is in the set stays registered. */
  _use(on) {
    if (on && this.bytes && this.#id === undefined) this.#id = native.register(this.#css(), this.bytes);
    if (!on && this.#id !== undefined) { native.remove(this.#id); this.#id = undefined; }
  }
  #take(source) {
    const bytes = ArrayBuffer.isView(source) ? new Uint8Array(source.buffer, source.byteOffset, source.byteLength) : new Uint8Array(source);
    const id = native.register(this.#css(), bytes);
    if (id === undefined) return false;
    Object.defineProperty(this, 'bytes', { value: bytes });
    this.#id = id;
    if (!fonts.has(this)) this._use(false);
    this._status = 'loaded';
    this.#loaded.resolve(this);
    fonts._settle();
    return true;
  }
  /** For rules: what the engine says. */
  _become(status) {
    if (status === this._status) return;
    this._status = status;
    if (status === 'loaded') this.#loaded.resolve(this);
    if (status === 'error') this.#loaded.reject(new DOMException('A network error occurred.', 'NetworkError'));
  }
  load() {
    if (this._status !== 'unloaded') return this.#loaded.promise;
    if (this.#rule) {
      if (this._index >= 0) { native.want(this._index); fonts._sync(); }
      return this.#loaded.promise;
    }
    this._status = 'loading';
    (async () => {
      for (const url of this.#facts[6]) {
        try { if (this.#take(await (await fetch(new URL(url, document.baseURI))).arrayBuffer())) return; } catch {}
      }
      this.#fail(new DOMException('A network error occurred.', 'NetworkError'));
    })();
    return this.#loaded.promise;
  }
}
for (const k in NAMES) {
  const values = new WeakMap;
  Object.defineProperty(FontFace.prototype, k, {
    get() { return values.get(this) ?? this._given?.[k]; },
    set(v) { values.set(this, String(v)); }, enumerable: true, configurable: true,
  });
}

class FontFaceSetLoadEvent extends Event {
  constructor(type, init) { super(type, init); this.fontfaces = Object.freeze([...init?.fontfaces ?? []]); }
}
class FontFaceSet extends EventTarget {
  #own = new Set; #rules = new Map; #ready = Promise.withResolvers(); #settled = false; #busy = false; #news = new Set;
  onloading = null; onloadingdone = null; onloadingerror = null;
  constructor(token) {
    if (token !== secret) throw new TypeError('Illegal constructor');
    super();
    const first = () => requestAnimationFrame(() => { this.#settled = true; this._settle(); });
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', first, { once: true });
    else first();
  }
  /** Takes over what the style sheets say now. */
  _sync() {
    const seen = new Map;
    native.faces().forEach(([status, family, ...facts], i) => {
      let key = JSON.stringify([family, facts]);
      while (seen.has(key)) key += ' ';
      let face = this.#rules.get(key);
      if (!face) {
        const given = {}, d = facts[4];
        for (const k in NAMES) for (let i = 0; i < d.length; i += 2) if (d[i] === NAMES[k][0]) given[k] = d[i + 1];
        face = new FontFace(family, [family, ...facts], given, secret);
      }
      face._index = i;
      if (status !== face._status) this.#news.add(face);
      face._become(status);
      seen.set(key, face);
    });
    for (const [key, face] of this.#rules) if (!seen.has(key)) face._index = -1;
    this.#rules = seen;
    const busy = this.#all().some(f => f._status === 'loading');
    if (busy && !this.#busy) {
      this.#busy = true;
      if (this.#ready.done) this.#ready = Promise.withResolvers();
      queueMicrotask(() => this.#tell('loading', []));
    }
    return busy;
  }
  #tell(type, fontfaces) {
    const e = new FontFaceSetLoadEvent(type, { fontfaces });
    this.dispatchEvent(e);
    this[`on${type}`]?.(e);
  }
  _settle() {
    if (this._sync() || !this.#settled) return;
    if (this.#busy) {
      this.#busy = false;
      const news = [...this.#news];
      this.#news.clear();
      this.#tell('loadingdone', news.filter(f => f._status === 'loaded'));
      const bad = news.filter(f => f._status === 'error');
      if (bad.length) this.#tell('loadingerror', bad);
    }
    this.#ready.done = true;
    this.#ready.resolve(this);
  }
  get ready() { this._sync(); return this.#ready.promise; }
  get status() { return this._sync() ? 'loading' : 'loaded'; }
  get size() { this._sync(); return this.#rules.size + this.#own.size; }
  has(face) { return this.#own.has(face) || [...this.#rules.values()].includes(face); }
  add(face) {
    if (!(face instanceof FontFace)) throw new TypeError("Failed to execute 'add' on 'FontFaceSet': parameter 1 is not of type 'FontFace'.");
    if (face._index >= 0) throw new DOMException('Cannot add a CSS-connected FontFace.', 'InvalidModificationError');
    this.#own.add(face);
    face._use(true);
    return this;
  }
  delete(face) { const was = this.#own.delete(face); if (was) face._use(false); return was; }
  clear() { for (const f of [...this.#own]) this.delete(f); }
  #all() { return [...this.#rules.values(), ...this.#own]; }
  values() { this._sync(); return this.#all()[Symbol.iterator](); }
  keys() { return this.values(); }
  *entries() { for (const f of this.keys()) yield [f, f]; }
  [Symbol.iterator]() { return this.values(); }
  forEach(f, self) { for (const x of this.keys()) f.call(self, x, x, this); }
  #matching(font, text) {
    const wanted = native.font(String(font));
    if (!wanted) throw new DOMException(`Could not resolve '${font}' as a font.`, 'SyntaxError');
    const [weight, slanted, ...families] = wanted;
    this._sync();
    const out = [];
    for (const name of families) {
      const all = this.#all().filter(f => f._facts && plain(f.family) === plain(name));
      const away = f => { const [, a, b, s] = f._facts; return (s !== slanted) * 1e4 + Math.max(a - weight, weight - b, 0); };
      const best = Math.min(...all.map(away));
      const covers = r => !r.length || [...text].some(c => { const n = c.codePointAt(0); for (let i = 0; i < r.length; i += 2) if (n >= r[i] && n <= r[i + 1]) return true; });
      out.push(...all.filter(f => away(f) === best && covers(f._facts[4])));
    }
    return out;
  }
  async load(font, text = ' ') { return Promise.all(this.#matching(font, text).map(f => f.load())); }
  check(font, text = ' ') { return this.#matching(font, text).every(f => f._status === 'loaded'); }
}
const fonts = new FontFaceSet(secret);
return { FontFace, FontFaceSet, FontFaceSetLoadEvent, fonts, changed: () => fonts._settle() };
