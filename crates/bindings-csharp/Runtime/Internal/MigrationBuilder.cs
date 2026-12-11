namespace SpacetimeDB.Internal;

using System;
using System.Linq;
using SpacetimeDB.BSATN;

/// <summary>
/// Describes the tables a manual migration reads from the old schema ("dropped" tables).
/// Exposes only what the host accepts in a migration's dropped definition.
/// </summary>
public sealed class MigrationBuilder
{
    private readonly ModuleBuilder dropped = new();

    internal MigrationBuilder() { }

    /// <summary>
    /// Registers a dropped table from its descriptor. Dropped tables have no writable handle
    /// and can't be scheduled, so this takes the descriptor rather than a table view type.
    /// </summary>
    public void RegisterTable(
        Func<ITypeRegistrar, RawTableDefV10> makeTableDesc,
        TableCachePolicy cachePolicy = TableCachePolicy.RequiredInMemory
    ) => dropped.RegisterTable(makeTableDesc, cachePolicy);

    public void RegisterExplicitTableName(string sourceName, string canonicalName) =>
        dropped.RegisterExplicitTableName(sourceName, canonicalName);

    public void RegisterExplicitIndexName(string sourceName, string canonicalName) =>
        dropped.RegisterExplicitIndexName(sourceName, canonicalName);

    /// <summary>
    /// Builds the dropped definition.
    /// </summary>
    /// <exception cref="InvalidOperationException">
    /// The definition contains a section the host doesn't accept in a dropped definition.
    /// </exception>
    internal RawModuleDefV10 Build()
    {
        var def = dropped.BuildModuleDefinition();

        // Must match the sections the host accepts in `crates/schema/src/def/validate/v10.rs`.
        var disallowed = def
            .Sections.Where(section =>
                section
                    is not (
                        RawModuleDefV10Section.Tables
                        or RawModuleDefV10Section.Types
                        or RawModuleDefV10Section.Typespace
                        or RawModuleDefV10Section.ExplicitNames
                        or RawModuleDefV10Section.CaseConversionPolicy
                        or RawModuleDefV10Section.TableCachePolicies
                    )
            )
            .Select(section => section.GetType().Name)
            .ToList();

        return disallowed.Count > 0
            ? throw new InvalidOperationException(
                $"A migration's dropped definition can't contain these sections: {string.Join(", ", disallowed)}"
            )
            : def;
    }
}
