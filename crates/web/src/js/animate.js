// The Web Animations API. Timing lives here; the style engine mixes the keyframes.
const handler = Symbol('handler');
const active = new Set(); // animations that need every frame
const onElement = new WeakMap(); // element -> animations in effect
let nextId = 1, time = null;
/** Stands still until the next frame. */
const now = () => time ??= (native.requestFrame(), performance.now());
const abort = () => new DOMException('The user aborted a request.', 'AbortError');
const kebab = p => p === 'cssOffset' ? 'offset' : p === 'cssFloat' ? 'float' : p.startsWith('--') ? p : p.replace(/^(webkit|moz|ms)(?=[A-Z])/, '-$1').replace(/[A-Z]/g, c => '-' + c.toLowerCase());
const special = new Set(['offset', 'easing', 'composite']);

function readKeyframes(input) {
  if (input == null) return [];
  if (typeof input !== 'object') throw new TypeError('Keyframes must be an array or an object');
  let frames;
  if (typeof input[Symbol.iterator] === 'function') {
    frames = [...input].map(f => ({ ...f, offset: f?.offset ?? null, easing: f?.easing ?? 'linear', composite: f?.composite ?? 'auto' }));
  } else {
    const list = v => Array.isArray(v) ? v : [v], by = new Map();
    for (const p of Object.keys(input)) {
      if (special.has(p)) continue;
      const values = list(input[p]);
      values.forEach((v, i) => {
        const at = values.length === 1 ? 1 : i / (values.length - 1);
        if (!by.has(at)) by.set(at, {});
        by.get(at)[p] = v;
      });
    }
    frames = [...by].sort((a, b) => a[0] - b[0]).map(([computed, f]) => ({ offset: null, computed, ...f, easing: 'linear', composite: 'auto' }));
    const offsets = input.offset === undefined ? [] : list(input.offset);
    frames.forEach((f, i) => {
      if (offsets[i] != null) f.offset = offsets[i];
      for (const p of ['easing', 'composite']) {
        const values = input[p] === undefined ? [] : list(input[p]);
        if (values.length) f[p] = values[i % values.length];
      }
    });
    if (frames.length === 1) frames[0].offset ??= 1;
  }
  // Frames without an offset are spread between those with one.
  const at = frames.map(f => f.offset === null ? null : Number(f.offset));
  let last = 0;
  for (const o of at) if (o !== null && (!(o >= last && o <= 1) || (last = o, false))) throw new TypeError('Offsets must be sorted and between 0 and 1');
  if (at.length) {
    if (at.length > 1) at[0] ??= 0;
    at[at.length - 1] ??= 1;
  }
  for (let i = 1; i < at.length; i++) {
    if (at[i] !== null) continue;
    let end = i;
    while (at[end] === null) end++;
    for (let k = i, from = at[i - 1]; k < end; k++) at[k] = from + (at[end] - from) * (k - i + 1) / (end - i + 1);
  }
  return frames.map(({ computed, ...f }, i) => ({ ...f, computedOffset: at[i] }));
}
const readTiming = o => typeof o === 'number' ? { duration: o } : { ...o };
const defaults = { delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' };
function checkTiming(t) {
  const { duration, iterations } = t;
  if (duration !== 'auto' && !(Number(duration) >= 0)) throw new TypeError(`duration must be a non-negative number or auto: ${duration}`);
  if (!(Number(iterations) >= 0)) throw new TypeError(`iterations must be a non-negative number: ${iterations}`);
  return t;
}

class AnimationEffect {}
class KeyframeEffect extends AnimationEffect {
  #timing; #frames; _animation = null;
  constructor(target, keyframes, options) {
    super();
    if (target instanceof KeyframeEffect) [target, keyframes, options] = [target.target, target.getKeyframes(), { ...target.getTiming(), pseudoElement: target.pseudoElement }];
    const { pseudoElement = null, composite = 'replace', id, timeline, rangeStart, rangeEnd, ...timing } = readTiming(options);
    this._target = target; this.pseudoElement = pseudoElement; this.composite = composite;
    this.#timing = checkTiming({ ...defaults, ...Object.fromEntries(Object.entries(timing).filter(e => e[0] in defaults && e[1] !== undefined)) });
    this.#frames = readKeyframes(keyframes);
  }
  get target() { return this._target; }
  set target(v) { this._animation?._detach(); this._target = v; this._animation?._attach(); }
  getKeyframes() { return this.#frames.map(f => ({ ...f })); }
  setKeyframes(k) { this.#frames = readKeyframes(k); this._animation?._attach(); }
  getTiming() { return { ...this.#timing }; }
  updateTiming(t = {}) { this.#timing = checkTiming({ ...this.#timing, ...t }); this._animation?._attach(); }
  get _duration() { return this.#timing.duration === 'auto' ? 0 : Number(this.#timing.duration); }
  get _end() { const t = this.#timing, d = this._duration; return Math.max(0, t.delay + (d ? d * t.iterations : 0) + t.endDelay); }
  getComputedTiming() {
    const t = this.#timing, d = this._duration, p = this._phase(this._animation?.currentTime ?? null);
    return { ...t, duration: d, fill: t.fill === 'auto' ? 'none' : t.fill, activeDuration: d ? d * t.iterations : 0, endTime: this._end, localTime: this._animation?.currentTime ?? null, progress: p?.progress ?? null, currentIteration: p?.iteration ?? null };
  }
  /** Progress within an iteration, or null while there is no effect. */
  _phase(time, backwards = this._animation?.playbackRate < 0) {
    if (time === null) return null;
    const t = this.#timing, d = this._duration, length = d ? d * t.iterations : 0, local = time - t.delay;
    const before = local < 0 || backwards && local === 0, after = !before && (local > length || !backwards && local === length);
    if (before && t.fill !== 'backwards' && t.fill !== 'both' || after && t.fill !== 'forwards' && t.fill !== 'both') return null;
    const overall = t.iterationStart + (before ? 0 : after ? t.iterations : local / d);
    let iteration = Math.floor(overall), progress = overall === Infinity ? t.iterationStart % 1 : overall % 1;
    if (after && progress === 0 && t.iterations > 0) [iteration, progress] = [iteration - 1, 1];
    const reverse = t.direction === 'reverse' || t.direction === 'alternate' && iteration % 2 === 1 || t.direction === 'alternate-reverse' && iteration % 2 === 0;
    return { iteration, progress: reverse ? 1 - progress : progress };
  }
  _css() {
    const composite = f => (f.composite === 'auto' ? this.composite : f.composite);
    return this.#frames.map(f => [f.computedOffset, Object.keys(f).filter(p => !special.has(p) && p !== 'computedOffset').map(p => `${kebab(p)}:${f[p]};`).join('') + (f.easing === 'linear' ? '' : `animation-timing-function:${f.easing};`) + (composite(f) === 'replace' ? '' : `animation-composition:${composite(f)}`)]);
  }
}

class DocumentTimeline {
  #origin;
  constructor({ originTime = 0 } = {}) { this.#origin = originTime; }
  get currentTime() { return now() - this.#origin; }
}
const timeline = new DocumentTimeline();

class Animation extends EventTarget {
  #id = nextId++; #effect = null; #place = []; #start = null; #hold = null; #rate = 1; #paused = false; #done = false; #finished;
  /** Until the frame after `play()` or `pause()`; an animation starts with it. */
  #pending = null; #ready = Promise.resolve(this);
  id = ''; replaceState = 'active';
  constructor(effect = null, line = timeline) {
    super();
    this.timeline = line;
    this.#renew();
    this.effect = effect;
  }
  #wait() {
    if (this.#pending) return;
    this.#pending = Promise.withResolvers();
    this.#ready = this.#pending.promise;
    this.#ready.catch(() => {});
  }
  #settle() {
    this.#pending?.resolve(this);
    this.#pending = null;
  }
  #renew() {
    this.#finished = Promise.withResolvers();
    this.#finished.promise.catch(() => {});
    this.#done = false;
  }
  get effect() { return this.#effect; }
  set effect(e) {
    this._detach();
    if (this.#effect) this.#effect._animation = null;
    this.#effect = e;
    if (e) { e._animation?.cancel(); e._animation = this; this._attach(); }
  }
  get ready() { return this.#ready; }
  get finished() { return this.#finished.promise; }
  get pending() { return this.#pending !== null; }
  get #end() { return this.#effect?._end ?? 0; }
  get currentTime() { this._sync(); return this.#hold ?? (this.#start === null ? null : (now() - this.#start) * this.#rate); }
  set currentTime(t) {
    if (t === null) return;
    this._sync();
    if (this.#paused || this.#start === null) this.#hold = Number(t);
    else { this.#hold = null; this.#start = now() - t / this.#rate; }
    if (this.#done) this.#renew();
    this._refresh();
  }
  get startTime() { this._sync(); return this.#hold === null ? this.#start : null; }
  set startTime(t) { this.#paused = false; this.#hold = t === null ? this.currentTime : null; this.#start = t; this.#settle(); this._refresh(); }
  get playbackRate() { return this.#rate; }
  set playbackRate(r) { const t = this.currentTime; this.#rate = Number(r); if (t !== null) this.currentTime = t; }
  updatePlaybackRate(r) { this.playbackRate = r; }
  get playState() {
    const t = this.currentTime;
    return t === null ? 'idle' : this.#paused ? 'paused' : this.#over(t) ? 'finished' : 'running';
  }
  #over(t) { return this.#rate > 0 ? t >= this.#end : this.#rate < 0 ? t <= 0 : false; }
  play() {
    let t = this.currentTime;
    if (this.#rate >= 0 && (t === null || t < 0 || t >= this.#end)) t = 0;
    else if (this.#rate < 0 && (t === null || t <= 0 || t > this.#end)) {
      if (this.#end === Infinity) throw new DOMException('Cannot reverse an infinite animation', 'InvalidStateError');
      t = this.#end;
    }
    this.#paused = false;
    this.#hold = t;
    this.#start = null;
    if (this.#done) this.#renew();
    this.#wait();
    this._attach();
  }
  pause() {
    this.#hold = this.currentTime ?? (this.#rate < 0 ? this.#end : 0);
    this.#start = null;
    this.#paused = true;
    if (this.#done) this.#renew();
    this.#wait();
    this._attach();
  }
  reverse() { this.#rate = this.currentTime === null ? -this.#rate : (this.playbackRate = -this.#rate, this.#rate); this.play(); }
  finish() {
    if (!this.#rate || this.#rate > 0 && this.#end === Infinity) throw new DOMException('Cannot finish this animation', 'InvalidStateError');
    this._sync();
    this.#paused = false;
    this.#hold = null;
    this.#start = now() - (this.#rate > 0 ? this.#end / this.#rate : 0);
    this.#settle();
    this._attach();
  }
  cancel() {
    if (this.currentTime !== null) {
      if (!this.#done) this.#finished.reject(abort());
      this.#renew();
      queueMicrotask(() => this.#event('cancel', null));
    }
    if (this.#pending) {
      this.#pending.reject(abort());
      this.#pending = null;
      this.#ready = Promise.resolve(this);
    }
    this.#start = this.#hold = null;
    this.#paused = false;
    this._detach();
  }
  persist() { this.replaceState = 'persisted'; this._attach(); }
  get #properties() { return new Set(this.#effect.getKeyframes().flatMap(Object.keys).filter(p => !special.has(p) && p !== 'computedOffset')); }
  /** Finished animations under this one that change nothing it does not change, too, are not needed anymore. */
  #replaceOthers() {
    const [target, pseudo] = this.#place, mine = this.#properties;
    for (const a of [...onElement.get(target) ?? []]) {
      if (a.#id >= this.#id || !a.#done || a.replaceState !== 'active' || a.#place[1] !== pseudo || !a.#properties.isSubsetOf(mine)) continue;
      a.replaceState = 'removed';
      a._detach();
      a.#event('remove', a.currentTime);
    }
  }
  commitStyles() {
    const e = this.#effect?.target, computed = e && getComputedStyle(e);
    const values = e ? [...this.#properties].map(kebab).map(n => [n, computed.getPropertyValue(n)]) : [];
    for (const [n, v] of values) e.style.setProperty(n, v);
  }
  #event(type, currentTime) { this.dispatchEvent(new AnimationPlaybackEvent(type, { currentTime, timelineTime: timeline.currentTime })); }

  _attach() {
    const e = this.#effect;
    if (!e?.target || this.currentTime === null || this.replaceState === 'removed') return this._refresh();
    this.#place = e.pseudoElement?.startsWith('::view-transition') ? [native.transitionPart(e.pseudoElement), null] : [e.target, e.pseudoElement];
    const [target, pseudo] = this.#place;
    if (!target) return this._refresh();
    native.setEffect(target, pseudo, this.#id, e._css(), String(e.getTiming().easing));
    if (!onElement.has(target)) onElement.set(target, new Set());
    onElement.get(target).add(this);
    this._refresh();
  }
  /** Takes the times over from the style engine, or hands them to it, for what CSS started. */
  _sync() {}
  _moved(start, hold, rate) {}
  _set(start, hold, rate) { this.#start = start; this.#hold = hold; this.#rate = rate; this.#paused = hold !== null && start !== null; }
  _detach() {
    active.delete(this);
    const [target, pseudo] = this.#place;
    if (!onElement.get(target)?.has(this)) return;
    native.removeEffect(target, pseudo, this.#id);
    onElement.get(target).delete(this);
  }
  _refresh() {
    if (this.playState === 'running' || this.#pending) active.add(this);
    this.#update();
    this._moved(this.#start, this.#hold, this.#rate);
    if (active.size) native.requestFrame();
  }
  /** A new frame */
  _tick() {
    if (this.#pending && !this.#paused) {
      this.#start = now() - (this.#rate ? this.#hold / this.#rate : 0);
      if (this.#rate) this.#hold = null;
    }
    this.#settle();
    this.#update();
  }
  #update() {
    const t = this.currentTime, e = this.#effect;
    if (t === null) return;
    const over = !this.#paused && this.#over(t);
    if (over) this.#hold = this.#rate > 0 ? Math.max(t, this.#end) === Infinity ? t : this.#end : 0;
    const phase = e?._phase(over ? this.#hold : t);
    const [target, pseudo] = this.#place;
    if (e && onElement.get(target)?.has(this)) native.setProgress(target, pseudo, this.#id, phase ? phase.progress : null);
    if ((this.#paused || over) && !this.#pending) active.delete(this);
    if (over && !this.#done) {
      this.#done = true;
      const { promise, resolve } = this.#finished, at = this.#hold;
      // `play()` or a seek right after takes it back.
      queueMicrotask(() => {
        if (!this.#done || promise !== this.finished) return;
        resolve(this);
        this.#event('finish', at);
        if (!e?.target) return;
        if (phase) this.#replaceOthers(); else this._detach();
      });
    }
  }
}
for (const type of ['finish', 'cancel', 'remove']) {
  const key = Symbol(type);
  Object.defineProperty(Animation.prototype, 'on' + type, {
    get() { return this[key]?.[handler] ?? null; },
    set(f) {
      if (this[key]) this.removeEventListener(type, this[key]);
      this[key] = null;
      if (typeof f !== 'function') return;
      const l = e => f.call(this, e);
      l[handler] = f;
      this.addEventListener(type, this[key] = l);
    },
  });
}
class AnimationPlaybackEvent extends Event {
  constructor(type, init = {}) { super(type, init); this.currentTime = init.currentTime ?? null; this.timelineTime = init.timelineTime ?? null; }
}

// What CSS started runs in the style engine. Scripts see it from the first `getAnimations()`.
const camel = p => p.startsWith('--') ? p : p === 'float' ? 'cssFloat' : p.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
class CssAnimation extends Animation {
  #key; #seen = '';
  constructor(key, timing, rate) {
    super();
    this._set(null, 0, rate);
    const frames = native.keyframes(...key).map(([offset, easing, composite, ...css]) => {
      const f = { offset, easing, composite };
      for (let i = 0; i < css.length; i += 2) f[camel(css[i])] = css[i + 1];
      return f;
    });
    this.effect = new KeyframeEffect(key[0], frames, { ...timing, pseudoElement: key[1] });
    this.#key = key;
  }
  _sync() {
    if (!this.#key) return;
    const clock = native.clock(...this.#key), seen = clock?.join() ?? '';
    if (seen === this.#seen) return;
    this.#seen = seen;
    if (clock) this._set(clock[0], clock[1] ?? (clock[0] === null ? 0 : null), this.playbackRate);
    // It ended, or is cancelled.
    else if (this.playState === 'running') this.cancel();
  }
  _moved(start, hold, rate) { if (this.#key) this.#seen = native.control(...this.#key, now(), start, hold, rate)?.join() ?? ''; }
  _attach() { if (this.currentTime !== null) this._refresh(); }
  _detach() { active.delete(this); }
  cancel() {
    super.cancel();
    native.control(...this.#key, now());
    this.#seen = '';
  }
}
class CSSTransition extends CssAnimation {}
class CSSAnimation extends CssAnimation {}
const ofCss = new WeakMap(); // element -> id -> animation
function cssAnimations(node, all) {
  return native.running(node, all).map(([element, pseudo, id, isTransition, name, rate, timing]) => {
    if (!ofCss.has(element)) ofCss.set(element, new Map());
    const known = ofCss.get(element);
    if (!known.has(id)) {
      const a = new (isTransition ? CSSTransition : CSSAnimation)([element, pseudo, id], timing, rate);
      Object.defineProperty(a, isTransition ? 'transitionProperty' : 'animationName', { value: name, enumerable: true });
      known.set(id, a);
    }
    return known.get(id);
  });
}

function animate(keyframes, options) {
  const a = new Animation(new KeyframeEffect(this, keyframes, options), options?.timeline ?? timeline);
  if (options?.id !== undefined) a.id = String(options.id);
  a.play();
  return a;
}
function getAnimations(options) {
  const all = this.nodeType === 9 || !!options?.subtree;
  const scripted = (all ? [this, ...this.querySelectorAll('*')] : [this]).flatMap(e => [...onElement.get(e) ?? []]);
  return [...cssAnimations(this, all), ...scripted.filter(a => all || !a.effect.pseudoElement)];
}
/** Called before every frame with its time. Returns whether to go on. */
function tick(at) {
  time = Math.max(time ?? 0, at);
  for (const a of [...active]) a._tick();
  if (!active.size) time = null;
  return active.size > 0;
}
return { Animation, AnimationEffect, KeyframeEffect, DocumentTimeline, AnimationPlaybackEvent, CSSTransition, CSSAnimation, animate, getAnimations, tick, timeline: () => timeline };
