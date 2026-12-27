// What a Worker's bundler and runtime resolve, for the tests in Node: the
// classes of `cloudflare:workers`, `@fennecdb/web` as it stands in web/, and
// a `.wasm` as the module compiled. Imported before what needs it.

import * as nodeModule from 'node:module';

/** Whether this Node can be told (`module.registerHooks`, 22.15 on). */
export const hooked = !!nodeModule.registerHooks;

if (hooked) {
  const durable = 'export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }';
  nodeModule.registerHooks({
    resolve(specifier, context, next) {
      if (specifier === 'cloudflare:workers') return { url: `data:text/javascript,${encodeURIComponent(durable)}`, shortCircuit: true };
      if (specifier === '@fennecdb/web') return next(new URL('../../web/fennec.js', import.meta.url).href, context);
      return next(specifier, context);
    },
    load(url, context, next) {
      if (!url.endsWith('.wasm')) return next(url, context);
      const source = `import { readFileSync } from 'node:fs'; export default new WebAssembly.Module(readFileSync(new URL(${JSON.stringify(url)})));`;
      return { format: 'module', source, shortCircuit: true };
    },
  });
}

/** `open` as an object opens its own module (module.js), under the name the page's client has it by. */
export const Fennec = { open: hooked ? (await import('./module.js')).open : () => Promise.reject(new Error('no module.registerHooks')) };
