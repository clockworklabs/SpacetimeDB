using System;

namespace SpacetimeDB
{
    /// <summary>Selects the module declarations for this client connection.</summary>
    [AttributeUsage(AttributeTargets.Class, Inherited = false)]
    public sealed class ClientConnectionAttribute : Attribute
    {
        public string? SchemaPath { get; }

        /// <summary>Uses the CLI's Types, Tables, Reducers, and Procedures directories beside the connection.</summary>
        public ClientConnectionAttribute() { }

        /// <summary>Uses declarations in a schema directory relative to the connection source file.</summary>

        public ClientConnectionAttribute(string schemaPath)
        {
            SchemaPath = schemaPath;
        }
    }

    /// <summary>Specifies the SQL column name when it differs from the field's snake_case name.</summary>
    [AttributeUsage(AttributeTargets.Field)]
    public sealed class ClientColumnNameAttribute : Attribute
    {
        public string Name { get; }

        public ClientColumnNameAttribute(string name) => Name = name;
    }

    /// <summary>Describes an index or unique constraint with no equivalent C# module attribute.</summary>
    [AttributeUsage(AttributeTargets.Class | AttributeTargets.Struct, AllowMultiple = true)]
    public sealed class ClientIndexAttribute : Attribute
    {
        public string[] Columns { get; }
        public string? Accessor { get; }
        public bool Unique { get; }
        public string? Table { get; set; }

        public ClientIndexAttribute(string[] columns, string? accessor = null, bool unique = false)
        {
            Columns = columns;
            Accessor = accessor;
            Unique = unique;
        }
    }

    // These types let a client describe server signatures. Only the server supplies a context.
    public sealed class ReducerContext
    {
        private ReducerContext() { }
    }

    public sealed class ProcedureContext
    {
        private ProcedureContext() { }
    }

    public sealed class ViewContext
    {
        private ViewContext() { }
    }

    public sealed class AnonymousViewContext
    {
        private AnonymousViewContext() { }
    }
}
