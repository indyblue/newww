// Downloads: links with `download`, `webContents.downloadURL()` and `session.downloadURL()`.
'use strict';

const EventEmitter = require('events');
const fs = require('fs');
const path = require('path');

/** How often `updated` is emitted, in milliseconds. */
const PULSE = 250;

class DownloadItem extends EventEmitter {
  #url;
  #name;
  #headers;
  #started = Date.now() / 1000;
  #received = 0;
  #state = 'progressing';
  #resume = null;
  #abort;
  #dialog = {};
  savePath = '';

  constructor(url, name, headers, abort) {
    super();
    this.#url = url;
    this.#name = name;
    this.#headers = headers;
    this.#abort = abort;
  }
  getURL() {
    return this.#url;
  }
  getURLChain() {
    return [this.#url];
  }
  getFilename() {
    return this.#name;
  }
  getMimeType() {
    return (this.#headers.get('content-type') ?? '').split(';')[0];
  }
  getContentDisposition() {
    return this.#headers.get('content-disposition') ?? '';
  }
  getETag() {
    return this.#headers.get('etag') ?? '';
  }
  getLastModifiedTime() {
    return this.#headers.get('last-modified') ?? '';
  }
  hasUserGesture() {
    return true;
  }
  /** 0 if unknown. */
  getTotalBytes() {
    return this.#headers.get('content-encoding') ? 0 : Number(this.#headers.get('content-length') ?? 0);
  }
  getReceivedBytes() {
    return this.#received;
  }
  getPercentComplete() {
    const total = this.getTotalBytes();
    return total ? Math.floor((this.#received / total) * 100) : -1;
  }
  getStartTime() {
    return this.#started;
  }
  /** `progressing`, `completed`, `cancelled` or `interrupted`. */
  getState() {
    return this.#state;
  }
  setSavePath(file) {
    this.savePath = path.resolve(file);
  }
  getSavePath() {
    return this.savePath;
  }
  setSaveDialogOptions(options) {
    this.#dialog = options;
  }
  getSaveDialogOptions() {
    return this.#dialog;
  }
  pause() {
    this.#resume ??= Promise.withResolvers();
  }
  isPaused() {
    return this.#resume !== null;
  }
  canResume() {
    return this.isPaused();
  }
  resume() {
    this.#resume?.resolve();
    this.#resume = null;
  }
  cancel() {
    if (this.#state !== 'progressing') return;
    this.#end('cancelled');
    this.#abort.abort();
    this.resume();
  }
  #end(state) {
    if (this.#state !== 'progressing') return;
    this.#state = state;
    this.emit('done', {}, state);
  }
  /** Writes next to the file and renames, so what is there is always complete. */
  async _save(body) {
    const part = this.savePath + '.part';
    let last = Date.now();
    let file;
    try {
      file = await fs.promises.open(part, 'w');
      for await (const chunk of body ?? []) {
        await this.#resume?.promise;
        if (this.#state !== 'progressing') break;
        await file.writeFile(chunk);
        this.#received += chunk.length;
        if (Date.now() - last < PULSE) continue;
        last = Date.now();
        this.emit('updated', {}, 'progressing');
      }
      await file.close();
      file = null;
      if (this.#state === 'progressing') fs.renameSync(part, this.savePath);
      this.#end('completed');
    } catch (e) {
      if (this.#state === 'progressing') console.error(`Download of ${this.#url} failed: ${e.message}`);
      this.#end('interrupted');
    } finally {
      await file?.close();
      fs.rmSync(part, { force: true });
    }
  }
}

/** The name of a file, without anything that could lead to another folder. */
function nameOf(url, headers, wanted) {
  const header = headers.get('content-disposition') ?? '';
  const plain = /filename="?([^";]+)"?/i.exec(header)?.[1];
  let last = '';
  let encoded;
  try {
    encoded = decodeURIComponent(/filename\*=(?:UTF-8)?''([^;]+)/i.exec(header)?.[1] ?? '');
    if (!/^(blob|data):/.test(url)) last = decodeURIComponent(new URL(url).pathname.split('/').pop());
  } catch {}
  const name = encoded || plain || wanted || last || 'download';
  return name.replace(/[/\\\0]/g, '_').replace(/^\.+/, '_');
}

/** `content` is a `[bytes, type]` pair if the page had it already. */
async function download(contents, url, { filename, headers, content } = {}) {
  const { app, dialog, net, session } = require('newww');
  const abort = new AbortController();
  const get = () => (content ? new Response(content[0], { headers: { 'content-type': content[1], 'content-length': String(content[0].length) } }) : net.fetch(url, { headers, signal: abort.signal }));
  let response;
  try {
    response = await get();
    if (!response.ok) throw new Error(`HTTP status ${response.status}`);
  } catch (e) {
    return console.error(`Download of ${url} failed: ${e.message}`);
  }
  const item = new DownloadItem(url, nameOf(url, response.headers, filename), response.headers, abort);
  let prevented = false;
  session.defaultSession.emit('will-download', { preventDefault: () => (prevented = true) }, item, contents);
  if (prevented) return item.cancel();
  if (!item.savePath) {
    const defaultPath = path.join(contents?.session.downloadPath ?? app.getPath('downloads'), item.getFilename());
    const { filePath } = await dialog.showSaveDialog(contents?.getOwnerBrowserWindow(), { defaultPath, ...item.getSaveDialogOptions() });
    if (!filePath) return item.cancel();
    item.savePath = filePath;
  }
  if (item.getState() === 'progressing') await item._save(response.body);
}

module.exports = { download };
