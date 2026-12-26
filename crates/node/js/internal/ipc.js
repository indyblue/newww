'use strict';
// Messages between `child_process.fork` and its child: lines of JSON over a Unix socket, whose
// path the child finds in its environment.
const { codedError, invalidArgType, checkFunction } = require('internal/errors');
const VARIABLE = 'NEWWW_IPC';
const nextTick = (f, ...a) => native('timers').nextTick(f, ...a);

function setup(target, write, close, setRef) {
  let rest = '';
  const { StringDecoder } = require('string_decoder'), decoder = new StringDecoder('utf8');
  target.connected = true;
  target.channel = target._channel = { ref: () => setRef(true), unref: () => setRef(false) };
  target.send = (message, handle, options, cb) => {
    if (typeof handle === 'function') { cb = handle; handle = undefined; } else if (typeof options === 'function') { cb = options; options = undefined; }
    if (message === undefined) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "message" argument must be specified');
    if (!['string', 'object', 'number', 'boolean'].includes(typeof message)) throw invalidArgType('message', ['string', 'object', 'number', 'boolean'], message);
    if (handle != null) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Sending handles is not supported');
    if (cb !== undefined) checkFunction(cb);
    if (!target.connected) {
      const e = codedError(Error, 'ERR_IPC_CHANNEL_CLOSED', 'Channel closed');
      if (cb) nextTick(cb, e); else nextTick(() => target.emit('error', e));
      return false;
    }
    return write(`${JSON.stringify(message)}\n`, cb ?? (() => {}));
  };
  target.disconnect = () => {
    if (!target.connected) { target.emit('error', codedError(Error, 'ERR_IPC_DISCONNECTED', 'IPC channel is already disconnected')); return; }
    target.connected = false;
    close();
  };
  let over = false;
  return {
    data(b) {
      const lines = (rest + decoder.write(b)).split('\n');
      rest = lines.pop();
      for (const l of lines) if (l) target.emit('message', JSON.parse(l), undefined);
    },
    end() {
      if (over) return;
      over = true;
      target.connected = false;
      target.channel = target._channel = null;
      target.emit('disconnect');
    },
  };
}

/** In the parent, before the child starts: listens, and returns what to do when it has ended. */
function parent(child, env) {
  const net = require('net'), fs = require('fs'), path = require('path');
  const dir = fs.mkdtempSync(path.join(require('os').tmpdir(), 'ipc-')), file = path.join(dir, 's');
  let socket = null, refed = true, onEnd = null, waiting = [];
  const server = net.createServer((s) => {
    socket = s;
    stop();
    s.on('data', channel.data);
    s.on('error', () => {});
    s.on('close', () => { channel.end(); onEnd?.(); });
    if (!refed) s.unref();
    for (const [text, cb] of waiting) s.write(text, cb);
    if (!child.connected) s.end();
    waiting = [];
  });
  const stop = () => { server.close(); fs.rmSync(dir, { recursive: true, force: true }); };
  server.listen(file);
  // The child itself keeps the process waiting.
  server.unref();
  env[VARIABLE] = file;
  const channel = setup(child, (text, cb) => (socket ? socket.write(text, cb) : waiting.push([text, cb]) < 1000),
    () => { if (socket) socket.end(); }, (on) => { refed = on; if (on) socket?.ref(); else socket?.unref(); });
  return (done) => {
    if (socket && !socket.closed) { onEnd = done; return; }
    if (!socket) { stop(); for (const [, cb] of waiting) cb(codedError(Error, 'ERR_IPC_CHANNEL_CLOSED', 'Channel closed')); channel.end(); }
    done();
  };
}

/** In the child, when `process` is set up. */
function child(process, file) {
  const p = native('pipe'), pipe = p.connect(file);
  let reading = false;
  const channel = setup(process, (text, cb) => {
    let e = null;
    // Not later: the process may exit right after sending.
    try { p.writeSync(pipe, Buffer.from(text)); } catch (x) { e = x; }
    nextTick(cb, e);
    return !e;
  }, () => { p.hangUp(pipe); if (!reading) { p.close(pipe); nextTick(channel.end); } }, (on) => p.setRef(pipe, on));
  const read = () => p.read(pipe, (e, b) => { if (e || !b) { p.close(pipe); channel.end(); } else { read(); channel.data(b); } });
  // Only a child that wants messages is kept waiting for them. Until then they stay in the pipe.
  const wanted = (name) => name === 'message' || name === 'disconnect';
  process.on('newListener', (name) => {
    if (!wanted(name) || !process.connected) return;
    if (!reading) { reading = true; nextTick(read); }
    p.setRef(pipe, true);
  });
  process.on('removeListener', (name) => { if (wanted(name) && !process.listenerCount('message') && !process.listenerCount('disconnect')) p.setRef(pipe, false); });
}
module.exports = { parent, child, VARIABLE };
