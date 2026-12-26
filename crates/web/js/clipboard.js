// `navigator.clipboard.read` and `write`, and `ClipboardItem`.
'use strict';

const io = native('web/clipboard');

class ClipboardItem {
  #data;
  presentationStyle = 'unspecified';
  /** Values are strings, blobs, or promises of them. */
  constructor(data) {
    if (!data || !Object.keys(data).length) throw new TypeError('A ClipboardItem needs at least one type');
    this.#data = { ...data };
  }
  get types() {
    return Object.keys(this.#data);
  }
  async getType(type) {
    if (!Object.hasOwn(this.#data, type)) throw new DOMException(`No ${type} in this item`, 'NotFoundError');
    const value = await this.#data[type];
    return value instanceof Blob ? value : new Blob([value], { type });
  }
  static supports(type) {
    return /^(text\/(plain|html)|image\/png|web [\w.+-]+\/[\w.+-]+)$/.test(type);
  }
}

exports.ClipboardItem = ClipboardItem;
exports.read = async () => {
  const types = io.formats().filter((t) => /^(text\/(plain|html)|image\/png|web .*)$/.test(t));
  if (!types.length) return [];
  return [new ClipboardItem(Object.fromEntries(types.map((type) => [type, new Blob([io.get(type) ?? ''], { type })])))];
};
exports.write = async ([item]) => {
  if (!item) return;
  const data = [];
  for (const type of item.types) {
    if (!ClipboardItem.supports(type)) throw new DOMException(`Type ${type} not supported on write.`, 'NotAllowedError');
    data.push([type, new Uint8Array(await (await item.getType(type)).arrayBuffer())]);
  }
  io.set(data);
};
