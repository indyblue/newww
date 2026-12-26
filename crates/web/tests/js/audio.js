// Needs the feature `audio`. Nothing is heard: the sound goes into a sink that only takes its time.
/** A WAVE file with a sine tone. */
function wav(seconds, pitch = 440, rate = 8000) {
  const n = Math.round(seconds * rate), v = new DataView(new ArrayBuffer(44 + 2 * n));
  const text = (at, s) => [...s].forEach((c, i) => v.setUint8(at + i, c.charCodeAt()));
  text(0, 'RIFF'); v.setUint32(4, 36 + 2 * n, true); text(8, 'WAVEfmt ');
  v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true); v.setUint32(24, rate, true); v.setUint32(28, 2 * rate, true); v.setUint16(32, 2, true); v.setUint16(34, 16, true);
  text(36, 'data'); v.setUint32(40, 2 * n, true);
  for (let i = 0; i < n; i++) v.setInt16(44 + 2 * i, 16000 * Math.sin(2 * Math.PI * pitch * i / rate), true);
  return v.buffer;
}
const blobURL = (...a) => URL.createObjectURL(new Blob([wav(...a)], { type: 'audio/wav' }));
const event = (target, type) => new Promise(r => target.addEventListener(type, r, { once: true }));
const near = (a, b, by, what = '') => ok(Math.abs(a - b) <= by, `${what} ${a} is not about ${b}`);
const TYPES = 'loadstart durationchange loadedmetadata loadeddata canplay canplaythrough play playing pause ended seeking seeked volumechange ratechange emptied abort error'.split(' ');
function record(a) {
  const log = [];
  for (const t of TYPES) a.addEventListener(t, () => log.push(t));
  return log;
}
const rejection = p => p.then(() => 'resolved', e => e.name);

test('a sound plays from start to end', async () => {
  const a = new Audio(blobURL(0.2)), log = record(a);
  ok(a instanceof HTMLAudioElement && a.paused && Number.isNaN(a.duration));
  eq([a.preload, a.networkState, a.readyState], ['auto', 3, 0]);
  await a.play();
  eq([a.paused, a.ended, a.readyState, a.networkState], [false, false, 4, 1]);
  near(a.duration, 0.2, 0.001);
  await event(a, 'ended');
  eq([a.paused, a.ended, a.currentTime], [true, true, a.duration]);
  eq(log.join(' '), 'play loadstart durationchange loadedmetadata loadeddata canplay canplaythrough playing pause ended');
  eq([a.buffered.length, a.buffered.end(0), a.played.end(0)], [1, a.duration, a.duration]);
  // It starts over.
  await a.play();
  ok(!a.ended && a.currentTime < 0.1);
  a.pause();
});

test('files of all formats', async () => {
  for (const name of ['wav', 'mp3', 'm4a', 'flac', 'ogg']) {
    const a = new Audio(`../../audio/tests/tones/tone.${name}`);
    await event(a, 'canplaythrough');
    near(a.duration, 0.5, 0.06, name);
  }
});

test('seeking, pausing, looping and speed', async () => {
  const a = document.createElement('audio');
  a.src = `data:audio/wav;base64,${new Uint8Array(wav(1)).toBase64()}`;
  a.currentTime = 0.5;
  eq(a.currentTime, 0.5);
  await event(a, 'canplay');
  const log = record(a);
  await event(a, 'seeked');
  near(a.currentTime, 0.5, 0.001);
  await a.play();
  await sleep(100);
  a.pause();
  const at = a.currentTime;
  ok(at > 0.52 && at < 0.9, at);
  await sleep(30);
  eq(a.currentTime, at);
  a.currentTime = 9;
  eq([a.currentTime, a.ended], [1, true]);
  a.loop = true;
  a.playbackRate = 4;
  a.currentTime = 0.95;
  await a.play();
  await sleep(100);
  ok(!a.paused && a.currentTime < 0.9, a.currentTime);
  a.loop = false;
  await event(a, 'ended');
  ok(log.join(' ').includes('pause seeking seeked ratechange seeking seeked play playing'), log);
  throws(() => (a.playbackRate = 100), 'NotSupportedError');
});

test('volume', async () => {
  const a = new Audio(), log = record(a);
  a.volume = 0.5;
  a.volume = 0.5;
  a.muted = true;
  await sleep();
  eq([a.volume, a.muted, log.join()], [0.5, true, 'volumechange,volumechange']);
  throws(() => (a.volume = 2), 'IndexSizeError');
  throws(() => (a.volume = 'x'), 'TypeError');
  ok(mount('<audio muted></audio>').firstChild.muted);
});

test('play is interrupted', async () => {
  const a = new Audio(blobURL(1)), p = rejection(a.play());
  a.pause();
  eq(await p, 'AbortError');
  const q = rejection(a.play());
  a.src = blobURL(0.5);
  eq([await q, a.paused], ['AbortError', true]);
  await event(a, 'canplay');
  eq(a.duration, 0.5);
});

test('autoplay, preload and sources', async () => {
  const root = mount(`<audio autoplay src="${blobURL(0.1)}"></audio><audio preload=none src="${blobURL(0.1)}"></audio><audio><source src="data:,x"><source src="${blobURL(0.1)}"></audio>`);
  const [a, b, c] = root.children, bad = event(c.firstChild, 'error');
  await event(a, 'ended');
  eq([b.readyState, b.networkState], [0, 1]);
  await b.play();
  eq(b.readyState, 4);
  await bad;
  eq([c.readyState, c.error, c.currentSrc], [4, null, c.lastChild.src]);
  // An element that leaves the page falls silent.
  const d = root.appendChild(new Audio(blobURL(9)));
  await d.play();
  await event(d, 'timeupdate');
  d.remove();
  await event(d, 'pause');
});

