// How `fetch` in windows and `net.fetch` differ from Node's: cookies, the user agent, and the
// handlers of `webRequest`. Used by nw-node's `internal/fetch.js`.
'use strict';

/** The number of an event is its bit among the handlers. */
const EVENTS = ['onBeforeRequest', 'onBeforeSendHeaders', 'onSendHeaders', 'onHeadersReceived', 'onResponseStarted', 'onCompleted', 'onErrorOccurred'];

const canonical = (name) => name.replace(/(^|-)[a-z]/g, (s) => s.toUpperCase());
/** Pairs from an object of handlers. Names differ only by case where they added their own: the last one counts. */
function pairs(object) {
  const out = new Map();
  for (const [k, v] of Object.entries(object)) {
    out.delete(k.toLowerCase());
    out.set(k.toLowerCase(), [].concat(v).map((v) => [k.toLowerCase(), String(v)]));
  }
  return [...out.values()].flat();
}
const failure = (code) => new TypeError('fetch failed', { cause: Object.assign(new Error(`net::${code}`), { code }) });

let nextId = 1;
/**
 * `handlers()` are the bits of the events somebody handles, `ask(event, details)` gives a promise
 * of what the handler answers.
 */
function policy({ userAgent, cookies, handlers, ask, partition }) {
  return {
    get userAgent() {
      return userAgent();
    },
    cookies,
    partition,
    hooks(request, body, hasCookies) {
      if (!handlers()) return null;
      const base = { id: nextId++, url: request.url, method: request.method, resourceType: 'xhr', referrer: '', timestamp: Date.now() };
      const tell = async (event, details) => (handlers() & (1 << EVENTS.indexOf(event)) ? ask(event, { ...base, ...details }) : undefined);
      const failed = (e) => void tell('onErrorOccurred', { error: e?.cause?.code ?? 'net::ERR_FAILED', fromCache: false }).catch(() => {});
      const blocked = () => {
        const e = failure('ERR_BLOCKED_BY_CLIENT');
        failed(e);
        throw e;
      };
      return {
        failed,
        async before(sent) {
          let answer = await tell('onBeforeRequest', body && { uploadData: [{ type: 'rawData', bytes: body }] });
          if (answer?.cancel) blocked();
          if (answer?.redirectURL) base.url = sent.url = new URL(answer.redirectURL, sent.url).href;
          const line = hasCookies && native('cookies').header(sent.url, partition);
          if (line) sent.headers.push(['cookie', line]);
          const requestHeaders = Object.fromEntries(sent.headers.map(([k, v]) => [canonical(k), v]));
          answer = await tell('onBeforeSendHeaders', { requestHeaders });
          if (answer?.cancel) blocked();
          if (answer?.requestHeaders) sent.headers = pairs(answer.requestHeaders);
          tell('onSendHeaders', { requestHeaders: answer?.requestHeaders ?? requestHeaders }).catch(() => {});
        },
        async received(response) {
          const { headers, status: statusCode } = response;
          const responseHeaders = {};
          for (const [k, v] of headers) (responseHeaders[k] ??= []).push(v);
          const details = { statusCode, statusLine: `HTTP/1.1 ${statusCode} ${response.statusText}`.trim(), responseHeaders };
          const answer = await tell('onHeadersReceived', details);
          if (answer?.cancel) {
            response.body?.cancel();
            blocked();
          }
          if (answer?.responseHeaders) {
            for (const k of [...headers.keys()]) headers.delete(k);
            for (const [k, v] of pairs((details.responseHeaders = answer.responseHeaders))) headers.append(k, v);
          }
          details.fromCache = false;
          tell('onResponseStarted', details).catch(() => {});
          tell('onCompleted', details).catch(() => {});
          return response;
        },
      };
    },
  };
}
module.exports = { EVENTS, policy };
