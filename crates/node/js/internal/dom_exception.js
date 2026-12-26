'use strict';
const CODES = {
  IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
  NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InUseAttributeError: 10,
  InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14,
  InvalidAccessError: 15, TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20,
  URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25,
};
class DOMException extends Error {
  #name;
  constructor(message = '', options) {
    super(message);
    if (options !== null && typeof options === 'object') {
      this.#name = 'name' in options ? String(options.name) : 'Error';
      if ('cause' in options) Object.defineProperty(this, 'cause', { value: options.cause, configurable: true, writable: true });
    } else {
      this.#name = options === undefined ? 'Error' : String(options);
    }
    // The stack was captured before the name was known.
    const frames = String(this.stack).split('\n').filter((l) => l.startsWith('    at ') && !l.includes('internal/dom_exception'));
    const head = message ? `${this.#name}: ${message}` : this.#name;
    Object.defineProperty(this, 'stack', { value: [head, ...frames].join('\n'), configurable: true, writable: true });
  }
  get name() { return #name in this ? this.#name : 'Error'; }
  get code() { return CODES[this.name] ?? 0; }
  get [Symbol.toStringTag]() { return 'DOMException'; }
}
for (const [name, code] of Object.entries(CODES)) {
  const key = name.replace(/Error$/, '').replace(/URL/, 'Url').replace(/([a-z])([A-Z])/g, '$1_$2').toUpperCase() + '_ERR';
  const d = { value: code, enumerable: true };
  Object.defineProperty(DOMException, key, d);
  Object.defineProperty(DOMException.prototype, key, d);
}
exports.DOMException = DOMException;
