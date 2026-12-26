/** Something to edit before a picture is opened: hills in the evening, a little pale. */
export function landscape(width, height) {
  const canvas = new OffscreenCanvas(width, height);
  const c = canvas.getContext('2d');
  // The same picture every time
  let seed = 7;
  const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const fade = (y0, y1, ...colors) => {
    const g = c.createLinearGradient(0, y0, 0, y1);
    colors.forEach((color, i) => g.addColorStop(i / (colors.length - 1), color));
    return g;
  };

  c.fillStyle = fade(0, height * 0.7, '#6c7fa6', '#a99bb4', '#dcb0a0', '#ecd2ac');
  c.fillRect(0, 0, width, height);
  const sun = c.createRadialGradient(width * 0.68, height * 0.5, 0, width * 0.68, height * 0.5, height * 0.5);
  [['#fff6dc', 0], ['#fff0cc', 0.09], ['rgb(255 226 170 / 0.55)', 0.11], ['rgb(255 220 170 / 0)', 1]].forEach(([color, at]) => sun.addColorStop(at, color));
  c.fillStyle = sun;
  c.fillRect(0, 0, width, height);

  // Clouds
  c.save();
  c.filter = 'blur(9px)';
  for (let i = 0; i < 26; i++) {
    c.fillStyle = `rgb(255 236 226 / ${0.1 + random() * 0.2})`;
    c.beginPath();
    c.ellipse(random() * width, height * (0.08 + random() * 0.3), 80 + random() * 190, 6 + random() * 17, 0, 0, Math.PI * 2);
    c.fill();
  }
  c.restore();

  // Hills, from far to near
  const hills = ['#8f8fae', '#74809c', '#5a7083', '#465f66', '#3a4f4a'];
  hills.forEach((color, i) => {
    const base = height * (0.56 + i * 0.09);
    const waves = [1, 2, 3, 5].map((n) => [(n * (2 + i * 0.7) * Math.PI) / width, random() * 7, (height * (0.075 - i * 0.006)) / n]);
    c.fillStyle = fade(base - height * 0.1, height, color, hills[Math.min(i + 1, 4)]);
    c.beginPath();
    c.moveTo(0, height);
    const top = (x) => waves.reduce((y, [f, phase, size]) => y + Math.sin(x * f + phase) * size, base);
    for (let x = 0; x <= width; x += 8) c.lineTo(x, top(x));
    c.lineTo(width, height);
    c.fill();
    if (i < 3) return;
    // Firs
    c.fillStyle = ['#36504f', '#283b38'][i - 3];
    for (let n = 0; n < 60; n++) {
      const x = random() * width;
      const h = height * (0.03 + random() * 0.04) * (i - 1.6);
      const y = top(x) + 6;
      c.beginPath();
      for (const part of [0, 0.25, 0.5]) {
        c.moveTo(x, y - h + part * h * 0.8);
        c.lineTo(x + h * (0.12 + part * 0.22), y - h * (0.62 - part));
        c.lineTo(x - h * (0.12 + part * 0.22), y - h * (0.62 - part));
      }
      c.fill();
    }
  });
  return canvas;
}
