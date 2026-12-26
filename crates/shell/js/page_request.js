// What `fetch` in windows follows, see request.js.
'use strict';

const page = native('page');
module.exports = require('newww/request').policy({
  userAgent: () => navigator.userAgent,
  cookies: ({ credentials, url }) => credentials === 'include' || (credentials !== 'omit' && new URL(url).origin === location.origin),
  handlers: page.requestHandlers,
  ask: (event, details) => require('newww').ipcRenderer.invoke('newww:web-request', event, details),
});
