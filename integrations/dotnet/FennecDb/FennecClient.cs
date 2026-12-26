using System.Net.Http.Headers;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;

namespace FennecDb;

/// <summary>How a <see cref="FennecClient"/> reaches its server.</summary>
public sealed class FennecClientOptions
{
    /// <summary>Sent as <c>Authorization: Bearer</c>: the server's --http-token, or a JSON Web Token held to its
    /// policy. The white space around it is none of it, as a file read whole ends in a line break, and an empty one is
    /// none. One no request carries, with a control character inside it or a letter outside ASCII, which the client's
    /// own HttpClient cannot send, is an <see cref="ArgumentException"/> of <see cref="FennecClient"/>'s constructor.
    /// The error names the token and never shows it.</summary>
    public string? Token { get; init; }

    /// <summary>Sends every request under <c>/t/&lt;tenant&gt;/</c>: a tenant of a node started with --dir, or of a fennec-shard router.</summary>
    public string? Tenant { get; init; }

    /// <summary>Bounds the wait for an answer's head, 30 seconds unless given, and each wait between the pieces of
    /// its body: a long answer is read for as long as it keeps coming, one that stops is given up;
    /// <see cref="Timeout.InfiniteTimeSpan"/> is none. A subscription's is its head alone;
    /// <see cref="FennecClient.ChangesAsync"/> and <see cref="FennecClient.WithWait"/> wait their wait on top of the
    /// head's. Nothing goes again after it, since the server may still be running the request: a statement that
    /// runs long before it answers -- a compact, a create index -- wants a client with a longer Timeout.</summary>
    public TimeSpan Timeout { get; init; } = TimeSpan.FromSeconds(30);

    /// <summary>How often, and for how long, a request is sent again (<see cref="FennecDb.Retry"/>): three tries and
    /// 10 seconds of waits unless given; <c>null</c> sends nothing again.</summary>
    public Retry? Retry { get; init; } = new();

    /// <summary>Sends the requests through this client rather than one of its own, which is then not disposed.
    /// Its own Timeout, if it has one, also cuts a subscription short.</summary>
    public HttpClient? HttpClient { get; init; }

    /// <summary>Marks the builder's reads, and an <see cref="FennecClient.AsRead"/> copy's requests, for a read
    /// replica near the client (<c>Fennec-Read: replica</c>): a fennec-shard router near a region holding the
    /// tenant's read replica answers them there, the rest go to the tenant's home. Each is sent after the furthest
    /// position an answer from home named to this client -- the change and the history it is of
    /// (<c>Fennec-After</c>, <c>Fennec-History</c>) -- so it reads nothing older than it wrote, nor a write a
    /// failover replaced; one no copy holds that for -- the write lost in a failover of home -- is asked again at
    /// home without it, and home's position, which its 504 names, is the client's from then.</summary>
    public bool ReadsNearest { get; init; }
}

/// <summary>
/// fennec-server's HTTP endpoint. A statement is one <c>POST /query</c>, several are one
/// <c>POST /batch</c> under one write lock; values go in as <c>$1</c>, <c>$2</c>, ... and never
/// into the text. Safe to use from several threads at once; <see cref="After"/>,
/// <see cref="WithIdempotencyKey"/> and <see cref="WithWait"/> hand out copies that share its connections.
/// </summary>
public sealed partial class FennecClient : IDisposable
{
    // A row into a type of the caller's, a bytes field's list into its byte[].
    internal static readonly JsonSerializerOptions ByName = Bytes.With(new() { PropertyNameCaseInsensitive = true });

    readonly HttpClient _http;
    readonly bool _owns;
    readonly string _root;
    readonly string _base;
    readonly string? _token;
    readonly TimeSpan _timeout;
    readonly Retry? _retry;
    readonly Position _seq;
    readonly long _after;
    readonly string? _key;
    readonly TimeSpan _wait;
    // Reads go near (ReadsNearest); this copy's requests only read (AsRead, the builder's reads).
    readonly bool _near;
    readonly bool _read;

    // Where an answer from home left the database: its change (Fennec-Seq), the history that change is of
    // (Fennec-History, <term>-<id>; none for a database that never had a replica) and that history's term, one
    // more at each promotion. Shared by the copies.
    sealed class Position
    {
        readonly object _lock = new();
        long _value;
        long _term;
        string? _history;

        public long Value { get { lock (_lock) return _value; } }

        public (long, string?) Get() { lock (_lock) return (_value, _history); }

