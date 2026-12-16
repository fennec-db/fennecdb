// Every token Wickfen mints, one method a role (policy.txt). A token names
// its tenant, so the nodes hold it to that tenant alone: a keeper of m-1 is
// a stranger to m-2 and to the lobby.
import { signJwt, type SigningKey } from './jwt.ts';

const now = () => Math.floor(Date.now() / 1000);

export class Tokens {
  #cache = new Map<string, { token: string; until: number }>();

  constructor(readonly key: SigningKey) {}

  /** A token for `claims`, lasting `ttl` seconds. */
  mint(claims: Record<string, unknown>, ttl: number): string {
    return signJwt({ ...claims, iat: now(), exp: now() + ttl }, this.key);
  }

  /** A service's token, minted once an hour and handed out until ten minutes before it lapses. */
  #service(claims: Record<string, unknown>): string {
    const id = JSON.stringify(claims);
    const hit = this.#cache.get(id);
    if (hit && hit.until > now()) return hit.token;
    const token = this.mint(claims, 3600);
    this.#cache.set(id, { token, until: now() + 3000 });
    if (this.#cache.size > 10_000) this.#cache.clear();
    return token;
  }

  /** A person in the lobby: `queue` and `leave`, their own ticket, the matches. 15 minutes. */
  player(sub: string, name: string): string {
    return this.mint({ sub, name, tenant: 'lobby', role: 'player' }, 900);
  }

  /** A keeper of one match: their own orders and every rung round's, the public board. */
  keeper(sub: string, name: string, match: string, ttl: number): string {
    return this.mint({ sub, name, tenant: match, role: 'keeper' }, ttl);
  }

  /** A watcher of one match: the public board, the keepers' names and marks, rung rounds' orders. */
  spectator(sub: string, match: string): string {
    return this.mint({ sub, tenant: match, role: 'spectator' }, 1800);
  }

  /** The bellhouse in one match: a subject a match, so --request-rate holds each match apart. */
  bell(match: string): string {
    return this.#service({ sub: `bell:${match}`, tenant: match, role: 'bell' });
  }

  /** The gate seeding a new match's rows. */
  seed(match: string): string {
    return this.#service({ sub: `seed:${match}`, tenant: match, role: 'seed' });
  }

  /** The gate in the lobby: claims tickets, records matches. */
  gate(): string {
    return this.#service({ sub: 'gate', tenant: 'lobby', role: 'gate' });
  }

  /** The bellhouse in the lobby: reads the matches it rings for. */
  settle(): string {
    return this.#service({ sub: 'settle', tenant: 'lobby', role: 'settle' });
  }

  /** The bots' house: reads the waiting tickets, to fill a queue a person waits in. */
  bots(): string {
    return this.#service({ sub: 'bots', tenant: 'lobby', role: 'bots' });
  }
}
