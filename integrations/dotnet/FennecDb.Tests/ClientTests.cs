using System.Text.Json;
using System.Text.Json.Serialization;
using Xunit;

namespace FennecDb.Tests;

[Collection("servers")]
public sealed class ClientTests(Servers servers)
{
    static int _names;

    // A collection name no other test uses.
    static string Fresh(string prefix) => $"{prefix}_{Environment.ProcessId}_{Interlocked.Increment(ref _names)}";

    FennecClient Root() => new(servers.Primary, new FennecClientOptions { Token = Servers.RootToken });

    // 7.038531e-26: the float whose shortest text a double reader rounds away.
    static readonly float Tie = BitConverter.Int32BitsToSingle(0x15ae43fd);

    sealed record Hit(string Title, [property: JsonPropertyName("_score")] float Score);

    [Fact]
    public async Task CreatePutGetAndNearWithExactScores()
    {
        using var db = Root();
        var name = Fresh("docs");
        await db.ExecAsync($"create collection {name} (title text, embed vector<3> @hnsw(dot))");
        var w = await db.ExecAsync($"put {name} {{title: $1, embed: $2}}", ["first", new[] { 1f, 2f, 3f }]);
        Assert.Equal(1, w.Affected);
        Assert.True(w.Seq > 0 && db.Seq >= w.Seq);
        await db.ExecAsync($"put {name} {{title: $1, embed: $2}}", ["second", new ReadOnlyMemory<float>([0.5f, 0.25f, 0f])]);

        var rows = await db.QueryAsync($"get {name} where id = $1", [1]);
        Assert.Single(rows);
        Assert.Equal("first", rows[0].GetProperty("title").GetString());
        Assert.Equal([1f, 2f, 3f], rows[0].GetProperty("embed").Deserialize<float[]>()!);

        var hits = await db.QueryAsync<Hit>($"get {name} select title near embed $1 limit 5", [new[] { 1f, 0f, 0f }]);
        Assert.Equal([new Hit("first", 1f), new Hit("second", 0.5f)], hits);

        // A write's answer through QueryAsync is one row holding it.
        var del = await db.QueryAsync($"del {name} where id = 2");
        Assert.Equal(1, del[0].GetProperty("affected").GetInt32());
    }

    sealed class Row
    {
        public long Id { get; set; }
        public string? T { get; set; }
        public long N { get; set; }
        public double F { get; set; }
        public bool B { get; set; }
        public string? Gone { get; set; }
        public List<string>? Tags { get; set; }
        public float[]? Embed { get; set; }
        public JsonElement Meta { get; set; }
    }

    [Fact]
    public async Task ParamsOfEveryType()
    {
        using var db = Root();
        var name = Fresh("params");
        await db.ExecAsync($"create collection {name} (t text, n int, f float, b bool, gone text, tags [text], embed vector<5>, meta json)");
        float[] vec = [Tie, 0.1f, float.MaxValue, -1.5e-7f, float.Epsilon];
        await db.ExecAsync($"put {name} {{t: $1, n: $2, f: $3, b: $4, gone: $5, tags: $6, embed: $7, meta: $8}}",
            ["çağ \"quoted\"", -(1L << 53), 2.5, true, null, new List<string> { "a", "b" }, vec,
             new Dictionary<string, object?> { ["lang"] = "tr", ["rank"] = 2 }]);

        var got = await db.QueryAsync<Row>(
            $"get {name} where t = $1 and n = $2 and f = $3 and b = $4 and gone is null and tags has $5 and n in [$6, $2]",
            ["çağ \"quoted\"", -(1L << 53), 2.5f, true, "b", 7]);
        var g = Assert.Single(got);
        Assert.Equal("çağ \"quoted\"", g.T);
        Assert.Equal(-(1L << 53), g.N);
        Assert.Equal(2.5, g.F);
        Assert.True(g.B);
        Assert.Null(g.Gone);
        Assert.Equal(["a", "b"], g.Tags!);
        Assert.Equal("tr", g.Meta.GetProperty("lang").GetString());
        Assert.Equal(2, g.Meta.GetProperty("rank").GetInt32());
        Assert.Equal(vec.Select(BitConverter.SingleToInt32Bits), g.Embed!.Select(BitConverter.SingleToInt32Bits));

        await Assert.ThrowsAsync<ArgumentException>(() => db.QueryAsync($"get {name} where f = $1", [float.NaN]));
    }

    // System.Text.Json's default encoder -- the client's Utf8JsonWriter's and JsonSerializer's -- escapes every
    // character past ASCII, one past the BMP as its UTF-16 pair: the server reads the pair as the one character it
    // says, in a parameter and in a REST document alike, where it once stored each half as U+FFFD.
    sealed record Blob(int N, byte[]? Data);

    sealed record Holder(int N, Blob Meta, ReadOnlyMemory<byte> Rest, Memory<byte>[] Parts);

    sealed record Memories(int N, ReadOnlyMemory<byte> Data, Memory<byte> Rest, ReadOnlyMemory<byte>? Meta);

