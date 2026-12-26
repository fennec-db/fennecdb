using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace FennecDb;

/// <summary>A difference no open applies -- one that would lose data or could mean two things -- and how to
/// resolve it, as the engine writes them. <see cref="Kind"/> names which, a string later releases may add
/// to.</summary>
public sealed record SchemaRefusal(string Kind, string Collection, string? Field, string Message, string Fix);

/// <summary>What the engine found comparing the server's schema with the one the code declares, and did: the
/// FennecQL that adds what is missing, the migrations it recorded, and what it refused.</summary>
public sealed record SchemaPlan(
    bool Applied, bool Ran, IReadOnlyList<int> Migrations, IReadOnlyList<string> Statements,
    IReadOnlyList<SchemaRefusal> Refusals);

/// <summary>A schema the server's differs from in what no open applies: <see cref="Refusals"/> says each
/// difference.</summary>
public sealed class FennecSchemaException(IReadOnlyList<SchemaRefusal> refusals)
    : FennecException(409, Describe(refusals))
{
    /// <summary>Each difference, and how to resolve it.</summary>
    public IReadOnlyList<SchemaRefusal> Refusals { get; } = refusals;

    static string Describe(IReadOnlyList<SchemaRefusal> refusals)
    {
        var b = new StringBuilder("the database's schema differs from the code's:");
        foreach (var r in refusals) b.Append("\n  - ").Append(r.Message).Append("\n    ").Append(r.Fix);
        return b.ToString();
    }
}

/// <summary>A migration that makes a field again as the code declares it -- its index, its collation -- its
/// values copied: what changes an index, which no statement changes in place.</summary>
public sealed record Rebuild(
    [property: JsonPropertyName("collection")] string Collection,
    [property: JsonPropertyName("field")] string Field);

public sealed partial class FennecClient
{
    /// <summary>
    /// Checks the server's schema against <paramref name="fennecql"/> -- <c>create collection</c> and
    /// <c>create index</c> statements, a <c>schema.fennecql</c> file -- in the engine. The server owns its
    /// schema: it is compared, and nothing applied, unless <paramref name="migrate"/> -- with the server's
    /// token -- runs the migrations it has not recorded, in order, and adds what only adds, all one block. A
    /// migration is FennecQL text or a <see cref="Rebuild"/>. A difference that would lose data or could mean
    /// two things throws a <see cref="FennecSchemaException"/>; an apply the rows refuse -- two holding a value
    /// declared <c>@unique</c> -- a <see cref="FennecException"/>, as a statement's does.
    /// </summary>
    public async Task<SchemaPlan> SchemaAsync(
        string fennecql, IReadOnlyList<object>? migrations = null, bool migrate = false,
        CancellationToken cancellationToken = default)
    {
        var steps = (migrations ?? []).Select(m => m is Rebuild r ? (object)new { rebuild = r } : m).ToList();
        var body = JsonSerializer.SerializeToUtf8Bytes(new { format = 1, fennecql, migrations = steps });
        SchemaPlan plan;
        try
        {
            var (raw, _) = await SendAsync(HttpMethod.Post, migrate ? "/_schema/apply" : "/_schema/plan?mode=follow",
                "application/json", body, TimeSpan.Zero, cancellationToken).ConfigureAwait(false);
            plan = JsonSerializer.Deserialize<SchemaPlan>(raw, ByName)!;
        }
        catch (FennecException e) when (e.Status == 409 && RefusedPlan(e.Body) is { } refused)
        {
            plan = refused;
        }
        if (plan.Refusals.Count > 0) throw new FennecSchemaException(plan.Refusals);
        return plan;
    }

    /// <summary>The plan an apply's 409 holds, naming each difference, whatever stands beside them; null for a
    /// refusal as any other's, naming none: two rows holding a value the code declares <c>@unique</c>.</summary>
    static SchemaPlan? RefusedPlan(string body)
    {
        try
        {
            return JsonSerializer.Deserialize<SchemaPlan>(body, ByName) is { Refusals.Count: > 0 } plan ? plan : null;
        }
        catch (JsonException)
        {
            return null;
        }
    }
}
