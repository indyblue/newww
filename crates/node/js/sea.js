'use strict';
// The program is never packed into one file with its scripts.
const { codedError } = require('internal/errors');
const none = () => { throw codedError(Error, 'ERR_NOT_IN_SINGLE_EXECUTABLE_APPLICATION', 'Operation cannot be invoked when not in a single-executable application'); };
module.exports = { isSea: () => false, getAsset: none, getAssetAsBlob: none, getRawAsset: none, getAssetKeys: none };