    // System.Text.Json writes bytes as base64, whose letters a bytes field held: a byte[] by itself or in a
    // dictionary went right, one in an object and a Memory wrong, and neither read back.
    [Fact]
    public async Task BytesAreAFieldsOwnAndComeBack()
    {
        using var db = Root();
        var name = Fresh("bytes");
        await db.ExecAsync($"create collection {name} (n int, data bytes, meta json, rest bytes, parts json)");
        byte[] hello = [104, 101, 108, 108, 111];
        const string list = "[104,101,108,108,111]";
        await db.ExecAsync($"put {name} {{n: 0, data: $1}}", [hello]);
        await db.ExecAsync($"put {name} {{n: 1, data: $1}}", [new ReadOnlyMemory<byte>(hello)]);
        await db.ExecAsync($"put {name} {{n: 2, data: $1}}", [new Memory<byte>(hello)]);
        await db.ExecAsync($"put {name} $1", [new Dictionary<string, object?> { ["n"] = 3, ["data"] = hello }]);
        await db.ExecAsync($"put {name} $1", [new[] { new { n = 4, data = hello } }]);
        await db.From(name).InsertAsync(new object[]
        {
            new { n = 5, data = hello }, new { n = 6, data = new ReadOnlyMemory<byte>(hello) },
            new Dictionary<string, object?> { ["n"] = 7, ["data"] = hello },
        });
        await db.ExecAsync($"put {name} $1", [new { n = 8, meta = new { N = 1, Data = hello }, rest = (Memory<byte>)hello, parts = new[] { hello } }]);
        foreach (var r in await db.QueryAsync($"get {name} select data where n < 8"))
            Assert.Equal(list, r.GetProperty("data").GetRawText());
        Assert.Equal(8, (await db.QueryAsync($"get {name} where data = $1", [(ReadOnlyMemory<byte>)hello])).Count);

        // Into a byte[], and a Memory; a field holding none is null, and one holding no bytes empty.
        Assert.All(await db.QueryAsync<Blob>($"get {name} where n < 8"), b => Assert.Equal(hello, b.Data));
        Assert.All(await db.From(name).Where("n", "<", 8).RowsAsync<Blob>(), b => Assert.Equal(hello, b.Data));
        var held = Assert.Single(await db.QueryAsync<Holder>($"get {name} where n = 8"));
        Assert.Equal(hello, held.Meta.Data);
        Assert.Equal(hello, held.Rest.ToArray());
        Assert.Equal(hello, held.Parts[0].ToArray());
        Assert.Null(Assert.Single(await db.QueryAsync<Blob>($"get {name} where n = 8")).Data);
        // A Memory has no null: a row holding none is an empty one, as System.Text.Json reads it.
        var none = Assert.Single(await db.QueryAsync<Memories>($"get {name} select n, data, rest where n = 8"));
        Assert.True(none is { Data.Length: 0, Rest.Length: 5, Meta: null });
        none = Assert.Single(await db.QueryAsync<Memories>($"get {name} where n = 7"));
        Assert.True(none is { Data.Length: 5, Rest.Length: 0, Meta: null });
        await db.ExecAsync($"put {name} {{n: 9, data: $1}}", [Array.Empty<byte>()]);
        Assert.Empty(Assert.Single(await db.QueryAsync<Blob>($"get {name} where n = 9")).Data!);

        // A text's base64 still reads into one, as System.Text.Json reads it.
        var text = Fresh("base64");
        await db.ExecAsync($"create collection {text} (n int, data text)");
        await db.ExecAsync($"put {text} {{n: 1, data: $1}}", [Convert.ToBase64String(hello)]);
        Assert.Equal(hello, Assert.Single(await db.QueryAsync<Blob>($"get {text}")).Data);
        await db.ExecAsync($"put {text} {{n: 2}}");
        var read = await db.QueryAsync<Memories>($"get {text} order n");
        Assert.Equal([5, 0], read.Select(r => r.Data.Length));
    }

    [Fact]
    public async Task ACharacterPastTheBmpReadsBackAsItself()
    {
        using var db = Root();
        var name = Fresh("emoji");
        const string text = "kargo \U0001F69A \U0001F600 \U0001D11E \u00e7";
        Assert.Contains("\\uD83D\\uDE9A", JsonSerializer.Serialize(text));
        await db.ExecAsync($"create collection {name} (title text, n int)");
        await db.ExecAsync($"put {name} {{title: $1, n: 1}}", [text]);
        using (var http = new HttpClient())
        {
            using var req = new HttpRequestMessage(HttpMethod.Post, $"{servers.Primary}/{name}")
            {
                Content = new StringContent(JsonSerializer.Serialize(new { title = text, n = 2 }), System.Text.Encoding.UTF8, "application/json"),
            };
            req.Headers.Authorization = new("Bearer", Servers.RootToken);
            Assert.True((await http.SendAsync(req)).IsSuccessStatusCode);
        }
        var rows = await db.QueryAsync($"get {name} select title order n");
        Assert.Equal([text, text], rows.Select(r => r.GetProperty("title").GetString()));
        Assert.Equal(2, (await db.QueryAsync($"get {name} where title = $1", [text])).Count);
    }

    [Fact]
    public void EveryFloatReadsBackThroughADouble()
    {
        void Check(float f)
        {
            var s = Params.F32(f);
            Assert.Equal(BitConverter.SingleToInt32Bits(f), BitConverter.SingleToInt32Bits((float)double.Parse(s, System.Globalization.CultureInfo.InvariantCulture)));
        }
        Check(Tie);
        Check(-Tie);
        Assert.Equal("0.1", Params.F32(0.1f));
        for (long bits = 0; bits <= uint.MaxValue; bits += 4099)
        {
            var f = BitConverter.Int32BitsToSingle((int)(uint)bits);
            if (float.IsFinite(f)) Check(f);
        }
    }

    [Fact]
    public async Task RefusalsAreTypedExceptions()
    {
        using var db = Root();
        var e = await Assert.ThrowsAsync<FennecException>(() => db.QueryAsync("get no_such_collection_here"));
        Assert.Equal((404, "not_found"), (e.Status, e.Code));
        Assert.Contains("no_such_collection_here", e.Message);
        e = await Assert.ThrowsAsync<FennecException>(() => db.QueryAsync("get x wher"));
        Assert.Equal((400, "bad_request"), (e.Status, e.Code));

        var name = Fresh("dup");
        await db.ExecAsync($"create collection {name} (t text)");
        await db.ExecAsync($"insert {name} {{id: 1, t: $1}}", ["a"]);
        e = await Assert.ThrowsAsync<FennecException>(() => db.ExecAsync($"insert {name} {{id: 1, t: $1}}", ["b"]));
        Assert.Equal((409, "conflict"), (e.Status, e.Code));

        using var wrong = new FennecClient(servers.Primary, new FennecClientOptions { Token = "wrong" });
        e = await Assert.ThrowsAsync<FennecException>(() => wrong.QueryAsync("collections"));
        Assert.Equal(401, e.Status);
    }

