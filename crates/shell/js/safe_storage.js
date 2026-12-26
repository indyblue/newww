// `safeStorage`: encryption with a key that the desktop's keyring keeps (Secret Service).
'use strict';

const { app } = require('newww');
const crypto = require('crypto');
const { call } = require('newww/bus-sync');

const SERVICE = 'org.freedesktop.secrets';
const ROOT = '/org/freedesktop/secrets';
const interfaceOf = (name) => `org.freedesktop.Secret.${name}`;
const secrets = (path, name, member, signature, body, more) => call({ destination: SERVICE, path, interface: interfaceOf(name), member, signature, body, ...more });
// Time for the user to unlock the keyring.
const PATIENCE = 5 * 60_000;

/** What starts data that is encrypted, and data that only `setUsePlainTextEncryption` let through. */
const SEALED = Buffer.from('nws1');
const PLAIN = Buffer.from('text');

let plainText = false;
let found;

/** Shows the keyring's question, if it has one. Fails if the user says no. */
function answer(prompt) {
  if (prompt === '/') return undefined;
  const until = { path: prompt, interface: interfaceOf('Prompt'), member: 'Completed' };
  const [dismissed, result] = secrets(prompt, 'Prompt', 'Prompt', 's', [''], { until, timeout: PATIENCE });
  if (dismissed) throw new Error('The keyring stays locked');
  return result;
}
function unlock(path) {
  const [, prompt] = secrets(ROOT, 'Service', 'Unlock', 'ao', [[path]]);
  answer(prompt);
}

function keyOfApp(session) {
  const attributes = { 'xdg:schema': 'newww.SafeStorage', application: app.name };
  const [open, locked] = secrets(ROOT, 'Service', 'SearchItems', 'a{ss}', [attributes]);
  const item = open[0] ?? locked[0];
  if (item) {
    if (!open.length) unlock(item);
    const [[, , value]] = secrets(item, 'Item', 'GetSecret', 'o', [session]);
    const key = Buffer.from(Buffer.from(value).toString('latin1'), 'base64');
    if (key.length !== 32) throw new Error('The key in the keyring is damaged');
    return key;
  }
  let [collection] = secrets(ROOT, 'Service', 'ReadAlias', 's', ['default']);
  if (collection === '/') {
    const properties = { [interfaceOf('Collection.Label')]: { variant: 's', value: 'Default keyring' } };
    const [made, prompt] = secrets(ROOT, 'Service', 'CreateCollection', 'a{sv}s', [properties, 'default']);
    collection = made === '/' ? answer(prompt) : made;
  } else unlock(collection);
  const key = crypto.randomBytes(32);
  const properties = {
    [interfaceOf('Item.Label')]: { variant: 's', value: `${app.name} Safe Storage` },
    [interfaceOf('Item.Attributes')]: { variant: 'a{ss}', value: attributes },
  };
  const [, prompt] = secrets(collection, 'Collection', 'CreateItem', 'a{sv}(oayays)b', [properties, [session, Buffer.alloc(0), Buffer.from(key.toString('base64')), 'text/plain'], false]);
  answer(prompt);
  return key;
}

/** Looks once per run: `{ backend, key }`, without a key if the keyring does not give one. */
function find() {
  if (!app.isReady()) throw new Error('safeStorage cannot be used before app is ready');
  if (found) return found;
  let session;
  try {
    // The service may have to start first.
    [, session] = secrets(ROOT, 'Service', 'OpenSession', 'sv', ['plain', ''], { timeout: 25000 });
  } catch {
    return (found = { backend: 'basic_text' });
  }
  found = { backend: 'gnome_libsecret' };
  try {
    found.key = keyOfApp(session);
  } catch (e) {
    console.warn(`safeStorage: ${e.message}`);
  }
  return found;
}
const starts = (data, mark) => data.subarray(0, 4).equals(mark);

const safeStorage = {
  isEncryptionAvailable: () => app.isReady() && (!!find().key || (plainText && find().backend === 'basic_text')),
  encryptString(text) {
    if (typeof text !== 'string') throw new TypeError('Error while encrypting the text provided to safeStorage.encryptString. Expected a string.');
    const { key } = find();
    if (!key) {
      if (!safeStorage.isEncryptionAvailable()) throw new Error('Error while encrypting the text provided to safeStorage.encryptString. Encryption is not available.');
      return Buffer.concat([PLAIN, Buffer.from(text)]);
    }
    const iv = crypto.randomBytes(12);
    const cipher = crypto.createCipheriv('aes-256-gcm', key, iv);
    return Buffer.concat([SEALED, iv, cipher.update(text, 'utf8'), cipher.final(), cipher.getAuthTag()]);
  },
  decryptString(encrypted) {
    const fail = (why) => new Error(`Error while decrypting the ciphertext provided to safeStorage.decryptString. ${why}`);
    if (!ArrayBuffer.isView(encrypted)) throw fail('Expected a buffer.');
    if (!safeStorage.isEncryptionAvailable()) throw fail('Encryption is not available.');
    const data = Buffer.from(encrypted.buffer, encrypted.byteOffset, encrypted.byteLength);
    if (starts(data, PLAIN)) return data.toString('utf8', 4);
    const { key } = find();
    if (!starts(data, SEALED) || data.length < 32 || !key) throw fail('Ciphertext does not appear to be encrypted.');
    const decipher = crypto.createDecipheriv('aes-256-gcm', key, data.subarray(4, 16));
    decipher.setAuthTag(data.subarray(-16));
    try {
      return Buffer.concat([decipher.update(data.subarray(16, -16)), decipher.final()]).toString();
    } catch {
      throw fail('It was changed, or encrypted with another key.');
    }
  },
  /** Lets `encryptString` pass text through as it is where there is no keyring. */
  setUsePlainTextEncryption(on) {
    plainText = !!on;
  },
  getSelectedStorageBackend: () => (app.isReady() ? find().backend : 'unknown'),
};

module.exports = { safeStorage };
