'use strict';
const { codedError } = require('internal/errors');
const missing = () => { throw codedError(Error, 'ERR_INSPECTOR_NOT_AVAILABLE', 'Inspector is not available'); };
class Session extends require('events') { connect() { missing(); } connectToMainThread() { missing(); } post() { missing(); } disconnect() {} }
module.exports = { Session, open: missing, close() {}, url: () => undefined, waitForDebugger: missing, console: globalThis.console, Network: new Proxy({}, { get: () => () => {} }) };