    [Fact]
    public async Task AWriteThatMissesItsCountIsRefusedAndPutBack()
    {
        using var db = Root();
        var name = Fresh("require");
        await db.ExecAsync($"create collection {name} (name text, balance int)");
        var accounts = db.From(name);
        await accounts.InsertAsync(new Dictionary<string, object?> { ["name"] = "a", ["balance"] = 10 });
        var e = await Assert.ThrowsAsync<FennecException>(() =>
            accounts.Where("name", "=", "nobody").UpdateAsync(new { balance = 0 }, require: 1));
        Assert.Equal((412, "unmet", null), (e.Status, e.Code, e.At));
        Assert.Contains("requires 1", e.Message);
        var met = await accounts.Where("name", "=", "a").UpdateAsync(new { balance = 5 }, require: 1);
        Assert.Equal(1, met.Affected);

        // A batch whose second write is unmet keeps nothing of the first.
        var (debit, debitParams) = accounts.Where("name", "=", "a").ToUpdate(new { balance = 0 }, require: 1);
        var (gone, goneParams) = accounts.Where("name", "=", "nobody").ToDelete(require: 1);
        e = await Assert.ThrowsAsync<FennecException>(() => db.BatchAsync([new(debit, debitParams), new(gone, goneParams)]));
        Assert.Equal((412, "unmet", 0, 1), (e.Status, e.Code, e.Completed, e.At));
        Assert.Null(e.Reason);
        var rows = await db.QueryAsync($"get {name} select balance");
        Assert.Equal([5L], rows.Select(r => r.GetProperty("balance").GetInt64()));

        // A reason tells which guard refused, wherever it stands in the batch.
        var (funds, fundsParams) = accounts.Where("name", "=", "a").Where("balance", ">=", 50)
            .ToUpdate(new { balance = 0 }, require: 1, reason: "insufficient funds");
        var (credit, creditParams) = accounts.Where("name", "=", "nobody")
            .ToUpdate(new { balance = 50 }, require: 1, reason: "no account to credit");
        e = await Assert.ThrowsAsync<FennecException>(() => db.BatchAsync([new(funds, fundsParams), new(credit, creditParams)]));
        Assert.Equal((412, (int?)0, "insufficient funds"), (e.Status, e.At, e.Reason));
        e = await Assert.ThrowsAsync<FennecException>(() => db.BatchAsync([new(credit, creditParams)]));
        Assert.Equal(((int?)0, "no account to credit"), (e.At, e.Reason));
        // Written into the text, its quote and backslash come back as given.
        e = await Assert.ThrowsAsync<FennecException>(() =>
            accounts.Where("name", "=", "nobody").DeleteAsync(require: 1, reason: "it's a \\ b"));
        Assert.Equal("it's a \\ b", e.Reason);
        // A read's guard says its reason too.
        e = await Assert.ThrowsAsync<FennecException>(() =>
            accounts.Where("name", "=", "nobody").Require(1, reason: "no such account").RowsAsync());
        Assert.Equal((412, "no such account"), (e.Status, e.Reason));
    }

    // A statement bound to a write, whose guard refuses it: 412 with its reason and its name, a batch's beside
    // its At; none where no binding refused.
    [Fact]
    public async Task ABindingThatRefusesAWriteIsNamed()
    {
        using var db = Root();
        string orders = Fresh("orders"), ledger = Fresh("ledger"), voided = Fresh("voided");
        await db.ExecAsync($"create collection {orders} (status text)");
        await db.ExecAsync($"create collection {ledger} (o int @hash)");
        await db.ExecAsync($"create statement {voided} after set {orders} where new.status = 'void' as begin " +
            $"get {ledger} select o where o = new.id limit 1 require 1 else 'no ledger line'; " +
            $"insert {ledger} {{o: new.id}} end");
        await db.ExecAsync($"put {orders} {{status: 'open'}}");
        var e = await Assert.ThrowsAsync<FennecException>(() =>
            db.ExecAsync($"set {orders} {{status: 'void'}} where id = 1"));
        Assert.Equal((412, "no ledger line", voided), (e.Status, e.Reason, e.Binding));
        e = await Assert.ThrowsAsync<FennecException>(() => db.BatchAsync([
            new($"put {orders} {{status: 'open'}}"), new($"set {orders} {{status: 'void'}} where id = 1")]));
        Assert.Equal((412, (int?)1, voided), (e.Status, e.At, e.Binding));
        e = await Assert.ThrowsAsync<FennecException>(() =>
            db.ExecAsync($"set {orders} {{status: 'x'}} where id = 1 require 2"));
        Assert.Equal((412, null), (e.Status, e.Binding));
    }

    // A job queue's claim: Order and Limit pick the rows UpdateAsync writes, and returning hands them back in
    // ExecResult.Rows; an ack by another owner is 412.
    //
    // A job is ready by an instant the test holds, not by now(): a lease of now() + a minute runs out whenever a
    // minute passes between two claims (an iOS simulator's run of the Swift twin once stalled 75 s between them),
    // the later claim taking a job the first held. now() writes the leases still, every one of them past that
    // instant.
    [Fact]
    public async Task AClaimAnswersTheRowsItTook()
    {
        using var db = Root();
        var name = Fresh("jobs");
        await db.ExecAsync($"create collection {name} (n int, run_at timestamp @sorted, owner text, attempts int)");
        var jobs = db.From(name);
        for (var n = 1; n <= 3; n++)
            await jobs.InsertAsync(new Dictionary<string, object?> { ["n"] = n, ["run_at"] = n, ["attempts"] = 0 });
        // Past every job's run_at (milliseconds since the epoch).
        const int readyBy = 1000;
        Task<ExecResult> Claim(string owner, int limit) =>
            jobs.Where(Cond.Raw("run_at <= ?", readyBy)).Order("run_at").Limit(limit).UpdateAsync(
                new Dictionary<string, object?>
                {
                    ["owner"] = owner,
                    ["run_at"] = Computed.Expr("now() + ?", 60000),
                    ["attempts"] = Computed.Inc(1),
                },
                returning: ["id", "n", "attempts"]);
        var first = await Claim("w1", 2);
        Assert.Equal(2, first.Affected);
        Assert.Equal([1L, 2L], first.Rows!.Select(r => r.GetProperty("n").GetInt64()));
        Assert.Equal(1L, first.Rows![0].GetProperty("attempts").GetInt64());
        Assert.True(first.Seq > 0);
        Assert.Equal([3L], (await Claim("w2", 2)).Rows!.Select(r => r.GetProperty("n").GetInt64()));
        Assert.Empty((await Claim("w3", 2)).Rows!);
        var e = await Assert.ThrowsAsync<FennecException>(() =>
            jobs.Where("n", "=", 1).Where("owner", "=", "w2").DeleteAsync(require: 1));
        Assert.Equal((412, "unmet"), (e.Status, e.Code));
        var popped = await jobs.Order("n", "desc").Limit(1).DeleteAsync(returning: ["*"]);
        Assert.Equal("w2", popped.Rows!.Single().GetProperty("owner").GetString());
        // A write's answer without returning holds no rows.
        Assert.Null((await jobs.Where("n", "=", 1).UpdateAsync(new { owner = (string?)null })).Rows);
    }

