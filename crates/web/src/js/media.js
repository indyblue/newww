// `<audio>` and `<video>`. The sound comes from audio.rs, which is there with the feature `audio`.
// Otherwise, and for pictures, loading fails as it does with unknown formats.
const NOTHING = 0, METADATA = 1, ENOUGH = 4;
const EMPTY = 0, IDLE = 1, LOADING = 2, NO_SOURCE = 3;
/** Milliseconds between `timeupdate` events. */
const TICK = 250;
const failure = (name, message) => new DOMException(message, name);

class MediaError {
  static { [, 'MEDIA_ERR_ABORTED', 'MEDIA_ERR_NETWORK', 'MEDIA_ERR_DECODE', 'MEDIA_ERR_SRC_NOT_SUPPORTED'].forEach((name, i) => (this[name] = this.prototype[name] = i)); }
  code = 4; message = 'MEDIA_ELEMENT_ERROR: Format error';
}
class TimeRanges {
  #end;
  constructor(end) { this.#end = end; }
  get length() { return this.#end > 0 ? 1 : 0; }
  #check(i) { if (!(i < this.length)) throw failure('IndexSizeError', 'There is no such range.'); }
  start(i) { this.#check(i); return 0; }
  end(i) { this.#check(i); return this.#end; }
}

/** What an element does. */
class Media {
  network = EMPTY; ready = NOTHING; error = null; url = ''; object = null;
  paused = true; seeking = false; duration = NaN;
  volume = 1; rate = 1; defaultRate = 1; keepPitch = true;
  /** Where to begin once there is sound. */
  begin = 0;
  /** Whether `autoplay` still counts. */
  fresh = true;
  /** Whether nothing could be played. */
  failed = false;
  /** Counts calls of `load`, to tell what belongs to an old one. */
  run = 0;
  /** Promises of `play()` */
  waiting = [];
  /** Starts what `preload="none"` holds back. */
  go = null;
  /** The sound of audio.rs, and what it goes into if that is a node of Web Audio. */
  player = null; node = null;
  inside = false;

  constructor(el) {
    this.el = el;
    this.muted = el.hasAttribute('muted');
  }
  get time() { return this.player ? native.position(this.player) : this.begin; }
  get ended() { return this.ready > NOTHING && !this.el.loop && this.time >= this.duration; }

  fire(type, target = this.el) {
    const { run } = this;
    setTimeout(() => {
      if (run !== this.run) return;
      target.dispatchEvent(new Event(type));
      this.controls?.show();
    });
  }
  settle(error) {
    for (const [resolve, reject] of this.waiting.splice(0)) error ? reject(error) : resolve();
  }

  load() {
    this.run++;
    if (this.network === LOADING || this.network === IDLE) this.fire('abort');
    if (this.network !== EMPTY) this.fire('emptied');
    this.silence();
    if (!this.paused) this.settle(failure('AbortError', 'The play() request was interrupted by a new load request.'));
    this.player = this.error = this.go = null;
    this.failed = false;
    this.ready = NOTHING;
    this.begin = 0;
    this.duration = NaN;
    this.paused = this.fresh = true;
    this.rate = this.defaultRate;
    this.select();
  }
  /** Looks for something to play. */
  async select() {
    const { el, run } = this;
    this.network = NO_SOURCE;
    // The rest of the script may add sources.
    await null;
    if (run !== this.run) return;
    const own = el.getAttribute('src'), sources = own === null && !this.object ? [...el.children].filter(c => c.localName === 'source') : [el];
    if (!sources.length) return void (this.network = EMPTY);
    this.network = LOADING;
    this.fire('loadstart');
    if (el.preload === 'none' && !el.autoplay && this.paused) {
      this.network = IDLE;
      this.fire('suspend');
      await new Promise(go => (this.go = go));
      if (run !== this.run) return;
      this.network = LOADING;
    }
    for (const s of sources) {
      const { object } = this, url = object instanceof Blob ? URL.createObjectURL(object) : !object && s.getAttribute('src') && s.src;
      this.url = url || '';
      const found = url && await new Promise(done => native.open ? native.open(url, el.localName === 'video', (...p) => done(p)) : done([]));
      if (object && url) URL.revokeObjectURL(url);
      if (run !== this.run) return;
      if (found?.[0]) return this.loaded(...found);
      if (s !== el) this.fire('error', s);
    }
    this.network = NO_SOURCE;
    this.failed = true;
    if (sources[0] === el) {
      this.error = new MediaError();
      this.fire('error');
    }
    this.settle(failure('NotSupportedError', 'Failed to load because no supported source was found.'));
  }
  loaded(player, duration) {
    this.player = player;
    this.duration = duration;
    this.network = IDLE;
    this.ready = METADATA;
    if (this.node) native.route(player, this.node);
    this.tune();
    this.fire('durationchange');
    this.fire('loadedmetadata');
    // Handlers of those see that the rest is still to come.
    const { run } = this;
    setTimeout(() => {
      if (run !== this.run) return;
      this.ready = ENOUGH;
      if (this.begin) this.seek(this.begin);
      if (!this.paused) this.begins();
      else if (this.fresh && this.el.autoplay) this.play().catch(() => {});
    });
    for (const e of ['loadeddata', 'progress', 'suspend', 'canplay', 'canplaythrough']) this.fire(e);
  }

  play() {
    if (this.failed) return Promise.reject(failure('NotSupportedError', 'The element has no supported sources.'));
    const done = new Promise((...f) => this.waiting.push(f));
    this.fresh = false;
    if (this.network === EMPTY) this.select();
    this.go?.();
    if (this.ended) this.seek(0);
    if (this.paused) {
      this.paused = false;
      this.fire('play');
      if (this.ready < ENOUGH) this.fire('waiting');
      else this.begins();
    } else if (this.ready === ENOUGH) this.settle();
    return done;
  }
  begins() {
    this.fire('playing');
    this.settle();
    this.tune();
    // The timer also keeps the element, which nobody else may know.
    this.timer ??= setInterval(() => {
      // An element that leaves the page falls silent.
      if (this.inside && !this.el.isConnected) return this.pause();
      this.inside = this.el.isConnected;
      this.fire('timeupdate');
    }, TICK);
  }
  silence() {
    clearInterval(this.timer);
    this.timer = undefined;
    if (this.player) native.pause(this.player);
  }
  pause() {
    this.fresh = false;
    if (this.network === EMPTY) this.select();
    if (this.paused) return;
    this.paused = true;
    this.silence();
    this.fire('timeupdate');
    this.fire('pause');
    this.settle(failure('AbortError', 'The play() request was interrupted by a call to pause().'));
  }
  finish() {
    // It may have been sent elsewhere meanwhile.
    if (this.paused) return;
    if (!this.ended) return this.tune();
    this.paused = true;
    this.silence();
    for (const e of ['timeupdate', 'pause', 'ended']) this.fire(e);
  }
  seek(to) {
    this.begin = to;
    if (!this.player) return;
    this.seeking = true;
    native.seek(this.player, to);
    this.tune();
    this.fire('seeking');
    this.fire('timeupdate');
    const { run } = this;
    setTimeout(() => { if (run === this.run) this.seeking = false; });
    this.fire('seeked');
  }
  /** Tells the player how to play. */
  tune() {
    if (!this.player) return;
    native.tune(this.player, this.muted ? 0 : this.volume, this.el.loop, this.rate || 1, this.keepPitch);
    if (this.paused || !this.rate) native.pause(this.player);
    else if (this.ready === ENOUGH) native.play(this.player, () => this.finish());
  }
  /** Changes a value that has an event. */
  set(name, value, event) {
    if (this[name] === value) return;
    this[name] = value;
    this.tune();
    this.fire(event);
  }
}
const all = new WeakMap();
const of = el => {
  if (!all.has(el)) all.set(el, new Media(el));
  return all.get(el);
};

// ------------------------------------------------------------------------------ the control bar

const icon = d => `<svg viewBox="0 0 24 24" width="20" height="20"><path d="${d}"/></svg>`;
const PLAY = icon('M7 4v16l13-8z'), PAUSE = icon('M6 4h4v16H6zM14 4h4v16h-4z');
const SPEAKER = 'M3 9v6h4l5 5V4L7 9z', LOUD = icon(`${SPEAKER}M15 8q3 4 0 8zM17 5q6 7 0 14l2 1q7-8 0-16z`), MUTED = icon(`${SPEAKER}M15 9l6 6 1-1-6-6zM21 8l-6 6 1 1 6-6z`);
const clock = s => `${Math.floor(s / 60) || 0}:${String(Math.floor(s % 60) || 0).padStart(2, '0')}`;
class Controls {
  constructor(media) {
    const root = native.shadow(media.el);
    root.innerHTML = `<style>
      div { box-sizing: border-box; height: 100%; display: flex; align-items: center; gap: 8px; padding: 0 12px; border-radius: 27px; background: #f1f3f4; color: #202124; font: 13px sans-serif; white-space: nowrap }
      button { flex: none; display: flex; padding: 4px; border: 0; background: none } button:disabled { opacity: .3 }
      svg { fill: #202124 }
      input { flex: 1; min-width: 0; margin: 0; accent-color: #5f6368 } #volume { flex: 0 1 50px }
    </style><div><button id=play></button><span></span><input id=place type=range step=any aria-label="Position"><button id=mute></button><input id=volume type=range max=1 step=any aria-label="Volume"></div>`;
    const [play, mute] = root.querySelectorAll('button'), [place, volume] = root.querySelectorAll('input'), text = root.querySelector('span');
    play.onclick = () => media.paused ? media.play().catch(() => {}) : media.pause();
    mute.onclick = () => media.set('muted', !media.muted, 'volumechange');
    place.oninput = () => media.seek(+place.value);
    volume.oninput = () => { media.muted = false; media.set('volume', +volume.value, 'volumechange'); };
    // They are nobody else's business.
    for (const e of ['input', 'change']) root.addEventListener(e, e => e.stopPropagation());
    let shown;
    this.show = () => {
      const { paused, time, duration } = media, silent = media.muted || !media.volume;
      play.disabled = place.disabled = !media.player;
      place.max = duration || 1;
      place.value = time;
      volume.value = silent ? 0 : media.volume;
      text.textContent = `${clock(time)} / ${clock(duration)}`;
      if (shown === (shown = `${paused} ${silent}`)) return;
      play.innerHTML = paused ? PLAY : PAUSE;
      play.ariaLabel = paused ? 'Play' : 'Pause';
      mute.innerHTML = silent ? MUTED : LOUD;
      mute.ariaLabel = silent ? 'Unmute' : 'Mute';
    };
    this.show();
  }
}
/** An element came into the document, or one of its attributes changed. */
function changed(el, attribute) {
  if (el.localName === 'source') {
    const parent = el.parentElement;
    if (parent instanceof HTMLMediaElement && !parent.hasAttribute('src') && of(parent).network === EMPTY) of(parent).select();
    return;
  }
  const m = of(el);
  if (attribute !== 'src') m.network === EMPTY && m.select();
  else if (el.hasAttribute('src')) m.load();
  if (attribute === 'loop') m.tune();
  if (el.localName === 'audio' && el.controls) m.controls ??= new Controls(m);
}

// ------------------------------------------------------------------------------ tracks

// They have no cues.
class TextTrack extends EventTarget {
  mode = 'disabled'; cues = null; activeCues = null; oncuechange = null;
  constructor(kind = 'subtitles', label = '', language = '') { super(); Object.assign(this, { kind, label, language, id: '' }); }
  addCue(cue) { (this.cues ??= []).push(cue); }
  removeCue(cue) { this.cues = this.cues?.filter(c => c !== cue) ?? null; }
}
const tracks = new WeakMap();
const tracksOf = (el, make) => { if (!tracks.has(el)) tracks.set(el, make()); return tracks.get(el); };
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

// ------------------------------------------------------------------------------ the API

const number = v => {
  if (!Number.isFinite(v = +v)) throw new TypeError('The provided value is non-finite.');
  return v;
};
function Audio(src) {
  if (!new.target) throw new TypeError("Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
  const a = document.createElement('audio');
  a.preload = 'auto';
  if (src !== undefined) a.src = src;
  return a;
}
Audio.prototype = HTMLAudioElement.prototype;

// Formats, and the codecs in them.
const TYPES = { mpeg: 'mp3', mp3: 'mp3', wav: '1', wave: '1', 'x-wav': '1', ogg: 'vorbis|flac', mp4: 'mp4a|flac', 'x-m4a': 'mp4a', aac: '', flac: '', 'x-flac': '' };
const SURE = ['mpeg', 'mp3', 'aac', 'flac', 'x-flac'];
function canPlayType(type) {
  const [, name, codecs] = /^\s*audio\/([\w-]+)\s*(?:;\s*codecs\s*=\s*"?([^"]*)"?)?\s*$/i.exec(type) ?? [], known = TYPES[name?.toLowerCase()];
  if (!native.open || known === undefined) return '';
  if (!codecs) return SURE.includes(name) ? 'probably' : 'maybe';
  return codecs.split(',').every(c => known.split('|').some(k => k && c.trim().toLowerCase().startsWith(k))) ? 'probably' : '';
}

return {
  MediaError, TimeRanges, TextTrack, TextTrackList, Audio, changed, of, canPlayType,
  load() { of(this).load(); },
  play() { return of(this).play(); },
  pause() { of(this).pause(); },
  addTextTrack(kind, label, language) { return this.textTracks.add(new TextTrack(kind, label, language)); },
  textTracks() { return tracksOf(this, () => TextTrackList.make(this)); },
  buffered() { return new TimeRanges(of(this).duration); },
  seekable() { return new TimeRanges(of(this).duration); },
  played() { return new TimeRanges(of(this).time); },
  error() { return of(this).error; },
  currentSrc() { return of(this).url; },
  networkState() { return of(this).network; },
  readyState() { return of(this).ready; },
  paused() { return of(this).paused; },
  ended() { return of(this).ended; },
  seeking() { return of(this).seeking; },
  duration() { return of(this).duration; },
  currentTime() { return of(this).time; },
  'set currentTime'(v) { of(this).seek(Math.max(number(v), 0)); },
  volume() { return of(this).volume; },
  'set volume'(v) {
    if (!(number(v) >= 0 && v <= 1)) throw failure('IndexSizeError', `Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (${v}) is outside the range [0, 1].`);
    of(this).set('volume', +v, 'volumechange');
  },
  muted() { return of(this).muted; },
  'set muted'(v) { of(this).set('muted', !!v, 'volumechange'); },
  playbackRate() { return of(this).rate; },
  'set playbackRate'(v) {
    if (number(v) && !(v >= 0.0625 && v <= 16)) throw failure('NotSupportedError', `Failed to set the 'playbackRate' property on 'HTMLMediaElement': The provided playback rate (${v}) is not in the supported playback range.`);
    of(this).set('rate', +v, 'ratechange');
  },
  defaultPlaybackRate() { return of(this).defaultRate; },
  'set defaultPlaybackRate'(v) { of(this).set('defaultRate', number(v), 'ratechange'); },
  preservesPitch() { return of(this).keepPitch; },
  'set preservesPitch'(v) { of(this).keepPitch = !!v; of(this).tune(); },
  srcObject() { return of(this).object; },
  'set srcObject'(v) { of(this).object = v; of(this).load(); },
  track() { return tracksOf(this, () => new TextTrack(this.kind || 'subtitles', this.label, this.srclang)); },
};
