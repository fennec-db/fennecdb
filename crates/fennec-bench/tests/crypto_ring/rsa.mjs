// Writes rsa.txt: the RSA keys tests/crypto_ring.rs holds fennecdb's RS256
// verification (`crypto::RsaKey`) to ring's with. ring makes no RSA key,
// and signs only with one of 2048, 3072 or 4096 bits (its primes a multiple
// of 512 bits) and an exponent from 65537, so node:crypto (OpenSSL) makes them all once, here:
//
//   node crates/fennec-bench/tests/crypto_ring/rsa.mjs > crates/fennec-bench/tests/crypto_ring/rsa.txt
//
// `pkcs8 <bits> <e> <hex>`: a private key ring signs random messages with
// as the test runs -- made for this test alone, signing nothing anywhere
// else. `signed <bits> <e> <hex n>` and the `sig <hex message> <hex
// signature>` lines after it: a key ring does not sign with -- longer than
// 4096 bits, of a length no multiple of 1024, or of an exponent under 65537
// -- whose signatures OpenSSL made, its private half thrown away with this
// process. Every exponent is one ring takes (3 to 2^33 - 1): fennecdb takes
// one of up to 64 bits, which the test holds apart.
import { generateKeyPairSync, randomBytes, sign, constants } from 'node:crypto';

const hex = (b) => Buffer.from(b).toString('hex');
const pair = (bits, e) =>
  generateKeyPairSync('rsa', { modulusLength: bits, publicExponent: e });
// The largest prime under 2^32: an exponent of 32 bits.
const E32 = 4294967291;

const lines = [];
for (const [bits, e] of [
  [2048, 65537],
  [2048, E32],
  [3072, 65537],
  [3072, E32],
  [4096, 65537],
]) {
  const k = pair(bits, e);
  lines.push(`pkcs8 ${bits} ${e} ${hex(k.privateKey.export({ type: 'pkcs8', format: 'der' }))}`);
}
for (const [bits, e] of [
  [2048, 3],
  [2056, 65537],
  [2560, 65537],
  [4096, 17],
  [4100, 65537],
  [5000, E32],
  [6144, 65537],
  [8192, 3],
  [8192, 65537],
]) {
  const k = pair(bits, e);
  const n = Buffer.from(k.publicKey.export({ format: 'jwk' }).n, 'base64url');
  lines.push(`signed ${bits} ${e} ${hex(n)}`);
  for (const len of [0, 1, 55, 64, 200]) {
    const msg = randomBytes(len);
    const sig = sign('sha256', msg, { key: k.privateKey, padding: constants.RSA_PKCS1_PADDING });
    lines.push(`sig ${hex(msg)} ${hex(sig)}`);
  }
}
console.log(lines.join('\n'));
