// FileReader and FileList.
const [EMPTY, LOADING, DONE] = [0, 1, 2];

class FileReader extends EventTarget {
  #state = EMPTY; #result = null; #error = null;
  // Changes when a read ends early, which the old one then notices.
  #turn;
  get readyState() { return this.#state; }
  get result() { return this.#result; }
  get error() { return this.#error; }
  readAsArrayBuffer(blob) { this.#read(blob, bytes => bytes); }
  readAsText(blob, encoding = 'utf-8') {
    this.#read(blob, bytes => {
      let decoder;
      try { decoder = new TextDecoder(encoding); } catch { decoder = new TextDecoder(); }
      return decoder.decode(bytes);
    });
  }
  readAsDataURL(blob) {
    this.#read(blob, bytes => `data:${blob.type || 'application/octet-stream'};base64,${new Uint8Array(bytes).toBase64()}`);
  }
  readAsBinaryString(blob) { this.#read(blob, bytes => new TextDecoder('latin1').decode(bytes)); }
  abort() {
    if (this.#state !== LOADING) { this.#result = null; return; }
    this.#turn = undefined;
    this.#state = DONE;
    this.#result = null;
    this.#error = new DOMException('An ongoing operation was aborted.', 'AbortError');
    this.#fire('abort');
    if (this.#state !== LOADING) this.#fire('loadend');
  }
  #fire(type, loaded = 0) { this.dispatchEvent(new ProgressEvent(type, { lengthComputable: loaded > 0, loaded, total: loaded })); }
  #read(blob, convert) {
    if (!(blob instanceof Blob)) throw new TypeError("parameter 1 is not of type 'Blob'");
    if (this.#state === LOADING) throw new DOMException('The object is already busy reading Blobs.', 'InvalidStateError');
    this.#state = LOADING;
    this.#result = this.#error = null;
    this.#run(blob, convert, this.#turn = {});
  }
  async #run(blob, convert, turn) {
    let bytes, error = null;
    try { bytes = await blob.arrayBuffer(); } catch (e) { error = e; }
    // Events come in tasks of their own.
    const step = f => new Promise(r => setTimeout(() => { if (turn === this.#turn) f(); r(); }));
    await step(() => this.#fire('loadstart'));
    if (!error && bytes.byteLength) await step(() => this.#fire('progress', bytes.byteLength));
    await step(() => {
      this.#state = DONE;
      if (error) this.#error = error; else this.#result = convert(bytes);
      this.#fire(error ? 'error' : 'load', bytes?.byteLength);
      if (this.#state !== LOADING) this.#fire('loadend', bytes?.byteLength);
    });
  }
}
for (const [name, value] of Object.entries({ EMPTY, LOADING, DONE })) {
  for (const o of [FileReader, FileReader.prototype]) Object.defineProperty(o, name, { value, enumerable: true });
}
native.handlers(FileReader.prototype, 'abort error load loadend loadstart progress');

class FileList {
  constructor() { throw new TypeError('Illegal constructor'); }
  item(i) { return this[i] ?? null; }
}
Object.defineProperty(FileList.prototype, Symbol.iterator, { value: Array.prototype.values, writable: true, configurable: true });
Object.defineProperty(FileList.prototype, Symbol.toStringTag, { value: 'FileList', configurable: true });
// An array underneath, so that it has a length of its own.
const fileList = files => Object.setPrototypeOf(files, FileList.prototype);

return { FileReader, FileList, fileList };
