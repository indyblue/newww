// Key pairs, their encodings and signatures. Fixed values come from the RFCs and OpenSSL.
const test = require('./fixtures/harness.js');
const assert = require('assert'), crypto = require('crypto'), fs = require('fs'), path = require('path'), util = require('util');
const { subtle } = globalThis.crypto;
const hex = (s) => Buffer.from(s, 'hex');
const tls = (f) => fs.readFileSync(path.join(__dirname, 'fixtures/tls', f), 'utf8');
const RSA_PUBLIC = `-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwccdWwqAviEZC0nVbMZM
VIZveXMt3FqbxLCq43RPOMSypsevo9EFpE8nXD9wuTQjErbEg1h2PxgoJ9ttl3ZQ
EbaY2p3UYJCBUFk/pUBSrGaQYKDiJUWmg9nlcPbJ8tHzC+X6E/kNFExxiokJIwTa
vHzIvps6Jvp7pn/X88+aaQ3C5SP9wOWuPbP1vC3n0R0ALiB1Fw/oXb4vXaaZMCww
bPet4SZ1Mv8Vj822pVG70ZznJuaEO85g7cyfdpqLPnhaPW2atMdrA9qi6nqcaZO5
A0PIJXVMHCaG/zX/sBKIbNCYRIUkrWdSKbI9DwJZAeQnzzKIdp9kyG5MRSbcXZDx
zQIDAQAB
-----END PUBLIC KEY-----
`;
const RSA_SHA256 = 'shz0roPj9ledl/gc4zfYpbI5zRFlyOYUWpSDg/Cfa0mRl720OFl02FBNrMcRKaQcRnR++cYHyuV4y27t7Y5Lo+rTz+bVIIYW6nwDZUm81n9eTbtb+xG2i++pKIn6Cfv13ReV6wQi2kw9v9q/lvtBQtuinwf/iBjowLJq3fEXvtVPn1NPUzudgf/uYBElDwiuiZk8iapbqAoo3I6wlof17yXLNodq8CYsQOLjCQWtGeaNosWl0mH8FPkjgbBMTj+x8RAy99FYhM1BPplGJVLLJbR3J1k3ycO8Asx/ozxb050e/ned9lIy9aLdLDLsVGJjoUGcsAk0NzymQT3VHggmrQ==';
const RSA_PSS_SHA384 = 'O+3bTDO3hEE6bDNaRqlW1ES9JjmTrPn6Nc/+gPit8k4R9GXpobIVQhVlykQYNrNpvajpJ45w3xY7XqcLrwpAYuRMD95hdOYCmI0e9CQtUjP7LrdscvBjgVte13xEBT0/DLuRfv2AmA+T7LM+jstfaZNM3XTGejFReP4BEqel3R6v58CRmlbSSlclWXhnzyF/enyIosUI6Yjjw419iaFpX1SUrpxAtzRDrP30pCz4b391VTG0N5dzPX5Lq5YjHJ7Sa5hzTmfLiVOe8X5OXdNKz8cC0tnuaxGQM0d0gw9ba8gaCXFdXDT3t/cbSipZ2Y5qU4I/yy/utWPubGAPwAIPsA==';
// RFC 7515, A.3
const ES256 = { kty: 'EC', crv: 'P-256', x: 'f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU', y: 'x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0', d: 'jpsQnnGQmL-YBIffH1136cspYG6-0iY7X1fCE9-E9LI' };
const JWS = 'eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFtcGxlLmNvbS9pc19yb290Ijp0cnVlfQ.DtEhU3ljbEg8L38VWAfUAqOyKAM6-Xx-F4GawxaepmXFCgfTjDxw5djxLa8ISlSApmWQxfKTUJqPP3-Kg6NU1Q'.split('.');
const [jwsData, jwsSig] = [Buffer.from(`${JWS[0]}.${JWS[1]}`), Buffer.from(JWS[2], 'base64url')];

