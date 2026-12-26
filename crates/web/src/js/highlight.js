// The CSS Custom Highlight API: ranges that `::highlight(name)` styles. Rust gets all of them
// after changes and finds out where they are when it paints.
let waiting = false;
const live = r => {
  if (r instanceof Range) return r;
  const range = new Range();
  try {
    range.setStart(r.startContainer, r.startOffset);
    range.setEnd(r.endContainer, r.endOffset);
  } catch {} // Its nodes have changed since; it shows nothing.
  return range;
};
function changed() {
  if (waiting) return;
  waiting = true;
  queueMicrotask(() => {
    waiting = false;
    const all = [...registry].sort(([, a], [, b]) => a.priority - b.priority);
    native.set(all.map(([name, h]) => [name, ...[...h].map(live)]));
  });
}
/** A range that does not follow changes of the tree. */
class StaticRange {
  constructor(init) {
    for (const k of ['startContainer', 'startOffset', 'endContainer', 'endOffset']) {
      const value = init?.[k];
      if (k.endsWith('Offset') ? value === undefined : !(value instanceof Node)) throw new TypeError(`${k} is required`);
      if (value.nodeType === Node.DOCUMENT_TYPE_NODE || value.nodeType === Node.ATTRIBUTE_NODE) throw new DOMException('This node cannot contain a range.', 'InvalidNodeTypeError');
      Object.defineProperty(this, k, { value: typeof value === 'object' ? value : value >>> 0, enumerable: true, configurable: true });
    }
  }
  get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
}

/** Methods of a `Set` or `Map` that change something. */
const mutable = Base => class extends Base {
  clear() {
    super.clear();
    changed();
  }
  delete(key) {
    const had = super.delete(key);
    changed();
    return had;
  }
};

class Highlight extends mutable(Set) {
  #priority = 0;
  type = 'highlight';
  constructor(...ranges) {
    super();
    for (const r of ranges) this.add(r);
  }
  add(range) {
    if (!(range instanceof Range || range instanceof StaticRange)) throw new TypeError("parameter 1 is not of type 'AbstractRange'.");
    super.add(range);
    changed();
    return this;
  }
  get priority() { return this.#priority; }
  set priority(n) {
    this.#priority = n | 0;
    changed();
  }
}
class HighlightRegistry extends mutable(Map) {
  set(name, highlight) {
    if (!(highlight instanceof Highlight)) throw new TypeError("parameter 2 is not of type 'Highlight'.");
    super.set(String(name), highlight);
    changed();
    return this;
  }
}
const registry = new HighlightRegistry();
return { StaticRange, Highlight, HighlightRegistry, highlights: () => registry };
