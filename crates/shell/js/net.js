// `protocol` and `net`: where the resources of pages come from.
'use strict';

const fs = require('fs');
const path = require('path');
const { fileURLToPath } = require('url');

const TYPES = {
  html: 'text/html', css: 'text/css', js: 'text/javascript', mjs: 'text/javascript', json: 'application/json', txt: 'text/plain', md: 'text/markdown',
  svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', ico: 'image/x-icon',
  woff: 'font/woff', woff2: 'font/woff2', ttf: 'font/ttf', otf: 'font/otf', wasm: 'application/wasm', pdf: 'application/pdf', xml: 'application/xml',
};

const schemeOf = (url) => /^([a-z][a-z0-9+.-]*):/i.exec(url)?.[1].toLowerCase();

function network(id, session) {
  const handlers = new Map();
  const protocol = {
    /** `handler(request)` returns a `Response`, or a promise of one, for each URL of the scheme. */
    handle(scheme, handler) {
      if (typeof handler !== 'function') throw new TypeError('Expected handler to be a function');
      if (['http', 'https', 'data', 'blob', 'about', 'javascript'].includes(scheme)) throw new Error(`The scheme '${scheme}' cannot be handled`);
      if (handlers.has(scheme)) throw new Error(`The scheme '${scheme}' is already handled`);
      handlers.set(scheme, handler);
      if (scheme === 'file') native('ui').askForFiles(true, id);
    },
    unhandle(scheme) {
      if (scheme === 'file') native('ui').askForFiles(false, id);
      return handlers.delete(scheme);
    },
    isProtocolHandled: (scheme) => handlers.has(scheme),
    /** All schemes have the same rights here. */
    registerSchemesAsPrivileged() {},
    unregisterProtocol: (scheme) => protocol.unhandle(scheme),
    uninterceptProtocol: (scheme) => protocol.unhandle(scheme),
    isProtocolRegistered: (scheme) => handlers.has(scheme),
    isProtocolIntercepted: (scheme) => handlers.has(scheme),
  };
  // The older forms: `handler(request, callback)`, where the callback takes the answer itself, or an
  // object with it and more. `intercept` is for schemes that already work, here only `file`.
  const OLDER = {
    File: (r) => fileResponse(r.path ?? r),
    String: (r) => reply(r, typeof r === 'string' ? r : r.data),
    Buffer: (r) => reply(r, r.data ?? r),
    Stream: (r) => reply(r, require('stream').Readable.toWeb(r.data ?? r)),
    Http: ({ url, method, headers, uploadData }) => net.fetch(url, { method, headers, body: uploadData?.data }),
  };
  function reply({ mimeType = 'text/plain', charset, statusCode = 200, headers }, body) {
    const response = new Response(body, { status: statusCode });
    if (!ArrayBuffer.isView(body)) charset ??= 'utf-8';
    response.headers.set('content-type', charset ? `${mimeType}; charset=${charset}` : mimeType);
    for (const [k, v] of Object.entries(headers ?? {})) response.headers.set(k, [].concat(v).join(', '));
    return response;
  }
  for (const [kind, answer] of Object.entries(OLDER)) {
    protocol[`register${kind}Protocol`] = protocol[`intercept${kind}Protocol`] = (scheme, handler, done) => {
      protocol.handle(scheme, async (request) => {
        const { url, method, referrer, headers } = request;
        const r = await new Promise((resolve) => handler({ url, method, referrer, headers: Object.fromEntries(headers) }, resolve));
        // Also a number of Chromium's.
        if (r === undefined || typeof r === 'number' || r.error) return Response.error();
        return answer(r);
      });
      done?.(null, scheme);
      return true;
    };
  }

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
      const handler = options?.bypassCustomProtocolHandlers ? undefined : handlers.get(scheme);
      if (handler) return handler(new Request(input, options));
      if (scheme === 'file') return fileResponse(fileURLToPath(url));
      return require('internal/fetch').fetchWith((session ?? require('newww/session').session.defaultSession)._policy, input, options);
    },
    request(options, listener) {
      const { ClientRequest } = require('newww/net-request');
      return new ClientRequest(options, listener);
    },
  };

  /** What a page gets for `url`: bytes, or the reason why not. */
  async function load(url) {
    try {
      const scheme = schemeOf(url);
      if (!handlers.has(scheme) && scheme !== 'file') return `unsupported URL scheme '${scheme}'`;
      const response = await net.fetch(url);
      if (!response.ok) return `${response.status || 'failed'} ${response.statusText}`.trim();
      return new Uint8Array(await response.arrayBuffer());
    } catch (e) {
      console.error(`Error in the handler for '${url}':`, e);
      return e?.message ?? String(e);
    }
  }

  return { protocol, net, load };
}

module.exports = { ...network(0), network };
