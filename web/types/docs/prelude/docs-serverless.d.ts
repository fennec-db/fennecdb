// What the examples on serverless.html take from the Worker around them:
// a `.wasm` import is the module compiled, as wrangler declares it.

declare module '*.wasm' {
  const module: WebAssembly.Module;
  export default module;
}

// The package an app checks its users' tokens with, as far as the page uses it.
declare module 'jose' {
  export function createRemoteJWKSet(url: URL): () => Promise<CryptoKey>;
  export function jwtVerify(
    token: string,
    keys: ReturnType<typeof createRemoteJWKSet>,
    options: { issuer: string; audience: string; requiredClaims: string[] },
  ): Promise<{ payload: { [claim: string]: unknown } }>;
}

// What an excerpt takes from the Worker or the client shown above it: the
// database's own token and a client under it, and a page's session with the
// app.
declare const token: string;
declare const session: { token: string };
declare const connect: typeof import('@fennecdb/web/client').connect;
declare const db: ReturnType<typeof connect>;
declare const FennecObject: typeof import('@fennecdb/cloudflare/object').FennecObject;
interface Env {
  FENNEC_HTTP_TOKEN: string;
}
