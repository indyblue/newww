// Runs the cells, one at a time, with what a console knows: `await`, `_` and names that stay from cell to cell.
const { Console } = require('console');
const { PassThrough, Writable } = require('stream');
const { inspect } = require('util');
const repl = require('repl');

process.parentPort.once('message', ({ ports: [port] }) => {
  /** The cell that output belongs to, also when it comes later. */
  let cell;
  const send = (message) => port.postMessage({ cell, ...message });

  const server = repl.start({ input: new PassThrough(), output: new PassThrough(), terminal: false });
  const { context } = server;
  const output = (kind) => new Writable({ decodeStrings: false, write: (text, _encoding, done) => (send({ [kind]: String(text) }), done()) });
  context.console = new Console({ stdout: output('text'), stderr: output('error'), colorMode: true });
  context.show = (html) => send({ html: String(html) });
  context.plot = (data) => send({ html: plot(data) });
  context.table = (rows) => send({ html: table(rows) });

  const failed = (e) => {
    const text = e instanceof Error || e?.stack ? String(e.stack ?? e) : `Uncaught ${inspect(e)}`;
    send({ error: text.split('\n').filter((line) => !/^\s+at .*(node:|runner\.js)/.test(line)).join('\n') + '\n' });
  };
  process.on('uncaughtException', failed);
  process.on('unhandledRejection', failed);

  port.on('message', ({ data: { id, run, complete } }) => {
    if (complete !== undefined) return server.completer(complete, (_error, [hits, base]) => port.postMessage({ id, hits, base }));
    cell = id;
    server.eval(run, context, `cell`, (e, value) => {
      if (e) failed(/** @type {any} */ (e).err ?? e);
      else if (value !== undefined) {
        context._ = value;
        send({ text: inspect(value, { colors: true }) + '\n' });
      }
      send({ done: true, failed: !!e });
    });
  });
  port.start();
});

const escape = (text) => String(text).replace(/[&<"]/g, (c) => `&#${c.charCodeAt(0)};`);

/** Lines for a list of numbers, or for several by name. */
function plot(data) {
  /** @type {[string, number[]][]} */
  const lines = Object.entries(Array.isArray(data) || ArrayBuffer.isView(data) ? { '': data } : data).map(([name, values]) => [name, Array.from(values, Number)]);
  const all = lines.flatMap(([, values]) => values).filter(Number.isFinite);
  if (!all.length) throw new TypeError('There is nothing to plot');
  const low = all.reduce((a, b) => Math.min(a, b)), high = all.reduce((a, b) => Math.max(a, b));
  const [W, H, LEFT, TOP] = [640, 220, 52, 12];
  const y = (v) => TOP + (H - 2 * TOP) * (1 - (v - low) / (high - low || 1));
  const digits = Math.max(0, 2 - Math.floor(Math.log10(high - low || 1)));
  const grid = [0, 0.25, 0.5, 0.75, 1].map((part) => {
    const v = low + (high - low) * part;
    return `<path class="grid" d="M${LEFT} ${y(v)}H${W}"/><text x="${LEFT - 8}" y="${y(v) + 4}" text-anchor="end">${+v.toFixed(Math.min(digits, 20))}</text>`;
  });
  const paths = lines.map(([, values], i) => {
    const x = (j) => LEFT + ((W - LEFT) * j) / Math.max(1, values.length - 1);
    let pen = 'M';
    const d = values.map((v, j) => (Number.isFinite(v) ? `${pen}${x(j).toFixed(1)} ${y(v).toFixed(1)}${((pen = 'L'), '')}` : ((pen = 'M'), ''))).join('');
    return `<path class="line" style="stroke:var(--line${i % 5})" d="${d}"/>`;
  });
  const names = lines.filter(([name]) => name).map(([name], i) => `<span style="--c:var(--line${i % 5})">${escape(name)}</span>`);
  return `<figure class="plot"><svg viewBox="0 0 ${W} ${H}">${grid.join('')}${paths.join('')}</svg><figcaption>${names.join('')}</figcaption></figure>`;
}

function table(rows) {
  rows = Array.from(rows, (row) => (row !== null && typeof row === 'object' ? row : { value: row }));
  const keys = [...new Set(rows.flatMap(Object.keys))];
  const cell = (v) => (typeof v === 'number' ? `<td class="number">${v.toLocaleString()}` : `<td>${escape(v ?? '')}`);
  return `<table><thead><tr>${keys.map((k) => `<th>${escape(k)}`).join('')}<tbody>${rows.map((row) => `<tr>${keys.map((k) => cell(row[k])).join('')}`).join('')}</table>`;
}
