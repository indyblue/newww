'use strict';
// Not implemented. Packages load this module for its constants, and to see if it is there.
const { codedError } = require('internal/errors');
const missing = () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'HTTP/2 is not supported'); };
class Http2ServerRequest {}
class Http2ServerResponse {}
const header = (name) => [`HTTP2_HEADER_${name.replace(/^:/, '').replaceAll('-', '_').toUpperCase()}`, name];
const constants = {
  ...Object.fromEntries([':status', ':method', ':authority', ':scheme', ':path', ':protocol', 'accept', 'accept-encoding', 'accept-language', 'authorization', 'cache-control', 'connection', 'content-encoding', 'content-length', 'content-type', 'cookie', 'date', 'etag', 'expect', 'host', 'keep-alive', 'location', 'origin', 'proxy-connection', 'range', 'referer', 'server', 'set-cookie', 'te', 'transfer-encoding', 'upgrade', 'user-agent', 'http2-settings'].map(header)),
  ...Object.fromEntries(require('http').METHODS.map((m) => [`HTTP2_METHOD_${m.replaceAll('-', '_')}`, m])),
  NGHTTP2_NO_ERROR: 0, NGHTTP2_PROTOCOL_ERROR: 1, NGHTTP2_INTERNAL_ERROR: 2, NGHTTP2_FLOW_CONTROL_ERROR: 3, NGHTTP2_SETTINGS_TIMEOUT: 4, NGHTTP2_STREAM_CLOSED: 5, NGHTTP2_FRAME_SIZE_ERROR: 6,
  NGHTTP2_REFUSED_STREAM: 7, NGHTTP2_CANCEL: 8, NGHTTP2_COMPRESSION_ERROR: 9, NGHTTP2_CONNECT_ERROR: 10, NGHTTP2_ENHANCE_YOUR_CALM: 11, NGHTTP2_INADEQUATE_SECURITY: 12, NGHTTP2_HTTP_1_1_REQUIRED: 13,
};
module.exports = {
  constants, Http2ServerRequest, Http2ServerResponse, connect: missing, createServer: missing, createSecureServer: missing, performServerHandshake: missing,
  getDefaultSettings: missing, getPackedSettings: missing, getUnpackedSettings: missing, sensitiveHeaders: Symbol('nodejs.http2.sensitiveHeaders'),
};