        // The furthest seen -- of another lineage, home's word on a tenant made again under the name, whose terms
        // start again; or a later term of the same, or further in one: answers arriving out of order on several
        // threads must not move it back.
        public void Note(long n, string? history)
        {
            var term = TermOf(history);
            lock (_lock)
                if (Another(history, _history) || term > _term || (term == _term && n > _value))
                    (_value, _term, _history) = (n, term, history);
        }

        // Home's, lower or not, which a read near's 504 names when no copy held the one it was sent after
        // (sent, sentHistory) -- a write lost in a failover: kept, every read near would wait it out for good.
        // Taken only over the position sent -- a write answered meanwhile is further, and set back the next read
        // near would miss it -- and never of an earlier term of the same lineage: a router whose copy of the
        // directory lags a failover sends the read to the old primary, fenced, which names the branch it
        // abandoned. Another lineage's is a tenant made again under the name, which starts again at term 1.
        public void Told(long sent, string? sentHistory, long n, string? history)
        {
            var term = TermOf(history);
            lock (_lock)
                if (_value == sent && _history == sentHistory
                    && (term >= TermOf(sentHistory) || Another(history, sentHistory)))
                    (_value, _term, _history) = (n, term, history);
        }

        static long TermOf(string? history) =>
            history is not null && long.TryParse(history.Split('-')[0], out var t) ? t : 0;

        // A history's lineage: its id's top half, which every fork of the tenant keeps and a tenant made again
        // under its name does not.
        static string? LineageOf(string? history)
        {
            var dash = history?.IndexOf('-') ?? -1;
            return dash >= 0 && history!.Length >= dash + 9 ? history.Substring(dash + 1, 8) : null;
        }

        // Whether history a is of another lineage than b.
        static bool Another(string? a, string? b)
        {
            var (la, lb) = (LineageOf(a), LineageOf(b));
            return la is not null && lb is not null && la != lb;
        }
    }

    /// <summary>A client for the server at <paramref name="url"/>, such as <c>http://127.0.0.1:8080</c>.</summary>
    public FennecClient(string url, FennecClientOptions? options = null)
    {
        options ??= new FennecClientOptions();
        _root = url.TrimEnd('/');
        _base = options.Tenant is null ? _root : $"{_root}/t/{Uri.EscapeDataString(options.Tenant)}";
        _token = TokenOf(options);
        _timeout = options.Timeout;
        if (options.Retry is { } r && (r.Attempts < 1 || r.MaxWait < TimeSpan.Zero))
            throw new ArgumentOutOfRangeException(nameof(options), $"bad retry: {r}");
        _retry = options.Retry;
        _owns = options.HttpClient is null;
        // Its own client has no timeout of its own: a subscription lasts as
        // long as it is read, and each request is bounded through its token.
        _http = options.HttpClient ?? new HttpClient { Timeout = System.Threading.Timeout.InfiniteTimeSpan };
        _seq = new Position();
        _near = options.ReadsNearest;
    }

    // The token as requests carry it, null for none, refused here where none does: HttpClient refused it at every
    // request. A caller's HttpClient may send a letter outside ASCII (RequestHeaderEncodingSelector).
    static string? TokenOf(FennecClientOptions options)
    {
        var token = options.Token?.Trim(' ', '\t', '\n', '\f', '\r');
        if (string.IsNullOrEmpty(token)) return null;
        foreach (var c in token)
            if (c is < ' ' and not '\t' or '\u007f')
                throw new ArgumentException(
                    "the token holds a line break or another control character, which no request can send", nameof(options));
        if (options.HttpClient is null && token.Any(c => c > '\u007f'))
            throw new ArgumentException(
                "the token holds a letter outside ASCII, which HttpClient cannot send", nameof(options));
        return token;
    }

    FennecClient(FennecClient from, long after, string? key, TimeSpan wait, bool read)
    {
        (_http, _owns, _root, _base, _token, _timeout, _retry, _seq, _near) =
            (from._http, false, from._root, from._base, from._token, from._timeout, from._retry, from._seq, from._near);
        (_after, _key, _wait, _read) = (after, key, wait, read);
        EventMost = from.EventMost;
    }

    /// <summary>The furthest change an answer from home -- a write's, a read-only batch's -- left the database at,
    /// through this client or a copy of it; 0 before any.</summary>
    public long Seq => _seq.Value;

    /// <summary>A copy whose requests the server answers only once it holds change <paramref name="seq"/> --
    /// a write's <see cref="ExecResult.Seq"/> on the primary, read on a replica -- or with a 504 after five seconds.
    /// Never from before the write.</summary>
    public FennecClient After(long seq) => new(this, seq, _key, _wait, _read);

