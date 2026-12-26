'use strict';
const { finished, _pipelineImpl } = require('stream');
const { checkBoolean } = require('internal/errors');
module.exports = {
  finished(stream, options) {
    if (options?.cleanup !== undefined) checkBoolean(options.cleanup, 'cleanup');
    return new Promise((resolve, reject) => {
      const cleanup = finished(stream, options, (e) => { if (options?.cleanup) cleanup(); if (e) reject(e); else resolve(); });
    });
  },
  pipeline(...streams) {
    const last = streams.at(-1);
    const options = last && typeof last === 'object' && typeof last.on !== 'function' && !last[Symbol.asyncIterator] && !last[Symbol.iterator] && !last.readable && !(last instanceof WritableStream) ? streams.pop() : undefined;
    return new Promise((resolve, reject) => { _pipelineImpl(streams, (e, v) => (e ? reject(e) : resolve(v)), options); });
  },
};
