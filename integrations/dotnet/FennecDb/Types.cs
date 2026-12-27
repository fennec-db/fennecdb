using System.Text.Json;

namespace FennecDb;

/// <summary>What a write answers: how many documents it touched, a create's message, the change it left the
/// database at (<c>Fennec-Seq</c>, what <see cref="FennecClient.After"/> takes on a replica; of an answer
/// <c>Replayed</c>, where the database stood then, which holds the write), and whether the answer is the one kept
/// for its idempotency key (<see cref="FennecClient.WithIdempotencyKey"/>). A write with
/// <c>returning</c> hands back its rows too -- an update's as written, a delete's as they were -- and
/// <c>Affected</c> is their number; null for any other write.</summary>
public sealed record ExecResult(long Affected, string? Message, long Seq, bool Replayed,
    IReadOnlyList<JsonElement>? Rows = null);

/// <summary>One value a <c>facet</c> counted and how many of the rows the query matched hold it. The value is any
/// JSON value a field holds -- null too, for the rows whose field is null.</summary>
public sealed record FacetCount(JsonElement Value, long Count);

/// <summary>
/// A query's rows, and what its <c>facet</c> clauses counted beside them: each field asked, in the order asked,
/// its values most first. The counts cover every row the query matched, not the page, which is why they come
/// beside the rows and never in one. Empty when the query asked none.
/// </summary>
public sealed record Answer(IReadOnlyList<JsonElement> Rows, IReadOnlyDictionary<string, IReadOnlyList<FacetCount>> Facets)
{
    static readonly IReadOnlyDictionary<string, IReadOnlyList<FacetCount>> None =
        new Dictionary<string, IReadOnlyList<FacetCount>>();

    /// <summary>An answer as the server writes it: a bare array of rows, <c>{"rows": [...], "facets": {...}}</c>
    /// when the query asked facets -- what <c>/query</c> answers, and each rows item of a batch's
    /// <see cref="BatchResult.Results"/>. An object whose <c>rows</c> is a list is one, whatever a later server
    /// says beside them; any other, a write's <c>{"affected": n}</c>, is one row holding it.</summary>
    public static Answer Of(JsonElement body)
    {
        if (body.ValueKind == JsonValueKind.Array) return new(body.EnumerateArray().Select(e => e.Clone()).ToList(), None);
        if (IsAnswer(body))
            return new(body.GetProperty("rows").EnumerateArray().Select(e => e.Clone()).ToList(), FacetsOf(body));
        return new([body.Clone()], None);
    }

    // `{"rows": [...]}`, whatever stands beside the list: held to `facets` alone, an answer a later server gives a
    // total or a page's token was one row holding the whole of it. A write's answer or a create's message is an
    // object too, holds no such list, and stays the one row it was.
    internal static bool IsAnswer(JsonElement body) =>
        body.ValueKind == JsonValueKind.Object
        && body.TryGetProperty("rows"u8, out var v) && v.ValueKind == JsonValueKind.Array;

    static IReadOnlyDictionary<string, IReadOnlyList<FacetCount>> FacetsOf(JsonElement body)
    {
        if (!body.TryGetProperty("facets", out var f) || f.ValueKind != JsonValueKind.Object) return None;
        // A Dictionary nothing is removed from enumerates in the order it was filled: the order asked.
        var facets = new Dictionary<string, IReadOnlyList<FacetCount>>();
        foreach (var p in f.EnumerateObject())
            facets[p.Name] = p.Value.EnumerateArray()
                .Select(c => new FacetCount(c.GetProperty("value").Clone(), c.GetProperty("count").GetInt64()))
                .ToList();
        return facets;
    }
}

/// <summary>One statement of a batch.</summary>
public sealed record Statement(string Query, IReadOnlyList<object?>? Parameters = null);

