const css = (e, p = 'opacity') => getComputedStyle(e)[p];
const box = () => mount('<div id=d style="opacity:.5;width:10px"></div>').firstChild;
test('timing', async () => {
  const d = box(), events = [];
  const a = d.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1000, id: 'x' });
  a.pause();
  a.currentTime = 250;
  eq([css(d), a.playState, a.id, a.effect.getComputedTiming().progress, d.getAnimations().length], ['0.25', 'paused', 'x', 0.25, 1]);
  a.effect.updateTiming({ iterations: 2, direction: 'alternate' });
  a.currentTime = 1250;
  eq([css(d), a.effect.getComputedTiming().currentIteration], ['0.75', 1]);
  a.onfinish = e => events.push(e.type, e.currentTime);
  a.finish();
  eq(await a.finished, a);
  await 0;
  eq([css(d), a.playState, events.join(), d.getAnimations().length], ['0.5', 'finished', 'finish,2000', 0]);
});
test('it plays by itself', async () => {
  const d = box(), seen = [];
  const a = d.animate({ width: ['10px', '110px'], easing: 'linear' }, { duration: 60, fill: 'forwards' });
  while (a.playState === 'running') { seen.push(parseFloat(css(d, 'width'))); await frame(); }
  await a.finished;
  ok(seen.some(w => w > 10 && w < 110), String(seen));
  eq(css(d, 'width'), '110px');
  a.commitStyles();
  a.cancel();
  eq([css(d, 'width'), d.style.width, a.playState], ['110px', '110px', 'idle']);
});
test('cancel, reverse, keyframes', async () => {
  const d = box();
  const a = d.animate([{ transform: 'none' }, { transform: 'translateX(10px)', offset: 0.2, easing: 'steps(1)' }, { transform: 'translateX(20px)' }], 1e4);
  eq(a.effect.getKeyframes().map(k => k.computedOffset).join(), '0,0.2,1');
  a.pause();
  a.currentTime = 5000;
  eq(css(d, 'transform'), 'matrix(1, 0, 0, 1, 10, 0)');
  let error;
  a.finished.catch(e => error = e.name);
  a.cancel();
  await 0; await 0;
  eq([error, css(d, 'transform')], ['AbortError', 'none']);
  const b = d.animate({ opacity: [0, 1] }, 1000);
  b.finish();
  await b.finished;
  b.reverse();
  ok(b.currentTime > 900 && b.playState === 'running', b.currentTime);
  b.cancel();
  throws(() => d.animate([], -1), 'TypeError');
  throws(() => d.animate([{ offset: 2 }], 1), 'TypeError');
});
test('CSS transitions are listed', async () => {
  const d = box();
  css(d);
  d.style.transition = 'opacity 40ms';
  d.style.opacity = 1;
  const [t] = d.getAnimations();
  eq([t.transitionProperty, t instanceof CSSTransition, t.playState], ['opacity', true, 'running']);
  await t.finished;
  eq(d.getAnimations().length, 0);
});
