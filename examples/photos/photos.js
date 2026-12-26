import { landscape } from './landscape.js';

const $ = (id) => document.getElementById(id);
const canvas = $('picture');
const bar = $('crop');

const SLIDERS = { brightness: 'Brightness', contrast: 'Contrast', saturate: 'Color', warmth: 'Warmth', blur: 'Blur', vignette: 'Vignette' };
/** An edit is never changed, only replaced, so undoing is going back in a list. `crop` is in parts of the turned picture. */
const ORIGINAL = { turns: 0, mirrored: false, crop: { x: 0, y: 0, w: 1, h: 1 }, ...Object.fromEntries(Object.keys(SLIDERS).map((k) => [k, 0])) };

let source;
let edits = [ORIGINAL];
let at = 0;
let before = false;

const edit = () => edits[at];
/** Moves of one slider after another make one step. */
let touched;
function change(values, slider) {
  edits.length = at + 1;
  if (!slider || slider !== touched) at++;
  edits[at] = { ...edits.at(-1), ...values };
  touched = slider;
  draw();
}
function go(steps) {
  at = Math.max(0, Math.min(edits.length - 1, at + steps));
  touched = undefined;
  draw();
}

const filter = (e, scale) =>
  [
    `brightness(${1 + e.brightness / 100})`,
    `contrast(${1 + e.contrast / 100})`,
    `saturate(${1 + e.saturate / 100})`,
    e.blur && `blur(${(e.blur / 10) * scale}px)`,
  ]
    .filter(Boolean)
    .join(' ');

/** The size of the edited picture. */
function size(e) {
  const [w, h] = e.turns % 2 ? [source.height, source.width] : [source.width, source.height];
  return [Math.max(1, Math.round(w * e.crop.w)), Math.max(1, Math.round(h * e.crop.h))];
}
/** Draws the edited picture over the whole of a canvas. */
function paint(canvas, e) {
  const { width, height } = canvas;
  const c = canvas.getContext('2d');
  const [w, h] = [width / e.crop.w, height / e.crop.h];
  c.save();
  c.filter = filter(e, Math.max(w, h) / 1000);
  c.translate(w / 2 - e.crop.x * w, h / 2 - e.crop.y * h);
  c.scale(e.mirrored ? -1 : 1, 1);
  c.rotate((e.turns * Math.PI) / 2);
  const [sw, sh] = e.turns % 2 ? [h, w] : [w, h];
  c.drawImage(source, -sw / 2, -sh / 2, sw, sh);
  c.restore();
  if (e.warmth) {
    c.save();
    c.globalCompositeOperation = 'soft-light';
    c.globalAlpha = Math.abs(e.warmth) / 100;
    c.fillStyle = e.warmth > 0 ? '#ff9a2e' : '#2e8cff';
    c.fillRect(0, 0, width, height);
    c.restore();
  }
  if (e.vignette) {
    const shade = c.createRadialGradient(width / 2, height / 2, Math.min(width, height) * 0.3, width / 2, height / 2, Math.hypot(width, height) / 2);
    shade.addColorStop(0, '#0000');
    shade.addColorStop(1, `rgb(0 0 0 / ${Math.abs(e.vignette)}%)`);
    c.fillStyle = shade;
    c.fillRect(0, 0, width, height);
  }
}

function draw() {
  const e = before ? { ...edit(), ...Object.fromEntries(Object.keys(SLIDERS).map((k) => [k, 0])) } : edit();
  const [w, h] = size(e);
  const room = document.querySelector('main').getBoundingClientRect();
  const fit = Math.min((room.width - 48) / w, (room.height - 48) / h, 1);
  const shown = [w * fit, h * fit].map((v) => Math.max(1, Math.round(v)));
  Object.assign(canvas, { width: shown[0] * devicePixelRatio, height: shown[1] * devicePixelRatio });
  Object.assign(canvas.style, { width: `${shown[0]}px`, height: `${shown[1]}px` });
  paint(canvas, e);
  for (const input of $('sliders').querySelectorAll('input')) input.nextElementSibling.value = input.value = edit()[input.name];
  $('info').textContent = `${w} × ${h}`;
  count();
}

// The histogram, of a small copy. An answer that comes too late is dropped.
const worker = new Worker('worker.js');
const small = new OffscreenCanvas(200, 200);
let asked = 0;
let levels;
function count() {
  const c = small.getContext('2d', { willReadFrequently: true });
  c.drawImage(canvas, 0, 0, 200, 200);
  const pixels = c.getImageData(0, 0, 200, 200).data;
  worker.postMessage({ id: ++asked, pixels }, [pixels.buffer]);
}
worker.onmessage = ({ data: { id, counts } }) => {
  if (id !== asked) return;
  levels = counts;
  const c = $('histogram').getContext('2d');
  const { width, height } = c.canvas;
  c.clearRect(0, 0, width, height);
  // A few levels that many pixels share would flatten the rest.
  const top = counts.flatMap((l) => [...l]).sort((a, b) => b - a)[8] || 1;
  c.globalCompositeOperation = 'lighter';
  counts.forEach((list, i) => {
    c.fillStyle = ['#e0413a', '#2fae55', '#3a6df0'][i];
    c.beginPath();
    c.moveTo(0, height);
    list.forEach((n, x) => c.lineTo((x * width) / 255, height - Math.min(1, n / top) * height));
    c.lineTo(width, height);
    c.fill();
  });
  c.globalCompositeOperation = 'source-over';
  canvas.dataset.counted = id;
};