    /// <summary>A copy whose requests only read: on a client with <see cref="FennecClientOptions.ReadsNearest"/> a
    /// router near the tenant's read replica answers them there. The builder's reads are sent so on their own; a
    /// statement the caller knows reads goes through this -- one that writes is refused (403), never landed.</summary>
    public FennecClient AsRead() => new(this, _after, _key, _wait, true);

    /// <summary>A copy whose writes carry the key: sent again after a timeout, a write is answered as the first
    /// time and not made twice (<see cref="ExecResult.Replayed"/>). One key per write; the same key with another
    /// request is a 422, and an empty one a 400. The server keeps an answer of 64 KB. Past them a statement sent
    /// again is a <see cref="FennecException"/> whose <see cref="FennecException.Status"/> is 200: it landed, and
    /// the rows its <c>returning</c> asked for, or a call's, are to be read again. A batch sent again has no results
    /// then (<see cref="BatchResult.Note"/>).</summary>
    public FennecClient WithIdempotencyKey(string key) => new(this, _after, key, _wait, _read);

    /// <summary>A copy whose <c>set</c> and <c>del</c> statements -- <see cref="ExecAsync"/>, a batch's, the
    /// builder's <c>UpdateAsync</c> and <c>DeleteAsync</c> -- the server holds while they write nothing, until
    /// they can or for <paramref name="wait"/>, at most 30 seconds (<c>Fennec-Wait</c>): a worker's claim waits
    /// for a job there -- one enqueued, a delayed one come due, a lease lapsed -- rather than sleeping and
    /// sending it again. The cancellation token gives it up as ever; the client's Timeout is <paramref name="wait"/>
    /// longer for it.</summary>
    public FennecClient WithWait(TimeSpan wait)
    {
        if (wait < TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(wait), "a wait is not negative");
        return new(this, _after, _key, wait, _read);
    }

    /// <summary>The query builder over a collection: chain <c>Select</c>, <c>Where</c>, <c>Near</c>, <c>Order</c>,
    /// <c>Limit</c> ... and end with <c>RowsAsync</c>, <c>FirstAsync</c>, <c>CountAsync</c>, or a write --
    /// <c>InsertAsync</c>, <c>UpdateAsync</c>, <c>DeleteAsync</c>.</summary>
    public Query From(string collection) => new(collection, this);

    /// <summary>Runs one FennecQL statement and hands back its rows. A statement whose answer is not rows --
    /// a write's <c>{"affected": n}</c>, a create's <c>{"message": ...}</c> -- comes back as one row holding it.</summary>
    public async Task<IReadOnlyList<JsonElement>> QueryAsync(
        string query, IReadOnlyList<object?>? parameters = null, CancellationToken cancellationToken = default)
    {
        var (body, _) = await RunAsync(query, parameters, cancellationToken).ConfigureAwait(false);
        return RowsOf(body);
    }

    /// <summary>A builder's read: this client's own request, marked as one where it reads near, and sent again
    /// after a dropped connection (<c>built</c>) -- the builder's mark, never <see cref="AsRead"/>'s, a claim
    /// nothing checks.</summary>
    internal Task<(byte[], Head)> RunReadAsync(string query, IReadOnlyList<object?>? parameters, CancellationToken ct) =>
        (_near && !_read ? AsRead() : this).RunAsync(query, parameters, ct, built: true);

    /// <summary>Runs one FennecQL statement and maps its rows to <typeparamref name="T"/>, a record or a class,
    /// by property name, whatever its case. A <c>float[]</c> property reads a vector back as the f32s the server
    /// holds, and a <c>byte[]</c> a bytes field.</summary>
    public async Task<IReadOnlyList<T>> QueryAsync<T>(
        string query, IReadOnlyList<object?>? parameters = null, CancellationToken cancellationToken = default)
    {
        var (body, _) = await RunAsync(query, parameters, cancellationToken).ConfigureAwait(false);
        return RowsOf(body).Select(r => r.Deserialize<T>(ByName)!).ToList();
    }

    /// <summary>Runs one FennecQL statement and hands back its rows and what its <c>facet</c> clauses counted
    /// beside them -- <c>get products match title $1 limit 20 facet brand top 10</c>.</summary>
    public async Task<Answer> AnswerAsync(
        string query, IReadOnlyList<object?>? parameters = null, CancellationToken cancellationToken = default)
    {
        var (body, _) = await RunAsync(query, parameters, cancellationToken).ConfigureAwait(false);
        return AnswerOf(body);
    }

