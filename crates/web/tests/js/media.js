test('without anything to play', async () => {
  const a = new Audio(), log = [];
  for (const t of ['loadstart', 'error', 'play', 'emptied']) a.addEventListener(t, () => log.push(t));
  eq([a.networkState, a.readyState, a.paused, a.duration, a.currentTime, a.volume, a.error, a.buffered.length], [0, 0, true, NaN, 0, 1, null, 0]);
  eq([a.NETWORK_NO_SOURCE, HTMLMediaElement.HAVE_ENOUGH_DATA], [3, 4]);
  a.src = 'data:audio/wav,nothing';
  let name = '';
  await a.play().catch(e => (name = e.name));
  eq([name, a.networkState, a.error.code, a.error instanceof MediaError], ['NotSupportedError', 3, MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED, true]);
  await sleep();
  eq(log.join(), 'play,loadstart,error');
  await a.play().catch(e => (name += e.message));
  ok(name.includes('no supported sources'));
  a.load();
  eq(a.error, null);
});

test('controls', async () => {
  const [a, b] = mount('<audio controls>text<source></audio><audio>text</audio>').children;
  eq([a.shadowRoot, getComputedStyle(b).display], [null, 'none']);
  throws(() => a.attachShadow({ mode: 'open' }), 'NotSupportedError');
  b.controls = true;
  eq([getComputedStyle(b).display, b.offsetWidth, b.offsetHeight, b.innerText], ['inline-block', 300, 54, 'text']);
});
