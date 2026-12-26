// %% [markdown]
// # A notebook
// Each cell is JavaScript, and what it returns shows up below it. **Shift+Enter** runs a cell and goes to
// the next one, *Ctrl+Shift+Enter* runs them all. Double-click a text like this to change it.
// - Names stay from cell to cell, and `await` works everywhere.
// - `require` has the modules of Node, and packages next to the notebook's file.
// - Tab completes names, as in `Math.` or `os.`

// %%
const primes = [2];
for (let n = 3; primes.length < 200; n += 2) {
  if (!primes.some((p) => n % p === 0)) primes.push(n);
}
primes.slice(-5)

// %% [markdown]
// ## Pictures
// `plot` draws numbers, `table` lists objects and `show` takes any HTML.

// %%
const x = Array.from({ length: 120 }, (_, i) => i / 10);
plot({
  'sin x': x.map(Math.sin),
  'sin x + sin 3x ⁄ 3': x.map((v) => Math.sin(v) + Math.sin(3 * v) / 3),
  damped: x.map((v) => Math.cos(2 * v) * Math.exp(-v / 4)),
});

// %%
const zlib = require('zlib');
const text = primes.join(' ').repeat(50);
table([1, 4, 6, 9].map((level) => {
  const start = performance.now();
  const { length } = zlib.gzipSync(text, { level });
  return { level, bytes: length, percent: +((100 * length) / text.length).toFixed(2), ms: +(performance.now() - start).toFixed(2) };
}));

// %%
const petals = Array.from({ length: 12 }, (_, i) =>
  `<ellipse cx="0" cy="-42" rx="13" ry="36" fill="hsl(${i * 30} 80% 60% / 70%)" transform="rotate(${i * 30})"/>`);
show(`<svg viewBox="-90 -90 180 180" width="180">${petals.join('')}<circle r="12" fill="gold"/></svg>`);

// %% [markdown]
// ## Taking time
// Output shows up as it comes. The cells run in a process of their own: the page goes on while they
// work, and *Stop* also ends `while (true);`.

// %%
for (const step of ['ready', 'steady', 'go']) {
  console.log(step);
  await new Promise((resolve) => setTimeout(resolve, 400));
}
new Map([['took', '1.2s'], ['at', new Date()]])
