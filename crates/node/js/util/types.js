'use strict';
const { classOf, proxy } = native('inspect');
const is = (...names) => (v) => names.includes(classOf(v));
const typed = ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float16Array', 'Float32Array', 'Float64Array', 'BigInt64Array', 'BigUint64Array'];
const ctorName = (v) => (typeof v === 'function' ? Object.prototype.toString.call(v).slice(8, -1) : '');
module.exports = {
  isExternal: () => false,
  isArgumentsObject: is('Arguments'),
  isAsyncFunction: (v) => ctorName(v).startsWith('Async'),
  isGeneratorFunction: (v) => ctorName(v).endsWith('GeneratorFunction'),
  isGeneratorObject: is('Generator'),
  isDate: is('Date'), isRegExp: is('RegExp'), isPromise: is('Promise'), isMap: is('Map'), isSet: is('Set'),
  isMapIterator: is('Map Iterator'), isSetIterator: is('Set Iterator'), isWeakMap: is('WeakMap'), isWeakSet: is('WeakSet'),
  isArrayBuffer: is('ArrayBuffer'), isSharedArrayBuffer: is('SharedArrayBuffer'), isAnyArrayBuffer: is('ArrayBuffer', 'SharedArrayBuffer'),
  isDataView: is('DataView'), isArrayBufferView: ArrayBuffer.isView, isTypedArray: is(...typed),
  ...Object.fromEntries(typed.map((t) => [`is${t}`, is(t)])),
  isNativeError: is('Error'),
  isNumberObject: is('Number'), isStringObject: is('String'), isBooleanObject: is('Boolean'), isBigIntObject: is('BigInt'), isSymbolObject: is('Symbol'),
  isBoxedPrimitive: is('Number', 'String', 'Boolean', 'BigInt', 'Symbol'),
  isModuleNamespaceObject: is('Module'),
  isProxy: (v) => proxy(v) !== undefined,
  isKeyObject: (v) => v instanceof require('crypto').KeyObject,
  isCryptoKey: (v) => v instanceof CryptoKey,
};
