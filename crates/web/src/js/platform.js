// Small platform APIs: `navigator.locks`,
// `navigator.permissions`, `navigator.sendBeacon`.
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


// Servers rarely say, so it is when the page came.
const lastModified = () => {
  const d = new Date(performance.timeOrigin), two = n => String(n).padStart(2, '0');
  return `${[d.getMonth() + 1, d.getDate(), d.getFullYear()].map(two).join('/')} ${[d.getHours(), d.getMinutes(), d.getSeconds()].map(two).join(':')}`;
};

return { lastModified, timing, navigation: () => ({ type: 0, redirectCount: 0 }), sendBeacon, permissions: () => permissions, locks: () => locks, PermissionStatus };