    /// <summary>Runs one FennecQL statement that writes -- put, insert, set, del, create, drop, alter -- and
    /// hands back what it did.</summary>
    public async Task<ExecResult> ExecAsync(
        string query, IReadOnlyList<object?>? parameters = null, CancellationToken cancellationToken = default)
    {
        var (body, head) = await RunAsync(query, parameters, cancellationToken).ConfigureAwait(false);
        using var doc = JsonDocument.Parse(body);
        // A write with returning answers the rows it wrote.
        if (doc.RootElement.ValueKind == JsonValueKind.Array || Answer.IsAnswer(doc.RootElement))
        {
            var rows = AnswerOf(body).Rows;
            return new ExecResult(rows.Count, null, head.Seq, head.Replayed, rows);
        }
        if (doc.RootElement.ValueKind != JsonValueKind.Object)
            throw new InvalidOperationException("the statement answered rows, not a write: use QueryAsync");
        var r = doc.RootElement;
        return new ExecResult(
            r.TryGetProperty("affected"u8, out var a) ? a.GetInt64() : 0,
            r.TryGetProperty("message"u8, out var m) ? m.GetString() : null,
            head.Seq, head.Replayed);
    }

    /// <summary>Calls the named statement <paramref name="name"/> with <paramref name="args"/>, a dictionary or an
    /// object's public properties -- values by name -- <c>call &lt;name&gt; $1</c> over <c>/query</c>, the text and
    /// parameters <see cref="Query.Call"/> makes, so the answers, the refusals and the options are a statement's.
    /// A body that writes is one block under the write lock; the result is its last statement's answer: its
    /// <c>Rows</c> where it answers rows (a <c>get</c>, a write with <c>returning</c>), <c>Affected</c> where it
    /// does not, the change it left the database at (<c>Seq</c>) and whether the answer is the one kept for its
    /// key (<c>Replayed</c>). A refusal is a <see cref="FennecException"/>: 404 for no such statement or one the
    /// token is not granted, 403 for a claim the token lacks, 400 for an argument missing, extra or of another
    /// type, 412 for a <c>require</c> not met with its <see cref="FennecException.Reason"/>, 409 for a broken
    /// statement or a unique value taken. A name or arguments the builder refuses throw
    /// <see cref="FennecQueryException"/> before anything is sent.</summary>
    /// <param name="name">The statement's name: ASCII letters, digits and <c>_</c>, a letter first.</param>
    /// <param name="args">The arguments, null for a statement of none.</param>
    /// <param name="claims">The call's <c>as</c>, the claims it is made with; the server's token alone may say
    /// them, a scoped token's are its own.</param>
    /// <param name="idempotencyKey">Makes the call once: sent again with the same key it is answered as the first
    /// time, <c>Replayed</c>, and not run twice. Otherwise the client's own key, if it has one
    /// (<see cref="WithIdempotencyKey"/>).</param>
    /// <param name="wait">Holds a call whose body can be held until it can write something, at most 30 seconds
    /// (<c>Fennec-Wait</c>, <see cref="WithWait"/>); the client's Timeout is that much longer for it.</param>
    /// <param name="read">The statement only reads: on a client with <see cref="FennecClientOptions.ReadsNearest"/> it
    /// goes near, after this client's writes (<see cref="AsRead"/>), and one that writes is refused there (403),
    /// never landed. Without it a call goes home, as every statement not known to read does.</param>
    /// <param name="cancellationToken">Bounds the request, as the Timeout does.</param>
    public async Task<ExecResult> CallAsync(string name, object? args = null, object? claims = null,
        string? idempotencyKey = null, TimeSpan? wait = null, bool read = false,
        CancellationToken cancellationToken = default)
    {
        var (text, parameters) = new Call(name, args, claims).ToCall();
        var client = this;
        if (idempotencyKey is not null) client = client.WithIdempotencyKey(idempotencyKey);
        if (wait is { } w) client = client.WithWait(w);
        if (read) client = client.AsRead();
        var (body, head) = await client.RunAsync(text, parameters, cancellationToken).ConfigureAwait(false);
        using var doc = JsonDocument.Parse(body);
        var r = doc.RootElement;
        // Rows: a bare array, or {"rows": [...], "facets": {...}} when the last statement asked facets.
        if (r.ValueKind == JsonValueKind.Array || Answer.IsAnswer(r))
        {
            var rows = AnswerOf(body).Rows;
            return new ExecResult(rows.Count, null, head.Seq, head.Replayed, rows);
        }
        if (r.ValueKind != JsonValueKind.Object)
            throw new InvalidOperationException("the call answered neither rows nor a write's count");
        return new ExecResult(
            r.TryGetProperty("affected", out var a) ? a.GetInt64() : 0,
            r.TryGetProperty("message", out var m) ? m.GetString() : null,
            head.Seq, head.Replayed);
    }

