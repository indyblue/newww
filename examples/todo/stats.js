// The statistics window: a chart drawn on a canvas, kept up to date by the main process.

const DAYS = 14;
const DAY = 864e5;
const canvas = document.getElementById('chart');
const c = canvas.getContext('2d');
const key = (time) => new Date(time).toDateString();

let days = [];
let start = 0;
let hover = -1;

function show({ todos }) {
  const now = Date.now();
  days = Array.from({ length: DAYS }, (_, i) => {
    const time = now - (DAYS - 1 - i) * DAY;
    const on = (name) => todos.filter((t) => t[name] && key(t[name]) === key(time)).length;
    return { time, added: on('created'), done: on('completed') };
  });
  // Days in a row with something completed; today may still come.
  let streak = 0;
  for (let i = DAYS - 1; i >= 0; i--) {
    if (days[i].done) streak++;
    else if (i < DAYS - 1) break;
  }
  document.getElementById('open').textContent = todos.filter((t) => !t.done).length;
  document.getElementById('done').textContent = todos.filter((t) => t.done).length;
  document.getElementById('streak').textContent = `${streak} ${streak === 1 ? 'day' : 'days'}`;
  start = performance.now();
  requestAnimationFrame(draw);
}

function draw(now) {
  const { clientWidth: width, clientHeight: height } = canvas;
  const scale = devicePixelRatio;
  if (canvas.width !== Math.round(width * scale) || canvas.height !== Math.round(height * scale)) {
    canvas.width = width * scale;
    canvas.height = height * scale;
  }
  c.setTransform(scale, 0, 0, scale, 0, 0);
  c.clearRect(0, 0, width, height);
  c.font = '12px system-ui, sans-serif';

  const { color } = getComputedStyle(document.querySelector('p'));
  const bottom = height - 24;
  const most = Math.max(4, ...days.flatMap((d) => [d.added, d.done]));
  const y = (value) => bottom - (value / most) * (bottom - 12);

  c.textAlign = 'right';
  c.textBaseline = 'middle';
  for (let v = 0; v <= most; v += Math.ceil(most / 4)) {
    c.globalAlpha = 0.18;
    c.fillStyle = color;
    c.fillRect(28, Math.round(y(v)), width - 28, 1);
    c.globalAlpha = 1;
    c.fillText(v, 20, y(v));
  }

  const slot = (width - 28) / DAYS;
  const bar = Math.min(16, slot * 0.36);
  c.textAlign = 'center';
  days.forEach((day, i) => {
    // Bars grow one after the other.
    const t = Math.min(1, Math.max(0, (now - start - i * 25) / 350));
    const grown = 1 - (1 - t) ** 3;
    const x = 28 + slot * (i + 0.5);
    if (i === hover) {
      c.globalAlpha = 0.1;
      c.fillStyle = color;
      c.fillRect(x - slot / 2, 0, slot, bottom);
      c.globalAlpha = 1;
    }
    for (const [value, fill, left] of [[day.added, '#a9a8f5', x - bar - 1], [day.done, '#5b5bd6', x + 1]]) {
      const top = y(value * grown);
      c.fillStyle = fill;
      c.beginPath();
      c.roundRect(left, top, bar, bottom - top, [Math.min(4, bottom - top), Math.min(4, bottom - top), 0, 0]);
      c.fill();
    }
    c.fillStyle = color;
    const label = i === hover ? `${day.added} / ${day.done}` : new Date(day.time).getDate();
    c.fillText(label, x, height - 9);
  });
  if (now - start < DAYS * 25 + 350) requestAnimationFrame(draw);
}

canvas.addEventListener('mousemove', (e) => {
  const at = Math.floor((e.offsetX - 28) / ((canvas.clientWidth - 28) / DAYS));
  if (at !== hover) {
    hover = at;
    requestAnimationFrame(draw);
  }
});
canvas.addEventListener('mouseleave', () => {
  hover = -1;
  requestAnimationFrame(draw);
});
addEventListener('resize', () => requestAnimationFrame(draw));
matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => requestAnimationFrame(draw));

store.load().then(show);
store.onChange(show);

// The link gets its content right before it is followed; the app then asks where to save it.
document.getElementById('save').addEventListener('click', (e) => (e.currentTarget.href = canvas.toDataURL()));
