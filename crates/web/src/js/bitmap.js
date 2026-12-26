// `OffscreenCanvas`, `createImageBitmap` and canvases that show what comes from elsewhere.
const error = (name, message) => new DOMException(message, name);
let connect, made;
const contextClass = () => (made ??= native.contextClass());
class OffscreenCanvas extends EventTarget {
  #width; #height; #context = null; #gone = false;
  /** Leads to the canvas of the page that shows this. */
  #port = null;
  static { connect = (canvas, port) => (canvas.#port = port); }
  constructor(width, height) {
    super();
    if (arguments.length < 2) throw new TypeError('OffscreenCanvas needs a width and a height');
    this.#width = width >>> 0;
    this.#height = height >>> 0;
  }
  get [Symbol.for('newww.pixels')]() {
    if (this.#gone) throw error('InvalidStateError', 'The canvas was transferred.');
    if (!this.#context) {
      contextClass();
      this.#context = native.context(this, this.#width, this.#height, this.#port && (() => this.#show()));
    }
    return this.#context;
  }
  #show() {
    const b = native.shot(this.#context);
    this.#port.postMessage(b, [b]);
  }
  #resize() { if (this.#context) native.resize(this.#context, this.#width, this.#height); }
  get width() { return this.#width; }
  set width(v) { this.#width = v >>> 0; this.#resize(); }
  get height() { return this.#height; }
  set height(v) { this.#height = v >>> 0; this.#resize(); }
  getContext(type) { return type === '2d' ? this[Symbol.for('newww.pixels')] : null; }
  async convertToBlob({ type, quality } = {}) {
    if (!this.#width || !this.#height) throw error('IndexSizeError', 'The canvas is empty.');
    const [bytes, made] = native.encode(this[Symbol.for('newww.pixels')], type, quality);
    return new Blob([bytes], { type: made });
  }
  transferToImageBitmap() { return native.shot(this[Symbol.for('newww.pixels')], true); }
  [Symbol.for('newww.clone')](transferred) {
    if (!transferred) throw error('DataCloneError', 'An OffscreenCanvas could not be cloned because it was not transferred.');
    if (this.#gone || this.#context) throw error('InvalidStateError', 'An OffscreenCanvas with a context cannot be transferred.');
    this.#gone = true;
    return ['bitmap', 'canvas', this.#width, this.#height, this.#port];
  }
}
Object.defineProperty(OffscreenCanvas.prototype, Symbol.toStringTag, { value: 'OffscreenCanvas', configurable: true });

function show(canvas, bitmap) {
  if (canvas.width !== bitmap.width) canvas.width = bitmap.width;
  if (canvas.height !== bitmap.height) canvas.height = bitmap.height;
  native.show(canvas, bitmap);
  bitmap.close();
}
function transferControlToOffscreen() {
  native.occupy(this, null);
  const { port1, port2 } = new MessageChannel(), c = new OffscreenCanvas(this.width, this.height);
  port1.onmessage = e => show(this, e.data);
  connect(c, port2);
  return c;
}
class ImageBitmapRenderingContext {
  constructor(canvas) {
    native.occupy(canvas, this);
    Object.defineProperty(this, 'canvas', { value: canvas, enumerable: true });
  }
  transferFromImageBitmap(bitmap) {
    if (bitmap) show(this.canvas, bitmap);
    else this.canvas.width = this.canvas.width;
  }
}
const renderer = canvas => new ImageBitmapRenderingContext(canvas);

/** Rebuilds what was cloned. */
function revive(kind, ...rest) {
  if (kind === 'image') return native.received(...rest);
  if (kind === 'data') return new ImageData(...rest);
  const c = new OffscreenCanvas(rest[0], rest[1]);
  connect(c, rest[2]);
  return c;
}
async function createImageBitmap(source, ...rest) {
  const options = (rest.length === 1 || rest.length === 5 ? rest.pop() : null) ?? {};
  if (source instanceof Blob) {
    const bytes = await source.arrayBuffer();
    source = await new Promise((yes, no) => native.decode(bytes, b => b ? yes(b) : no(new DOMException('The source image could not be decoded.', 'InvalidStateError'))));
  } else if (source instanceof ImageData) {
    const c = new OffscreenCanvas(source.width, source.height);
    c.getContext('2d').putImageData(source, 0, 0);
    source = c;
  } else if (typeof HTMLImageElement === 'function' && source instanceof HTMLImageElement && !source.complete) {
    throw new DOMException('The image element is still loading.', 'InvalidStateError');
  }
  const whole = native.bitmap(source);
  if (!whole) throw new DOMException('The source has no pixels.', 'InvalidStateError');
  let [x, y, w, h] = rest.length ? rest.map(Number) : [0, 0, whole.width, whole.height];
  if (!w || !h) throw new RangeError('The crop rectangle is empty');
  if (w < 0) [x, w] = [x + w, -w];
  if (h < 0) [y, h] = [y + h, -h];
  let { resizeWidth: rw, resizeHeight: rh, imageOrientation, resizeQuality } = options;
  rw ??= rh === undefined ? w : Math.ceil(w * rh / h);
  rh ??= options.resizeWidth === undefined ? h : Math.ceil(h * rw / w);
  if (!rest.length && rw === w && rh === h && imageOrientation !== 'flipY') return whole;
  const c = new OffscreenCanvas(rw, rh), g = c.getContext('2d');
  g.imageSmoothingEnabled = resizeQuality !== 'pixelated';
  if (imageOrientation === 'flipY') { g.translate(0, rh); g.scale(1, -1); }
  g.scale(rw / w, rh / h);
  g.drawImage(whole, -x, -y);
  return native.shot(g);
}
return {
  OffscreenCanvas, ImageBitmapRenderingContext, createImageBitmap, transferControlToOffscreen, renderer, revive,
  get OffscreenCanvasRenderingContext2D() { return contextClass(); },
};
