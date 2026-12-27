// A whole fennecdb database for each tenant, behind HTTP, on Cloudflare
// alone: `https://<host>/t/<tenant>` is a server's URL to every official
// client. `npx wrangler dev` in this directory serves it, with the token
// `.dev.vars` names; object.worker.test.js runs it under workerd.

// In an app: '@fennecdb/cloudflare/object'. Here the file beside it, so the
// test runs what the repository holds.
import { FennecObject, front } from '../object.js';

export class Tenant extends FennecObject {}

export default front({ object: 'TENANT', token: (env) => env.FENNEC_HTTP_TOKEN });
