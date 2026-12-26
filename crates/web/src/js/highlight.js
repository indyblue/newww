// The CSS Custom Highlight API: ranges that `::highlight(name)` styles. Rust gets all of them
// after changes and finds out where they are when it paints.
let waiting = false;
function changed() {
  if (waiting) return;
  waiting = true;
  queueMicrotask(() => {
    waiting = false;
    const all = [...registry].sort(([, a], [, b]) => a.priority - b.priority);
    native.set(all.map(([name, h]) => [name, ...h]));
  });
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
    if (!(range instanceof Range)) throw new TypeError("parameter 1 is not of type 'AbstractRange'.");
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
return { Highlight, HighlightRegistry, highlights: () => registry };
