// `adoptedStyleSheets` lists that notice changes, and `ElementInternals`.

const observed = (root, list) =>
  new Proxy(list, {
    set(target, key, value) {
      if (typeof key === 'string' && String(key >>> 0) === key && !(value instanceof CSSStyleSheet))
        throw new TypeError("Failed to convert value to 'CSSStyleSheet'.");
      const ok = Reflect.set(target, key, value);
      native.adopt(root, target.filter(Boolean));
      return ok;
    },
    deleteProperty(target, key) {
      const ok = Reflect.deleteProperty(target, key);
      native.adopt(root, target.filter(Boolean));
      return ok;
    },
  });

const FLAGS = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
// What form controls have works on any element that takes part in forms.
const control = name => Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, name);

class CustomStateSet extends Set {
  #element;
  constructor(element) {
    super();
    this.#element = element;
  }
  add(name) {
    native.customState(this.#element, name, true);
    return super.add(String(name));
  }
  delete(name) {
    native.customState(this.#element, name, false);
    return super.delete(name);
  }
  clear() {
    for (const name of [...this]) this.delete(name);
  }
}

const attached = new WeakSet();
let making = false;
class ElementInternals {
  #element;
  #form;
  #flags = {};
  #message = '';
  #states;
  constructor(element, form) {
    if (!making) throw new TypeError('Illegal constructor');
    this.#element = element;
    this.#form = form;
  }
  #control() {
    if (!this.#form) throw new DOMException('The target element is not a form-associated custom element.', 'NotSupportedError');
    return this.#element;
  }
  get shadowRoot() {
    return native.shadow(this.#element);
  }
  get states() {
    return (this.#states ??= new CustomStateSet(this.#element));
  }
  get form() {
    return control('form').get.call(this.#control());
  }
  get labels() {
    return control('labels').get.call(this.#control());
  }
  get willValidate() {
    return control('willValidate').get.call(this.#control());
  }
  get validity() {
    this.#control();
    const v = Object.create(ValidityState.prototype);
    for (const f of FLAGS) v[f] = !!this.#flags[f];
    v.valid = !FLAGS.some(f => v[f]);
    return v;
  }
  get validationMessage() {
    this.#control();
    return this.#message;
  }
  setValidity(flags = {}, message = '') {
    const el = this.#control();
    const bad = FLAGS.some(f => flags[f]);
    if (bad && !message) throw new TypeError('The second argument should not be empty if one or more flags in the first argument are true.');
    this.#flags = { ...flags };
    this.#message = bad ? String(message) : '';
    native.validity(el, this.#message);
  }
  checkValidity() {
    return control('checkValidity').value.call(this.#control());
  }
  reportValidity() {
    return control('reportValidity').value.call(this.#control());
  }
  setFormValue(value) {
    const el = this.#control();
    if (value instanceof FormData) native.formValue(el, [...value].flat());
    else native.formValue(el, value == null ? null : [null, value]);
  }
}
for (const name of Object.getOwnPropertyNames(Element.prototype))
  if (name === 'role' || (name.startsWith('aria') && name !== 'ariaNotify')) ElementInternals.prototype[name] = null;
Object.defineProperty(ElementInternals.prototype, Symbol.toStringTag, { value: 'ElementInternals', configurable: true });

function attachInternals() {
  const form = native.internals(this);
  if (form === undefined) throw new DOMException("Unable to attach ElementInternals to non-custom elements.", 'NotSupportedError');
  if (attached.has(this)) throw new DOMException('ElementInternals for the specified element was already attached.', 'NotSupportedError');
  attached.add(this);
  making = true;
  try {
    return new ElementInternals(this, form);
  } finally {
    making = false;
  }
}

return { observed, attachInternals, ElementInternals, CustomStateSet };
