'use strict';
/** Property `name` of `target`, made by `make` when first read. */
module.exports = (target, name, make) => {
  const define = (value) => Object.defineProperty(target, name, { value, writable: true, enumerable: true, configurable: true });
  Object.defineProperty(target, name, {
    enumerable: true, configurable: true,
    get() { const value = make(); define(value); return value; },
    set(value) { define(value); },
  });
};
