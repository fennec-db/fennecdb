using System.Net;
using System.Text;
using Xunit;

namespace FennecDb.Tests;

/// <summary>
/// What a later 1.x server may say more of, as this release reads it: a new member arrives without notice (the HTTP
/// reference), and a client in someone's hands is not mended. Against a scripted handler, no server saying it yet.
/// </summary>
public sealed class LaterServerTests
{
    /// <summary>Answers every request with one status and body.</summary>
    sealed class Later(int status, string body) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct) =>
            Task.FromResult(new HttpResponseMessage((HttpStatusCode)status)
            {
                Content = new StringContent(body, Encoding.UTF8, "application/json"),
            });
    }

    static FennecClient Db(string body, int status = 200) =>
        new("http://later.invalid", new() { HttpClient = new HttpClient(new Later(status, body)) });

    sealed record Row(int N);

    // A page's token, a total beside the facets, a count beside the rows a write answers: held to `rows` and `facets`
    // alone, each was one row holding the whole answer, and typed rows one of defaults.
    [Theory]
    [InlineData("""{"rows":[{"n":1},{"n":2}],"next":"opaque"}""", 0)]
    [InlineData("""{"rows":[{"n":1},{"n":2}],"facets":{"brand":[{"value":"acme","count":2}]},"total":2}""", 1)]
    [InlineData("""{"affected":9,"rows":[{"n":1},{"n":2}]}""", 0)]
    public async Task AnAnswerIsItsRowsWhateverStandsBesideThem(string body, int facets)
    {
        using var db = Db(body);
        Assert.Equal([1, 2], (await db.QueryAsync("get t")).Select(r => r.GetProperty("n").GetInt32()));
        Assert.Equal([new Row(1), new Row(2)], await db.QueryAsync<Row>("get t"));
        Assert.Equal(2, (await db.From("t").RowsAsync()).Count);
        var answer = await db.AnswerAsync("get t");
        Assert.Equal((2, facets), (answer.Rows.Count, answer.Facets.Count));
        // A named statement's text is the server's: its answer changes under a call that did not.
        foreach (var r in new[] { await db.CallAsync("page"), await db.ExecAsync("del t returning n") })
            Assert.Equal([1, 2], r.Rows!.Select(x => x.GetProperty("n").GetInt32()));
        using var many = Db($$"""{"ok":1,"results":[{{body}}],"ms":3}""");
        var item = Answer.Of((await many.BatchAsync([new("get t")])).Results.Single());
        Assert.Equal((2, facets), (item.Rows.Count, item.Facets.Count));
    }

    [Theory]
    [InlineData("""{"affected":3,"ms":3}""", 3)]
    [InlineData("""{"message":"collection `t` created","seq":4}""", 0)]
    [InlineData("""{"rows":5}""", 0)]
    public async Task AnObjectHoldingNoListOfRowsIsTheOneRowItWas(string body, long affected)
    {
        using var db = Db(body);
        Assert.Equal(body, Assert.Single(await db.QueryAsync("put t {n: 1}")).GetRawText());
        foreach (var r in new[] { await db.CallAsync("stamp"), await db.ExecAsync("put t {n: 1}") })
            Assert.Equal((affected, true), (r.Affected, r.Rows is null));
    }

    const string Unmade = "`users.email` cannot be unique";
    const string Plan = "\"applied\":false,\"ran\":false,\"migrations\":[],\"statements\":[],\"refusals\":[{\"kind\":\"type_changed\","
        + "\"collection\":\"users\",\"field\":\"email\",\"message\":\"text there\",\"fix\":\"a migration\"}]";

    static async Task<FennecException> Applied(string body)
    {
        using var db = Db(body, 409);
        return await Assert.ThrowsAnyAsync<FennecException>(
            () => db.SchemaAsync("create collection users (email text @unique)", migrate: true));
    }

    // An apply over rows the code's schema cannot hold answers 409 in a statement's words; a plan that says them too,
    // as every other refusal does, lost its refusals to them.
    [Theory]
    [InlineData("{\"error\":\"" + Unmade + "\"}")]
    [InlineData("{\"error\":\"" + Unmade + "\",\"refusals\":[]}")]
    public async Task ARefusedApplyNamingNoDifferenceIsARefusalAsAnyOther(string body)
    {
        var e = await Applied(body);
        Assert.Equal((typeof(FennecException), 409, Unmade), (e.GetType(), e.Status, e.Message));
    }

    [Theory]
    [InlineData("{" + Plan + "}")]
    [InlineData("{\"error\":\"" + Unmade + "\",\"code\":\"schema_refused\"," + Plan + "}")]
    public async Task ARefusedApplyNamingItsDifferencesIsThePlanWhateverStandsBeside(string body)
    {
        var e = Assert.IsType<FennecSchemaException>(await Applied(body));
        Assert.Equal("type_changed", Assert.Single(e.Refusals).Kind);
    }
}
