'use strict';
// Messages between `child_process.fork` and its child, over a Unix socket whose path the child
// finds in its environment. They are lines of JSON, or with `serialization: 'advanced'`, structured
// clones after their length. A path for those starts with `ADVANCED`.
const { Buffer } = require('buffer');
const process = require('process');
const { codedError, invalidArgType, checkFunction, checkObject } = require('internal/errors');
const VARIABLE = 'NEWWW_IPC', ADVANCED = 'advanced:';
const nextTick = (f, ...a) => native('timers').nextTick(f, ...a);

/** Turns messages into bytes, and bytes, as they come, into lists of messages. */
function json() {
  let rest = '';
  const { StringDecoder } = require('string_decoder'), decoder = new StringDecoder('utf8');
  return {
    encode: (message) => `${JSON.stringify(message)}\n`,
    decode(b) {
      const lines = (rest + decoder.write(b)).split('\n');
      rest = lines.pop();
      return lines.filter(Boolean).map((l) => JSON.parse(l));
    },
  };
}
function clones() {
  const { serialize, deserialize } = require('internal/serialize');
  let parts = [], size = 0;
  return {
    encode(message) {
      const b = serialize(message), head = Buffer.alloc(4);
      head.writeUInt32LE(b.length);
      return Buffer.concat([head, b]);
    },
    decode(b) {
      parts.push(b);
      size += b.length;
      const out = [];
      while (size >= 4) {
        if (parts[0].length < 4) parts = [Buffer.concat(parts)];
        const n = 4 + parts[0].readUInt32LE(0);
        if (size < n) break;
        const all = parts.length === 1 ? parts[0] : Buffer.concat(parts);
        out.push(deserialize(all.subarray(4, n)));
        parts = [all.subarray(n)];
        size -= n;
      }
      return out;
    },
  };
}

function setup(target, advanced, write, close, setRef) {
  const format = advanced ? clones() : json();
  target.connected = true;
  target.channel = target._channel = { ref: () => setRef(true), unref: () => setRef(false) };
  target.send = (message, handle, options, cb) => {
    if (typeof handle === 'function') { cb = handle; handle = undefined; } else if (typeof options === 'function') { cb = options; options = undefined; }
    if (message === undefined) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "message" argument must be specified');
    if (!['string', 'object', 'number', 'boolean', ...(advanced ? ['bigint'] : [])].includes(typeof message)) throw invalidArgType('message', ['string', 'object', 'number', 'boolean'], message);
    if (options !== undefined) checkObject(options, 'options');
    if (handle && !['Server', 'Socket'].includes(handle.constructor?.name)) throw codedError(TypeError, 'ERR_INVALID_HANDLE_TYPE', 'This handle type cannot be sent');
    if (handle != null) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Sending handles is not supported');
    if (cb !== undefined) checkFunction(cb);
    if (!target.connected) {
      const e = codedError(Error, 'ERR_IPC_CHANNEL_CLOSED', 'Channel closed');
      if (cb) nextTick(cb, e); else nextTick(() => target.emit('error', e));
      return false;
    }
    return write(format.encode(message), cb ?? (() => {}));
  };
  target.disconnect = () => {
    if (!target.connected) { target.emit('error', codedError(Error, 'ERR_IPC_DISCONNECTED', 'IPC channel is already disconnected')); return; }
    target.connected = false;
    close();
  };
  let over = false;
  return {
    // Each on its own, as a listener may throw.
    data(b) { for (const m of format.decode(b)) nextTick(() => target.emit(typeof m?.cmd === 'string' && m.cmd.startsWith('NODE_') ? 'internalMessage' : 'message', m, undefined)); },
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
function parent(child, env, advanced) {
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
  env[VARIABLE] = (advanced ? ADVANCED : '') + file;
  const channel = setup(child, advanced, (text, cb) => (socket ? socket.write(text, cb) : waiting.push([text, cb]) < 1000),
    () => { if (socket) socket.end(); }, (on) => { refed = on; if (on) socket?.ref(); else socket?.unref(); });
  return (done) => {
    if (socket && !socket.closed) { onEnd = done; return; }
    if (!socket) { stop(); for (const [, cb] of waiting) cb(codedError(Error, 'ERR_IPC_CHANNEL_CLOSED', 'Channel closed')); channel.end(); }
    done();
  };
}

/** In the child, when `process` is set up. */
function child(process, file) {
  const advanced = file.startsWith(ADVANCED);
  const p = native('pipe'), pipe = p.connect(advanced ? file.slice(ADVANCED.length) : file);
  let reading = false;
  const channel = setup(process, advanced, (text, cb) => {
    let e = null;
    // Not later: the process may exit right after sending.
    try { p.writeSync(pipe, Buffer.from(text)); } catch (x) { e = x; }
    nextTick(cb, e);
    return !e;
  }, () => { p.hangUp(pipe); if (!reading) { p.close(pipe); nextTick(channel.end); } }, (on) => p.setRef(pipe, on));
  const read = () => p.read(pipe, (e, b) => { if (e || !b) { p.close(pipe); channel.end(); } else { read(); channel.data(Buffer.from(b.buffer, b.byteOffset, b.length)); } });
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