    // A claim held until a job comes (WithWait): taken once a job is enqueued, ended on time with no row,
    // and given up by its token. A job is ready by an instant the test holds, not by now(): see
    // AClaimAnswersTheRowsItTook.
    [Fact]
    public async Task AHeldClaimTakesTheJobEnqueuedMeanwhile()
    {
        using var db = Root();
        var name = Fresh("held");
        await db.ExecAsync($"create collection {name} (kind text, run_at timestamp @sorted, owner text)");
        // Past every job's run_at (milliseconds since the epoch).
        const int readyBy = 1000;
        Task<ExecResult> Claim(FennecClient c, string owner, CancellationToken ct = default) =>
            c.From(name).Where(Cond.Raw("run_at <= ?", readyBy)).Order("run_at").Limit(1).UpdateAsync(
                new Dictionary<string, object?> { ["owner"] = owner, ["run_at"] = Computed.Expr("now() + ?", 60000) },
                returning: ["kind"], cancellationToken: ct);
        var held = Claim(db.WithWait(TimeSpan.FromSeconds(10)), "w1");
        await Task.Delay(200);
        await db.From(name).InsertAsync(new Dictionary<string, object?>
        {
            ["kind"] = "mail",
            ["run_at"] = 1,
        });
        var got = await held.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal("mail", got.Rows!.Single().GetProperty("kind").GetString());
        var began = DateTime.UtcNow;
        Assert.Empty((await Claim(db.WithWait(TimeSpan.FromMilliseconds(300)), "w2")).Rows!);
        Assert.True(DateTime.UtcNow - began >= TimeSpan.FromMilliseconds(290));
        // Past the client's own timeout: the wait is added to it. The timeout is what is left for the
        // request around the wait: at 100 ms it was the system's to spend, and a held claim's 400 ms
        // timer, stretched on a loaded or clamped machine, ran past the 500.
        using var shortly = new FennecClient(servers.Primary,
            new FennecClientOptions { Token = Servers.RootToken, Timeout = TimeSpan.FromSeconds(1) });
        Assert.Empty((await Claim(shortly.WithWait(TimeSpan.FromMilliseconds(1500)), "w3")).Rows!);
        // Its token gives it up.
        using var gone = new CancellationTokenSource(TimeSpan.FromMilliseconds(100));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() =>
            Claim(db.WithWait(TimeSpan.FromSeconds(10)), "w4", gone.Token));
    }

    [Fact]
    public async Task ABatchLandsWholeOrNotAtAll()
    {
        using var db = Root();
        var name = Fresh("batch");
        await db.ExecAsync($"create collection {name} (t text, n int)");
        var ok = await db.BatchAsync([
            new($"put {name} {{t: $1, n: $2}}", ["a", 1]),
            new($"put {name} {{t: $1, n: $2}}", ["b", 2]),
            new($"get {name} select t where n >= $1 order n", [1]),
        ]);
        Assert.Equal(3, ok.Ok);
        Assert.Equal(1, ok.Results[0].GetProperty("affected").GetInt32());
        Assert.Equal(2, ok.Results[2].GetProperty("rows").GetArrayLength());
        Assert.True(ok.Seq > 0);

        var e = await Assert.ThrowsAsync<FennecException>(() => db.BatchAsync([
            new($"put {name} {{t: $1, n: $2}}", ["c", 3]),
            new($"del {name} where n = 1"),
            new($"put {name} {{nofield: 1}}"),
        ]));
        Assert.Equal((404, 0, 2), (e.Status, e.Completed, e.At));
        var rows = await db.QueryAsync($"get {name} select t order n");
        Assert.Equal(["a", "b"], rows.Select(r => r.GetProperty("t").GetString()));
    }

    [Fact]
    public async Task HighlightsAndFacetsComeBackInTheirShapes()
    {
        using var db = Root();
        var name = Fresh("marks");
        await db.ExecAsync($"create collection {name} (kind text @hash, body text @text)");
        await db.From(name).InsertAsync(new object[]
        {
            new { kind = "a", body = "rust is fast" },
            new { kind = "a", body = "rust and go" },
            new { kind = "b", body = "rust tools" },
            new { kind = "c", body = "python only" },
        });

        var q = db.From(name).Select("body").Highlight("body").Match("body", "rust").Facet("kind");
        var answer = await q.AnswerAsync();
        Assert.Equal(3, answer.Rows.Count);
        // Offsets into the text, UTF-16 code units: "rust" is the first four.
        Assert.All(answer.Rows, r => Assert.Equal("[[0,4]]", r.GetProperty("highlight(body)").GetRawText()));
        var kinds = Assert.Single(answer.Facets);
        Assert.Equal("kind", kinds.Key);
        Assert.Equal([("a", 2L), ("b", 1L)], kinds.Value.Select(c => (c.Value.GetString(), c.Count)));
        // The rows alone, from the same answer.
        Assert.Equal(3, (await q.RowsAsync()).Count);
        Assert.Equal(3, await db.From(name).Where("kind", "!=", "c").Facet("kind").CountAsync());

        var tagged = await db.From(name).Select("kind").Highlight("body", "<b>", "</b>").Snippet("body", 2)
            .Match("body", "tools").RowsAsync();
        var row = Assert.Single(tagged);
        Assert.Equal("rust <b>tools</b>", row.GetProperty("highlight(body)").GetString());
        var snippet = row.GetProperty("snippet(body)");
        Assert.Equal("rust tools", snippet.GetProperty("text").GetString());
        Assert.Equal("[[5,10]]", snippet.GetProperty("marks").GetRawText());

        // Without facets the answer is the bare array, and holds none.
        Assert.Empty((await db.AnswerAsync($"get {name} where kind = $1", ["c"])).Facets);
        var batch = await db.BatchAsync([new($"get {name} where kind = $1 facet kind", ["b"])]);
        var b = Answer.Of(batch.Results[0]);
        Assert.Single(b.Rows);
        Assert.Equal(1, b.Facets["kind"][0].Count);
    }

    [Fact]
    public async Task AnIdempotencyKeyIsReplayed()
    {
        using var db = Root();
        var name = Fresh("idem");
        await db.ExecAsync($"create collection {name} (t text)");
        var keyed = db.WithIdempotencyKey(name + "-1");
        var first = await keyed.ExecAsync($"put {name} {{t: $1}}", ["once"]);
        var again = await keyed.ExecAsync($"put {name} {{t: $1}}", ["once"]);
        Assert.False(first.Replayed);
        Assert.True(again.Replayed);
        Assert.Equal(1, again.Affected);
        var count = await db.QueryAsync($"get {name} count");
        Assert.Equal(1, count[0].GetProperty("count").GetInt32());
        var e = await Assert.ThrowsAsync<FennecException>(() => keyed.ExecAsync($"put {name} {{t: $1}}", ["another"]));
        Assert.Equal((422, "key_reused"), (e.Status, e.Code));

        // An empty key is one the server refuses, never a write sent as one that may run twice.
        var empty = await Assert.ThrowsAsync<FennecException>(
            () => db.WithIdempotencyKey("").ExecAsync($"put {name} {{t: $1}}", ["bare"]));
        Assert.Equal(400, empty.Status);
        Assert.Contains("an Idempotency-Key is 1 to 255 bytes", empty.Message);

        // A batch under a key of its own lands once as well.
        var batch = db.WithIdempotencyKey(name + "-2");
        Statement[] stmts = [new($"put {name} {{t: $1}}", ["b1"]), new($"put {name} {{t: $1}}", ["b2"])];
        var b1 = await batch.BatchAsync(stmts);
        var b2 = await batch.BatchAsync(stmts);
        Assert.Equal((false, true, 2), (b1.Replayed, b2.Replayed, b2.Ok));
        count = await db.QueryAsync($"get {name} count");
        Assert.Equal(3, count[0].GetProperty("count").GetInt32());
    }

    /// <summary>The server keeps 64 KB of an answer with its key, and past them a note in its place: it was the one
    /// row of a query, a write of nothing touched, and <c>BatchAsync</c> threw <c>KeyNotFoundException</c> at a load
    /// that had landed.</summary>
    [Fact]
    public async Task AWriteSentAgainWhoseAnswerWasNotKeptSaysThatItLanded()
    {
        const string note = @"the first answer was \d{6} bytes, more than is kept$";
        using var db = Root();
        var name = Fresh("kept");
        await db.ExecAsync($"create collection {name} (n int, body text)");
        var docs = Enumerable.Range(0, 200).Select(i => new { n = i, body = new string('x', 500) }).ToList();
        var load = db.WithIdempotencyKey(name + "-load");
        Statement[] stmts = [new($"put {name} {{n: -1}}"), new($"put {name} $1 returning *", [docs])];
        var first = await load.BatchAsync(stmts);
        Assert.Equal((2, 200, false, null),
            (first.Ok, Answer.Of(first.Results[1]).Rows.Count, first.Replayed, first.Note));
        // A bulk load that never reads its answer goes on, told all the same.
        var again = await load.BatchAsync(stmts);
        Assert.Equal((2, 0, true, first.Seq), (again.Ok, again.Results.Count, again.Replayed, again.Seq));
        Assert.Matches("^" + note, again.Note);
        Assert.Equal(201, (await db.QueryAsync($"get {name} count"))[0].GetProperty("count").GetInt32());

        // Asked for rows, a statement has none to give: an error whose words and status say that the write landed.
        var text = $"set {name} {{n: 7}} where true returning *";
        (string, Func<FennecClient, Task<int>>)[] writes =
        [
            ("ExecAsync", async c => (await c.ExecAsync(text)).Rows!.Count),
            ("QueryAsync", async c => (await c.QueryAsync(text)).Count),
            ("AnswerAsync", async c => (await c.AnswerAsync(text)).Rows.Count),
            ("the builder", async c => (await c.From(name).Where("n", ">=", -1)
                .UpdateAsync(new { n = 7 }, returning: ["*"])).Rows!.Count),
        ];
        foreach (var (what, write) in writes)
        {
            var keyed = db.WithIdempotencyKey($"{name}-{what}");
            Assert.Equal((what, 201), (what, await write(keyed)));
            var e = await Assert.ThrowsAsync<FennecException>(() => write(keyed));
            Assert.Equal((what, 200), (what, e.Status));
            Assert.Matches("^the write landed the first time, and its rows are not kept: " + note, e.Message);
        }
        // One whose answer was kept is answered as it was.
        var small = db.WithIdempotencyKey(name + "-small");
        for (var i = 0; i < 2; i++)
        {
            var r = await small.ExecAsync($"set {name} {{n: 1}} where id = 1 returning n");
            Assert.Equal((i > 0, 1), (r.Replayed, Assert.Single(r.Rows!).GetProperty("n").GetInt32()));
        }
    }

    [Fact]
    public async Task AfterReadsYourWriteOnAReplica()
    {
        var replica = servers.Serve("--file", Path.Combine(servers.Scratch, "replica.fennec"),
            "--replication-token", Servers.ReplToken, "--replica-of", servers.Primary, "--sync", "50");
        using var db = Root();
        var name = Fresh("after");
        await db.ExecAsync($"create collection {name} (t text)");
        var w = await db.ExecAsync($"put {name} {{t: $1}}", ["written"]);
        using var r = new FennecClient(replica);
        var rows = await r.After(w.Seq).QueryAsync($"get {name} select t");
        Assert.Equal("written", Assert.Single(rows).GetProperty("t").GetString());
        var e = await Assert.ThrowsAsync<FennecException>(() => r.ExecAsync($"put {name} {{t: $1}}", ["refused"]));
        Assert.Equal(403, e.Status);
    }

    /// <summary>A stream sent after a write waits for it on a replica as a read does. Its link to the primary cut,
    /// the replica cannot hold the write: the stream is answered by the wait, 504, never seeded from before it --
    /// served at once, it was. Healed, it is seeded with the write. The client's part, a stream near going home on a
    /// 504 with home's position taken (<c>SentHome</c>), is held by <see cref="ReadsTests"/> against a scripted
    /// handler.</summary>
    [Fact]
    public async Task AStreamAfterAWriteWaitsForItOnAReplica()
    {
        using var link = new Link(servers.Primary);
        var replica = servers.Serve("--file", Path.Combine(servers.Scratch, "held.fennec"),
            "--replication-token", Servers.ReplToken, "--replica-of", link.Url, "--sync", "50");
        using var db = Root();
        var name = Fresh("held");
        await db.ExecAsync($"create collection {name} (t text)");
        var first = await db.ExecAsync($"put {name} {{t: $1}}", ["before"]);
        using var r = new FennecClient(replica);
        await r.WithWait(TimeSpan.FromSeconds(20)).After(first.Seq).QueryAsync($"get {name}");
        link.Cut(true);
        var w = await db.ExecAsync($"put {name} {{t: $1}}", ["after"]);
        var e = await Assert.ThrowsAsync<FennecException>(async () =>
        {
            await foreach (var _ in r.WithWait(TimeSpan.FromMilliseconds(300)).After(w.Seq).SubscribeAsync(name))
                break;
        });
        Assert.Equal(504, e.Status);
        link.Cut(false);
        using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        Event? seed = null;
        await foreach (var ev in r.WithWait(TimeSpan.FromSeconds(20)).After(w.Seq)
                           .SubscribeAsync(name, null, cts.Token))
        {
            seed = ev;
            break;
        }
        Assert.NotNull(seed);
        Assert.Equal("seed", seed.Type);
        Assert.Equal(2, seed.Rows.Count);
        Assert.True(seed.Seq >= w.Seq);
    }

    [Fact]
    public async Task ASubscriptionHearsAChange()
    {
        using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        using var db = Root();
        var name = Fresh("sub");
        await db.ExecAsync($"create collection {name} (t text, n int)");
        await db.ExecAsync($"put {name} {{t: $1, n: $2}}", ["old", 10]);
        var events = db.SubscribeAsync(name, [new("n", "gte.10")], cts.Token).GetAsyncEnumerator(cts.Token);
        try
        {
            Assert.True(await events.MoveNextAsync());
            var seed = events.Current;
            Assert.Equal("seed", seed.Type);
            Assert.Equal("old", Assert.Single(seed.Rows).GetProperty("t").GetString());

            await db.ExecAsync($"put {name} {{t: $1, n: $2}}", ["outside", 1]);
            await db.ExecAsync($"put {name} {{t: $1, n: $2}}", ["new", 11]);
            // The row outside the shape comes as the deletion of an id the
            // subscriber never held: an unscoped shape tells of every id that
            // changed and does not match.
            Event change;
            do
            {
                Assert.True(await events.MoveNextAsync());
                change = events.Current;
            } while (change.Type == "change" && change.Puts.Count == 0);
            Assert.Equal("change", change.Type);
            Assert.Equal("new", Assert.Single(change.Puts).GetProperty("t").GetString());
            Assert.True(change.Seq > seed.Seq);

            await db.ExecAsync($"del {name} where t = $1", ["old"]);
            Assert.True(await events.MoveNextAsync());
            Assert.Equal([1L], events.Current.Dels);
        }
        finally
        {
            await cts.CancelAsync();
            try { await events.DisposeAsync(); } catch (OperationCanceledException) { }
        }

        var e = await Assert.ThrowsAsync<FennecException>(async () =>
        {
            await foreach (var _ in db.SubscribeAsync(Fresh("missing"))) { }
        });
        Assert.Equal(404, e.Status);
    }

    [Fact]
    public async Task ChangesHandsOverEveryWrite()
    {
        using var db = Root();
        var name = Fresh("cdc");
        var before = await db.ExecAsync($"create collection {name} (t text)");
        await db.ExecAsync($"put {name} [{{t: $1}}, {{t: $2}}]", ["a", "b"]);
        var last = await db.ExecAsync($"del {name} where t = $1", ["a"]);

        var mine = new List<Change>();
        for (var since = before.Seq - 1; since < last.Seq;)
        {
            var got = await db.ChangesAsync(since, TimeSpan.FromSeconds(5));
            mine.AddRange(got.Writes.Where(c => c.Collection == name));
            since = got.Next;
        }
        Assert.Equal(["create:", "put:a", "put:b", "del:"],
            mine.Select(c => $"{c.Op}:{(c.Doc is { } d ? d.GetProperty("t").GetString() : "")}"));
        Assert.Equal((1L, last.Seq), (mine[3].Id!.Value, mine[3].Seq));

        // Nothing after the last write: the wait runs out with none.
        var clock = System.Diagnostics.Stopwatch.StartNew();
        var empty = await db.ChangesAsync(db.Seq, TimeSpan.FromMilliseconds(300));
        Assert.Empty(empty.Writes);
        Assert.Equal(db.Seq, empty.Next);
        // Caught up: the last write the database holds is the last read.
        Assert.Equal(empty.Next, empty.Seq);
        Assert.True(clock.ElapsedMilliseconds >= 250);
        var e = await Assert.ThrowsAsync<FennecException>(() => db.ChangesAsync(db.Seq + 1000));
        Assert.Equal(409, e.Status);
    }

    [Fact]
    public async Task ATenantPath()
    {
        var dir = Directory.CreateDirectory(Path.Combine(servers.Scratch, "tenants")).FullName;
        var node = servers.Serve("--dir", dir, "--admin-token", "dotnet-admin");
        using (var http = new HttpClient())
        {
            using var req = new HttpRequestMessage(HttpMethod.Put, node + "/_admin/tenants/acme");
            req.Headers.Authorization = new("Bearer", "dotnet-admin");
            Assert.Equal(201, (int)(await http.SendAsync(req)).StatusCode);
        }
        using var acme = new FennecClient(node, new FennecClientOptions { Tenant = "acme" });
        await acme.ExecAsync("create collection notes (t text)");
        await acme.ExecAsync("put notes {t: $1}", ["acme's"]);
        Assert.Equal("acme's", Assert.Single(await acme.QueryAsync("get notes select t")).GetProperty("t").GetString());
        await acme.HealthAsync();
        using var nobody = new FennecClient(node, new FennecClientOptions { Tenant = "nobody" });
        var e = await Assert.ThrowsAsync<FennecException>(() => nobody.QueryAsync("collections"));
        Assert.Equal(404, e.Status);
    }

    // A tenant's quota, as the node's flag sets it and as one set for the tenant over it: the refusal names
    // the quota, and a rate's says how long to wait.
    [Fact]
    public async Task ATenantsQuota()
    {
        var dir = Directory.CreateDirectory(Path.Combine(servers.Scratch, "quotas")).FullName;
        var node = servers.Serve("--dir", dir, "--admin-token", "dotnet-admin", "--tenant-max-rows", "2");
        using var http = new HttpClient();
        async Task Admin(HttpMethod method, string path, string body)
        {
            using var req = new HttpRequestMessage(method, node + path) { Content = new StringContent(body) };
            req.Headers.Authorization = new("Bearer", "dotnet-admin");
            Assert.True((await http.SendAsync(req)).IsSuccessStatusCode, path);
        }
        await Admin(HttpMethod.Put, "/_admin/tenants/acme", "");
        // The refusals as they come: a 429 naming its wait goes again after it.
        using var acme = new FennecClient(node, new FennecClientOptions { Tenant = "acme", Retry = null });
        await acme.ExecAsync("create collection notes (t text)");
        await acme.ExecAsync("put notes [{t: $1}, {t: $2}]", ["a", "b"]);
        var full = await Assert.ThrowsAsync<FennecException>(() => acme.ExecAsync("put notes {t: $1}", ["c"]));
        Assert.Equal((507, "storage_full", "rows"), (full.Status, full.Code, full.Quota));
        Assert.Null(full.RetryAfter);
        // One byte a second: the first write lands and is charged, the next waits out its debt.
        await Admin(HttpMethod.Put, "/_admin/tenants/acme/quota", "{\"rows\": 0, \"write_bytes\": 1}");
        await acme.ExecAsync("put notes {t: $1}", ["c"]);
        var rate = await Assert.ThrowsAsync<FennecException>(() => acme.ExecAsync("put notes {t: $1}", ["d"]));
        Assert.Equal((429, "too_many", "write_bytes"), (rate.Status, rate.Code, rate.Quota));
        Assert.True(rate.RetryAfter >= TimeSpan.FromSeconds(1));
    }

    // A tenant being moved answers its writes 503 with the wait, as a quota's 429 says it: a freeze is what a
    // move does first, and a failover's lapsed lease is refused the same way.
    [Fact]
    public async Task ATenantBeingMovedSaysWhenToComeBack()
    {
        var dir = Directory.CreateDirectory(Path.Combine(servers.Scratch, "moving")).FullName;
        var node = servers.Serve("--dir", dir, "--admin-token", "dotnet-admin");
        using var http = new HttpClient();
        async Task Admin(HttpMethod method, string path)
        {
            using var req = new HttpRequestMessage(method, node + path);
            req.Headers.Authorization = new("Bearer", "dotnet-admin");
            Assert.True((await http.SendAsync(req)).IsSuccessStatusCode, path);
        }
        await Admin(HttpMethod.Put, "/_admin/tenants/acme");
        // The 503 as it comes, which goes again after its wait otherwise.
        using var acme = new FennecClient(node, new FennecClientOptions { Tenant = "acme", Retry = null });
        await acme.ExecAsync("create collection notes (t text)");
        await Admin(HttpMethod.Post, "/_admin/tenants/acme/freeze");
        var moved = await Assert.ThrowsAsync<FennecException>(() => acme.ExecAsync("put notes {t: $1}", ["a"]));
        Assert.Equal((503, "unavailable", (string?)null), (moved.Status, moved.Code, moved.Quota));
        Assert.Equal(TimeSpan.FromSeconds(1), moved.RetryAfter);
        // Reads go on meanwhile, and the write lands once the tenant is let go.
        await acme.QueryAsync("get notes");
        await Admin(HttpMethod.Post, "/_admin/tenants/acme/thaw");
        await acme.ExecAsync("put notes {t: $1}", ["a"]);
    }

    // A quota's wait is read to the millisecond where the body says it, over the whole seconds Retry-After
    // rounds it up to: a bucket of 600 rows a second refills a row in 1.7 ms.
    [Fact]
    public void ARefusalsWaitIsReadToTheMillisecond()
    {
        var soon = FennecException.From(429,
            "{\"error\":\"past\",\"quota\":\"writes\",\"retry_after\":1,\"retry_after_ms\":2}");
        Assert.Equal(("writes", (TimeSpan?)TimeSpan.FromMilliseconds(2)), (soon.Quota, soon.RetryAfter));
        var moved = FennecException.From(503, "{\"error\":\"the tenant is being moved\",\"retry_after\":1}");
        Assert.Equal(TimeSpan.FromSeconds(1), moved.RetryAfter);
    }

    // A require n else '<reason>' that refused says its reason beside the message, and a batch's stop's beside its
    // At; null where the statement gave none.
    [Fact]
    public void ARequireThatRefusedSaysItsReason()
    {
        var unmet = FennecException.From(412,
            "{\"error\":\"no such account (`set accounts` wrote 0 rows, and requires 1)\",\"reason\":\"no such account\"}");
        Assert.Equal(("unmet", "no such account", (int?)null), (unmet.Code, unmet.Reason, unmet.At));
        var stopped = FennecException.From(412,
            "{\"error\":\"unmet: no account to credit (`set accounts` wrote 0 rows, and requires 1)\",\"completed\":0,\"at\":1,\"reason\":\"no account to credit\"}");
        Assert.Equal(((int?)1, 0, "no account to credit"), (stopped.At, stopped.Completed, stopped.Reason));
        var plain = FennecException.From(412, "{\"error\":\"`set accounts` wrote 0 rows, and requires 1\"}");
        Assert.Null(plain.Reason);
    }

    // A write a node answered after its lease lapsed is told apart from the server's own error by its body's
    // outcome, with where it left the database; a 500 that says none is http_500 as before.
    [Fact]
    public void AWriteWhoseOutcomeIsUnknownSaysSo()
    {
        var unknown = FennecException.From(500,
            "{\"error\":\"the write landed\",\"outcome\":\"unknown\",\"seq\":7,\"history\":\"1-00000000000000ab\",\"completed\":2,\"at\":3}");
        Assert.Equal(("outcome_unknown", (long?)7, "1-00000000000000ab", 2, (int?)3),
            (unknown.Code, unknown.Seq, unknown.History, unknown.Completed, unknown.At));
        var failed = FennecException.From(500, "{\"error\":\"sync error: disk full\"}");
        Assert.Equal(("http_500", (long?)null), (failed.Code, failed.Seq));
    }

    [Fact]
    public async Task AScopedToken()
    {
        using var db = Root();
        try { await db.ExecAsync("create collection notes (title text, owner text)"); }
        catch (FennecException taken) when (taken.Status == 409) { } // made by a test before
        await db.ExecAsync("put notes {title: $1, owner: $2}", ["bob's", "bob"]);
        using var alice = new FennecClient(servers.Primary, new FennecClientOptions { Token = servers.Mint("{\"sub\":\"alice\"}") });
        await alice.ExecAsync("put notes {title: $1}", ["alice's"]);
        var rows = await alice.QueryAsync("get notes select title, owner");
        Assert.All(rows, r => Assert.Equal("alice", r.GetProperty("owner").GetString()));
        Assert.NotEmpty(rows);
        var e = await Assert.ThrowsAsync<FennecException>(() => alice.ExecAsync("put notes {title: $1, owner: $2}", ["forged", "bob"]));
        Assert.Equal((403, "forbidden"), (e.Status, e.Code));
    }

    // The server ends a scoped stream at its token's exp: the last event is an error of status 401, the
    // refusal the token's next request would get, for the caller to subscribe again with a fresh one.
    [Fact]
    public async Task AScopedStreamEndsAtItsTokensExp()
    {
        using var db = Root();
        try { await db.ExecAsync("create collection notes (title text, owner text)"); }
        catch (FennecException taken) when (taken.Status == 409) { } // made by a test before
        var exp = DateTimeOffset.UtcNow.ToUnixTimeSeconds() + 2;
        using var alice = new FennecClient(servers.Primary,
            new FennecClientOptions { Token = servers.Mint($"{{\"sub\":\"alice\",\"exp\":{exp}}}") });
        using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var events = new List<Event>();
        await foreach (var ev in alice.SubscribeAsync("notes", null, cts.Token)) events.Add(ev);
        Assert.Equal("seed", events[0].Type);
        Assert.Equal(("error", 401), (events[^1].Type, events[^1].Status));
        Assert.Contains("expired", events[^1].Error);
    }

    [Fact]
    public async Task Health()
    {
        // No token needed.
        using var db = new FennecClient(servers.Primary);
        await db.HealthAsync();
    }

    [Fact]
    public async Task ASchemaIsComparedAndAppliedOnlyWhenAsked()
    {
        // A server of its own: the migrations a schema ran are recorded in the server's own `_migrations`, which no
        // statement changes, so a list starts over in a new file.
        var url = servers.Serve("--file", Path.Combine(servers.Scratch, $"schema-{Guid.NewGuid():N}.fennec"),
            "--http-token", Servers.RootToken);
        using var db = new FennecClient(url, new FennecClientOptions { Token = Servers.RootToken });
        var name = Fresh("schema");
        var v1 = $"create collection {name} (title text required, n int @hash)";
        await db.ExecAsync(v1);
        Assert.Empty((await db.SchemaAsync(v1)).Refusals);
        // A field the server lacks: the server's to add.
        var v2 = $"create collection {name} (title text required, n int @hash, at timestamp)";
        var e = await Assert.ThrowsAsync<FennecSchemaException>(() => db.SchemaAsync(v2));
        Assert.Equal("field_missing", e.Refusals[0].Kind);
        // Asked, it is added; a rename is a migration, run once.
        Assert.True((await db.SchemaAsync(v2, migrate: true)).Applied);
        var v3 = $"create collection {name} (name text required, n int @hash, at timestamp)";
        await Assert.ThrowsAsync<FennecSchemaException>(() => db.SchemaAsync(v3, migrate: true));
        object[] moved = [$"alter collection {name} rename field title to name"];
        Assert.Equal([1], (await db.SchemaAsync(v3, moved, migrate: true)).Migrations);
        Assert.Empty((await db.SchemaAsync(v3, moved, migrate: true)).Migrations);
        // Rows the code's schema cannot hold: the server's words, no plan's.
        await db.ExecAsync($"put {name} [{{name: 'a'}}, {{name: 'a'}}]");
        var v4 = v3.Replace("name text required", "name text required @unique");
        var held = await Assert.ThrowsAsync<FennecException>(() => db.SchemaAsync(v4, moved, migrate: true));
        Assert.Equal(409, held.Status);
        Assert.Contains("cannot be unique", held.Message);
    }
}
