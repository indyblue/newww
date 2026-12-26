// Serves the list to other devices: a small page, updated live with server-sent events.
// Off until asked for, and only reachable with the random part of the address.
const crypto = require('crypto');
const { once } = require('events');
const http = require('http');
const os = require('os');

const PAGE = `<!doctype html>
<html lang="en">
<meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Todo</title>
<style>
  :root { color-scheme: light dark }
  body { max-width: 480px; margin: 0 auto; padding: 16px; font: 17px/1.5 system-ui, sans-serif }
  form { display: flex; gap: 8px }
  input[name] { flex: 1; min-width: 0 }
  input[name], button { font: inherit; padding: 8px 12px; border: 1px solid #8886; border-radius: 9px }
  ul { list-style: none; padding: 0 }
  label { display: flex; gap: 10px; align-items: baseline; padding: 9px 0; border-bottom: 1px solid #8883 }
  .done { opacity: .5; text-decoration: line-through }
</style>
<h1>Todo</h1>
<form><input name="text" placeholder="What needs doing?" autocomplete="off"><button>Add</button></form>
<ul></ul>
<script>
  const post = (change) => fetch('change', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(change) });
  const form = document.querySelector('form'), list = document.querySelector('ul');
  form.onsubmit = (e) => { e.preventDefault(); const text = form.text.value.trim(); if (text) post({ add: text }); form.reset(); };
  new EventSource('events').onmessage = (e) => list.replaceChildren(...JSON.parse(e.data).map((t) => {
    const item = document.createElement('li'), label = document.createElement('label'), box = document.createElement('input');
    box.type = 'checkbox'; box.checked = t.done; box.onchange = () => post({ id: t.id, done: box.checked });
    label.className = t.done ? 'done' : ''; label.append(box, t.text); item.append(label);
    return item;
  }));
</script>`;

/** Address of this machine in the local network. */
function address() {
  const all = Object.values(os.networkInterfaces()).flat();
  return all.find((a) => a.family === 'IPv4' && !a.internal)?.address ?? 'localhost';
}

/** `list` returns the todos, `change` applies `{ add }` or `{ id, done }`. */
exports.share = async ({ list, change, host = '0.0.0.0' }) => {
  const token = crypto.randomBytes(9).toString('base64url');
  const streams = new Set();
  const event = () => `data: ${JSON.stringify(list().map(({ id, text, done }) => ({ id, text, done })))}\n\n`;

  const server = http.createServer(async (req, res) => {
    const reply = (status, type, body = '') => res.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' }).end(body);
    const [, secret, name] = req.url.split('/');
    if (secret !== token) return reply(404, 'text/plain', 'Not found');
    if (req.method === 'GET' && name === '') return reply(200, 'text/html', PAGE);
    if (req.method === 'GET' && name === 'events') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' });
      res.write(event());
      streams.add(res);
      res.on('close', () => streams.delete(res));
      return;
    }
    if (req.method === 'POST' && name === 'change') {
      let body = '';
      for await (const chunk of req) {
        body += chunk;
        if (body.length > 10_000) return req.destroy();
      }
      try {
        const { add, id, done } = JSON.parse(body);
        change(typeof add === 'string' ? { add: add.slice(0, 1000) } : { id: String(id), done: !!done });
        return reply(204, 'text/plain');
      } catch {
        return reply(400, 'text/plain', 'Bad request');
      }
    }
    reply(404, 'text/plain', 'Not found');
  });
  await once(server.listen(0, host), 'listening');
  const { port } = /** @type {import('net').AddressInfo} */ (server.address());
  return {
    url: `http://${host === '0.0.0.0' ? address() : host}:${port}/${token}/`,
    update: () => streams.forEach((s) => s.write(event())),
    stop() {
      streams.forEach((s) => s.end());
      server.close();
    },
  };
};