/// <summary>A named statement as <c>statements</c> lists it to the server's token
/// (<see cref="FennecClient.StatementsAsync"/>), each column null where it says nothing of the statement: a called
/// one has no <see cref="After"/> and no clock.</summary>
/// <param name="Name">The statement's name.</param>
/// <param name="Version">The history and change its definition landed at.</param>
/// <param name="Signature"><c>($from int, $to int = ...) claims (sub text)</c>, as a call is written; <c>()</c> for none.</param>
/// <param name="Writes">Whether its body writes.</param>
/// <param name="Comment">Its <c>comment '...'</c>.</param>
/// <param name="Broken">Why the schema broke it: it runs no more until it reads again.</param>
/// <param name="After">A write-bound statement's collection and the writes that run it: <c>["orders", "set or del"]</c>.</param>
/// <param name="Schedule">A scheduled statement's clause as its text writes it: <c>every 1h</c>,
/// <c>at '0 3 * * *' in 'Europe/Berlin'</c>.</param>
/// <param name="Next">The slot due next: past while one is overdue or held back.</param>
/// <param name="Last">Its last run, landed or pending; null before the first.</param>
/// <param name="Held">A due slot the server's state holds back -- a tenant's quota, a storage error -- tried again
/// as that changes.</param>
/// <param name="Hook">A webhook consumer's hook, whose events are sent to <c>/_hooks/&lt;hook&gt;</c>.</param>
/// <param name="Armed">Whether this server -- on a tenant node, the tenant -- holds the hook's secret: <c>false</c>
/// answers every event of it 401.</param>
public sealed record NamedStatement(
    string Name, IReadOnlyList<long> Version, string? Signature, bool? Writes, string? Comment, string? Broken,
    IReadOnlyList<string>? After, string? Schedule, DateTimeOffset? Next, LastRun? Last, HeldSlot? Held,
    string? Hook = null, bool? Armed = null);

/// <summary>A scheduled statement's last run, as <c>statements</c> lists it.</summary>
/// <param name="Slot">The slot it ran for: what <c>slot()</c> read.</param>
/// <param name="Outcome"><c>ran</c>, or <c>refused</c>: the statement's own refusal -- a <c>require</c> not met, a
/// broken statement -- which marks the slot as run. A string later releases may add to.</param>
/// <param name="Status">A refusal's status: 412 a <c>require</c> not met, 409 broken or a value taken.</param>
/// <param name="Reason">The words a refusing <c>require</c> gave.</param>
/// <param name="Skipped">The slots passed over before it: missed slots run once, the latest.</param>
public sealed record LastRun(DateTimeOffset Slot, string Outcome, int? Status, string? Reason, int Skipped);

/// <summary>A due slot the server's state holds back, as <c>statements</c> lists it.</summary>
/// <param name="Slot">The slot.</param>
/// <param name="Status">The refusal holding it: 507 a tenant's quota, 500 a storage error.</param>
/// <param name="Since">When it was first held.</param>
public sealed record HeldSlot(DateTimeOffset Slot, int Status, DateTimeOffset Since);

/// <summary>What a batch answers: how many statements ran, each one's answer -- <c>{"affected": n}</c> or
/// <c>{"rows": [...]}</c>, with <c>"facets"</c> beside the rows when it asked them (<see cref="Answer.Of"/> reads
/// either) -- and the change the batch left the database at.</summary>
public sealed record BatchResult(int Ok, IReadOnlyList<JsonElement> Results, long Seq, bool Replayed)
{
    /// <summary>The server's words where a batch sent again under its key landed the first time, and its answer was
    /// more than the 64 KB kept: <see cref="Results"/> is empty then, however many statements ran. <c>null</c>
    /// otherwise.</summary>
    public string? Note { get; init; }
}

