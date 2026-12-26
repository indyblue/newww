// What preload scripts can use without `require`. The page has none of it: libraries also take
// it for a sign of Node.
'use strict';
module.exports = { process: require('process'), Buffer: require('buffer').Buffer, global: globalThis };
