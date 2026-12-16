// RS256 JSON Web Tokens with node:crypto alone, as examples/saas signs
// them: the app holds the private key, and every node only the public half
// (the JWKS file --jwt-keys reads), so a node can check a token and never
// make one.
import { createPrivateKey, generateKeyPairSync, sign, type KeyObject } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const b64 = (b: Buffer | string) => Buffer.from(b).toString('base64url');

export interface SigningKey {
  kid: string;
  key: KeyObject;
}

export function signJwt(claims: Record<string, unknown>, k: SigningKey): string {
  const head = b64(JSON.stringify({ alg: 'RS256', typ: 'JWT', kid: k.kid }));
  const body = b64(JSON.stringify(claims));
  const sig = sign('sha256', Buffer.from(`${head}.${body}`), k.key);
  return `${head}.${body}.${b64(sig)}`;
}

/**
 * The key pair in `dir`: the private key as PEM (0600) and the public one
 * as `wickfen.jwks.json`. Made once and kept, so tokens outlive a restart.
 */
export function loadOrMakeKey(dir: string): SigningKey {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const pem = join(dir, 'wickfen.key.pem');
  const jwksFile = jwksPath(dir);
  if (!existsSync(pem)) {
    const { privateKey, publicKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
    writeFileSync(pem, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
    const jwk = { ...(publicKey.export({ format: 'jwk' }) as object), kid: 'wickfen-1', alg: 'RS256', use: 'sig' };
    writeFileSync(jwksFile, JSON.stringify({ keys: [jwk] }, null, 2));
  }
  const kid = (JSON.parse(readFileSync(jwksFile, 'utf8')) as { keys: { kid: string }[] }).keys[0].kid;
  return { kid, key: createPrivateKey(readFileSync(pem)) };
}

export const jwksPath = (dir: string): string => join(dir, 'wickfen.jwks.json');
