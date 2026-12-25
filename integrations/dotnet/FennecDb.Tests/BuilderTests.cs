using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;
using Xunit;

namespace FennecDb.Tests;

/// <summary>
/// The query builder: held to integrations/builder-golden.json -- the text and parameters the JavaScript builder
/// makes of every chain there -- and run against the primary, where each answer is the answer to the same
/// statement written by hand.
/// </summary>
[Collection("servers")]
public sealed class BuilderTests(Servers servers)
{
    static readonly Lazy<Dictionary<string, JsonElement>> Golden = new(() =>
    {
        // run-tests.sh mounts the file into its container, which holds no repository.
        var path = Environment.GetEnvironmentVariable("FENNEC_GOLDEN")
            ?? Path.Combine(Servers.RepoRoot(), "integrations", "builder-golden.json");
        using var doc = JsonDocument.Parse(File.ReadAllText(path));
        return doc.RootElement.EnumerateArray().ToDictionary(c => c.GetProperty("name").GetString()!, c => c.Clone());
    });

    public static IEnumerable<object[]> Cases() => Golden.Value.Keys.Select(k => new object[] { k });

    // ------------------------------------------------------------- the steps

    /// <summary>An argument as a C# caller would hand it over.</summary>
    static object? Value(JsonElement e) => e.ValueKind switch
    {
        JsonValueKind.String => e.GetString(),
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        JsonValueKind.Null => null,
        JsonValueKind.Number => e.GetRawText().IndexOfAny(['.', 'e', 'E']) < 0 ? e.GetInt64() : e.GetDouble(),
        JsonValueKind.Array => e.EnumerateArray().Select(Value).ToList(),
        _ when e.TryGetProperty("$date", out var d) => DateTimeOffset.Parse(d.GetString()!, CultureInfo.InvariantCulture),
        _ when e.TryGetProperty("$f32", out var f) => f.EnumerateArray().Select(x => x.GetSingle()).ToArray(),
        _ when e.TryGetProperty("$inc", out var n) => Computed.Inc(Value(n)),
        _ when e.TryGetProperty("$expr", out var x) =>
            Computed.Expr(x[0].GetString()!, x.EnumerateArray().Skip(1).Select(Value).ToArray()),
        _ when e.TryGetProperty("$bucket", out var b) =>
            Computed.Bucket(b[0].GetString()!, b[1].GetString()!, b.GetArrayLength() > 2 ? b[2].GetString() : null),
        _ when e.TryGetProperty("$countDistinct", out var f) => Computed.CountDistinct(f.GetString()!),
        _ when e.TryGetProperty("$distance", out var g) => Computed.Distance(g[0].GetString()!, Value(g[1])),
        _ when e.TryGetProperty("$first", out var f) => Computed.First(f[0].GetString()!, f.GetArrayLength() > 1 ? f[1].GetString() : null),
        _ when e.TryGetProperty("$last", out var f) => Computed.Last(f[0].GetString()!, f.GetArrayLength() > 1 ? f[1].GetString() : null),
        _ when e.TryGetProperty("$as", out var x) => ((Computed)Value(x[0])!).As(x[1].GetString()!),
        // Every $param of a name in a case is the one Param, made where it is first met.
        _ when e.TryGetProperty("$param", out var p) => Held.Value!.TryGetValue(p[0].GetString()!, out var made)
            ? made
            : Held.Value[p[0].GetString()!] = new Param(Value(p[1])),
        _ when e.TryGetProperty("$query", out var s) => Chain(s),
        _ => e.EnumerateObject().ToDictionary(p => p.Name, p => Value(p.Value)),
    };

    // The case's params by name. Async-local, as the steps are read by static methods a case's run calls, and each
    // run sets a map of its own.
    static readonly AsyncLocal<Dictionary<string, Param>?> Held = new();

    /// <summary>An inner query of <c>in</c>: a chain's steps from <c>from</c>, bound to no client.</summary>
    static Query Chain(JsonElement steps)
    {
        var list = steps.EnumerateArray().ToList();
        if (list[0].GetProperty("op").GetString() != "from") throw new InvalidOperationException("an inner query starts with from");
        var q = Query.From(list[0].GetProperty("args")[0].GetString()!);
        foreach (var s in list.Skip(1))
            q = Step(q, s.GetProperty("op").GetString()!, s.TryGetProperty("args", out var a) ? a.EnumerateArray().ToArray() : []);
        return q;
    }

    static bool Plain(JsonElement e) =>
        e.ValueKind == JsonValueKind.Object && !e.EnumerateObject().Any(p => p.Name.StartsWith('$'));

    /// <summary>What a field is held to in an object condition: an operator dictionary, or a value.</summary>
    static object? Spec(JsonElement e) => Plain(e)
        ? e.EnumerateObject().ToDictionary(p => p.Name, p => p.Name == "not" ? Spec(p.Value) : Value(p.Value))
        : Value(e);

    static Cond Condition(JsonElement e)
    {
        if (e.TryGetProperty("$or", out var or)) return Cond.Or(or.EnumerateArray().Select(Condition).ToArray());
        if (e.TryGetProperty("$and", out var and)) return Cond.And(and.EnumerateArray().Select(Condition).ToArray());
        if (e.TryGetProperty("$not", out var not)) return Cond.Not(Condition(not));
        if (e.TryGetProperty("$raw", out var raw))
        {
            var list = raw.EnumerateArray().ToList();
            return Cond.Raw(list[0].GetString()!, list.Skip(1).Select(Value).ToArray());
        }
        return e.EnumerateObject().ToDictionary(p => p.Name, p => Spec(p.Value));
    }

