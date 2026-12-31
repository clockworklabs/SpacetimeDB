namespace SpacetimeDB
{
    /// <summary>Declares the complete environment schema for this module.</summary>
    [AttributeUsage(AttributeTargets.Struct)]
    public sealed class EnvAttribute : Attribute { }

    /// <summary>Restricts one declared string to these exact permitted values.</summary>
    [AttributeUsage(AttributeTargets.Field)]
    public sealed class EnvValuesAttribute(params string[] values) : Attribute
    {
        public string[] Values { get; } = values;
    }

    namespace Internal
    {
        [Flags]
        public enum ColumnAttrs : byte
        {
            UnSet = 0b0000,
            Indexed = 0b0001,
            AutoInc = 0b0010,
            Unique = Indexed | 0b0100,
            Identity = Unique | AutoInc,
            PrimaryKey = Unique | 0b1000,
            PrimaryKeyAuto = PrimaryKey | AutoInc,
            Default = 0b0001_0000,
        }

        [AttributeUsage(AttributeTargets.Field, AllowMultiple = true)]
        public abstract class ColumnAttribute : Attribute
        {
            public string? Table { get; init; }
            internal abstract ColumnAttrs Mask { get; }
        }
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

    /// <summary>
    /// Registers a type as the row structure of a SpacetimeDB table, enabling codegen for it.
    ///
    /// <para>
    /// Multiple [Table] attributes per type are supported. This is useful to reuse row types.
    /// Each attribute instance must have a unique name and will create a SpacetimeDB table.
    /// </para>
    /// </summary>
    [AttributeUsage(AttributeTargets.Struct | AttributeTargets.Class, AllowMultiple = true)]
    public sealed class TableAttribute : Attribute
    {
        /// <summary>
        /// This identifier is used to name the SpacetimeDB table on the host as well as the
        /// table handle structures generated to access the table from within a reducer call.
        ///
        /// <para>Defaults to the <c>nameof</c> of the target type.</para>
        /// </summary>
        public string? Accessor { get; init; }

        public string? Name { get; init; }

        /// <summary>
        /// Set to <c>true</c> to make the table visible to everyone.
        ///
        /// <para>Defaults to the table only being visible to its owner.</para>
        /// </summary>
        public bool Public { get; init; } = false;

        public bool Event { get; init; } = false;

        /// <summary>The furthest storage tier the table's pages and blobs may reside in.</summary>
        public TableCachePolicy CachePolicy { get; init; } = TableCachePolicy.RequiredInMemory;

        /// <summary>
        /// If set, the name of the reducer that will be invoked when the scheduled time is reached.
        /// </summary>
        public string? Scheduled { get; init; }

        /// <summary>
        /// The name of the column that will be used to store the scheduled time.
        ///
        /// <para>Defaults to <c>ScheduledAt</c>.</para>
        /// </summary>
        public string ScheduledAt { get; init; } = "ScheduledAt";

        /// <summary>
        /// Makes this an outbox table: each row is a call to this reducer in another database.
        /// Set it to a reducer from the receiver bindings.
        /// </summary>
        public System.Type? Outbox { get; init; }
    }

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
    /// Registers a method as a SpacetimeDB view, enabling codegen for it.
    /// Views are pure, read-only queries that run with a view context instead of a reducer context.
    /// </summary>
    [AttributeUsage(AttributeTargets.Method, Inherited = false)]
    public sealed class ViewAttribute : Attribute
    {
        /// <summary>
        /// Views must have an explicit name.
        /// </summary>
        public string? Accessor { get; init; }

        public string? Name { get; init; }

        /// <summary>
        /// The source/accessor name of the view return column that identifies rows.
        /// </summary>
        public string? PrimaryKey { get; init; }

        /// <summary>
        /// Marks the view as callable by any client. Leave false to restrict to the module owner.
        /// </summary>
        public bool Public { get; init; } = false;
    }

    [AttributeUsage(
        AttributeTargets.Struct | AttributeTargets.Class | AttributeTargets.Field,
        AllowMultiple = true
    )]
    public abstract class Index : Attribute
    {
        public string? Table { get; init; }

        public string? Accessor { get; init; }

        public string? Name { get; init; }

        public sealed class BTreeAttribute : Index
        {
            public string[] Columns { get; init; } = [];
        }

        /// <summary>
        /// Declares a direct index on a <c>byte</c>, <c>ushort</c>, <c>uint</c>, or <c>ulong</c>
        /// table field marked with <see cref="PrimaryKeyAttribute"/> or <see cref="UniqueAttribute"/>.
        /// Use it for dense keys on tables with <see cref="TableCachePolicy.RequiredInMemory"/>.
        /// </summary>
        [AttributeUsage(AttributeTargets.Field, AllowMultiple = true)]
        public sealed class DirectAttribute : Index { }
    }

    public sealed class AutoIncAttribute : Internal.ColumnAttribute
    {
        internal override Internal.ColumnAttrs Mask => Internal.ColumnAttrs.AutoInc;
    }

    public sealed class PrimaryKeyAttribute : Internal.ColumnAttribute
    {
        internal override Internal.ColumnAttrs Mask => Internal.ColumnAttrs.PrimaryKey;
    }

    public sealed class UniqueAttribute : Internal.ColumnAttribute
    {
        internal override Internal.ColumnAttrs Mask => Internal.ColumnAttrs.Unique;
    }

    /// <summary>
    /// Specifies a default value for a table column.
    /// If a column is added to an existing table while republishing of a module,
    /// the specified default value will be used to populate existing rows.
    /// </summary>
    /// <remarks>
    /// Updates existing instances of the <see cref="DefaultAttribute"/> class with the specified default value during republishing of a module.
    /// </remarks>
    /// <param name="value">The default value for the column.</param>
    [AttributeUsage(AttributeTargets.Field)]
    public sealed class DefaultAttribute(object value) : Internal.ColumnAttribute
    {
        /// <summary>
        /// The default value for the column.
        /// </summary>
        public string Value
        {
            get
            {
                if (value is null)
                {
                    return "null";
                }
                if (value is bool)
                {
                    return value.ToString()?.ToLower()!;
                }
                if (value is float f)
                {
                    return $"{f.ToString("R", System.Globalization.CultureInfo.InvariantCulture)}F";
                }
                var str = value.ToString();
                if (value is string)
                {
                    str = $"\"{str}\"";
                }
                return str!;
            }
        }

        internal override Internal.ColumnAttrs Mask => Internal.ColumnAttrs.Default;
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

    public enum ReducerKind
    {
        /// <summary>
        /// The default reducer kind, no need to specify this explicitly.
        /// </summary>
        UserDefined,
        Init,
        ClientConnected,
        ClientDisconnected,
    }

    [AttributeUsage(AttributeTargets.Method, Inherited = false)]
    public sealed class ReducerAttribute(ReducerKind kind = ReducerKind.UserDefined) : Attribute
    {
        public ReducerKind Kind => kind;

        public string? Name { get; init; }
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

    [AttributeUsage(AttributeTargets.Method, Inherited = false)]
    public sealed class ProcedureAttribute() : Attribute
    {
        public string? Name { get; init; }
    }

    [AttributeUsage(AttributeTargets.Method, Inherited = false)]
    public sealed class HttpHandlerAttribute() : Attribute { }

    [AttributeUsage(AttributeTargets.Method, Inherited = false)]
    public sealed class HttpRouterAttribute() : Attribute { }

    /// <summary>
    /// Registers a class as a manual migration from the schema with the given hash.
    ///
    /// <para>
    /// The class must be <c>static partial</c>, declare the old tables it reads in a nested
    /// <c>static partial class Dropped</c>, and declare <c>static void Migrate(MigrationContext ctx)</c>.
    /// <c>spacetime migrate generate</c> writes this declaration.
    /// </para>
    /// </summary>
    [AttributeUsage(AttributeTargets.Class, Inherited = false)]
    public sealed class MigrationAttribute : Attribute
    {
        /// <summary>The old schema's hash: <c>0x</c> followed by 64 hex digits.</summary>
        public string Hash { get; init; } = "";
    }

#if NET10_0_OR_GREATER
    [AttributeUsage(AttributeTargets.Assembly, AllowMultiple = false)]
    public sealed class ModuleDescriptorAttribute(Type descriptorType) : Attribute
    {
        public Type DescriptorType { get; } = descriptorType;
    }

    /// <summary>
    /// Places the module contributions of the marker type's assembly in a namespace.
    /// The consuming module chooses the placement; the marker may be any accessible type.
    /// Requires .NET 10 and C# 14.
    /// </summary>
    /// <remarks>
    /// An assembly may be mounted only once. Dependencies cannot declare mounts.
    /// Named namespaces cannot contain lifecycle reducers, RLS filters, or nonempty
    /// environment declarations. Dependencies without a mount register automatically in public.
    /// </remarks>
    [AttributeUsage(AttributeTargets.Assembly, AllowMultiple = true)]
    public sealed class NamespaceAttribute(System.Type marker) : Attribute
    {
        public System.Type Marker { get; } = marker;

        /// <summary>The C# member name used for the mounted module.</summary>
        public string Accessor { get; set; } = "";

        /// <summary>
        /// The database namespace. When omitted, the host applies the parent module's
        /// case conversion policy to Accessor.
        /// </summary>
        public string? Name { get; set; }
    }
#endif
}