/// <summary>
/// One event of a subscription. <see cref="Type"/> is <c>seed</c> -- <see cref="Rows"/> is the whole shape, which
/// replaces what the subscriber held -- <c>change</c> -- <see cref="Puts"/> and <see cref="Dels"/> since the last
/// event -- or <c>error</c>, the last event, with <see cref="Error"/>. A seed past a mebibyte of rows comes in parts
/// of one <see cref="Seq"/>: <see cref="Part"/> 0 replaces what the subscriber held, each after it adds its rows, and
/// the last has <see cref="More"/> false; a part 0 coming again is the seed begun again. <see cref="Type"/> is a
/// string later releases may add to: pass over one you do not know.
/// </summary>
public sealed record Event(
    string Type,
    long Seq,
    IReadOnlyList<JsonElement> Rows,
    IReadOnlyList<JsonElement> Puts,
    IReadOnlyList<long> Dels,
    bool Schema,
    string? Error)
{
    /// <summary>An <c>error</c> event's status, where the server gave one: 401 when it ended the stream at its
    /// token's <c>exp</c>, for the caller to subscribe again with a fresh token.</summary>
    public int? Status { get; init; }

    /// <summary>An <c>error</c> event's <c>code</c>, where the server gave one: <c>token_expired</c> when it ended
    /// the stream at its token's <c>exp</c>, which a fresh token from its issuer cures. <c>null</c> otherwise, or
    /// for a non-string or empty one; the same field as <see cref="FennecException.ErrorCode"/>.</summary>
    public string? ErrorCode { get; init; }

    /// <summary>Which part of a seed: 0 for its first, or its only.</summary>
    public int Part { get; init; }

    /// <summary>More parts of the seed follow.</summary>
    public bool More { get; init; }

    /// <summary>The history <see cref="Seq"/> is of, which a seed's last part names where it is not the root's
    /// (<c>null</c> then): resume with <c>("since", "&lt;seq&gt;@&lt;History&gt;")</c>. A server back from a power
    /// loss at an older change forks its history there, and a stream resumed past that change -- with
    /// <c>since</c> alone, read as the root's -- is seeded again rather than answered from changes it was sent
    /// under other numbers.</summary>
    public string? History { get; init; }

    internal static Event Failed(string error) => new("error", 0, [], [], [], false, error);

    internal static Event Of(string name, string data)
    {
        try
        {
            using var doc = JsonDocument.Parse(data);
            var d = doc.RootElement;
            if (name == "error")
                return Failed(d.TryGetProperty("error", out var e) ? e.GetString() ?? data : data) with
                {
                    Status = d.TryGetProperty("status", out var st) && st.TryGetInt32(out var n) ? n : null,
                    ErrorCode = d.TryGetProperty("code", out var cd) && cd.ValueKind == JsonValueKind.String
                        && cd.GetString() is { Length: > 0 } cs ? cs : null,
                };
            return new Event(
                name,
                d.TryGetProperty("seq", out var s) ? s.GetInt64() : 0,
                List(d, "rows"),
                List(d, "puts"),
                d.TryGetProperty("dels", out var dels) ? dels.EnumerateArray().Select(x => x.GetInt64()).ToList() : [],
                d.TryGetProperty("schema", out var sc) && sc.GetBoolean(),
                null)
            {
                Part = d.TryGetProperty("part", out var p) && p.TryGetInt32(out var part) ? part : 0,
                More = d.TryGetProperty("more", out var m) && m.ValueKind == JsonValueKind.True,
                History = d.TryGetProperty("history", out var h) && h.ValueKind == JsonValueKind.String
                    ? h.GetString() : null,
            };
        }
        catch (JsonException e)
        {
            return Failed($"an event of the subscription: {e.Message}");
        }
    }

    static IReadOnlyList<JsonElement> List(JsonElement d, string name) =>
        d.TryGetProperty(name, out var v) ? v.EnumerateArray().Select(x => x.Clone()).ToList() : [];
}

/// <summary>One write on the server's disk: its number, when the primary wrote it (ms since the epoch), the
/// collection, <c>put</c>, <c>del</c>, <c>create</c>, <c>alter</c> or <c>drop</c>, the document's id, and a put's
/// document as written. <see cref="Op"/> is a string later releases may add to. An <c>alter</c> changes rows and
/// names none: at it, and at an <see cref="Op"/> it does not know, a copy reads that collection again.</summary>
public sealed record Change(long Seq, long At, string Collection, string Op, long? Id, JsonElement? Doc);

/// <summary>What <see cref="FennecClient.ChangesAsync"/> hands over, and <see cref="Next"/> the last write it
/// holds: the since to read on from, so that nothing is missed or had twice. <see cref="Seq"/> is the last write the
/// database holds (<c>Fennec-Seq</c>): a <see cref="Next"/> that has reached it has every write there is.</summary>
public sealed record Changes(IReadOnlyList<Change> Writes, long Next, long Seq);

