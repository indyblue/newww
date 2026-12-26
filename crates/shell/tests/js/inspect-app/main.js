const { app, BrowserWindow } = require('newww');
const greeting = 'hello';
function add(a, b) {
  let sum = a + b;
  return sum;
}
class Point { constructor(x) { this.x = x; } get double() { return this.x * 2; } }
globalThis.point = new Point(4);
console.log(greeting, { answer: add(40, 2) }, new Map([['k', 1]]));
async function later() {
  await null;
  const done = add(1, 2);
  return done;
}
later();
app.whenReady().then(() => new BrowserWindow({ show: false }).loadFile('index.html'));
globalThis.fail = () => { throw new TypeError('on purpose'); };
globalThis.tryIt = () => { try { fail(); } catch { return 'caught'; } };
globalThis.spin = () => { while (!globalThis.stop); };
