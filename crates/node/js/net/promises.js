'use strict';
const net = require('net');
const { AbortError, checkSignal } = require('internal/errors');
/** Waits for `event` of what `start` makes, which is destroyed when `signal` says so before. */
async function wait(start, event, signal, end) {
  checkSignal(signal);
  if (signal?.aborted) throw new AbortError(undefined, { cause: signal.reason });
  const o = start(), { promise, resolve, reject } = Promise.withResolvers();
  const abort = () => { reject(new AbortError(undefined, { cause: signal.reason })); end(o); };
  o.once(event, resolve);
  o.once('error', reject);
  signal?.addEventListener('abort', abort, { once: true });
  try { await promise; } finally {
    o.off('error', reject);
    signal?.removeEventListener('abort', abort);
  }
  return o;
}
const connect = (options) => { const { signal, ...rest } = options ?? {}; return wait(() => net.connect(rest), 'connect', signal, (s) => s.destroy()); };
async function listen(options) {
  const { signal, connectionListener, ...rest } = options ?? {};
  const server = await wait(() => net.createServer(rest, connectionListener).listen('path' in rest ? rest : { port: 0, ...rest }), 'listening', signal, (s) => s.close());
  signal?.addEventListener('abort', () => server.close(), { once: true });
  return server;
}
module.exports = { connect, listen };
