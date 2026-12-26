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
return { startViewTransition, sendBeacon, permissions: () => permissions, locks: () => locks, ViewTransition, PermissionStatus };
