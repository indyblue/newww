'use strict';
const { codedError } = require('internal/errors');
const missing = () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'UDP sockets are not supported'); };
module.exports = { createSocket: missing, Socket: class Socket extends require('events') { constructor() { super(); missing(); } } };
