namespace SpacetimeDB;

/// <summary>Declares the complete environment schema for this module.</summary>
[AttributeUsage(AttributeTargets.Struct)]
public sealed class EnvAttribute : Attribute { }

/// <summary>Restricts one declared string to these exact permitted values.</summary>
[AttributeUsage(AttributeTargets.Field)]
public sealed class EnvValuesAttribute(params string[] values) : Attribute
{
    public string[] Values { get; } = values;
}

/// <summary>
/// Generates code for registering a row-level security rule.
///
/// This attribute must be applied to a <c>static</c> field of type <c>Filter</c>.
/// It will be interpreted as a filter on the table to which it applies, for all client queries.
/// If a module contains multiple <c>client_visibility_filter</c>s for the same table,
/// they will be unioned together as if by SQL <c>OR</c>,
/// so that any row permitted by at least one filter is visible.
///
/// The query follows the same syntax as a subscription query.
/// See the <see href="https://spacetimedb.com/docs/reference/sql">SQL reference</see> for more information.
///
/// This is an experimental feature and subject to change in the future.
/// </summary>
[System.Diagnostics.CodeAnalysis.Experimental("STDB_UNSTABLE")]
[AttributeUsage(AttributeTargets.Field)]
public sealed class ClientVisibilityFilterAttribute : Attribute { }

[AttributeUsage(AttributeTargets.Field)]
public sealed class SettingsAttribute : Attribute { }

[AttributeUsage(AttributeTargets.Method, Inherited = false)]
public sealed class HttpHandlerAttribute() : Attribute { }

[AttributeUsage(AttributeTargets.Method, Inherited = false)]
public sealed class HttpRouterAttribute() : Attribute { }

/// <summary>
/// Declares an outbox table for a reducer from the receiver bindings. Put it on an empty
/// <c>partial struct</c>: it gets a <c>MsgId</c> message ID column, a <c>Target</c> column,
/// and a column for each of the reducer's parameters, named in Pascal case.
/// </summary>
/// <param name="reducer">A reducer from the receiver bindings, such as <c>typeof(Gw.Reducers.AdmitPlayer)</c>.</param>
[AttributeUsage(AttributeTargets.Struct, Inherited = false)]
public sealed class OutboxAttribute(System.Type reducer) : Attribute
{
    public System.Type Reducer => reducer;

    /// <inheritdoc cref="TableAttribute.Accessor"/>
    public string? Accessor { get; init; }

    public string? Name { get; init; }

    /// <inheritdoc cref="TableAttribute.Public"/>
    public bool Public { get; init; } = false;
}

/// <summary>
/// Marks the column of an outbox table that holds the identity of the database to call.
/// </summary>
[AttributeUsage(AttributeTargets.Field, AllowMultiple = true)]
public sealed class TargetAttribute : Attribute
{
    public string? Table { get; init; }
}

/// <summary>
/// Maps a column of an outbox table to a parameter of the remote reducer.
/// </summary>
/// <param name="name">The remote reducer's parameter name in snake_case, such as <c>player_name</c>.</param>
[AttributeUsage(AttributeTargets.Field, AllowMultiple = true)]
public sealed class ParamAttribute(string name) : Attribute
{
    public string Name => name;

    public string? Table { get; init; }
}

/// <summary>
/// Runs this reducer with the result of each call sent from an outbox table.
/// </summary>
/// <param name="row">The outbox table's row type.</param>
[AttributeUsage(AttributeTargets.Method, Inherited = false)]
public sealed class OnResultAttribute(System.Type row) : Attribute
{
    public System.Type Row => row;

    /// <summary>The outbox table's accessor, needed when the row type has more than one outbox table.</summary>
    public string? Table { get; init; }
}

#if NET10_0_OR_GREATER
[AttributeUsage(AttributeTargets.Assembly, AllowMultiple = false)]
public sealed class ModuleDescriptorAttribute(Type descriptorType) : Attribute
{
    public Type DescriptorType { get; } = descriptorType;
}
#endif