    /// <summary>The named statements the database holds, as the server lists them to its own token
    /// (<c>statements</c>) -- a scoped one is refused (403): each one's signature, whether it writes, its comment,
    /// why the schema broke it, what a binding is bound to, a scheduled one's clock, and a webhook consumer's hook and
    /// whether the server holds its secret. <see cref="CallAsync"/> sends a webhook consumer a test event, the event
    /// its arguments, run as a delivery is and keeping no key.</summary>
    public Task<IReadOnlyList<NamedStatement>> StatementsAsync(CancellationToken cancellationToken = default) =>
        QueryAsync<NamedStatement>("statements", null, cancellationToken);

    /// <summary>Runs the statements in order under one write lock, as one block: their writes all land, or at the
    /// first error none of them do -- a <see cref="FennecException"/> whose <see cref="FennecException.Completed"/>
    /// says how many were applied. A batch holding a compact runs each statement on its own, and what ran before
    /// an error stays.</summary>
    public async Task<BatchResult> BatchAsync(
        IEnumerable<Statement> statements, CancellationToken cancellationToken = default)
    {
        using var buf = new MemoryStream();
        var sent = 0;
        foreach (var s in statements)
        {
            if (sent++ > 0) buf.WriteByte((byte)'\n');
            Params.WriteBody(buf, s.Query, s.Parameters);
        }
        var (body, head) = await SendAsync(HttpMethod.Post, "/batch", "application/x-ndjson", buf.ToArray(),
            TimeSpan.Zero, cancellationToken).ConfigureAwait(false);
        using var doc = JsonDocument.Parse(body);
        var r = doc.RootElement;
        // No `ok` beside the note, and none needed: every statement ran.
        if (head.Replayed && Note(r) is { } note)
            return new BatchResult(sent, [], head.Seq, true) { Note = note };
        var results = r.TryGetProperty("results", out var rs)
            ? rs.EnumerateArray().Select(e => e.Clone()).ToList()
            : new List<JsonElement>();
        return new BatchResult(r.GetProperty("ok").GetInt32(), results, head.Seq, head.Replayed);
    }

    // What the server kept in the place of an answer past its 64 KB, `{"idempotent": "the first answer was ..."}`:
    // its words, or null for an answer.
    static string? Note(JsonElement body) =>
        body.ValueKind == JsonValueKind.Object && body.TryGetProperty("idempotent"u8, out var n)
        && n.ValueKind == JsonValueKind.String ? n.GetString() : null;

    // A statement's: asked for rows, there are none to give. A list is the rows.
    static void HaveRows(byte[] raw)
    {
        if (raw is not [(byte)'{', ..]) return;
        using var doc = JsonDocument.Parse(raw);
        if (Note(doc.RootElement) is { } note)
            throw new FennecException(200, "the write landed the first time, and its rows are not kept: " + note);
    }

