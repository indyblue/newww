// `OffscreenCanvas` and `createImageBitmap`, on top of a canvas that is not in the page.
class OffscreenCanvas extends EventTarget {
  constructor(width, height) {
    super();
    if (arguments.length < 2) throw new TypeError('OffscreenCanvas needs a width and a height');
    const c = document.createElement('canvas');
    c.width = width;
    c.height = height;
    Object.defineProperty(this, 'canvas', { value: c });
  }
  get width() { return this.canvas.width; }
  set width(v) { this.canvas.width = v; }
  get height() { return this.canvas.height; }
  set height(v) { this.canvas.height = v; }
  getContext(type, options) { return this.canvas.getContext(type, options); }
  convertToBlob(options = {}) { return new Promise(r => this.canvas.toBlob(r, options.type, options.quality)); }
  transferToImageBitmap() {
    this.canvas.getContext('2d');
    const b = native.bitmap(this.canvas);
    this.canvas.width = this.canvas.width;
    return b;
  }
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
  } else if (source instanceof HTMLImageElement && !source.complete) {
    throw new DOMException('The image element is still loading.', 'InvalidStateError');
  }
  const whole = native.bitmap(source instanceof OffscreenCanvas ? source.canvas : source);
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
  return native.bitmap(c.canvas);
}
return { OffscreenCanvas, createImageBitmap };
