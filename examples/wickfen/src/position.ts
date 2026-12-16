// A request to fennecdb by hand, for what the client keeps to itself: the
// change an answer left a tenant at and the history that change is of
// (`Fennec-Seq`, `Fennec-History`). The settle writes both into the match
// row, and the result screen reads the leaderboard after them
// (`Fennec-After`, `Fennec-History`), from a read replica if it likes:
// never from before the settle. `FennecHttp` keeps its own position, and
// names no one else's (finding G5).

export interface Position {
  seq: number;
  history: string | null;
}

export interface Answer {
  status: number;
  body: unknown;
  position: Position | null;
  replayed: boolean;
}

/** The position an answer names, if it names one. */
export function positionOf(headers: Headers): Position | null {
  const seq = Number(headers.get('fennec-seq'));
  return Number.isSafeInteger(seq) && headers.get('fennec-seq') !== null ? { seq, history: headers.get('fennec-history') } : null;
}

/** The headers of a read sent after `p`, marked for a read replica where `near`. */
export function after(p: Position, near = false): Record<string, string> {
  return {
    'fennec-after': String(p.seq),
    ...(p.history ? { 'fennec-history': p.history } : {}),
    ...(near ? { 'fennec-read': 'replica' } : {}),
  };
}

/**
 * A `/batch` of `[text, params]` lines under `key`: sent again after a
 * reset or a lost answer -- the key makes the second send the first one's
 * answer (`Idempotent-Replayed`), never a second write; a batch that only
 * reads goes with no key (`null`) -- and after a 503 or 429 its
 * `Retry-After`. Any other answer is the caller's.
 */
export async function keyedBatch(
  url: string,
  token: string,
  lines: [string, unknown[]][],
  key: string | null,
  o: { signal?: AbortSignal; attempts?: number } = {},
): Promise<Answer> {
  const body = lines.map(([query, params]) => JSON.stringify({ query, params })).join('\n');
  let wait = 100;
  for (let n = 1; ; n++) {
    try {
      const res = await fetch(`${url}/batch`, {
        method: 'POST',
        headers: { authorization: `Bearer ${token}`, 'content-type': 'application/x-ndjson', ...(key ? { 'idempotency-key': key } : {}) },
        body,
        signal: o.signal ? AbortSignal.any([o.signal, AbortSignal.timeout(30_000)]) : AbortSignal.timeout(30_000),
      });
      const text = await res.text();
      if ((res.status === 503 || res.status === 429) && n < (o.attempts ?? 8)) {
        await pause(Math.max(wait, Number(res.headers.get('retry-after') ?? 0) * 1000), o.signal);
        wait = Math.min(wait * 2, 5000);
        continue;
      }
      return {
        status: res.status,
        body: text ? JSON.parse(text) : null,
        position: positionOf(res.headers),
        replayed: res.headers.get('idempotent-replayed') === 'true',
      };
    } catch (e) {
      if (o.signal?.aborted || n >= (o.attempts ?? 8)) throw e;
      await pause(wait, o.signal);
      wait = Math.min(wait * 2, 5000);
    }
  }
}

function pause(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason);
    const t = setTimeout(resolve, ms);
    signal?.addEventListener('abort', () => (clearTimeout(t), reject(signal.reason)), { once: true });
  });
}
