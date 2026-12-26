// Small platform APIs: view transitions without the animation, `navigator.locks`,
// `navigator.permissions`, `navigator.sendBeacon`.
class ViewTransition {
  constructor(update, types) {
    this.types = new Set(types);
    this.updateCallbackDone = Promise.resolve().then(update).then(() => {});
    this.ready = this.updateCallbackDone.then(() => {});
    this.finished = this.updateCallbackDone.then(() => new Promise(r => requestAnimationFrame(() => r())));
    // Whoever waits for one of them hears about an error; nobody has to wait for all.
    for (const p of [this.ready, this.finished]) p.catch(() => {});
  }
  skipTransition() {}
}
function startViewTransition(arg) {
  const update = typeof arg === 'function' ? arg : arg?.update ?? (() => {});
  return new ViewTransition(update, typeof arg === 'function' ? [] : arg?.types ?? []);
}

function sendBeacon(url, data) {
  const type = data instanceof Blob ? data.type : undefined;
  fetch(url, { method: 'POST', body: data ?? undefined, keepalive: true, ...type ? { headers: { 'content-type': type } } : {} }).catch(() => {});
  return true;
}

class PermissionStatus extends EventTarget {
  constructor(name, state) { super(); this.name = name; this.state = state; this.onchange = null; }
}
const permissions = {
  async query(d) {
    if (!d?.name) throw new TypeError("Failed to execute 'query' on 'Permissions': a name is required");
    const granted = ['clipboard-read', 'clipboard-write', 'notifications', 'persistent-storage'];
    return new PermissionStatus(d.name, granted.includes(d.name) ? 'granted' : 'denied');
  },
};

// Locks of this window; other windows have their own.
class Lock { constructor(name, mode) { this.name = name; this.mode = mode; } }
const queues = new Map(); // name -> { held: Lock[], waiting: [] }
function grant(name) {
  const q = queues.get(name);
  while (q.waiting.length) {
    const next = q.waiting[0];
    if (q.held.length && (next.lock.mode === 'exclusive' || q.held[0].mode === 'exclusive')) return;
    q.waiting.shift();
    q.held.push(next.lock);
    next.go();
  }
  if (!q.held.length) queues.delete(name);
}
const locks = {
  async request(name, options, callback) {
    if (typeof options === 'function') [options, callback] = [{}, options];
    if (typeof callback !== 'function') throw new TypeError('A callback is required');
    const { mode = 'exclusive', ifAvailable = false, steal = false, signal } = options ?? {};
    signal?.throwIfAborted();
    name = String(name);
    if (!queues.has(name)) queues.set(name, { held: [], waiting: [] });
    const q = queues.get(name), lock = new Lock(name, mode);
    if (steal) q.held = [];
    const free = !q.waiting.length && (!q.held.length || mode === 'shared' && q.held[0].mode === 'shared');
    if (ifAvailable && !free) return callback(null);
    await new Promise((go, no) => {
      const entry = { lock, go };
      q.waiting.push(entry);
      signal?.addEventListener('abort', () => {
        const i = q.waiting.indexOf(entry);
        if (i >= 0) { q.waiting.splice(i, 1); no(signal.reason); grant(name); }
      });
      grant(name);
    });
    try { return await callback(lock); } finally {
      q.held = q.held.filter(l => l !== lock);
      if (queues.get(name) === q) grant(name);
    }
  },
  async query() {
    const all = k => [...queues.values()].flatMap(q => q[k]).map(l => ({ name: (l.lock ?? l).name, mode: (l.lock ?? l).mode, clientId: '' }));
    return { held: all('held'), pending: all('waiting') };
  },
};
// `performance.timing`, and what `performance.getEntriesByType('navigation')` is made from.
const timing = () => {
  const [interactive, contentStart, contentEnd, complete, loadStart, loadEnd] = native.loadTimes();
  const at = t => t === undefined ? 0 : Math.round(performance.timeOrigin + t), start = at(0), t = {};
  for (const n of ['navigationStart', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'requestStart', 'responseStart', 'responseEnd', 'domLoading']) t[n] = start;
  for (const n of ['unloadEventStart', 'unloadEventEnd', 'redirectStart', 'redirectEnd', 'secureConnectionStart']) t[n] = 0;
  return { ...t, domInteractive: at(interactive), domContentLoadedEventStart: at(contentStart), domContentLoadedEventEnd: at(contentEnd), domComplete: at(complete), loadEventStart: at(loadStart), loadEventEnd: at(loadEnd) };
};

// Media never loads, so tracks have no cues and nothing is buffered.
class TextTrack extends EventTarget {
  mode = 'disabled'; cues = null; activeCues = null; oncuechange = null;
  constructor(kind = 'subtitles', label = '', language = '') { super(); Object.assign(this, { kind, label, language, id: '' }); }
  addCue(cue) { (this.cues ??= []).push(cue); }
  removeCue(cue) { this.cues = this.cues?.filter(c => c !== cue) ?? null; }
}
const tracks = new WeakMap();
const of = (el, make) => { if (!tracks.has(el)) tracks.set(el, make()); return tracks.get(el); };
class TextTrackList extends EventTarget {
  #el; #added = [];
  static make(el) { const l = new this(); l.#el = el; return l; }
  add(t) { this.#added.push(t); return t; }
  get #all() { return [...[...this.#el.querySelectorAll('track')].map(t => t.track), ...this.#added]; }
  get length() { return this.#all.length; }
  static at(l, i) { return #el in l ? l.#all[i] : undefined; }
  getTrackById(id) { return this.#all.find(t => t.id === id) ?? null; }
}
TextTrackList.prototype[Symbol.iterator] = Array.prototype.values;
// Pages read the list by index.
Object.setPrototypeOf(TextTrackList.prototype, new Proxy(EventTarget.prototype, { get(t, k, r) { return typeof k === 'string' && /^\d+$/.test(k) ? TextTrackList.at(r, k) : Reflect.get(t, k, r); } }));
class TimeRanges {
  length = 0;
  start() { throw new DOMException('There is no such range.', 'IndexSizeError'); }
  end() { this.start(); }
}
const media = {
  track() { return of(this, () => new TextTrack(this.kind || 'subtitles', this.label, this.srclang)); },
  textTracks() { return of(this, () => TextTrackList.make(this)); },
  addTextTrack(kind, label, language) { return this.textTracks.add(new TextTrack(kind, label, language)); },
  buffered: () => new TimeRanges(), played: () => new TimeRanges(), seekable: () => new TimeRanges(),
};

return { ...media, TextTrack, TextTrackList, TimeRanges, timing, navigation: () => ({ type: 0, redirectCount: 0 }), startViewTransition, sendBeacon, permissions: () => permissions, locks: () => locks, ViewTransition, PermissionStatus };
