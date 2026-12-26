// `protocol`, `net` and `session`: where the resources of pages come from.
'use strict';

const fs = require('fs');
const path = require('path');
const { fileURLToPath } = require('url');

const TYPES = {
  html: 'text/html', css: 'text/css', js: 'text/javascript', mjs: 'text/javascript', json: 'application/json', txt: 'text/plain', md: 'text/markdown',
  svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', ico: 'image/x-icon',
  woff: 'font/woff', woff2: 'font/woff2', ttf: 'font/ttf', otf: 'font/otf', wasm: 'application/wasm', pdf: 'application/pdf', xml: 'application/xml',
};

const handlers = new Map();
const schemeOf = (url) => /^([a-z][a-z0-9+.-]*):/i.exec(url)?.[1].toLowerCase();

const protocol = {
  /** `handler(request)` returns a `Response`, or a promise of one, for each URL of the scheme. */
  handle(scheme, handler) {
    if (typeof handler !== 'function') throw new TypeError('Expected handler to be a function');
    if (['file', 'http', 'https', 'data', 'blob', 'about', 'javascript'].includes(scheme)) throw new Error(`The scheme '${scheme}' cannot be handled`);
    if (handlers.has(scheme)) throw new Error(`The scheme '${scheme}' is already handled`);
    handlers.set(scheme, handler);
  },
  unhandle: (scheme) => void handlers.delete(scheme),
  isProtocolHandled: (scheme) => handlers.has(scheme),
  /** All schemes have the same rights here. */
  registerSchemesAsPrivileged() {},
  /** Older form: `handler(request, callback)`, with a path or `{ path }` for the callback. */
  registerFileProtocol(scheme, handler) {
    protocol.handle(scheme, (request) => new Promise((resolve) => handler(request, resolve)).then((r) => fileResponse(r?.path ?? r)));
    return true;
  },
  unregisterProtocol: (scheme) => handlers.delete(scheme),
};

async function fileResponse(file) {
  const body = await fs.promises.readFile(file);
  return new Response(body, { headers: { 'content-type': TYPES[path.extname(file).slice(1).toLowerCase()] ?? 'application/octet-stream' } });
}

const net = {
  isOnline: () => Object.values(require('os').networkInterfaces()).flat().some((a) => !a.internal),
  /** `fetch`, also for files and handled schemes. */
  async fetch(input, options) {
    const url = String(input?.url ?? input);
    const scheme = schemeOf(url);
    if (scheme === 'file') return fileResponse(fileURLToPath(url));
    const handler = handlers.get(scheme);
    return handler ? handler(new Request(input, options)) : fetch(input, options);
  },
};

/** What a page gets for `url`: bytes, or the reason why not. */
async function load(url) {
  try {
    const scheme = schemeOf(url);
    if (!handlers.has(scheme)) return `unsupported URL scheme '${scheme}'`;
    const response = await net.fetch(url);
    if (!response.ok) return `${response.status} ${response.statusText}`.trim();
    return new Uint8Array(await response.arrayBuffer());
  } catch (e) {
    console.error(`Error in the handler for '${url}':`, e);
    return e?.message ?? String(e);
  }
}

// Pages have no permissions to ask for and send their own requests, so handlers for those never run.
const ignore = () => {};
const webRequest = Object.fromEntries(
  ['onBeforeRequest', 'onBeforeSendHeaders', 'onSendHeaders', 'onHeadersReceived', 'onBeforeRedirect', 'onResponseStarted', 'onCompleted', 'onErrorOccurred'].map((n) => [n, ignore]),
);
const defaultSession = Object.assign(new (require('events'))(), {
  protocol,
  webRequest,
  fetch: net.fetch,
  setPermissionRequestHandler: ignore,
  setPermissionCheckHandler: ignore,
  isPersistent: () => true,
});
const session = { defaultSession, fromPartition: () => defaultSession };

module.exports = { protocol, net, session, load };
