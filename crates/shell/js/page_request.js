// What `fetch` in windows follows, see request.js.
'use strict';

const page = native('page');
// Frames ask through the window they are in.
const ask = page.ask ?? ((event, details) => require('newww').ipcRenderer.invoke('newww:web-request', event, details));
const policy = require('newww/request').policy({
  userAgent: () => navigator.userAgent,
  cookies: ({ credentials, url }) => credentials === 'include' || (credentials !== 'omit' && new URL(url).origin === location.origin),
  handlers: page.requestHandlers,
  ask,
});
module.exports = Object.assign(policy, { ask });
