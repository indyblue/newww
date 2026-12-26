// Web Audio: the nodes that apps use for effects. The sound itself is made in nw-audio.
const failure = (name, message) => new DOMException(message, name);
const number = v => {
  if (!Number.isFinite(v = +v)) throw new TypeError('The provided value is non-finite.');
  return v;
};
const time = v => {
  if (number(v) < 0) throw new RangeError(`The time provided (${v}) cannot be negative.`);
  return +v;
};
/** The native side of contexts and nodes. */
const own = Symbol('native');
/** Only this file makes objects of some classes. */
const inside = Symbol('inside');
const guard = key => { if (key !== inside) throw new TypeError('Illegal constructor'); };

class AudioBuffer {
  #channels; #rate;
  constructor({ numberOfChannels = 1, length, sampleRate, channels }) {
    if (!(numberOfChannels > 0 && numberOfChannels <= 32 && length > 0 && sampleRate >= 3000 && sampleRate <= 768000)) throw failure('NotSupportedError', 'The buffer cannot have this size or sample rate.');
    this.#channels = channels ?? Array.from({ length: numberOfChannels }, () => new Float32Array(length));
    this.#rate = sampleRate;
  }
  get sampleRate() { return this.#rate; }
  get length() { return this.#channels[0].length; }
  get duration() { return this.length / this.#rate; }
  get numberOfChannels() { return this.#channels.length; }
  getChannelData(i) {
    if (!(i >>> 0 < this.#channels.length)) throw failure('IndexSizeError', `There is no channel ${i}.`);
    return this.#channels[i >>> 0];
  }
  copyFromChannel(to, i, start = 0) { to.set(this.getChannelData(i).subarray(start, start + to.length)); }
  copyToChannel(from, i, start = 0) {
    const data = this.getChannelData(i);
    if (start < data.length) data.set(from.subarray(0, data.length - start), start);
  }
}

class AudioParam {
  #node; #index; #range;
  constructor(key, node, index, value, min = -3.4028234663852886e38, max = -min) {
    guard(key);
    this.#node = node;
    this.#index = index;
    this.#range = [value, min, max];
  }
  static place(p) { return [p.#node, p.#index]; }
  get value() { return native.value(this.#node[own], this.#index); }
  set value(v) { this.#plan('set', v, undefined); }
  get defaultValue() { return this.#range[0]; }
  get minValue() { return this.#range[1]; }
  get maxValue() { return this.#range[2]; }
  get automationRate() { return 'a-rate'; }
  #plan(how, value, at, constant) {
    native.change(this.#node[own], this.#index, at, how, Math.min(Math.max(number(value), this.#range[1]), this.#range[2]), constant);
    return this;
  }
  setValueAtTime(v, at) { return this.#plan('set', v, time(at)); }
  linearRampToValueAtTime(v, at) { return this.#plan('linear', v, time(at)); }
  exponentialRampToValueAtTime(v, at) {
    if (!number(v)) throw new RangeError('The float target value provided (0) should not be in the range (-1.40130e-45, 1.40130e-45).');
    return this.#plan('exponential', v, time(at));
  }
  setTargetAtTime(v, at, constant) { return this.#plan('target', v, time(at), time(constant)); }
  setValueCurveAtTime(values, at, duration) {
    if (!(values.length > 1)) throw failure('InvalidStateError', 'The curve needs at least two values.');
    this.setValueAtTime(values[0], at);
    for (let i = 1; i < values.length; i++) this.linearRampToValueAtTime(values[i], at + duration * i / (values.length - 1));
    return this;
  }
  cancelScheduledValues(from) {
    native.cancel(this.#node[own], this.#index, time(from));
    return this;
  }
  cancelAndHoldAtTime(at) {
    const value = native.value(this.#node[own], this.#index, time(at));
    return this.cancelScheduledValues(at).linearRampToValueAtTime(value, at);
  }
}

class AudioNode extends EventTarget {
  #context;
  constructor(key, context, kind, inputs = 1, outputs = 1, params = {}) {
    guard(key);
    super();
    if (!(context instanceof BaseAudioContext)) throw new TypeError('The first argument must be an AudioContext.');
    this.#context = context;
    this[own] = native.node(context[own], kind, Object.values(params).map(p => p[0]));
    Object.defineProperties(this, { numberOfInputs: { value: inputs }, numberOfOutputs: { value: outputs } });
    Object.entries(params).forEach(([name, range], i) => Object.defineProperty(this, name, { value: new AudioParam(inside, this, i, ...range), enumerable: true }));
  }
  get context() { return this.#context; }
  get channelCount() { return 2; }
  get channelCountMode() { return 'max'; }
  get channelInterpretation() { return 'speakers'; }
  #place(to) {
    const [node, param] = to instanceof AudioParam ? AudioParam.place(to) : [to];
    if (!(node instanceof AudioNode)) throw new TypeError("parameter 1 is not of type 'AudioNode'.");
    if (node.#context !== this.#context) throw failure('InvalidAccessError', 'cannot connect to an AudioNode belonging to a different audio context.');
    return [node[own], param];
  }
  connect(to) {
    native.connect(this[own], ...this.#place(to));
    return to instanceof AudioNode ? to : undefined;
  }
  disconnect(to) { native.disconnect(this[own], ...to instanceof Object ? this.#place(to) : []); }
}
class AudioDestinationNode extends AudioNode {
  constructor(key, context) { super(key, context, 'output', 1, 0); }
  get maxChannelCount() { return 2; }
}
class GainNode extends AudioNode {
  constructor(context, { gain = 1 } = {}) { super(inside, context, 'gain', 1, 1, { gain: [1] }); if (gain !== 1) this.gain.value = gain; }
}

class AudioScheduledSourceNode extends AudioNode {
  #started = false;
  start(when = 0) {
    if (this.#started) throw failure('InvalidStateError', "Failed to execute 'start' on 'AudioScheduledSourceNode': cannot call start more than once.");
    time(when);
    this.#started = true;
    native.start(this[own], when, () => this.dispatchEvent(new Event('ended')));
  }
  stop(when = 0) {
    if (!this.#started) throw failure('InvalidStateError', "Failed to execute 'stop' on 'AudioScheduledSourceNode': cannot call stop without calling start first.");
    native.stop(this[own], time(when));
  }
}
native.handlers(AudioScheduledSourceNode.prototype, 'ended');

class AudioBufferSourceNode extends AudioScheduledSourceNode {
  #buffer = null; #loop = false; #from = 0; #to = 0;
  constructor(context, { buffer = null, loop = false, loopStart = 0, loopEnd = 0, playbackRate = 1, detune = 0 } = {}) {
    super(inside, context, 'buffer', 0, 1, { playbackRate: [1], detune: [0] });
    Object.assign(this, { buffer, loop, loopStart, loopEnd });
    if (playbackRate !== 1) this.playbackRate.value = playbackRate;
    if (detune) this.detune.value = detune;
  }
  get buffer() { return this.#buffer; }
  set buffer(b) {
    if (b !== null && !(b instanceof AudioBuffer)) throw new TypeError("Failed to convert value to 'AudioBuffer'.");
    if (b && this.#buffer) throw failure('InvalidStateError', 'Cannot set buffer to non-null after it has been already been set to a non-null buffer');
    this.#buffer = b;
    this.#looping();
  }
  #looping() {
    const b = this.#buffer;
    if (!b || !this.#loop) return native.loop(this[own]);
    const whole = !(this.#from >= 0 && this.#to > this.#from && this.#from < b.duration);
    native.loop(this[own], ...whole ? [0, b.length] : [this.#from * b.sampleRate, Math.min(this.#to * b.sampleRate, b.length)]);
  }
  get loop() { return this.#loop; }
  set loop(v) { this.#loop = !!v; this.#looping(); }
  get loopStart() { return this.#from; }
  set loopStart(v) { this.#from = number(v); this.#looping(); }
  get loopEnd() { return this.#to; }
  set loopEnd(v) { this.#to = number(v); this.#looping(); }
  start(when = 0, offset = 0, duration) {
    const b = this.#buffer;
    super.start(when);
    if (b) native.samples(this[own], Array.from({ length: b.numberOfChannels }, (_, i) => b.getChannelData(i)), b.sampleRate, time(offset), duration === undefined ? undefined : time(duration));
  }
}

class OscillatorNode extends AudioScheduledSourceNode {
  #type;
  constructor(context, { type = 'sine', frequency = 440, detune = 0 } = {}) {
    super(inside, context, 'oscillator', 0, 1, { frequency: [440, -context.sampleRate / 2], detune: [0] });
    this.type = type;
    if (frequency !== 440) this.frequency.value = frequency;
    if (detune) this.detune.value = detune;
  }
  get type() { return this.#type; }
  set type(v) {
    if (!['sine', 'square', 'sawtooth', 'triangle'].includes(v)) return;
    native.wave(this[own], this.#type = v);
  }
}

class AnalyserNode extends AudioNode {
  #size; #min; #max; #smoothing;
  constructor(context, { fftSize = 2048, minDecibels = -100, maxDecibels = -30, smoothingTimeConstant = 0.8 } = {}) {
    super(inside, context, 'analyser');
    this.#max = maxDecibels;
    Object.assign(this, { fftSize, minDecibels, smoothingTimeConstant });
  }
  get fftSize() { return this.#size; }
  set fftSize(v) {
    if (!(v >= 32 && v <= 32768) || v & v - 1) throw failure('IndexSizeError', `The FFT size provided (${v}) must be a power of two from 32 to 32768.`);
    this.#size = v;
  }
  get frequencyBinCount() { return this.#size / 2; }
  #check(ok) { if (!ok) throw failure('IndexSizeError', 'The value is outside of its range.'); }
  get minDecibels() { return this.#min; }
  set minDecibels(v) { this.#check(v < this.#max); this.#min = +v; }
  get maxDecibels() { return this.#max; }
  set maxDecibels(v) { this.#check(v > this.#min); this.#max = +v; }
  get smoothingTimeConstant() { return this.#smoothing; }
  set smoothingTimeConstant(v) { this.#check(v >= 0 && v <= 1); this.#smoothing = +v; }
  #fill(to, from, f = v => v) { for (let i = 0; i < to.length && i < from.length; i++) to[i] = f(from[i]); }
  #spectrum() { return native.spectrum(this[own], this.#size, this.#smoothing); }
  getFloatFrequencyData(to) { this.#fill(to, this.#spectrum()); }
  getByteFrequencyData(to) { this.#fill(to, this.#spectrum(), v => Math.min(Math.max(255 / (this.#max - this.#min) * (v - this.#min), 0), 255)); }
  getFloatTimeDomainData(to) { this.#fill(to, native.history(this[own], this.#size)); }
  getByteTimeDomainData(to) { this.#fill(to, native.history(this[own], this.#size), v => Math.min(Math.max(128 * (1 + v), 0), 255)); }
}

class MediaElementAudioSourceNode extends AudioNode {
  #element;
  constructor(context, { mediaElement }) {
    super(inside, context, 'media', 0);
    const media = native.part('media').of(mediaElement);
    if (media.node) throw failure('InvalidStateError', 'HTMLMediaElement already connected previously to a different MediaElementSourceNode.');
    this.#element = mediaElement;
    media.node = this[own];
    if (media.player) native.route(media.player, media.node);
  }
  get mediaElement() { return this.#element; }
}

class BaseAudioContext extends EventTarget {
  #state = 'suspended'; #rate;
  constructor(key, sampleRate = 48000) {
    guard(key);
    super();
    if (!(sampleRate >= 3000 && sampleRate <= 768000)) throw failure('NotSupportedError', `The hardware sample rate provided (${sampleRate}) is outside the range [3000, 768000]`);
    this.#rate = sampleRate;
    this[own] = native.graph(sampleRate);
    Object.defineProperty(this, 'destination', { value: new AudioDestinationNode(inside, this), enumerable: true });
  }
  static async change(context, state) {
    if (context.#state === 'closed') throw failure('InvalidStateError', 'The AudioContext is closed.');
    if (context.#state === state) return;
    native.run(context[own], state === 'running');
    // It takes effect later.
    await new Promise(done => setTimeout(done));
    if (context.#state === state || context.#state === 'closed') return;
    context.#state = state;
    context.dispatchEvent(new Event('statechange'));
  }
  get state() { return this.#state; }
  get sampleRate() { return this.#rate; }
  get currentTime() { return native.time(this[own]); }
  createBuffer(numberOfChannels, length, sampleRate) { return new AudioBuffer({ numberOfChannels, length, sampleRate }); }
  createBufferSource() { return new AudioBufferSourceNode(this); }
  createGain() { return new GainNode(this); }
  createOscillator() { return new OscillatorNode(this); }
  createAnalyser() { return new AnalyserNode(this); }
  decodeAudioData(bytes, done, failed) {
    const result = new Promise((resolve, reject) => {
      if (!(bytes instanceof ArrayBuffer)) throw new TypeError("parameter 1 is not of type 'ArrayBuffer'.");
      if (bytes.detached) throw failure('DataCloneError', 'The buffer is detached.');
      native.decode(bytes, this.#rate, channels => channels?.[0]?.length
        ? resolve(new AudioBuffer({ length: 1, sampleRate: this.#rate, channels }))
        : reject(failure('EncodingError', 'Unable to decode audio data')));
      // The page loses it, as in browsers.
      bytes.transfer();
    });
    if (done || failed) result.then(done, failed ?? (() => {}));
    return result;
  }
}
native.handlers(BaseAudioContext.prototype, 'statechange');

class AudioContext extends BaseAudioContext {
  constructor({ sampleRate } = {}) {
    super(inside, sampleRate);
    BaseAudioContext.change(this, 'running');
  }
  get baseLatency() { return 0.01; }
  get outputLatency() { return 0.04; }
  resume() { return BaseAudioContext.change(this, 'running'); }
  suspend() { return BaseAudioContext.change(this, 'suspended'); }
  close() { return BaseAudioContext.change(this, 'closed'); }
  createMediaElementSource(mediaElement) { return new MediaElementAudioSourceNode(this, { mediaElement }); }
}

return { AudioContext, webkitAudioContext: AudioContext, BaseAudioContext, AudioBuffer, AudioParam, AudioNode, AudioDestinationNode, AudioScheduledSourceNode, AudioBufferSourceNode, GainNode, OscillatorNode, AnalyserNode, MediaElementAudioSourceNode };