test('types', () => {
  const a = new Audio(), can = t => a.canPlayType(t);
  eq(['audio/mpeg', 'audio/wav', 'audio/mp4; codecs="mp4a.40.2"', 'audio/ogg; codecs=vorbis', 'audio/ogg; codecs="opus"', 'audio/webm', 'video/mp4', 'x'].map(can), ['probably', 'maybe', 'probably', 'probably', '', '', '', '']);
});

test('AudioContext', async () => {
  const c = new AudioContext();
  eq([c.state, c.sampleRate, c.destination.numberOfOutputs], ['suspended', 48000, 0]);
  await event(c, 'statechange');
  eq(c.state, 'running');
  await sleep(50);
  ok(c.currentTime > 0);
  await c.suspend();
  const at = c.currentTime;
  await sleep(30);
  eq([c.state, c.currentTime], ['suspended', at]);
  await c.resume();
  await c.close();
  eq([c.state, await rejection(c.resume())], ['closed', 'InvalidStateError']);
});

/** The loudest frequency. */
function loudest(analyser) {
  const v = new Float32Array(analyser.frequencyBinCount);
  analyser.getFloatFrequencyData(v);
  return v.indexOf(Math.max(...v)) * analyser.context.sampleRate / analyser.fftSize;
}
test('an oscillator through gain and analyser', async () => {
  const c = new AudioContext({ sampleRate: 44100 }), o = new OscillatorNode(c, { frequency: 1000, type: 'square' }), g = c.createGain(), a = c.createAnalyser();
  eq([c.sampleRate, o.type, o.frequency.value, g.gain.value, g.gain.defaultValue], [44100, 'square', 1000, 1, 1]);
  eq(o.connect(g).connect(a).connect(c.destination), c.destination);
  g.gain.value = 0.5;
  o.start();
  throws(() => o.start(), 'InvalidStateError');
  await sleep(150);
  near(loudest(a), 1000, 25);
  const wave = new Uint8Array(a.fftSize);
  a.getByteTimeDomainData(wave);
  near(Math.max(...wave), 192, 8);
  near(Math.min(...wave), 64, 8);
  g.gain.setValueAtTime(0.5, c.currentTime);
  g.gain.linearRampToValueAtTime(0, c.currentTime + 0.05);
  await sleep(150);
  eq(g.gain.value, 0);
  a.getByteTimeDomainData(wave);
  eq(wave.every(b => b === 128), true);
  o.stop();
  await event(o, 'ended');
  throws(() => g.connect(new AudioContext().destination), 'InvalidAccessError');
  c.close();
});

test('decodeAudioData and buffer sources', async () => {
  const c = new AudioContext(), bytes = wav(0.1, 1000), b = await c.decodeAudioData(bytes);
  eq([bytes.byteLength, b.sampleRate, b.length, b.numberOfChannels, b.duration], [0, 48000, 4800, 1, 0.1]);
  near(Math.max(...b.getChannelData(0)), 0.49, 0.02);
  eq(await rejection(c.decodeAudioData(new ArrayBuffer(9))), 'EncodingError');
  await new Promise(done => c.decodeAudioData(wav(0.1), done));
  const s = c.createBufferSource(), a = c.createAnalyser();
  s.buffer = b;
  s.connect(a);
  s.start(c.currentTime + 0.02);
  const began = performance.now();
  let ended = 0;
  s.onended = () => ended++;
  await event(s, 'ended');
  ok(performance.now() - began > 60);
  eq(ended, 1);
  const l = new AudioBufferSourceNode(c, { buffer: b, loop: true, playbackRate: 2 });
  l.connect(a);
  l.start(0, 0.05);
  await sleep(200);
  near(loudest(a), 2000, 25);
  const own = c.createBuffer(2, 10, 22050);
  own.copyToChannel(new Float32Array([1, 2, 3]), 1, 8);
  eq([...own.getChannelData(1)], [0, 0, 0, 0, 0, 0, 0, 0, 1, 2]);
  c.close();
});

test('a media element in a graph', async () => {
  const a = new Audio(), c = new AudioContext(), n = c.createMediaElementSource(a), v = c.createAnalyser();
  n.connect(v).connect(c.destination);
  throws(() => c.createMediaElementSource(a), 'InvalidStateError');
  a.src = blobURL(0.4, 3000);
  await a.play();
  await sleep(150);
  near(loudest(v), 3000, 25);
  await event(a, 'ended');
  c.close();
});

test('the control bar', async () => {
  const a = mount(`<audio controls style="position:fixed;left:0;top:0" src="${blobURL(60)}"></audio>`).firstChild;
  await event(a, 'canplaythrough');
  await sleep(20);
  const press = async (x, then) => {
    const done = event(a, then);
    for (const what of ['move', 'down', 'up']) await input.mouse(what, x, 27);
    await done;
  };
  let clicks = 0, inputs = 0;
  a.addEventListener('click', e => (clicks += e.target === a));
  a.addEventListener('input', () => inputs++);
  await press(26, 'playing');
  ok(!a.paused);
  await press(26, 'pause');
  await press(170, 'seeked');
  ok(a.currentTime > 10 && a.currentTime < 50, a.currentTime);
  await press(219, 'volumechange');
  eq([a.muted, clicks, inputs], [true, 4, 0]);
});