test('known signatures', async () => {
  // RFC 8032, 7.1, test 1
  const seed = hex('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60');
  const sig = hex('e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b');
  const ed = crypto.createPrivateKey({ format: 'jwk', key: { kty: 'OKP', crv: 'Ed25519', d: seed.toString('base64url'), x: '' } });
  assert.deepStrictEqual(crypto.sign(null, Buffer.alloc(0), ed), sig);
  assert.strictEqual(crypto.createPublicKey(ed).export({ format: 'jwk' }).x, hex('d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a').toString('base64url'));
  assert.strictEqual(crypto.verify(null, Buffer.alloc(0), ed, sig), true);
  assert.strictEqual(crypto.verify(null, Buffer.from('x'), ed, sig), false);

  const ec = { key: ES256, format: 'jwk', dsaEncoding: 'ieee-p1363' };
  assert.strictEqual(crypto.verify('sha256', jwsData, ec, jwsSig), true);
  assert.strictEqual(crypto.verify('sha256', jwsData, { ...ec, dsaEncoding: 'der' }, jwsSig), false);
  assert.strictEqual(crypto.sign('sha256', jwsData, ec).length, 64);
  const web = await subtle.importKey('jwk', ES256, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']).catch((e) => e);
  assert.strictEqual(web.type, 'private');
  const { d, ...open } = ES256;
  const pub = await subtle.importKey('jwk', open, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
  assert.strictEqual(await subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, pub, jwsSig, jwsData), true);
  assert.strictEqual(await subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, pub, jwsSig.subarray(1), jwsData), false);

  const v = crypto.createVerify('RSA-SHA256');
  v.write('hel');
  v.end('lo');
  assert.strictEqual(v.verify(RSA_PUBLIC, RSA_SHA256, 'base64'), true);
  assert.strictEqual(crypto.verify('sha384', 'hello', { key: RSA_PUBLIC, padding: crypto.constants.RSA_PKCS1_PSS_PADDING }, Buffer.from(RSA_PSS_SHA384, 'base64')), true);
  const pss = await subtle.importKey('spki', crypto.createPublicKey(RSA_PUBLIC).export({ type: 'spki', format: 'der' }), { name: 'RSA-PSS', hash: 'SHA-384' }, false, ['verify']);
  assert.deepStrictEqual(pss.algorithm, { name: 'RSA-PSS', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: { name: 'SHA-384' } });
  assert.strictEqual(await subtle.verify({ name: 'RSA-PSS', saltLength: 48 }, pss, Buffer.from(RSA_PSS_SHA384, 'base64'), Buffer.from('hello')), true);
});
test('encodings', () => {
  const key = crypto.createPrivateKey(tls('key.pem')), pub = crypto.createPublicKey(tls('cert.pem'));
  assert.ok(crypto.createPublicKey(key).equals(pub));
  assert.strictEqual(key.export({ type: 'pkcs8', format: 'pem' }), tls('key.pem'));
  assert.strictEqual(crypto.createPublicKey(RSA_PUBLIC).export({ type: 'spki', format: 'pem' }), RSA_PUBLIC);
  for (const [type, options] of [['ec', { namedCurve: 'P-256' }], ['ec', { namedCurve: 'secp384r1' }], ['ed25519']]) {
    const { publicKey, privateKey } = crypto.generateKeyPairSync(type, options);
    assert.strictEqual(privateKey.asymmetricKeyType, type);
    for (const o of [{ type: 'pkcs8', format: 'der' }, { type: 'pkcs8', format: 'pem' }, { type: 'pkcs8', format: 'pem', cipher: 'aes-256-cbc', passphrase: 'p' }, { format: 'jwk' }, ...(type === 'ec' ? [{ type: 'sec1', format: 'pem' }] : [])]) {
      assert.ok(crypto.createPrivateKey({ ...o, key: privateKey.export(o) }).equals(privateKey), o.type);
    }
    for (const o of [{ type: 'spki', format: 'der' }, { type: 'spki', format: 'pem' }, { format: 'jwk' }]) {
      assert.ok(crypto.createPublicKey({ ...o, key: publicKey.export(o) }).equals(publicKey));
      assert.ok(!('d' in Object(publicKey.export(o))));
    }
  }
  const { privateKey } = crypto.generateKeyPairSync('ed25519', { privateKeyEncoding: { type: 'pkcs8', format: 'pem', cipher: 'aes-128-cbc', passphrase: 'right' } });
  assert.match(privateKey, /^-----BEGIN ENCRYPTED PRIVATE KEY-----\n/);
  assert.throws(() => crypto.createPrivateKey(privateKey), { code: 'ERR_MISSING_PASSPHRASE' });
  assert.throws(() => crypto.createPrivateKey({ key: privateKey, passphrase: 'wrong' }));
  for (const bad of ['', 'nonsense', '-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----', RSA_PUBLIC]) assert.throws(() => crypto.createPrivateKey(bad), { code: 'ERR_OSSL_UNSUPPORTED' });
  assert.throws(() => crypto.sign('sha256', 'x', crypto.createPublicKey(RSA_PUBLIC)), { code: 'ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE' });
  assert.throws(() => crypto.sign('nope', 'x', tls('key.pem')), { code: 'ERR_CRYPTO_INVALID_DIGEST' });
  assert.throws(() => crypto.createPublicKey(RSA_PUBLIC).export(), { code: 'ERR_INVALID_ARG_TYPE' });
  const secret = crypto.createSecretKey('abc');
  assert.deepStrictEqual([secret.type, secret.symmetricKeySize, secret.export().toString()], ['secret', 3, 'abc']);
});
test('new RSA keys', async () => {
  const { publicKey, privateKey } = await util.promisify(crypto.generateKeyPair)('rsa', { modulusLength: 2048 });
  assert.deepStrictEqual(privateKey.asymmetricKeyDetails, { modulusLength: 2048, publicExponent: 65537n });
  for (const o of [{ type: 'pkcs1', format: 'pem' }, { format: 'jwk' }]) {
    assert.ok(crypto.createPrivateKey({ ...o, key: privateKey.export(o) }).equals(privateKey));
    assert.ok(crypto.createPublicKey({ ...o, key: publicKey.export(o) }).equals(publicKey));
  }
  for (const padding of [1, 6]) for (const hash of ['sha256', 'sha384', 'sha512']) {
    const sig = crypto.createSign(hash).update('text').sign({ key: privateKey, padding });
    assert.strictEqual(crypto.createVerify(hash).update('text').verify({ key: publicKey, padding }, sig), true);
    assert.strictEqual(crypto.createVerify(hash).update('texT').verify({ key: publicKey, padding }, sig), false);
  }
  const alg = { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' };
  const web = await subtle.importKey('pkcs8', privateKey.export({ type: 'pkcs8', format: 'der' }), alg, false, ['sign']);
  const sig = await subtle.sign(alg.name, web, Buffer.from('m'));
  assert.ok(crypto.verify('sha256', 'm', publicKey, new Uint8Array(sig)));
  await assert.rejects(subtle.exportKey('pkcs8', web), { name: 'InvalidAccessError' });
});
test('subtle key pairs', async () => {
  for (const [alg, use] of [[{ name: 'ECDSA', namedCurve: 'P-384' }, { name: 'ECDSA', hash: 'SHA-384' }], [{ name: 'Ed25519' }, 'Ed25519']]) {
    const { publicKey, privateKey } = await subtle.generateKey(alg, false, ['sign', 'verify']);
    assert.deepStrictEqual([publicKey.usages, privateKey.usages, publicKey.extractable, privateKey.extractable], [['verify'], ['sign'], true, false]);
    const data = Buffer.from('data'), sig = await subtle.sign(use, privateKey, data);
    assert.ok(sig instanceof ArrayBuffer);
    const again = await subtle.importKey('raw', await subtle.exportKey('raw', publicKey), alg, true, ['verify']);
    assert.strictEqual(await subtle.verify(use, again, sig, data), true);
    assert.strictEqual(await subtle.verify(use, again, sig, Buffer.from('Data')), false);
    await assert.rejects(subtle.sign(use, publicKey, data), { name: 'InvalidAccessError' });
    assert.ok(crypto.KeyObject.from(publicKey).equals(crypto.createPublicKey({ key: await subtle.exportKey('jwk', publicKey), format: 'jwk' })));
  }
  await assert.rejects(subtle.importKey('raw', new Uint8Array(3), 'Ed25519', true, ['verify']), { name: 'DataError' });
  await assert.rejects(subtle.importKey('jwk', ES256, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']), { name: 'SyntaxError' });
  await assert.rejects(subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-521' }, true, ['sign']), { name: 'NotSupportedError' });
});

test('shared secrets', async () => {
  // RFC 5903, 8.1
  const [i, r] = ['c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433', 'c6ef9c5d78ae012a011164acb397ce2088685d8f06bf9be0b283ab46476bee53'].map((k) => {
    const e = crypto.createECDH('prime256v1');
    e.setPrivateKey(k, 'hex');
    return e;
  });
  const secret = 'd6840f6b42f6edafd13116e0e12565202fef8e9ece7dce03812464d04b9442de';
  assert.strictEqual(i.computeSecret(r.getPublicKey(), null, 'hex'), secret);
  const compressed = i.getPublicKey('hex', 'compressed');
  assert.strictEqual(compressed.slice(2), 'dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c3772581180');
  assert.strictEqual(r.computeSecret(compressed, 'hex', 'hex'), secret);
  assert.strictEqual(crypto.ECDH.convertKey(compressed, 'P-256', 'hex', 'hex'), i.getPublicKey('hex'));
  assert.throws(() => i.computeSecret(Buffer.alloc(65, 4)), { code: 'ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY' });
  assert.throws(() => crypto.createECDH('secp384r1').setPrivateKey(Buffer.alloc(48)), { code: 'ERR_CRYPTO_INVALID_KEYTYPE' });

  for (const [type, options, alg] of [['ec', { namedCurve: 'P-384' }, { name: 'ECDH', namedCurve: 'P-384' }], ['x25519', {}, { name: 'X25519' }]]) {
    const [a, b] = [1, 2].map(() => crypto.generateKeyPairSync(type, options));
    const shared = crypto.diffieHellman({ privateKey: a.privateKey, publicKey: b.publicKey });
    assert.deepStrictEqual(crypto.diffieHellman({ privateKey: b.privateKey, publicKey: a.publicKey }), shared);
    const own = await subtle.importKey('pkcs8', a.privateKey.export({ type: 'pkcs8', format: 'der' }), alg, false, ['deriveBits', 'deriveKey']);
    const other = await subtle.importKey('spki', b.publicKey.export({ type: 'spki', format: 'der' }), alg, true, []);
    assert.deepStrictEqual(Buffer.from(await subtle.deriveBits({ ...alg, public: other }, own, null)), shared);
    const key = await subtle.deriveKey({ ...alg, public: other }, own, { name: 'AES-GCM', length: 256 }, true, ['encrypt']);
    assert.deepStrictEqual(Buffer.from(await subtle.exportKey('raw', key)), shared.subarray(0, 32));
    // HKDF from the secret, as protocols do it.
    const hkdf = await subtle.importKey('raw', shared, 'HKDF', false, ['deriveBits']);
    const [salt, info] = [Buffer.from('salt'), Buffer.from('info')];
    assert.deepStrictEqual(await subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info }, hkdf, 128), crypto.hkdfSync('sha256', shared, salt, info, 16));
  }
  const pair = await subtle.generateKey({ name: 'X25519' }, false, ['deriveBits']);
  assert.deepStrictEqual([pair.privateKey.usages, pair.publicKey.usages], [['deriveBits'], []]);
  await assert.rejects(subtle.importKey('raw', new Uint8Array(32), 'X25519', true, []).then((zero) => subtle.deriveBits({ name: 'X25519', public: zero }, pair.privateKey, 256)), { name: 'OperationError' });
});
test('RSA encryption', async () => {
  const pem = `-----BEGIN PRIVATE KEY-----
MIICdQIBADANBgkqhkiG9w0BAQEFAASCAl8wggJbAgEAAoGBAM++FvT2MSCTxVP9
Y2FXLHHkkE1Uws7qyYmFpZB4pF+fo5tr4ui4GBLlQEN81RlZfbCC9B6YDydlbHVR
slAGBahrF+oI3nEQ6RRiiHIfQsM+C6tVl5Ngfi92Fo/43fFBALtvoQwn5Ju+l5NS
ua64GdGx6EVo53Y8ZdjCPrmRKl0tAgMBAAECgYAzNxz3xV41NtkWLMj8bX5ikcPV
nMjuNEn9Ynp/1I5JmNS/82gckY410lj2imcK+doX0yEWDczmnIWRotOAEQwBmFiD
AYpBGmO09cCOhYAmUV/CGRuERaCzFXlgMQm7ecsQ+LlcHXuQm75g3CnWCxpjGjug
L4yQudO04nIOxU6coQJBAPoQbx4IuiwAiKYxPPmBoE3ghNZ80rXgVqd6MQiyFBfd
IIYWQ3Mol3a1ptT0dmNk0Xx6Doc8PsOXCelYim9A6MkCQQDUrHq+Aaw8iBg82PAw
8iV/JfpCvjLfHCXvex5VXxzhCbP7THA3gR8FfoFz85wKnHhhLnsnHottAz36dXJn
DSdFAkAzXajVjIlhfIKVUMvrnJrnJFVlEaLexURHhqwH0zyZYkzJ/kzAnPfv5IRu
fgDLjewSG6hcUx25Y48fpZZaIAUxAkAYj+cJJMZQo2MxO9jZvk2oVqmFpdPYQrb6
5pxFPdvm/ajkwBpBvs7nYonu61a9Pv8EMksU5IkzyOkSkRfqYPGFAkBU9DGIAeKl
V9jY7p8MHz2ou2RgHJeEaCy1w7aiDHYgyeToLFq/JKpC1bMrW9mOkqLHtlkc4oke
fLRwJKna4Wzi
-----END PRIVATE KEY-----
`;
  const key = { key: pem, padding: crypto.constants.RSA_PKCS1_OAEP_PADDING, oaepHash: 'sha256', oaepLabel: Buffer.from('label') };
  const known = Buffer.from('Y4M4gDGOZoxrWhmZrmXJ0S2JT/nWXV2zBCxf4fg407ATG56s5n3eT+X+SPvPtTa//77BvifAsnJkVOj12SmrJvGoEngRHYRpOL5hf+5yfhoNtGmp0DmGz6iYRQ73MK2b9InlfF4T58SIza0PyuYHkCNWYFEh/GAfkceLpSTOCzg=', 'base64');
  assert.strictEqual(crypto.privateDecrypt(key, known).toString(), 'secret');
  for (const wrong of [{ ...key, oaepLabel: undefined }, { ...key, oaepHash: 'sha1' }]) assert.throws(() => crypto.privateDecrypt(wrong, known), { code: 'ERR_OSSL_RSA_OAEP_DECODING_ERROR' });
  assert.strictEqual(crypto.privateDecrypt(pem, crypto.publicEncrypt(pem, Buffer.from(''))).length, 0);
  assert.throws(() => crypto.publicEncrypt(key, Buffer.alloc(63)), { code: 'ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_KEY_SIZE' });
  assert.strictEqual(crypto.publicDecrypt(pem, crypto.privateEncrypt(pem, Buffer.from('signed'))).toString(), 'signed');

  const alg = { name: 'RSA-OAEP', hash: 'SHA-256' };
  const jwk = crypto.createPrivateKey(pem).export({ format: 'jwk' });
  const priv = await subtle.importKey('jwk', jwk, alg, false, ['decrypt', 'unwrapKey']);
  const pub = await subtle.importKey('jwk', { kty: 'RSA', n: jwk.n, e: jwk.e }, alg, true, ['encrypt', 'wrapKey']);
  assert.strictEqual(Buffer.from(await subtle.decrypt({ ...alg, label: Buffer.from('label') }, priv, known)).toString(), 'secret');
  const aes = await subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt']);
  const back = await subtle.unwrapKey('raw', await subtle.wrapKey('raw', aes, pub, alg), priv, alg, 'AES-GCM', true, ['encrypt']);
  assert.deepStrictEqual(await subtle.exportKey('jwk', back), await subtle.exportKey('jwk', aes));
  await assert.rejects(subtle.decrypt(alg, priv, new Uint8Array(128)), { name: 'OperationError' });
});
