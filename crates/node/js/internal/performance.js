'use strict';
// User timing: marks, measures and their observers.
const { performance } = globalThis;
class PerformanceEntry {
  constructor(name, entryType, startTime, duration, detail) { Object.assign(this, { name, entryType, startTime, duration, detail }); }
  toJSON() { return { ...this }; }
}
class PerformanceMark extends PerformanceEntry { constructor(name, o) { super(`${name}`, 'mark', o?.startTime ?? performance.now(), 0, structuredClone(o?.detail ?? null)); } }
class PerformanceMeasure extends PerformanceEntry {}
let entries = [];
const observers = new Set();
function add(e) {
  entries.push(e);
  for (const o of observers) o._add(e);
  return e;
}
const list = (l) => ({ getEntries: () => l.slice(), getEntriesByName: (name, type) => l.filter((e) => e.name === name && (!type || e.entryType === type)), getEntriesByType: (type) => l.filter((e) => e.entryType === type) });
class PerformanceObserver {
  #cb; #types = []; #pending = [];
  static supportedEntryTypes = ['mark', 'measure'];
  constructor(cb) { this.#cb = cb; }
  observe({ entryTypes, type, buffered }) { this.#types = entryTypes ?? [...this.#types, type]; observers.add(this); if (buffered) for (const e of entries) this._add(e); }
  disconnect() { observers.delete(this); this.#pending = []; }
  takeRecords() { return this.#pending.splice(0); }
  _add(e) {
    if (!this.#types.includes(e.entryType)) return;
    if (this.#pending.push(e) === 1) setTimeout(() => { const l = this.#pending.splice(0); if (l.length) this.#cb(list(l), this); }, 0);
  }
}
// Pages have `performance.timing`; its names stand for times too.
const navigation = () => {
  const t = performance.timing;
  if (!t) return [];
  const o = { nextHopProtocol: '', initiatorType: 'navigation', type: 'navigate', redirectCount: 0, transferSize: 0, encodedBodySize: 0, decodedBodySize: 0, workerStart: 0, activationStart: 0 };
  for (const k in t) if (k !== 'navigationStart' && k !== 'domLoading') o[k] = t[k] && t[k] - t.navigationStart;
  return [Object.assign(new PerformanceEntry(globalThis.location?.href ?? '', 'navigation', 0, o.loadEventEnd), o)];
};
const time = (v, fallback) => {
  if (v === undefined) return fallback;
  if (typeof v === 'number') return v;
  const t = performance.timing;
  if (t && v in t) return t[v] && t[v] - t.navigationStart;
  const m = entries.findLast((e) => e.entryType === 'mark' && e.name === v);
  if (!m) throw new DOMException(`The "${v}" performance mark has not been set`, 'SyntaxError');
  return m.startTime;
};
const clear = (type) => (name) => { entries = entries.filter((e) => e.entryType !== type || (name !== undefined && e.name !== name)); };
const methods = {
  mark: (name, o) => add(new PerformanceMark(name, o)),
  measure(name, start, end) {
    let detail = null, duration;
    if (start !== null && typeof start === 'object') ({ start, end, duration, detail = null } = start);
    let e = time(end, undefined), s = time(start, undefined);
    if (e === undefined) e = s !== undefined && duration !== undefined ? s + duration : performance.now();
    s ??= duration !== undefined ? e - duration : 0;
    return add(new PerformanceMeasure(`${name}`, 'measure', s, e - s, detail));
  },
  clearMarks: clear('mark'), clearMeasures: clear('measure'),
  ...list([]),
  getEntries: () => [...navigation(), ...entries].sort((a, b) => a.startTime - b.startTime),
  getEntriesByName: (name, type) => list(methods.getEntries()).getEntriesByName(name, type),
  getEntriesByType: (type) => list(methods.getEntries()).getEntriesByType(type),
  timerify: (f) => f,
  eventLoopUtilization: () => ({ idle: 0, active: 0, utilization: 0 }),
  toJSON: () => ({ timeOrigin: performance.timeOrigin }),
};
module.exports = { PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceObserver, ...methods };