    static JsonElement? Opt(JsonElement[] args, int at, string name) =>
        args.Length > at && args[at].TryGetProperty(name, out var v) ? v : null;

    static long? Long(JsonElement? e) => e?.GetInt64();

    // A lookup's key: a field, or a list of them.
    static Fields? Key(JsonElement? e) => e switch
    {
        null => null,
        { ValueKind: JsonValueKind.String } s => s.GetString()!,
        { } list => list.EnumerateArray().Select(x => x.GetString()!).ToArray(),
    };

    // JavaScript's returning: true is every field, "*" here.
    static IReadOnlyList<string>? Returning(JsonElement? e) => e switch
    {
        null => null,
        { ValueKind: JsonValueKind.True } => ["*"],
        { ValueKind: JsonValueKind.False } => null,
        { } list => list.EnumerateArray().Select(f => f.GetString()!).ToList(),
    };

    static IEnumerable<SortKey>? Order(JsonElement? e) => e switch
    {
        null => null,
        { ValueKind: JsonValueKind.String } s => [s.GetString()!],
        { } list => list.EnumerateArray().Select(k => k.ValueKind == JsonValueKind.String
            ? new SortKey(k.GetString()!)
            : new SortKey(k[0].GetString()!, k.GetArrayLength() > 1 ? k[1].GetString()! : "asc",
                k.GetArrayLength() > 2 && k[2].TryGetProperty("collate", out var c) ? c.GetString() : null)).ToList(),
    };

    static object Docs(JsonElement e) => e.ValueKind == JsonValueKind.Array
        ? e.EnumerateArray().Select(d => (object)Value(d)!).ToList()
        : Value(e)!;

    static Query Step(Query q, string op, JsonElement[] a) => op switch
    {
        "select" => q.Select(a.Select(Value).ToArray()),
        "where" when a.Length == 3 => q.Where(a[0].GetString()!, a[1].GetString()!, Value(a[2])),
        "where" when a.Length == 2 => q.Where(a[0].GetString()!, Spec(a[1])),
        "where" => q.Where(Condition(a[0])),
        "orWhere" when a.Length == 3 => q.OrWhere(a[0].GetString()!, a[1].GetString()!, Value(a[2])),
        "orWhere" when a.Length == 2 => q.OrWhere(a[0].GetString()!, Spec(a[1])),
        "orWhere" => q.OrWhere(Condition(a[0])),
        "near" => q.Near(a[0].GetString()!, Value(a[1]), Long(Opt(a, 2, "ef")), Opt(a, 2, "exact")?.GetBoolean() ?? false),
        "rerank" => q.Rerank(a[0].GetString()!, Value(a[1]), Long(Opt(a, 2, "candidates"))),
        "match" => q.Matched(a[0].GetString()!, Value(a[1]), Arg(a, 2, "fuzzy"), Arg(a, 2, "prefix")),
        "fuse" => q.Fuse(Long(Opt(a, 0, "k")), Long(Opt(a, 0, "candidates"))),
        "group" => q.Group(a.Select(Value).ToArray()),
        "order" when a[0].ValueKind == JsonValueKind.String =>
            q.Order(a[0].GetString()!, a.Length > 1 ? a[1].GetString()! : "asc", Opt(a, 2, "collate")?.GetString()),
        "order" => q.Order((Computed)Value(a[0])!, a.Length > 1 ? a[1].GetString()! : "asc", Opt(a, 2, "collate")?.GetString()),
        "limit" => q.Limit(a[0].GetInt64()),
        "offset" => q.Offset(a[0].GetInt64()),
        "require" => q.Require(a[0].GetInt64(), Opt(a, 1, "reason")?.GetString()),
        "lookup" => q.Lookup(a[0].GetString()!,
            on: Key(Opt(a, 1, "on")),
            parentKey: Key(Opt(a, 1, "parentKey")),
            select: Opt(a, 1, "select") switch
            {
                null => null,
                { ValueKind: JsonValueKind.String } s => [s.GetString()!],
                { } list => list.EnumerateArray().Select(Value).ToList(),
            },
            group: Opt(a, 1, "group") switch
            {
                null => null,
                { ValueKind: JsonValueKind.String } s => [s.GetString()!],
                { } list => list.EnumerateArray().Select(Value).ToList(),
            },
            where: Opt(a, 1, "where") is { } w ? Condition(w) : null,
            required: Opt(a, 1, "required")?.GetBoolean() ?? false,
            order: Order(Opt(a, 1, "order")),
            limit: Long(Opt(a, 1, "limit")),
            offset: Long(Opt(a, 1, "offset"))),
        "highlight" when Texts(a, 1, "pre", "post") =>
            q.Highlight(a[0].GetString()!, Opt(a, 1, "pre")?.GetString(), Opt(a, 1, "post")?.GetString()),
        "highlight" => q.Highlighted(a[0].GetString()!, Arg(a, 1, "pre"), Arg(a, 1, "post")),
        "snippet" when Texts(a, 2, "ellipsis", "pre", "post") =>
            q.Snippet(a[0].GetString()!, a[1].GetInt64(), Opt(a, 2, "ellipsis")?.GetString(),
                Opt(a, 2, "pre")?.GetString(), Opt(a, 2, "post")?.GetString()),
        "snippet" => q.Snipped(a[0].GetString()!, a[1].GetInt64(), Arg(a, 2, "ellipsis"), Arg(a, 2, "pre"), Arg(a, 2, "post")),
        "facet" => q.Faceted(a[0].GetString()!, Long(Opt(a, 1, "top")),
            Opt(a, 1, "ranges") is { } r ? r.EnumerateArray().Select(Value).ToList() : null,
            Arg(a, 1, "disjunctive")),
        _ => throw new InvalidOperationException($"no builder step {op}"),
    };

