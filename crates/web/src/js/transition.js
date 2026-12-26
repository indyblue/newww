// View transitions. Their pseudo-elements are real elements below the root while one runs: a
// `nw-transition` with a `nw-transition-group` for each name, in it a `nw-transition-pair` with a
// canvas for the old and one for the new picture. The style engine lets selectors with
// `::view-transition…` find them.
const PATIENCE = 4000; // milliseconds for the callback
const error = (name, message) => new DOMException(message, name);
const frame = () => new Promise(r => requestAnimationFrame(() => r()));
let current = null;

const make = (tag, part, name, classes) => {
  const e = document.createElement(tag);
  if (part) e.setAttribute('nw-part', part);
  if (name) e.setAttribute('name', name);
  if (classes) e.className = classes;
  return e;
};
/** What has a name now: name -> { e, classes, rect, root } */
function named() {
  const out = new Map;
  for (const [e, name, classes, x, y, w, h, root] of native.named()) {
    if (out.has(name)) throw error('InvalidStateError', `Two elements have the view-transition-name "${name}".`);
    out.set(name, { e, classes, rect: [x, y, w, h], root });
  }
  return out;
}
class Stage {
  top = make('nw-transition'); groups = new Map;
  /** Adds pictures of what has a name now, as the old or the new state. */
  take(state) {
    const all = named(), elements = [...all.values()].map(v => v.e);
    const pictures = [...all].map(([name, v]) => [name, v, native.picture(v.e, ...v.rect, [...elements, this.top])]);
    for (const [name, { classes, rect: [x, y, w, h], root }, bitmap] of pictures) {
      if (root) this.top.setAttribute('filled', '');
      let g = this.groups.get(name);
      const place = from => {
        for (const [k, v] of Object.entries({ w: w + 'px', h: h + 'px', t: `translate(${x}px, ${y}px)` })) g.style.setProperty(`--nw-${from}${k}`, v);
      };
      if (!g) {
        this.groups.set(name, g = make('nw-transition-group', 'group', name, classes));
        g.append(make('nw-transition-pair', 'image-pair', name, classes));
        this.top.append(g);
        place('from-');
      }
      g.className = classes;
      place('');
      const canvas = make('canvas', state, name, classes);
      canvas.getContext('bitmaprenderer').transferFromImageBitmap(bitmap);
      g.firstChild.append(canvas);
    }
    return elements;
  }
}
class ViewTransition {
  #done = Promise.withResolvers(); #ready = Promise.withResolvers(); #finished = Promise.withResolvers();
  #stage = null; #skipped = false; #update;
  constructor(update, types) {
    this.types = new Set(types);
    this.#update = update;
    // Whoever waits for one of them hears about an error; nobody has to wait for all.
    for (const p of [this.#done, this.#ready, this.#finished]) p.promise.catch(() => {});
    current?.skipTransition();
    current = this;
    this.#run().catch(e => this.#skip(e));
  }
  get updateCallbackDone() { return this.#done.promise; }
  get ready() { return this.#ready.promise; }
  get finished() { return this.#finished.promise; }
  skipTransition() { this.#skip(error('AbortError', 'The transition was skipped.')); }

  /** Ends it, wherever it is. The callback runs in any case. */
  #skip(reason) {
    if (this.#skipped) return;
    this.#skipped = true;
    this.#stage?.top.remove();
    if (current === this) { current = null; native.hide([]); }
    this.#call();
    this.#ready.reject(reason);
    this.#done.promise.then(this.#finished.resolve, this.#finished.reject);
  }
  #call() {
    const update = this.#update;
    this.#update = null;
    if (update) Promise.resolve().then(update).then(() => this.#done.resolve(), this.#done.reject);
  }
  async #run() {
    if (document.visibilityState === 'hidden') throw error('InvalidStateError', 'The page is hidden.');
    await frame();
    if (this.#skipped) return;
    const stage = this.#stage = new Stage;
    const { top } = stage, root = document.documentElement;
    stage.take('old');
    top.setAttribute('still', '');
    root.append(top);
    native.raise(top);
    this.#call();
    const late = setTimeout(() => this.#skip(error('TimeoutError', 'The callback took too long.')), PATIENCE);
    try { await this.#done.promise; } finally { clearTimeout(late); }
    if (this.#skipped) return;
    native.hide(stage.take('new').filter(e => e !== root));
    // The callback may have replaced everything.
    if (!top.isConnected) { document.documentElement.append(top); native.raise(top); }
    top.removeAttribute('still');
    this.#ready.resolve();
    do await frame(); while (!this.#skipped && top.getAnimations({ subtree: true }).some(a => a.playState !== 'finished' && a.playState !== 'idle'));
    if (this.#skipped) return;
    this.#skipped = true;
    top.remove();
    if (current === this) { current = null; native.hide([]); }
    this.#finished.resolve();
  }
}
function startViewTransition(arg) {
  const options = typeof arg === 'function' ? { update: arg } : arg ?? {};
  return new ViewTransition(options.update ?? (() => {}), options.types ?? []);
}
return { ViewTransition, startViewTransition };
