'use strict';
const { Buffer } = require('buffer');
const { invalidArgType } = require('internal/errors');
const isBytes = (c) => c instanceof ArrayBuffer || ArrayBuffer.isView(c);
async function buffer(stream) {
  const parts = [];
  for await (const c of stream) parts.push(isBytes(c) ? (ArrayBuffer.isView(c) ? Buffer.from(c.buffer, c.byteOffset, c.byteLength) : Buffer.from(c)) : Buffer.from(String(c)));
  return Buffer.concat(parts);
}
async function text(stream) {
  const decoder = new TextDecoder();
  let out = '';
  for await (const c of stream) {
    if (typeof c !== 'string' && !isBytes(c)) throw invalidArgType('chunk', ['string', 'ArrayBuffer', 'ArrayBufferView'], c);
    out += typeof c === 'string' ? c : decoder.decode(c, { stream: true });
  }
  return out + decoder.decode();
}
module.exports = {
  buffer, text,
  bytes: async (s) => new Uint8Array(await buffer(s)),
  arrayBuffer: async (s) => { const b = await buffer(s); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); },
  json: async (s) => JSON.parse(await text(s)),
  blob: async (s) => new Blob([await buffer(s)]),
};