    // Whether a step's options are text where given, which the typed step takes; a chain handing a number for a
    // tag goes through the step's untyped path, the one a C# caller cannot reach, to be refused as JS refuses it.
    static bool Texts(JsonElement[] a, int at, params string[] names) =>
        names.All(n => Opt(a, at, n) is not { } v || v.ValueKind == JsonValueKind.String);

    static object? Arg(JsonElement[] a, int at, string name) => Opt(a, at, name) is { } v ? Value(v) : null;

    /// <summary>A server that answers as fennec-server would and keeps the last body it was sent.</summary>
    sealed class Recorder : HttpMessageHandler
    {
        public string? Body;

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            Body = await request.Content!.ReadAsStringAsync(ct);
            var query = JsonDocument.Parse(Body).RootElement.GetProperty("query").GetString()!;
            var rows = query.EndsWith(" count") || query.Contains(" count facet ") ? """[{"count":0}]""" : "[]";
            // A query asking facets is answered with them beside the rows.
            var answer = query.Split(' ')[0] is "put" or "insert" or "set" or "del" ? """{"affected":0}"""
                : query.Contains(" facet ") ? """{"rows":""" + rows + ""","facets":{}}""" : rows;
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(answer, Encoding.UTF8, "application/json") };
        }
    }

    static async Task<(string? Text, JsonElement Params, string? Error)> Run(JsonElement steps)
    {
        var list = steps.EnumerateArray().ToList();
        var recorder = new Recorder();
        using var db = new FennecClient("http://golden.invalid", new() { HttpClient = new HttpClient(recorder) });
        static JsonElement[] Args(JsonElement s) => s.TryGetProperty("args", out var a) ? a.EnumerateArray().ToArray() : [];
        Held.Value = [];
        try
        {
            if (list[0].GetProperty("op").GetString() == "call") return await RunCall(db, recorder, list);
            var q = db.From(Args(list[0])[0].GetString()!);
            for (var i = 1; i < list.Count; i++)
            {
                var op = list[i].GetProperty("op").GetString()!;
                var a = Args(list[i]);
                (string, IReadOnlyList<object?>)? text = op switch
                {
                    "toFennecQL" => q.ToFennecQL(),
                    "toInsert" => q.ToInsert(Docs(a[0]), Opt(a, 1, "ifAbsent")?.GetBoolean() ?? false, Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), Returning(Opt(a, 1, "returning"))),
                    "toInsertNew" => q.ToInsertNew(Docs(a[0]), Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), Returning(Opt(a, 1, "returning"))),
                    "toUpdate" => q.ToUpdate(Value(a[0])!, Opt(a, 1, "all")?.GetBoolean() ?? false, Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), Returning(Opt(a, 1, "returning"))),
                    "toUpsert" => q.ToUpsert(Docs(a[0]), Value(a[1])!, Long(Opt(a, 2, "require")), Opt(a, 2, "reason")?.GetString(), Returning(Opt(a, 2, "returning"))),
                    "toDelete" => q.ToDelete(Opt(a, 0, "all")?.GetBoolean() ?? false, Long(Opt(a, 0, "require")), Opt(a, 0, "reason")?.GetString(), Returning(Opt(a, 0, "returning"))),
                    _ => null,
                };
                if (text is var (t, ps))
                {
                    // The parameters as the client writes them.
                    using var buf = new MemoryStream();
                    Params.WriteBody(buf, t, ps);
                    return (t, JsonDocument.Parse(buf.ToArray()).RootElement.GetProperty("params").Clone(), null);
                }
                Task? sent = op switch
                {
                    "rows" => q.RowsAsync(),
                    "first" => q.FirstAsync(),
                    "count" => q.CountAsync(),
                    "explain" => q.ExplainAsync(),
                    "insert" => q.InsertAsync(Docs(a[0]), Opt(a, 1, "ifAbsent")?.GetBoolean() ?? false, Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), returning: Returning(Opt(a, 1, "returning"))),
                    "insertNew" => q.InsertNewAsync(Docs(a[0]), Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), Returning(Opt(a, 1, "returning"))),
                    "update" => q.UpdateAsync(Value(a[0])!, Opt(a, 1, "all")?.GetBoolean() ?? false, Long(Opt(a, 1, "require")), Opt(a, 1, "reason")?.GetString(), Returning(Opt(a, 1, "returning"))),
                    "upsert" => q.UpsertAsync(Docs(a[0]), Value(a[1])!, Long(Opt(a, 2, "require")), Opt(a, 2, "reason")?.GetString(), returning: Returning(Opt(a, 2, "returning"))),
                    "delete" => q.DeleteAsync(Opt(a, 0, "all")?.GetBoolean() ?? false, Long(Opt(a, 0, "require")), Opt(a, 0, "reason")?.GetString(), Returning(Opt(a, 0, "returning"))),
                    _ => null,
                };
                if (sent is not null)
                {
                    await sent;
                    var body = JsonDocument.Parse(recorder.Body!).RootElement;
                    return (body.GetProperty("query").GetString(), body.GetProperty("params").Clone(), null);
                }
                q = Step(q, op, a);
            }
            throw new InvalidOperationException("a chain ends with a statement");
        }
        catch (FennecQueryException e)
        {
            return (null, default, e.Message);
        }
    }

    // A chain that starts with `call`: a statement of no collection. Its arguments and claims are handed over as a
    // C# caller would, any JSON value, so the list and the text the file refuses are typable here as much as the
    // object is (no case is untypable in C#: they are `object?`). The text and parameters ToCall makes are what
    // CallAsync sends.
    static async Task<(string? Text, JsonElement Params, string? Error)> RunCall(
        FennecClient db, Recorder recorder, List<JsonElement> steps)
    {
        var a = steps[0].GetProperty("args").EnumerateArray().ToArray();
        object? args = a.Length > 1 ? Value(a[1]) : null;
        object? claims = Opt(a, 2, "claims") is { } c ? Value(c) : null;
        var call = Query.Call(a[0].GetString()!, args, claims);
        if (steps[1].GetProperty("op").GetString() != "toCall") throw new InvalidOperationException("a call ends with toCall");
        var (t, ps) = call.ToCall();
        using var buf = new MemoryStream();
        Params.WriteBody(buf, t, ps);
        var made = JsonDocument.Parse(buf.ToArray()).RootElement.GetProperty("params").Clone();
        await db.CallAsync(a[0].GetString()!, args, claims);
        var sent = JsonDocument.Parse(recorder.Body!).RootElement;
        Assert.Equal(t, sent.GetProperty("query").GetString());
        Assert.True(Same(made, sent.GetProperty("params")), $"sent {sent.GetProperty("params").GetRawText()}, made {made.GetRawText()}");
        return (t, made, null);
    }

    // JSON compared by value: a number the file writes as 1 and the client as 1.0 is one number to the server.
    static bool Same(JsonElement a, JsonElement b) => (a.ValueKind, b.ValueKind) switch
    {
        (JsonValueKind.Number, JsonValueKind.Number) => a.GetDouble() == b.GetDouble(),
        (JsonValueKind.String, JsonValueKind.String) => a.GetString() == b.GetString(),
        (JsonValueKind.Array, JsonValueKind.Array) => a.GetArrayLength() == b.GetArrayLength()
            && a.EnumerateArray().Zip(b.EnumerateArray()).All(p => Same(p.First, p.Second)),
        (JsonValueKind.Object, JsonValueKind.Object) => a.EnumerateObject().Count() == b.EnumerateObject().Count()
            && a.EnumerateObject().All(p => b.TryGetProperty(p.Name, out var v) && Same(p.Value, v)),
        var (x, y) when x == y => a.GetRawText() == b.GetRawText(),
        _ => false,
    };

    [Fact]
    public void TheGoldenFileHoldsEnoughCases()
    {
        Assert.True(Golden.Value.Count >= 60, $"{Golden.Value.Count} cases");
    }

    [Theory]
    [MemberData(nameof(Cases))]
    public async Task AGoldenCase(string name)
    {
        var c = Golden.Value[name];
        var (text, ps, error) = await Run(c.GetProperty("steps"));
        if (c.TryGetProperty("error", out var want))
        {
            Assert.Equal(want.GetString(), error ?? $"no refusal: {text}");
            return;
        }
        Assert.Null(error);
        Assert.Equal(c.GetProperty("text").GetString(), text);
        Assert.True(Same(c.GetProperty("params"), ps), $"params {ps.GetRawText()}, want {c.GetProperty("params").GetRawText()}");
    }

    [Fact]
    public async Task AQueryIsImmutableAndCanBeBranched()
    {
        var b = Query.From("articles").Where("year", ">=", 2024);
        var a = b.Where("tags", "has", "rust");
        var l = b.Limit(3);
        Assert.Equal("get articles where year >= $1", b.ToFennecQL().Text);
        Assert.Equal("get articles where year >= $1 and tags has $2", a.ToFennecQL().Text);
        Assert.Equal("get articles where year >= $1 limit $2", l.ToFennecQL().Text);
        Assert.Throws<FennecQueryException>(() => Query.From("t; drop collection x"));
        await Assert.ThrowsAsync<FennecQueryException>(() => Query.From("t").RowsAsync());
    }

    sealed record Transfer(int From, int To, [property: System.Text.Json.Serialization.JsonPropertyName("amount")] long Amount);

    // The golden file holds the cases every builder shares; what C# types its own way is held here.
    [Fact]
    public void ACallTakesAnyObjectOfValuesByNameAndHoldsWhatItWasGiven()
    {
        // A record's properties as declared (and named as System.Text.Json names them), an anonymous object's, a
        // dictionary's in its order, a JSON object as is: one argument each.
        var (text, ps) = Query.Call("transfer", new Transfer(1, 2, 300)).ToCall();
        Assert.Equal("call transfer $1", text);
        Assert.Equal("""{"From":1,"To":2,"amount":300}""", JsonSerializer.Serialize(ps[0]));
        Assert.Equal("""{"b":1,"a":2}""", JsonSerializer.Serialize(
            Query.Call("x", new Dictionary<string, object?> { ["b"] = 1, ["a"] = 2 }).ToCall().Parameters[0]));
        Assert.Equal("""{"from":1}""", JsonSerializer.Serialize(Query.Call("x", new { from = 1 }).ToCall().Parameters[0]));
        using var doc = JsonDocument.Parse("""{"from":1,"to":[2]}""");
        var json = Query.Call("x", doc.RootElement).ToCall();
        Assert.Equal("call x $1", json.Text);
        Assert.Equal("""{"from":1,"to":[2]}""", JsonSerializer.Serialize(json.Parameters[0]));
        Assert.Equal("call x", Query.Call("x", JsonDocument.Parse("null").RootElement).ToCall().Text);
        // Values as a document's are: a date its ISO text, in a list or an object too.
        var when = new DateTime(2026, 1, 2, 3, 4, 5, 678, DateTimeKind.Utc);
        var dated = Query.Call("x", new { at = when, list = new[] { when }, meta = new Dictionary<string, object?> { ["at"] = new DateTimeOffset(when) } }).ToCall();
        Assert.Equal("""{"at":"2026-01-02T03:04:05.678Z","list":["2026-01-02T03:04:05.678Z"],"meta":{"at":"2026-01-02T03:04:05.678Z"}}""",
            JsonSerializer.Serialize(dated.Parameters[0]));
        // No arguments and claims is `as $1`; an empty object is one argument; a call made by hand is the same.
        Assert.Equal("call stamp as $1", Query.Call("stamp", null, new { sub = "alice" }).ToCall().Text);
        var empty = Query.Call("stamp", new { }).ToCall();
        Assert.Equal("call stamp $1", empty.Text);
        Assert.Equal("[{}]", JsonSerializer.Serialize(empty.Parameters));
        Assert.Equal("call mine $1 as $2", new Call("mine", new { limit = 10 }, new { sub = "a" }).ToCall().Text);
        Assert.Equal("mine", Query.Call("mine").Name);
    }

    [Fact]
    public void ACallIsImmutableAndRendersTheSameTwice()
    {
        var args = new Dictionary<string, object?> { ["n"] = 1, ["tags"] = new List<string> { "a" } };
        var claims = new Dictionary<string, object?> { ["sub"] = "alice" };
        var call = Query.Call("note", args, claims);
        var first = call.ToCall();
        // What the dictionaries hold afterwards is not the call's.
        args["n"] = 2;
        args["more"] = true;
        ((List<string>)args["tags"]!).Add("b");
        claims["sub"] = "bob";
        var second = call.ToCall();
        Assert.Equal(first.Text, second.Text);
        Assert.Equal(JsonSerializer.Serialize(first.Parameters), JsonSerializer.Serialize(second.Parameters));
        Assert.Equal("""[{"n":1,"tags":["a"]},{"sub":"alice"}]""", JsonSerializer.Serialize(second.Parameters));
        // Nor does changing what ToCall handed over change the next one.
        ((Dictionary<string, object?>)first.Parameters[0]!)["n"] = 99;
        Assert.Equal("""[{"n":1,"tags":["a"]},{"sub":"alice"}]""", JsonSerializer.Serialize(call.ToCall().Parameters));
    }

    [Fact]
    public void ACallRefusesWhatIsNoStatementNameOrNoObjectOfValuesByName()
    {
        static string Refused(Func<Call> make) => Assert.Throws<FennecQueryException>(make).Message;
        Assert.Equal("invalid statement name: null", Refused(() => Query.Call(null!)));
        Assert.Equal("invalid statement name: \"a b\"", Refused(() => Query.Call("a b")));
        Assert.Equal("invalid statement name: \"x\\n\"", Refused(() => Query.Call("x\n")));
        Assert.Equal("invalid statement name: \"\u00e7\"", Refused(() => Query.Call("\u00e7")));
        foreach (var args in new object[] { new[] { 1, 2 }, new List<object?>(), "from 1", 7, 2.5, true, 'c', DateTime.UnixEpoch, new float[] { 1f } })
            Assert.Equal("a call's arguments are an object of values by name", Refused(() => Query.Call("x", args)));
        using var array = JsonDocument.Parse("[1]");
        using var text = JsonDocument.Parse("\"x\"");
        Assert.Equal("a call's arguments are an object of values by name", Refused(() => Query.Call("x", array.RootElement)));
        Assert.Equal("a call's arguments are an object of values by name", Refused(() => Query.Call("x", text.RootElement)));
        Assert.Equal("a call's claims are an object of values by name", Refused(() => Query.Call("x", null, "alice")));
        Assert.Equal("a call's claims are an object of values by name", Refused(() => Query.Call("x", new { a = 1 }, new[] { "sub" })));
        // The name is checked first, as the JavaScript builder's constructor does.
        Assert.Equal("invalid statement name: \"\"", Refused(() => Query.Call("", "x", "y")));
    }

    sealed record Note(string Title, [property: System.Text.Json.Serialization.JsonPropertyName("embed")] float[] Vector);

    [Fact]
    public void DocumentsAreDictionariesOrObjects()
    {
        var (text, ps) = Query.From("notes").ToInsert(new object[]
        {
            new Note("a", [0.5f]),
            new { title = "b", stars = 3 },
            new Dictionary<string, object?> { ["title"] = "c", ["at"] = new DateTime(2026, 1, 2, 3, 4, 5, 678, DateTimeKind.Utc) },
        });
        Assert.Equal("put notes [{Title: $1, embed: $2}, {title: $3, stars: $4}, {title: $5, at: $6}]", text);
        Assert.Equal("2026-01-02T03:04:05.678Z", ps[5]);
        Assert.Throws<FennecQueryException>(() => Query.From("notes").ToInsert(42));
    }

    // The golden file's forms as a C# caller spells them: a Param in a typed object, a Param's text matched, the
    // inner query a client's, and what a Param is held to.
    [Fact]
    public void AParamIsOneValueAndAnInnerQueryIsBoundByTheQueryAroundIt()
    {
        using var db = new FennecClient("http://golden.invalid");
        var amount = new Param(300);
        var (text, ps) = db.From("accounts")
            .Where(new Dictionary<string, object?> { ["name"] = "ada", ["balance"] = new Dictionary<string, object?> { ["gte"] = amount } })
            .ToUpdate(new { balance = Computed.Expr("balance - ?", amount) }, require: 1);
        Assert.Equal("set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1", text);
        Assert.Equal(new object?[] { 300, "ada" }, ps);

        var word = new Param("rust");
        (text, ps) = db.From("docs").Select("title").Highlight("body").Match("body", word, fuzzy: true)
            .Where(Cond.Raw("lang != ?", word)).Limit(5).ToFennecQL();
        Assert.Equal("get docs select title, highlight(body) where lang != $1 match body $1 fuzzy limit $2", text);
        Assert.Equal(new object?[] { "rust", 5L }, ps);

        var tier = new Param(2);
        var customers = db.From("customers").Select("id").Where("tier", ">=", tier);
        (text, ps) = db.From("orders").Where("tier", tier).Where("customer", "in", customers)
            .Order(Computed.Expr("n * ?", 2), "desc").Order(Computed.Distance("loc", new[] { 13.4, 52.5 }))
            .Limit(10).ToFennecQL();
        Assert.Equal("get orders where tier = $1 and customer in (get customers select id where tier >= $1) "
            + "order n * $2 desc, distance(loc, $3) asc limit $4", text);
        Assert.Equal(4, ps.Count);
        (text, _) = db.From("orders").Where(new Dictionary<string, object?>
        {
            ["customer"] = new Dictionary<string, object?> { ["in"] = Query.From("customers").Select("id") },
        }).ToFennecQL();
        Assert.Equal("get orders where customer in (get customers select id)", text);

        // A Param is a value, never a dictionary of operators; a query is a value only as an `in`'s list.
        (text, _) = Query.From("t").Where("meta", new Param(new Dictionary<string, object?> { ["gte"] = 1 })).ToFennecQL();
        Assert.Equal("get t where meta = $1", text);
        static string Refused(Action make) => Assert.Throws<FennecQueryException>(make).Message;
        Assert.Equal("param() takes a value, not another param()", Refused(() => _ = new Param(amount)));
        Refused(() => Query.From("t").Where("a", customers).ToFennecQL());
        Refused(() => Query.From("t").ToInsert(new { tags = new object[] { amount } }));
        Assert.Equal("an order key is an expression or a name: order by twice itself, without as",
            Refused(() => Query.From("t").Order(Computed.Expr("n * 2").As("twice"))));
        Assert.Equal("insert takes require as its option: insert(..., { require: n })",
            Refused(() => Query.From("t").Require(1).ToInsertNew(new { a = 1 })));
    }

    // The list of the fields a user may see, empty, showed them all.
    [Fact]
    public void SelectOfAnEmptyListIsRefused()
    {
        var docs = Query.From("docs").Select("title");
        foreach (var made in new Func<Query>[]
        {
            () => docs.Select(new List<string>()),
            () => docs.Select(Array.Empty<string>()),
            () => docs.Select(new List<object?>(), Array.Empty<int>()),
            () => docs.Lookup("notes", on: "doc_id", select: []),
        })
            Assert.Equal("select names the fields it answers, one at least: '*' is every one",
                Assert.Throws<FennecQueryException>(made).Message);
        foreach (var all in new[] { docs.Select(), docs.Select("*"), docs.Select(new List<string> { "*" }) })
            Assert.Equal("get docs", all.ToFennecQL().Text);
    }

    // Inside a value there is no text for it to be: an expression went out as {}, a param and a query as their
    // properties, a json field holding what each was made of.
    [Fact]
    public async Task WhatIsTheStatementsTextIsNoValue()
    {
        using var db = new FennecClient("http://golden.invalid"); // refused before anything is sent
        var q = db.From("docs");
        foreach (var (v, what) in new (object, string)[]
        {
            (Computed.Expr("now()"), "an expr() where a plain value goes"),
            (Computed.CountDistinct("a").As("n"), "an expr() where a plain value goes"),
            (Computed.Inc(1), "an inc() where a plain value goes"),
            (Cond.Raw("a = 1"), "a condition where a plain value goes"),
            (new Param(1), "a param() inside a value"),
            (Query.From("own"), "a query is one only as an `in`'s list"),
        })
        {
            var words = $"this object cannot be used as a fennecdb value ({what})";
            foreach (var made in new Action[]
            {
                () => q.ToInsert(new { meta = new[] { v } }),
                () => q.Where("id", 1).ToUpdate(new { meta = new Dictionary<string, object?> { ["at"] = v } }),
                () => q.Where("tags", "has", new[] { v }).ToDelete(),
                () => Query.Call("stamp", new { at = new[] { v } }),
                () => Query.Call("stamp", v),
                () => q.ToInsert(v),
            })
                Assert.Equal(words, Assert.Throws<FennecQueryException>(made).Message);
            // A member of an object's own, and a statement's parameter.
            foreach (var sent in new Func<Task>[]
            {
                () => q.InsertAsync(new { meta = new { at = v } }),
                () => db.ExecAsync("put docs {meta: $1}", [v]),
                () => db.ExecAsync("put docs $1", [new[] { new { at = v } }]),
            })
                Assert.Equal(words, (await Assert.ThrowsAsync<FennecQueryException>(sent)).Message);
        }
        Assert.EndsWith("(an expr() where a plain value goes)",
            Assert.Throws<FennecQueryException>(() => q.Where("at", ">=", Computed.Expr("now()")).ToFennecQL()).Message);
        // A field's own value in a write is each one's place.
        Assert.Equal("set docs {at: now(), n: coalesce(n, 0) + $1} where id = $2",
            q.Where("id", 1).ToUpdate(new { at = Computed.Expr("now()"), n = Computed.Inc(1) }).Text);
    }

    // ---------------------------------------------------------- against the primary

    sealed record Title(string title);

    sealed record Folded(long Count);

    [Fact]
    public async Task TheNewFormsAnswerAsTheirTexts()
    {
        using var db = new FennecClient(servers.Primary, new FennecClientOptions { Token = Servers.RootToken });
        var orders = $"orders_{Environment.ProcessId}_{Guid.NewGuid():N}"[..30];
        var customers = $"cust_{Environment.ProcessId}_{Guid.NewGuid():N}"[..30];
        await db.ExecAsync($"create collection {customers} (country text @hash)");
        await db.ExecAsync($"create collection {orders} (customer int @hash, n int)");
        Assert.Equal(3, (await db.From(customers).InsertNewAsync(new object[]
        {
            new { id = 1, country = "TR" }, new { id = 2, country = "DE" }, new { id = 3, country = "TR" },
        })).Affected);
        // insert refuses a held id, the block put back whole, where put writes over it.
        var held = await Assert.ThrowsAsync<FennecException>(() =>
            db.From(customers).InsertNewAsync(new object[] { new { id = 4, country = "FR" }, new { id = 1, country = "FR" } }));
        Assert.Equal(409, held.Status);
        Assert.Equal(3, await db.From(customers).CountAsync());
        await db.From(orders).InsertAsync(new object[]
        {
            new { id = 1, customer = 1, n = 5 }, new { id = 2, customer = 2, n = 9 }, new { id = 3, customer = 3, n = 7 },
        });

        var turks = db.From(customers).Select("id").Where("country", "TR");
        var rows = await db.From(orders).Select("id").Where("customer", "in", turks).Order(Computed.Expr("n * 2"), "desc").RowsAsync();
        Assert.Equal(new[] { 3, 1 }, rows.Select(r => r.GetProperty("id").GetInt32()));
        Assert.Equal(1, await db.From(orders).Where(Cond.Not(new Dictionary<string, object?>
        {
            ["customer"] = new Dictionary<string, object?> { ["in"] = turks },
        })).CountAsync());
        var amount = new Param(7);
        var w = await db.From(orders).Where("n", ">=", amount).UpdateAsync(new { n = Computed.Expr("n - ?", amount) });
        Assert.Equal(2, w.Affected);
        Assert.Equal(1, await db.From(orders).Where("n", 0).CountAsync());
        await db.ExecAsync($"drop collection {orders}");
        await db.ExecAsync($"drop collection {customers}");
    }

    [Fact]
    public async Task BuilderAnswersAreTheTextsAnswers()
    {
        using var db = new FennecClient(servers.Primary, new FennecClientOptions { Token = Servers.RootToken });
        var name = $"shelf_{Environment.ProcessId}_{Guid.NewGuid():N}"[..30];
        var notes = $"notes_{Environment.ProcessId}_{Guid.NewGuid():N}"[..30];
        await db.ExecAsync($"create collection {name} (title text, year int @sorted, lang text @hash, tags [text], body text @text, embed vector<3> @hnsw(cosine))");
        await db.ExecAsync($"create collection {notes} (doc_id int @hash, stars int)");
        var shelf = db.From(name);
        var w = await shelf.InsertAsync(new object[]
        {
            new { title = "Night at the oasis", year = 2024, lang = "en", tags = new[] { "desert" }, body = "a night under the stars at the oasis", embed = new[] { 0.1f, 0.2f, 0.3f } },
            new { title = "Dunes", year = 2021, lang = "en", tags = new[] { "desert", "sand" }, body = "dunes move with the wind", embed = new[] { 0.9f, 0.1f, 0f } },
            new { title = "Kum", year = 2023, lang = "tr", tags = new[] { "sand" }, body = "kum ve rüzgar", embed = new[] { 0.2f, 0.8f, 0.1f } },
        });
        Assert.Equal(3, w.Affected);
        Assert.True(w.Seq > 0);
        await db.From(notes).InsertAsync(new[]
        {
            new Dictionary<string, object?> { ["doc_id"] = 1, ["stars"] = 5 },
            new Dictionary<string, object?> { ["doc_id"] = 1, ["stars"] = 3 },
            new Dictionary<string, object?> { ["doc_id"] = 3, ["stars"] = 4 },
        });

        float[] v = [0.1f, 0.2f, 0.3f];
        var pairs = new (Query Q, string Text, object?[] Params)[]
        {
            (shelf.Select("title").Where("year", ">=", 2022).Order("year", "desc"),
                $"get {name} select title where year >= $1 order year desc", [2022]),
            (shelf.Select("title").Where(new Dictionary<string, object?> { ["lang"] = "en", ["tags"] = new Dictionary<string, object?> { ["has"] = "sand" } }),
                $"get {name} select title where lang = $1 and tags has $2", ["en", "sand"]),
            (shelf.Select("title").Where(Cond.Or(Cond.Cmp("lang", "=", "tr"), Cond.Cmp("year", "<", 2022))).Order("title"),
                $"get {name} select title where lang = $1 or year < $2 order title asc", ["tr", 2022]),
            (shelf.Select("title").Near("embed", v).Limit(2), $"get {name} select title near embed $1 limit $2", [v, 2]),
            (shelf.Select("title").Match("body", "oasis stars"), $"get {name} select title match body $1", ["oasis stars"]),
            (shelf.Select("title").Where("id", "in", new[] { 1, 3 }).Lookup(notes, on: "doc_id", select: ["stars"], order: [new("stars", "desc")]),
                $"get {name} select title where id in [$1, $2] lookup {notes} on doc_id select stars order stars desc", [1, 3]),
            (shelf.Select("lang", "count(*)").Group("lang").Order("lang"),
                $"get {name} select lang, count(*) group lang order lang asc", []),
        };
        foreach (var (q, text, ps) in pairs)
        {
            Assert.Equal(text, q.ToFennecQL().Text);
            var got = (await q.RowsAsync()).Select(r => r.GetRawText()).ToList();
            var want = (await db.QueryAsync(text, ps)).Select(r => r.GetRawText()).ToList();
            Assert.NotEmpty(got);
            Assert.Equal(want, got);
        }
        var titles = await shelf.Select("title").Order("year").RowsAsync<Title>();
        Assert.Equal("Dunes", titles[0].title);
        Assert.Equal(2, await shelf.Where("lang", "en").CountAsync());
        Assert.Equal("Dunes", (await shelf.Order("year").FirstAsync())!.Value.GetProperty("title").GetString());
        Assert.Equal("Dunes", (await shelf.Order("year").FirstAsync<Title>())!.title);
        Assert.Null(await shelf.Where("lang", "xx").FirstAsync());
        Assert.NotEmpty(await shelf.Near("embed", v).Limit(1).ExplainAsync());
        // Bare, the `or` of the raw took the English rows with the Turkish one.
        var tr = shelf.Where("lang", "tr").Where(Cond.Raw("year = ? or year = ?", 2023, 2021));
        Assert.Equal(1, await tr.CountAsync());
        // `D%` is what begins with a D; `contains` finds the text anywhere.
        foreach (var (op, text, n) in new[] { ("like", "D%", 1), ("like", "d%", 0), ("contains", "D%", 0), ("contains", "D", 1), ("~", "u", 2) })
            Assert.Equal((op, text, (long)n), (op, text, await shelf.Where("title", op, text).CountAsync()));
        // A limit picks the rows an ungrouped aggregate folds, so the one First added counted one row of three; one
        // the caller wrote stays theirs.
        var folded = shelf.Select("count(*)", "sum(year)");
        Assert.Equal("{\"count\":3,\"sum(year)\":6068}", (await folded.FirstAsync())!.Value.GetRawText());
        Assert.Equal(new Folded(3), await folded.FirstAsync<Folded>());
        Assert.Equal(new Folded(2), await folded.Order("year", "desc").Limit(2).FirstAsync<Folded>());
        Assert.Equal(new Folded(2), await shelf.Select("lang", "count(*)").Group("lang").Order("lang").FirstAsync<Folded>());

        Assert.Equal(1, (await shelf.Where("lang", "tr").UpdateAsync(new { year = 2025 })).Affected);
        await Assert.ThrowsAsync<FennecQueryException>(() => shelf.DeleteAsync());
        Assert.Equal(1, (await shelf.Where("year", "<", 2022).DeleteAsync()).Affected);
        Assert.Equal(2, (await shelf.DeleteAsync(all: true)).Affected);
        Assert.Equal(0, await shelf.CountAsync());
        await db.ExecAsync($"drop collection {name}");
        await db.ExecAsync($"drop collection {notes}");
    }
}