/// <summary>A request the server refused: its HTTP status, the status's name and the server's message.</summary>
public class FennecException : Exception
{
    /// <summary>The HTTP status.</summary>
    public int Status { get; }

    /// <summary>The status's name: <c>bad_request</c> (400), <c>unauthorized</c> (401), <c>forbidden</c> (403),
    /// <c>not_found</c> (404), <c>conflict</c> (409), <c>gone</c> (410), <c>unmet</c> (412: a write's require
    /// not met, its batch put back), <c>key_reused</c> (422), <c>too_many</c> (429: a tenant's quota of
    /// streams, requests or writes a second), <c>unavailable</c> (503), <c>timeout</c> (504),
    /// <c>storage_full</c> (507: past --max-memory, or a tenant's quota of bytes or rows),
    /// <c>outcome_unknown</c> (500 with <c>"outcome": "unknown"</c>: a write a tenant's node landed and answered
    /// after its lease from the router lapsed, its tenant perhaps failed over without it -- send it again with
    /// the same idempotency key, or read it back a lease and a tenth later), or <c>http_&lt;status&gt;</c>.</summary>
    public string Code { get; }

    /// <summary>Where a write whose outcome is unknown (<c>outcome_unknown</c>) left its node's database, and of
    /// which history: a read sent after them, once its tenant has settled, is answered by a primary holding the
    /// write and refused 504 by one without it. <c>null</c> otherwise; not the client's position, which this
    /// answer does not move.</summary>
    public long? Seq { get; }

    /// <inheritdoc cref="Seq"/>
    public string? History { get; }

    /// <summary>How many statements of a failed batch were applied: 0, since a batch lands whole or not at all,
    /// but for one holding a compact, which runs each statement on its own and keeps what ran.</summary>
    public int Completed { get; }

    /// <summary>The statement of a failed batch that stopped it, from 0: the write whose require was not met,
    /// the put whose id was taken. <c>null</c> for anything but a batch's stop.</summary>
    public int? At { get; }

    /// <summary>What a <c>require n else '&lt;reason&gt;'</c> that refused said (the builder's <c>reason</c>): the
    /// statement's own words, by which a caller tells "insufficient funds" from "no such account" -- where
    /// <see cref="At"/> moves with every statement added in front of it. <c>null</c> where the statement gave
    /// none.</summary>
    public string? Reason { get; }

    /// <summary>The statement bound to the write (<c>create statement ... after</c>) that refused it, by name: a
    /// guard's require not met, a write of its body refused. Told the server's token alone, a scoped one the
    /// <see cref="Reason"/> and no name; <c>null</c> otherwise.</summary>
    public string? Binding { get; }

    /// <summary>The tenant's quota that refused the request: <c>bytes</c> and <c>rows</c> answer 507, and room
    /// is made by deleting; <c>streams</c>, <c>held</c>, <c>requests</c>, <c>writes</c> and <c>write_bytes</c>
    /// answer 429 with <see cref="RetryAfter"/>. A string later releases may add to; <c>null</c> for any other
    /// refusal.</summary>
    public string? Quota { get; }

    /// <summary>How long to wait before sending again, where the server said: a quota's 429 to the millisecond,
    /// the 503 of a tenant being moved or failed over or of a server at its ceiling in whole seconds.</summary>
    public TimeSpan? RetryAfter { get; }

    /// <summary>The body's own <c>code</c>, beside the status: <c>token_expired</c> on a 401 for a token past its
    /// <c>exp</c>, which a fresh token from its issuer cures. No other refusal names one today, and a 401 naming
    /// none may be cured by a fresh token too (a key rotation), so it is not by itself a sign-out. A string later
    /// releases may add to, never an enum; <c>null</c> where the body names none, or a non-string or empty one.
    /// <see cref="Code"/> stays the status's name.</summary>
    public string? ErrorCode { get; }