/** Stretches the levels of the picture over the whole range, but for the darkest and lightest hundredth. */
function improve() {
  const all = levels[0].map((n, i) => n + levels[1][i] + levels[2][i]);
  const total = all.reduce((a, b) => a + b);
  const level = (part) => {
    let sum = 0;
    return all.findIndex((n) => (sum += n) >= total * part) / 255;
  };
  const [dark, light] = [level(0.01), level(0.99)];
  const e = edit();
  const contrast = Math.min(2, 0.96 / Math.max(0.1, light - dark));
  // `contrast()` turns around the middle, so the middle of the levels has to be there.
  const brightness = 0.5 / Math.max(0.2, (dark + light) / 2);
  const percent = (now, factor) => Math.round(Math.max(-100, Math.min(100, (1 + now / 100) * factor * 100 - 100)));
  change({ brightness: percent(e.brightness, brightness), contrast: percent(e.contrast, contrast), saturate: Math.max(e.saturate, 12) });
}

const blob = (type) => {
  const full = new OffscreenCanvas(...size(edit()));
  paint(full, edit());
  return full.convertToBlob({ type, quality: 0.92 });
};
const turn = (by) => {
  const { x, y, w, h } = edit().crop;
  // The crop turns with the picture.
  change({ turns: (edit().turns + (edit().mirrored ? -by : by) + 4) % 4, crop: by > 0 ? { x: 1 - y - h, y: x, w: h, h: w } : { x: y, y: 1 - x - w, w: h, h: w } });
};
const commands = {
  async show(bytes) {
    try {
      source = await createImageBitmap(new Blob([bytes]));
    } catch {
      $('info').textContent = 'This file is no picture.';
      return;
    }
    edits = [ORIGINAL];
    go(-at);
  },
  async save(name, type) {
    photos.write(name, new Uint8Array(await (await blob(type)).arrayBuffer()));
    $('info').textContent = 'Saved.';
  },
  async copy() {
    photos.copy(new Uint8Array(await (await blob('image/png')).arrayBuffer()));
    $('info').textContent = 'Copied.';
  },
  undo: () => go(-1),
  redo: () => go(1),
  left: () => turn(-1),
  right: () => turn(1),
  mirror: () => change({ mirrored: !edit().mirrored, crop: { ...edit().crop, x: 1 - edit().crop.x - edit().crop.w } }),
  reset: () => change(ORIGINAL),
  improve,
};
photos.onCommand((name, ...args) => commands[name](...args));

for (const [name, label] of Object.entries(SLIDERS)) {
  const min = name === 'blur' || name === 'vignette' ? 0 : -100;
  $('sliders').insertAdjacentHTML('beforeend', `<label><span>${label}</span><input type="range" name="${name}" min="${min}" max="100" /><output></output></label>`);
}
$('sliders').addEventListener('input', ({ target }) => change({ [target.name]: target.valueAsNumber }, target.name));
$('sliders').addEventListener('change', () => (touched = undefined));
$('sliders').addEventListener('dblclick', ({ target }) => target.name && change({ [target.name]: 0 }));
document.addEventListener('click', ({ target }) => commands[target.dataset?.do]?.());
for (const type of ['pointerdown', 'pointerup', 'pointerleave']) $('before').addEventListener(type, () => ((before = type === 'pointerdown'), draw()));

// Cropping: the part of the picture between where the button went down and where it came up.
let start;
const point = (event) => {
  const r = canvas.getBoundingClientRect();
  return [(event.clientX - r.x) / r.width, (event.clientY - r.y) / r.height].map((v) => Math.max(0, Math.min(1, v)));
};
const area = (event) => {
  const [x, y] = point(event);
  return { x: Math.min(x, start[0]), y: Math.min(y, start[1]), w: Math.abs(x - start[0]), h: Math.abs(y - start[1]) };
};
$('frame').addEventListener('pointerdown', (event) => {
  if (event.button) return;
  event.preventDefault();
  $('frame').setPointerCapture(event.pointerId);
  start = point(event);
});
$('frame').addEventListener('pointermove', (event) => {
  if (!start) return;
  bar.hidden = false;
  bar.style.inset = (({ x, y, w, h }) => [y, 1 - x - w, 1 - y - h, x].map((v) => `${v * 100}%`).join(' '))(area(event));
});
$('frame').addEventListener('pointerup', (event) => {
  if (!start) return;
  const { x, y, w, h } = area(event);
  start = undefined;
  bar.hidden = true;
  const old = edit().crop;
  if (w > 0.02 && h > 0.02) change({ crop: { x: old.x + x * old.w, y: old.y + y * old.h, w: w * old.w, h: h * old.h } });
});
addEventListener('keydown', ({ key }) => {
  if (key === 'Escape') bar.hidden = !(start = undefined);
});

addEventListener('dragover', (event) => event.preventDefault());
addEventListener('drop', (event) => {
  event.preventDefault();
  if (event.dataTransfer.files[0]) photos.dropped(event.dataTransfer.files[0]);
});
addEventListener('resize', draw);

source = landscape(1600, 1000);
draw();