    /// <summary>
    /// Streams a collection's rows that match <paramref name="filter"/>, and every change to them, over
    /// server-sent events (<c>GET /&lt;collection&gt;/changes</c>): a <c>seed</c> first, then each <c>change</c>
    /// as it lands. The filter is the REST surface's query string -- <c>("year", "gte.2024")</c>,
    /// <c>("where", "&lt;a FennecQL condition&gt;")</c>, <c>("select", "title,year")</c>, <c>("since", "&lt;seq&gt;")</c>
    /// to resume, <c>("since", "&lt;seq&gt;@&lt;history&gt;")</c> where the last seed named a
    /// <see cref="Event.History"/> -- and takes no parameters. It ends when the token is cancelled; a stream that ends for any
    /// other reason yields an <c>error</c> event last.
    /// </summary>
    public async IAsyncEnumerable<Event> SubscribeAsync(
        string collection, IEnumerable<KeyValuePair<string, string>>? filter = null,
        [EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        var url = $"{_base}/{Uri.EscapeDataString(collection)}/changes";
        var q = string.Join("&", (filter ?? []).Select(kv =>
            $"{Uri.EscapeDataString(kv.Key)}={Uri.EscapeDataString(kv.Value)}"));
        if (q.Length > 0) url += "?" + q;
        // Its head within the Timeout, sent again as a GET is; its body for as long as the caller reads.
        using var answered = await AskAsync(() =>
        {
            var r = Request(HttpMethod.Get, url);
            r.Headers.Accept.ParseAdd("text/event-stream");
            return r;
        }, TimeSpan.Zero, twice: true, stream: true, cancellationToken).ConfigureAwait(false);
        var (res, req) = (answered.Res, answered.Req);
        if (res.StatusCode != System.Net.HttpStatusCode.OK)
        {
            var raw = answered.Raw!;
            // A stream near waits for the client's position as a read does, and a 504 is a read near's: no copy
            // holds it, home either -- the write lost in a failover of home, which says where it stands, the
            // client's position from here on -- and the stream opens home with no mark. Taken as an error, every
            // stream near after it was refused for good.
            if (!SentHome(req, (int)res.StatusCode, raw))
                throw FennecException.From((int)res.StatusCode, Encoding.UTF8.GetString(raw));
            await foreach (var ev in new FennecClient(this, 0, _key, _wait, false)
                               .SubscribeAsync(collection, filter, cancellationToken).ConfigureAwait(false))
                yield return ev;
            yield break;
        }
        using var reader = new StreamReader(
            await res.Content.ReadAsStreamAsync(cancellationToken).ConfigureAwait(false), Encoding.UTF8);
        var lines = new Lines(reader);
        string? name = null;
        var data = new StringBuilder();
        while (true)
        {
            string? line;
            var past = false;
            try
            {
                line = await lines.NextAsync(EventMost - (name?.Length ?? 0) - data.Length, cancellationToken)
                    .ConfigureAwait(false);
            }
            catch (Exception e) when (e is IOException or HttpRequestException && !cancellationToken.IsCancellationRequested)
            {
                line = null;
            }
            catch (InvalidDataException)
            {
                (line, past) = (null, true);
            }
            if (line is null)
            {
                cancellationToken.ThrowIfCancellationRequested();
                yield return Event.Failed(past ? EventPast : "the subscription ended");
                yield break;
            }
            if (line.Length == 0)
            {
                if (name is not null || data.Length > 0)
                {
                    var ev = Event.Of(name ?? "message", data.ToString());
                    yield return ev;
                    if (ev.Type == "error") yield break;
                }
                name = null;
                data.Clear();
            }
            else if (line[0] == ':') { } // a keep-alive
            else if (line.StartsWith("event:", StringComparison.Ordinal)) name = line[6..].Trim();
            else if (line.StartsWith("data:", StringComparison.Ordinal))
                data.Append(line.AsSpan(line.Length > 5 && line[5] == ' ' ? 6 : 5));
        }
    }

    /// <summary>The most a subscription holds of one event, 128 MiB of its UTF-16 units -- never more than its UTF-8
    /// bytes -- its name, its data so far and the line not yet ended: past it the stream ends with an <c>error</c>
    /// event naming the figure, as a replica's does. The server's largest event is under it; read whole, a line that
    /// never ended -- a broken or hostile server's, a proxy's -- grew until the process ran out of memory. Set by the
    /// tests alone, which shorten it, the error still naming 128 MiB.</summary>
    internal int EventMost { get; init; } = 128 << 20;

    private const string EventPast = "an event past 128 MiB";

    /// <summary>A stream's lines, each read to a figure: <see cref="StreamReader.ReadLineAsync(CancellationToken)"/>
    /// holds a line of any length.</summary>
    private sealed class Lines(StreamReader reader)
    {
        private readonly char[] _buf = new char[16 * 1024];
        private int _at, _end;
        private readonly StringBuilder _line = new();
        // The last line ended at a \r: a \n right after it, in the next read among them, is that end's.
        private bool _cr;

        /// <summary>The next line, its <c>\n</c>, <c>\r\n</c> or <c>\r</c> dropped, as SSE and the
        /// <c>ReadLineAsync</c> it replaced end one, of <paramref name="most"/> units at most: past them
        /// <see cref="InvalidDataException"/>; null at the stream's end.</summary>
        public async Task<string?> NextAsync(int most, CancellationToken ct)
        {
            _line.Clear();
            while (true)
            {
                if (_at == _end)
                {
                    _end = await reader.ReadAsync(_buf.AsMemory(), ct).ConfigureAwait(false);
                    _at = 0;
                    if (_end == 0) return null;
                }
                if (_cr)
                {
                    _cr = false;
                    if (_buf[_at] == '\n' && ++_at == _end) continue;
                }
                var i = _buf.AsSpan(_at, _end - _at).IndexOfAny('\r', '\n');
                var nl = i < 0 ? -1 : _at + i;
                var to = nl < 0 ? _end : nl;
                if (to - _at > most - _line.Length) throw new InvalidDataException(EventPast);
                _line.Append(_buf, _at, to - _at);
                _at = nl < 0 ? _end : nl + 1;
                if (nl < 0) continue;
                _cr = _buf[nl] == '\r';
                return _line.ToString();
            }
        }
    }

    /// <summary>
    /// The writes on the server's disk after <paramref name="since"/> (<c>GET /_changes</c>; fennec-server
    /// --cdc, or a primary with --replication-token), 1 000 at most. With <paramref name="wait"/>, an answer
    /// that would hold none waits that long for a write, 30 seconds at most. A since the server no longer
    /// keeps is a 410 whose message says the first it does; one past the last write a 409.
    /// </summary>
    public async Task<Changes> ChangesAsync(
        long since, TimeSpan? wait = null, CancellationToken cancellationToken = default)
    {
        var path = $"/_changes?since={since}";
        if (wait is { } w && w > TimeSpan.Zero) path += $"&wait={(long)w.TotalMilliseconds}";
        var (body, head) = await SendAsync(HttpMethod.Get, path, null, null, wait ?? TimeSpan.Zero,
            cancellationToken).ConfigureAwait(false);
        var writes = new List<Change>();
        foreach (var line in Encoding.UTF8.GetString(body).Split('\n'))
        {
            if (string.IsNullOrWhiteSpace(line)) continue;
            using var doc = JsonDocument.Parse(line);
            var c = doc.RootElement;
            writes.Add(new Change(
                c.GetProperty("seq").GetInt64(),
                c.TryGetProperty("at", out var at) ? at.GetInt64() : 0,
                c.GetProperty("collection").GetString()!,
                c.GetProperty("op").GetString()!,
                c.TryGetProperty("id", out var id) ? id.GetInt64() : null,
                c.TryGetProperty("doc", out var d) ? d.Clone() : null));
        }
        var next = head.Next ?? since;
        return new Changes(writes, next, Math.Max(head.Seq, next));
    }

    /// <summary>Asks <c>GET /_health</c>, which takes no token and no lock; throws when the server does not
    /// answer. A tenant's is its node's.</summary>
    public async Task HealthAsync(CancellationToken cancellationToken = default)
    {
        using var answered = await AskAsync(() => new HttpRequestMessage(HttpMethod.Get, _root + "/_health"),
            TimeSpan.Zero, twice: true, stream: false, cancellationToken).ConfigureAwait(false);
        if (!answered.Res.IsSuccessStatusCode)
            throw FennecException.From((int)answered.Res.StatusCode, Encoding.UTF8.GetString(answered.Raw!));
    }

    /// <summary>Disposes the HttpClient the client made; one handed in is left to its owner.</summary>
    public void Dispose()
    {
        if (_owns) _http.Dispose();
    }

    /// <summary>An answer's head. <c>Seq</c> is its <c>Fennec-Seq</c>: the change a write or a batch left the
    /// database at, and for a read sent near (<see cref="AsRead"/>, <c>ReadsNearest</c>) where the copy that
    /// answered stood as it read -- maybe a read replica behind home -- which moves nothing of the client's; 0 for
    /// a read nobody marked.</summary>
    internal readonly record struct Head(long Seq, bool Replayed, long? Next);

    internal Task<(byte[], Head)> RunAsync(string query, IReadOnlyList<object?>? parameters, CancellationToken ct,
        bool built = false)
    {
        using var buf = new MemoryStream();
        Params.WriteBody(buf, query, parameters);
        return SendAsync(HttpMethod.Post, "/query", "application/json", buf.ToArray(), TimeSpan.Zero, ct, built);
    }

    CancellationTokenSource Bounded(TimeSpan extra, CancellationToken ct)
    {
        var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        if (_timeout != System.Threading.Timeout.InfiniteTimeSpan && _timeout > TimeSpan.Zero)
            cts.CancelAfter(_timeout + extra + _wait);
        return cts;
    }

    HttpRequestMessage Request(HttpMethod method, string url)
    {
        var req = new HttpRequestMessage(method, url);
        if (_token is not null) req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", _token);
        var near = _read && _near;
        if (near) req.Headers.TryAddWithoutValidation("Fennec-Read", "replica");
        if (_after > 0)
            req.Headers.TryAddWithoutValidation("Fennec-After", _after.ToString());
        else if (near && _seq.Get() is ( > 0 and var at, var history))
        {
            req.Headers.TryAddWithoutValidation("Fennec-After", at.ToString());
            if (history is not null) req.Headers.TryAddWithoutValidation("Fennec-History", history);
        }
        if (_key is not null) req.Headers.TryAddWithoutValidation("Idempotency-Key", _key);
        if (_wait > TimeSpan.Zero)
            req.Headers.TryAddWithoutValidation("Fennec-Wait", ((long)_wait.TotalMilliseconds).ToString());
        return req;
    }

    // A request -- again where AskAsync's rule lets it -- its answer read whole: the body of a 2xx, a
    // FennecException otherwise. The body goes as bytes with its length, which every hop takes: the global entry
    // refuses one past a mebibyte without it. built: a read the builder made.
    async Task<(byte[], Head)> SendAsync(HttpMethod method, string path, string? contentType, byte[]? body,
        TimeSpan extra, CancellationToken ct, bool built = false)
    {
        var url = _base + path;
        var near = _read && _near;
        // What may run twice: a read the builder made, one sent near, which every server runs read-only
        // (Fennec-Read), a write under a key, and a GET. AsRead sent home is a claim nothing checks: a call it
        // names may have been made to write since.
        var twice = built || near || _key is not null || method == HttpMethod.Get;
        using var answered = await AskAsync(() =>
        {
            var r = Request(method, url);
            if (body is not null)
            {
                r.Content = new ByteArrayContent(body);
                r.Content.Headers.ContentType = new MediaTypeHeaderValue(contentType!);
            }
            return r;
        }, extra, twice, stream: false, ct).ConfigureAwait(false);
        var (res, req, raw) = (answered.Res, answered.Req, answered.Raw!);
        // Asked home with no mark after a read near's 504, it is answered with what home holds.
        if (SentHome(req, (int)res.StatusCode, raw))
            return await new FennecClient(this, 0, _key, _wait, false)
                .SendAsync(method, path, contentType, body, extra, ct, built).ConfigureAwait(false);
        if (!res.IsSuccessStatusCode)
            throw FennecException.From((int)res.StatusCode, Encoding.UTF8.GetString(raw));
        long seq = 0;
        // A read near's answer may be a replica's: it moves nothing.
        if (Header(res, "Fennec-Seq") is { } s && long.TryParse(s, out var n))
        {
            seq = n;
            if (!near) _seq.Note(n, Header(res, "Fennec-History"));
        }
        long? next = Header(res, "Fennec-Next") is { } x && long.TryParse(x, out var m) ? m : null;
        var replayed = Header(res, "Idempotent-Replayed") == "true";
        if (replayed && path == "/query") HaveRows(raw);
        return (raw, new Head(seq, replayed, next));
    }

    // Whether an answer is a 504 to a request near sent after the client's position: no copy the router reached
    // holds it, home either -- the write lost in a failover of home, which says where it stands, taken here as the
    // client's position from then on (one the caller named with After is not the client's to take). The request
    // goes home with no mark.
    bool SentHome(HttpRequestMessage req, int status, byte[] raw)
    {
        if (status != 504 || !(_read && _near) || !req.Headers.Contains("Fennec-After")) return false;
        if (_after == 0) Told(req, raw);
        return true;
    }

    // Home's position, from a read near's 504: its seq and history, over the position `req` was sent after.
    void Told(HttpRequestMessage req, byte[] raw)
    {
        try
        {
            using var doc = JsonDocument.Parse(raw);
            var r = doc.RootElement;
            if (r.ValueKind != JsonValueKind.Object || !r.TryGetProperty("seq", out var s)
                || !s.TryGetInt64(out var n))
                return;
            var history = r.TryGetProperty("history", out var h) && h.ValueKind == JsonValueKind.String
                ? h.GetString() : null;
            long.TryParse(Sent(req, "Fennec-After"), out var sent);
            _seq.Told(sent, Sent(req, "Fennec-History"), n, history);
        }
        catch (JsonException)
        {
        }
    }

    static string? Sent(HttpRequestMessage req, string name) =>
        req.Headers.TryGetValues(name, out var v) ? v.FirstOrDefault() : null;

    static string? Header(HttpResponseMessage res, string name) =>
        res.Headers.TryGetValues(name, out var v) ? v.FirstOrDefault() : null;

    // The rows of a bare array, or of `{"rows": [...], "facets": {...}}` when the query asked facets.
    internal static IReadOnlyList<JsonElement> RowsOf(byte[] body) => AnswerOf(body).Rows;

    internal static Answer AnswerOf(byte[] body)
    {
        using var doc = JsonDocument.Parse(body);
        return Answer.Of(doc.RootElement);
    }
}
