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
