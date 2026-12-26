// `clipboard`, for the main process and preload scripts. `io` has the native functions.
'use strict';

const { Buffer } = require('buffer');

const TEXT = 'text/plain';
const HTML = 'text/html';
const RTF = 'text/rtf';
const PNG = 'image/png';

module.exports = (io, nativeImage) => {
  const get = (type) => {
    const bytes = io.clipboardGet(type);
    return bytes && Buffer.from(bytes.buffer);
  };
  const text = (type) => get(type)?.toString() ?? '';
  const set = (items) => io.clipboardSet(Object.entries(items).map(([type, data]) => [type, Buffer.from(data)]));
  const clipboard = {
    readText: () => text(TEXT),
    writeText: (value) => clipboard.write({ text: value }),
    readHTML: () => text(HTML),
    writeHTML: (html) => clipboard.write({ html }),
    readRTF: () => text(RTF),
    writeRTF: (rtf) => clipboard.write({ rtf }),
    /** The first address on the clipboard, with a title if the program that put it there gave one. */
    readBookmark() {
      const [url = '', title = ''] = (text('text/x-moz-url') || text('text/uri-list')).split(/\r?\n/);
      return { title, url };
    },
    writeBookmark: (title, url) => clipboard.write({ bookmark: title, text: url }),
    /** Replaces the clipboard with one or more forms of the same thing. */
    write(data) {
      const items = {};
      if (data.text !== undefined) items[TEXT] = String(data.text);
      if (data.html !== undefined) items[HTML] = String(data.html);
      if (data.rtf !== undefined) items[RTF] = String(data.rtf);
      if (data.image && !data.image.isEmpty()) items[PNG] = data.image.toPNG();
      if (data.bookmark !== undefined) items['text/x-moz-url'] = `${data.text ?? ''}\n${data.bookmark}`;
      set(items);
    },
    /** Any text format by its MIME type. */
    read: text,
    availableFormats: () => io.clipboardFormats(),
    has: (format) => io.clipboardFormats().includes(format),
    readBuffer: (format) => get(format) ?? Buffer.alloc(0),
    writeBuffer: (format, data) => set({ [format]: data }),
    clear: () => set({}),
  };
  if (nativeImage) {
    clipboard.readImage = () => nativeImage.createFromBuffer(get(PNG) ?? Buffer.alloc(0));
    clipboard.writeImage = (image) => clipboard.write({ image });
  }
  return clipboard;
};
