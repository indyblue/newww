const http = require('http');
const crypto = require('crypto');
const { redirect } = require('./clients');

function settings(provider, client) {
  const microsoft = 'https://login.microsoftonline.com/' + (client.tenant ?? 'consumers') + '/oauth2/v2.0/';
  return {
    gmail: {
      auth: 'https://accounts.google.com/o/oauth2/v2/auth',
      token: 'https://oauth2.googleapis.com/token',
      scope: 'https://mail.google.com/',
      extra: { access_type: 'offline', prompt: 'consent select_account' },
    },
    outlook: {
      auth: microsoft + 'authorize', token: microsoft + 'token',
      scope: 'offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send',
    },
  }[provider];
}

const nonce = () => crypto.randomBytes(32).toString('base64url');

function authorize(account, client, signal, open) {
  const { auth, scope, extra } = settings(account.provider, client);
  const state = nonce(), code_verifier = nonce();
  const code_challenge = crypto.createHash('sha256').update(code_verifier).digest('base64url');
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    let callback, done = false;
    const server = http.createServer((req, res) => {
      const reply = (status, text) => res.writeHead(status, {
        'Content-Type': 'text/plain', 'Cache-Control': 'no-store', 'Referrer-Policy': 'no-referrer', Connection: 'close',
      }).end(text);
      if (done || req.method !== 'GET' || req.headers.host !== callback.host || !req.url.startsWith('/callback?')) {
        return reply(404, 'Unknown callback.');
      }
      const query = new URL(req.url, callback).searchParams;
      if (query.get('state') !== state) return reply(400, 'This sign-in request does not match.');
      const code = query.get('code');
      if (!code || query.has('error')) {
        reply(400, 'Access denied. Return to fire-chicken.');
        return finish(new Error('Sign-in refused or no authorization code received.'));
      }
      reply(200, 'Sign-in received. Return to fire-chicken to see the connection result.');
      finish(null, { code, code_verifier, redirect_uri: callback.href, grant_type: 'authorization_code' });
    });
    function finish(error, result) {
      if (done) return;
      done = true;
      signal.removeEventListener('abort', abort);
      server.close();
      if (error) server.closeAllConnections();
      else server.closeIdleConnections();
      if (error) reject(error);
      else resolve(result);
    }
    const abort = () => finish(signal.reason);
    signal.addEventListener('abort', abort);
    server.on('error', finish);
    server.listen(0, '127.0.0.1', () => {
      if (done) return server.close();
      callback = new URL(redirect);
      if (account.provider === 'gmail') callback.hostname = '127.0.0.1';
      callback.port = String(server.address().port);
      const query = new URLSearchParams({
        client_id: client.client_id, scope, response_type: 'code', redirect_uri: callback.href,
        login_hint: account.email, state, code_challenge, code_challenge_method: 'S256', ...extra,
      });
      Promise.resolve().then(() => {
        signal.throwIfAborted();
        return open(auth + '?' + query);
      }).catch(finish);
    });
  });
}

async function exchange(provider, client, grant, signal) {
  const response = await fetch(settings(provider, client).token, {
    signal, method: 'POST', redirect: 'error',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ client_id: client.client_id, ...(provider === 'gmail' ? { client_secret: client.client_secret } : {}), ...grant }).toString(),
  });
  if (!response.ok) throw new Error('OAuth returned HTTP ' + response.status + '. Sign in again or check registration.');
  const data = await response.json();
  if (typeof data.access_token !== 'string' || !data.access_token) throw new Error('Missing access token');
  return {
    token: data.access_token, refresh: data.refresh_token || grant.refresh_token,
    expires: Date.now() + (Number(data.expires_in) || 0) * 1000,
  };
}

// Never put a grant, a token, or a full authorization URL in activity history.
async function access(account, client, session, step, open) {
  if (session.token && session.expires > Date.now() + 60000) return session.token;
  const { auth, token } = settings(account.provider, client);
  const grant = session.refresh ? { refresh_token: session.refresh, grant_type: 'refresh_token' }
    : await step('Sign in · ' + new URL(auth).host, signal => authorize(account, client, signal, open), 180000);
  const next = await step('POST ' + token, signal => exchange(account.provider, client, grant, signal));
  Object.assign(session, next);
  return session.token;
}

module.exports = { access, authorize, exchange };