    /// <summary>A refusal with its status, message and, for a batch, how many statements were applied and
    /// which one stopped it; for a tenant's quota, which quota and how long to wait; for a require that said
    /// why, its reason; for a statement bound to the write that refused it, its name.</summary>
    public FennecException(int status, string message, int completed = 0, int? at = null,
        string? quota = null, TimeSpan? retryAfter = null, string? reason = null, string? binding = null,
        string? errorCode = null)
        : base(message)
    {
        Status = status;
        Code = CodeOf(status);
        Completed = completed;
        At = at;
        Quota = quota;
        RetryAfter = retryAfter;
        Reason = reason;
        Binding = binding;
        ErrorCode = errorCode;
    }

    /// <summary>A write whose outcome is unknown: <c>outcome_unknown</c>, and where it left the database.</summary>
    FennecException(int status, string message, int completed, int? at, long? seq, string? history,
        string? errorCode = null)
        : this(status, message, completed, at, errorCode: errorCode)
    {
        Code = "outcome_unknown";
        Seq = seq;
        History = history;
    }

    static string CodeOf(int status) => status switch
    {
        400 => "bad_request",
        401 => "unauthorized",
        403 => "forbidden",
        404 => "not_found",
        409 => "conflict",
        410 => "gone",
        412 => "unmet",
        422 => "key_reused",
        429 => "too_many",
        503 => "unavailable",
        504 => "timeout",
        507 => "storage_full",
        _ => $"http_{status}",
    };

    /// <summary>The body it was read from, which holds a refused schema's plan
    /// (<see cref="FennecClient.SchemaAsync"/>).</summary>
    internal string Body { get; private set; } = "";

    internal static FennecException From(int status, string body)
    {
        var e = Read(status, body);
        e.Body = body;
        return e;
    }

    static FennecException Read(int status, string body)
    {
        try
        {
            using var doc = JsonDocument.Parse(body);
            var r = doc.RootElement;
            if (r.ValueKind == JsonValueKind.Object && r.TryGetProperty("error", out var e))
            {
                // The wait Retry-After says, in the body as well: what reads it here has no headers. To the
                // millisecond where the body says it: a bucket of 600 rows a second refills a row in 1.7 ms.
                TimeSpan? wait = r.TryGetProperty("retry_after", out var w) ? TimeSpan.FromSeconds(w.GetInt64()) : null;
                if (r.TryGetProperty("retry_after_ms", out var ms) && ms.GetInt64() > 0)
                    wait = TimeSpan.FromMilliseconds(ms.GetInt64());
                // Only a non-empty string is a code; anything else is none.
                var errorCode = r.TryGetProperty("code", out var cd) && cd.ValueKind == JsonValueKind.String
                    && cd.GetString() is { Length: > 0 } cs ? cs : null;
                if (r.TryGetProperty("outcome", out var o) && o.ValueKind == JsonValueKind.String
                    && o.GetString() == "unknown")
                    return new FennecException(status, e.GetString() ?? body,
                        r.TryGetProperty("completed", out var done) ? done.GetInt32() : 0,
                        r.TryGetProperty("at", out var stop) ? stop.GetInt32() : null,
                        r.TryGetProperty("seq", out var s) && s.TryGetInt64(out var n) ? n : null,
                        r.TryGetProperty("history", out var h) ? h.GetString() : null,
                        errorCode);
                return new FennecException(status, e.GetString() ?? body,
                    r.TryGetProperty("completed", out var c) ? c.GetInt32() : 0,
                    r.TryGetProperty("at", out var at) ? at.GetInt32() : null,
                    r.TryGetProperty("quota", out var q) ? q.GetString() : null,
                    wait,
                    // What a require n else '<reason>' that refused said, a batch's stop's beside its at.
                    r.TryGetProperty("reason", out var why) && why.ValueKind == JsonValueKind.String
                        ? why.GetString() : null,
                    // The statement bound to the write that refused it, by name.
                    r.TryGetProperty("binding", out var bound) && bound.ValueKind == JsonValueKind.String
                        ? bound.GetString() : null,
                    errorCode);
            }
        }
        catch (JsonException) { }
        return new FennecException(status, body.Trim());
    }
}
