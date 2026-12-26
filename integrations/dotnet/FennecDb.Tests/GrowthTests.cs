using System.Reflection;
using Xunit;

namespace FennecDb.Tests;

/// <summary>What a 1.x release may not change of a type an app was built with (docs/design/integrations.md, "How an
/// SDK's types grow"): no other test sees it, since a test is built with the types it runs over.</summary>
public sealed class GrowthTests
{
    /// <summary>A record's positional members are its constructor and its <c>Deconstruct</c>. One more, last and with
    /// a default, and an app built before it finds neither (<c>MissingMethodException</c>), nor does its
    /// <c>var (value, count) = facet</c> compile again. What a release adds is an <c>init</c> property, as
    /// <c>Event.Part</c> is; a record new in a release is added here as it ships.</summary>
    [Fact]
    public void ARecordKeepsItsPositionalMembers()
    {
        string[] records =
        [
            "Answer(Rows, Facets)",
            "BatchResult(Ok, Results, Seq, Replayed)",
            "Change(Seq, At, Collection, Op, Id, Doc)",
            "Changes(Writes, Next, Seq)",
            "Event(Type, Seq, Rows, Puts, Dels, Schema, Error)",
            "ExecResult(Affected, Message, Seq, Replayed, Rows)",
            "FacetCount(Value, Count)",
            "HeldSlot(Slot, Status, Since)",
            "LastRun(Slot, Outcome, Status, Reason, Skipped)",
            "NamedStatement(Name, Version, Signature, Writes, Comment, Broken, After, Schedule, Next, Last, Held, Hook, Armed)",
            "Rebuild(Collection, Field)",
            "SchemaPlan(Applied, Ran, Migrations, Statements, Refusals)",
            "SchemaRefusal(Kind, Collection, Field, Message, Fix)",
            "SortKey(Field, Direction, Collate)",
            "Statement(Query, Parameters)",
        ];
        var found = typeof(FennecClient).Assembly.GetExportedTypes()
            .Select(t => (t.Name, Apart: t.GetMethod("Deconstruct", BindingFlags.Public | BindingFlags.Instance)))
            .Where(t => t.Apart is not null)
            .Select(t => $"{t.Name}({string.Join(", ", t.Apart!.GetParameters().Select(p => p.Name))})")
            .Order(StringComparer.Ordinal);
        Assert.Equal(records, found);
    }
}
