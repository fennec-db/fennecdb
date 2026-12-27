// A database asked by a Worker that holds its binding, with the official
// client and no `front` between. object.worker.test.js runs it under workerd,
// the object reset under its requests, and holds the README to it.

import { connect } from '@fennecdb/web/client';

/** The database `name`, whose object asks for no token. */
export const database = (env, name) =>
  // Any host: an object reads a URL's path alone.
  connect('https://fennec', {
    // A stub each time, since one that threw is broken for good.
    fetch: (url, init) => env.TENANT.getByName(name).fetch(url, init),
  });

/** A note, made once however often `id` is sent, and the latest of them. */
export async function note(env, name, id, title) {
  const db = database(env, name);
  await db.run('insert notes {title: $1}', [title], { idempotencyKey: id });
  return db.from('notes').order('id', 'desc').limit(20).rows();
}
