'use strict';
const { Buffer } = require('buffer');
async function bytes(stream) {
  const parts = [];
  for await (const c of stream) parts.push(typeof c === 'string' ? Buffer.from(c) : c instanceof ArrayBuffer ? Buffer.from(c) : c);
  return Buffer.concat(parts);
}
const text = async (s) => new TextDecoder().decode(await bytes(s));
module.exports = {
  buffer: bytes, bytes: async (s) => new Uint8Array(await bytes(s)), text,
  arrayBuffer: async (s) => { const b = await bytes(s); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); },
  json: async (s) => JSON.parse(await text(s)),
  blob: async (s) => new Blob([await bytes(s)]),
};
