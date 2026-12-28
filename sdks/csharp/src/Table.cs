using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
#if UNITY_5_3_OR_NEWER
using UnityEngine;
#endif
using SpacetimeDB.BSATN;
using SpacetimeDB.ClientApi;
using SpacetimeDB.EventHandling;

#nullable enable
namespace SpacetimeDB
{
    public abstract class RemoteBase
    {
        protected readonly IDbConnection conn;

        protected RemoteBase(IDbConnection conn)
        {
            this.conn = conn;
        }
    }

    public interface IRemoteTableHandle
    {
        internal string RemoteTableName { get; }

        internal Type ClientTableType { get; }

        /// <summary>
        /// Creates and returns a parsed table update for the current table.
        /// Note: The returned <see cref="IParsedTableUpdate"/> is type-erased because <see cref="IRemoteTableHandle"/> is also type-erased.
        /// To use the parsed update, you must downcast it to its concrete type.
        /// </summary>
        /// <returns>An <see cref="IParsedTableUpdate"/> representing the parsed update.</returns>
        internal IParsedTableUpdate MakeParsedTableUpdate();
        internal void AddSnapshotDeletes(ParsedDatabaseUpdate update);

        /// <summary>
        /// Parses inserted rows and applies them to the specified parsed database update.
        /// </summary>
        /// <param name="inserts">The inserted rows.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        internal void ParseInsertOnly(BsatnRowList inserts, ParsedDatabaseUpdate dbOps);

        /// <summary>
        /// Parses deleted rows and applies them to the specified parsed database update.
        /// </summary>
        /// <param name="deletes">The deleted rows.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        internal void ParseDeleteOnly(BsatnRowList deletes, ParsedDatabaseUpdate dbOps);

        /// <summary>
        /// Parses a general table update (insert, delete) and applies the results to the specified parsed database update.
        /// </summary>
        /// <param name="update">The table update containing operations.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        internal void Parse(TableUpdate update, ParsedDatabaseUpdate dbOps);

        /// <summary>
        /// Start applying a delta to the table.
        /// This is called for all tables before any updates are actually applied, allowing OnBeforeDelete to be invoked correctly.
        /// </summary>
        /// <param name="context"></param>
        /// <param name="parsedTableUpdate"></param>
        internal void PreApply(IEventContext context, IParsedTableUpdate parsedTableUpdate);

        /// <summary>
        /// Apply a delta to the table.
        /// Should not invoke any user callbacks, since not all tables have been updated yet.
        /// Should fix up indices, to be ready for PostApply.
        /// </summary>
        /// <param name="context"></param>
        /// <param name="parsedTableUpdate"></param>
        internal void Apply(IEventContext context, IParsedTableUpdate parsedTableUpdate);

        /// <summary>
        /// Finish applying a delta to a table.
        /// This is when row callbacks (besides OnBeforeDelete) actually happen.
        /// </summary>
        internal void PostApply(IEventContext context);

        /// <summary>
        /// Give back a parsed table update from <see cref="MakeParsedTableUpdate"/> once it's no longer used:
        /// after <see cref="PostApply"/>, or without applying it when its message is dropped.
        /// </summary>
        internal void ReleaseParsedTableUpdate(IParsedTableUpdate parsedTableUpdate);
    }

    interface IParsedTableUpdate
    {
    }

    /// <summary>
    /// Base class for views of remote tables.
    /// </summary>
    /// <remarks>
    /// Each kind of table stores its rows its own way:
    /// <see cref="RemoteTableHandle{EventContext, Row, Key}"/> keys them by primary key,
    /// <see cref="RemoteTableHandle{EventContext, Row}"/> stores rows without a primary key once each, and
    /// <see cref="RemoteEventTableHandle{EventContext, Row}"/> stores none.
    /// </remarks>
    /// <typeparam name="EventContext"></typeparam>
    /// <typeparam name="Row"></typeparam>
    public abstract class RemoteTableHandleBase<EventContext, Row> : RemoteBase, IRemoteTableHandle
        where EventContext : class, IEventContext
        where Row : IStructuralReadWrite, new()
    {
        // Note: This should really be also parameterized with RowRW: IReadWrite<Row>, but that is a backwards-
        // incompatible change. Instead, we call (IReadWrite<Row>)((IStructuralReadWrite)new Row()).GetSerializer().
        // Serializer.Read is faster than IStructuralReadWrite.Read<Row> since it's manually monomorphized
        // and therefore avoids using reflection when initializing the row object.

        public abstract class IndexBase<Column>
            // where Column : IEquatable<Column> // TODO: Revisit. Enums don't satisfy the `IEquatable<Column>` constraint. It shouldn't be needed though.
            where Column : notnull
        {
            protected abstract Column GetKey(in Row row);
        }

        public abstract class UniqueIndexBase<Column> : IndexBase<Column>
            // where Column : IEquatable<Column> // TODO: Revisit. Enums don't satisfy the `IEquatable<Column>` constraint. It shouldn't be needed though: `Dictionary<TKey, TValue>` does not require `TKey : IEquatable<TKey>`; it uses `EqualityComparer<TKey>.Default`.
            where Column : notnull
        {
            private readonly Dictionary<Column, Row> cache = new();

            public UniqueIndexBase(RemoteTableHandleBase<EventContext, Row> table)
            {
                table.onInternalInsert += (in Row row) => cache.Add(GetKey(in row), row);
                table.onInternalDelete += (in Row row) => cache.Remove(GetKey(in row));
            }

            public bool TryFind(Column value, [System.Diagnostics.CodeAnalysis.MaybeNullWhen(false)] out Row row) =>
                cache.TryGetValue(value, out row);

            public bool Contains(Column value) => cache.ContainsKey(value);
        }

        public abstract class BTreeIndexBase<Column> : IndexBase<Column>
            // where Column : IEquatable<Column>, IComparable<Column> // TODO: Revisit. Enums don't satisfy the `IEquatable<Column>` constraint. It shouldn't be needed though: `Dictionary<TKey, TValue>` does not require `TKey : IEquatable<TKey>`; it uses `EqualityComparer<TKey>.Default`. And if we change it to `SortedDictionary<TKey, TValue>`, it uses `Comparer<SimpleEnum>.Default`.
            where Column : notnull
        {
            // TODO: change to SortedDictionary when adding support for range queries.
            private readonly Dictionary<Column, HashSet<Row>> cache = new();

            public BTreeIndexBase(RemoteTableHandleBase<EventContext, Row> table)
            {
                table.onInternalInsert += (in Row row) =>
                {
                    var key = GetKey(in row);
                    if (!cache.TryGetValue(key, out var rows))
                    {
                        rows = new();
                        cache.Add(key, rows);
                    }
                    rows.Add(row);
                };

                table.onInternalDelete += (in Row row) =>
                {
                    var key = GetKey(in row);
                    var keyCache = cache[key];
                    keyCache.Remove(row);
                    if (keyCache.Count == 0)
                    {
                        cache.Remove(key);
                    }
                };
            }

            public IEnumerable<Row> Filter(Column value) =>
                cache.TryGetValue(value, out var rows) ? rows : Array.Empty<Row>();
        }

        /// <summary>
        /// Represents a parsed update to a table.
        /// Each kind of table accumulates the inserted and deleted rows in its own subclass.
        /// </summary>
        internal abstract class ParsedTableUpdate : IParsedTableUpdate
        {
            /// <summary>
            /// The number of rows reserved since this update was created or cleared.
            /// It bounds how much memory the update's collections hold.
            /// </summary>
            internal int ReservedRows { get; private set; }

            /// <summary>
            /// Make room for the rows of an update, before parsing them, so that the collections don't grow
            /// (and copy themselves) while they fill.
            /// </summary>
            internal void Reserve(int inserts, int deletes)
            {
                ReservedRows += inserts + deletes;
                ReserveCore(inserts, deletes);
            }

            /// <summary>
            /// Empty this update so that it can be reused for the next one. Keeps the collections' capacity.
            /// </summary>
            internal void Clear()
            {
                ReservedRows = 0;
                ClearCore();
            }

            internal abstract void ReserveCore(int inserts, int deletes);

            internal abstract void ClearCore();

            internal abstract void Insert(in Row row);

            internal abstract void Delete(in Row row);
        }

        public abstract string RemoteTableName { get; }
        string IRemoteTableHandle.RemoteTableName => RemoteTableName;

        /// <summary>The SQL identifier, separate from the wire/cache key.</summary>
        protected virtual SqlTableName RemoteSqlTableName => new(RemoteTableName);

        /// <summary>
        /// Whether this table is an event table.
        /// Event tables don't persist rows in the client cache — they only fire insert callbacks.
        /// </summary>
        internal bool IsEventTable { get; }

        public RemoteTableHandleBase(IDbConnection conn, bool isEventTable = false) : base(conn)
        {
            IsEventTable = isEventTable;
        }

#if UNITY_5_3_OR_NEWER
        /// <summary>
        /// Resets the static instance to prevent data persistence when Enter Play Mode Options (Disable Domain Reloading) is active.
        /// RuntimeInitializeOnLoadMethod can't be used here since this is a generic class, so we have to handle it ourselves.
        /// AutoStaticsCleanup and NoAutoStaticsCleanup is only supported in Unity 6+
        /// </summary>
        /// <remarks>
        /// See the <see href="https://docs.unity3d.com/6000.5/Documentation/Manual/domain-reloading.html">Unity Domain Reloading Manual</see>
        /// and the <see href="https://docs.unity3d.com/6000.5/Documentation/ScriptReference/RuntimeInitializeOnLoadMethodAttribute.html">RuntimeInitializeOnLoadMethodAttribute API Docs</see> for details.
        /// </remarks>
        static RemoteTableHandleBase()
        {
            RemoteTableHandleStaticReset.Register(() => _serializer = null);
        }
#endif

        // These events are used by indices to add/remove rows to their dictionaries.
        // TODO: figure out if they can be merged into regular OnInsert / OnDelete.
        // I didn't do that because that delays the index updates until after the row is processed.
        // In theory, that shouldn't be the issue, but I didn't want to break it right before leaving :)
        //          - Ingvar
        // They take the row by reference, so that a struct row isn't copied for each index.
        private delegate void InternalRowHandler(in Row row);
        private InternalRowHandler? onInternalInsert;
        private InternalRowHandler? onInternalDelete;

        // These are provided by RemoteTableHandleBase.
        Type IRemoteTableHandle.ClientTableType => typeof(Row);

        // THE DATA IN THE TABLE: each subclass stores the rows and implements these.
        private protected abstract ParsedTableUpdate NewParsedTableUpdate();

        /// <summary>Delete every cached row in <paramref name="update"/>, as many times as it is cached.</summary>
        private protected abstract void AddCachedRowsAsDeletes(ParsedTableUpdate update);

        /// <summary>Add the cached rows that applying <paramref name="update"/> will remove to <paramref name="willRemove"/>.</summary>
        private protected abstract void AddWillRemove(ParsedTableUpdate update, RefList<Row> willRemove);

        /// <summary>Apply <paramref name="update"/> to the cache, and report the rows it inserted, updated and removed.</summary>
        private protected abstract void ApplyToCache(ParsedTableUpdate update, RefList<Row> wasInserted, RefList<(Row OldRow, Row NewRow)> wasUpdated, RefList<Row> wasRemoved);

        private protected abstract string CacheToString();

        private static IReadWrite<Row>? _serializer;

        /// <summary>
        /// Serializer for the rows of this table.
        /// </summary>
        private static IReadWrite<Row> Serializer
        {
            get
            {
                // We can't just initialize this statically, because some BitCraft row types have static
                // methods that read SpacetimeDBService.Conn.Db, and these fail if the connection is not
                // there on the first load of those types (????).
                // This should really be considered an error on their part, but for now we delay initializing any Rows until
                // Serializer is actually read, that is, until a row actually needs to be deserialized --
                // at which point, the connection should be initialized.
                if (_serializer == null)
                {
                    _serializer = (IReadWrite<Row>)new Row().GetSerializer();
                }
                return _serializer;
            }
        }

        // The function to use for decoding a type value.
        Row DecodeValue(BinaryReader reader) => Serializer.Read(reader);

        /// <summary>
        /// Creates and returns a parsed table update for the current table.
        /// </summary>
        /// <returns>An <see cref="IParsedTableUpdate"/> representing the parsed update.</returns>
        IParsedTableUpdate IRemoteTableHandle.MakeParsedTableUpdate()
        {
            // Parsing runs on a background thread while Apply, which hands updates back, runs on the main thread.
            // Exchange makes sure that only one parse takes the spare update.
            return Interlocked.Exchange(ref spareUpdate, null) ?? NewParsedTableUpdate();
        }

        /// <summary>
        /// After an update is applied, its collections are kept for the next update of this table, unless it had more rows than this.
        /// Then they are dropped, so that one large update doesn't hold on to its memory.
        /// </summary>
        internal const int MaxReusedUpdateRows = 16_384;

        // An empty update, ready for the next parse.
        private ParsedTableUpdate? spareUpdate;

        void IRemoteTableHandle.AddSnapshotDeletes(ParsedDatabaseUpdate update)
        {
            AddCachedRowsAsDeletes((ParsedTableUpdate)update.UpdateForTable(this));
        }

        /// <summary>
        /// Parses inserted rows and applies them to the specified parsed database update.
        /// </summary>
        /// <param name="inserts">The inserted rows.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        void IRemoteTableHandle.ParseInsertOnly(BsatnRowList inserts, ParsedDatabaseUpdate dbOps)
        {
            var delta = (ParsedTableUpdate)dbOps.UpdateForTable(this);
            var (reader, rowCount) = CompressionHelpers.ParseRowList(inserts);
            delta.Reserve(rowCount, 0);
            for (var i = 0; i < rowCount; i++)
            {
                CompressionHelpers.SeekRow(reader, inserts, i);
                var row = DecodeValue(reader);
                delta.Insert(in row);
            }
        }

        /// <summary>
        /// Parses deleted rows and applies them to the specified parsed database update.
        /// </summary>
        /// <param name="deletes">The deleted rows.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        void IRemoteTableHandle.ParseDeleteOnly(BsatnRowList deletes, ParsedDatabaseUpdate dbOps)
        {
            var delta = (ParsedTableUpdate)dbOps.UpdateForTable(this);
            var (reader, rowCount) = CompressionHelpers.ParseRowList(deletes);
            delta.Reserve(0, rowCount);
            for (var i = 0; i < rowCount; i++)
            {
                CompressionHelpers.SeekRow(reader, deletes, i);
                var row = DecodeValue(reader);
                delta.Delete(in row);
            }
        }

        /// <summary>
        /// Parses a general table update (insert, update, delete) and applies the results to the specified parsed database update.
        /// </summary>
        /// <param name="update">The table update containing operations.</param>
        /// <param name="dbOps">The parsed database update to apply changes to.</param>
        void IRemoteTableHandle.Parse(TableUpdate update, ParsedDatabaseUpdate dbOps)
        {
            var delta = (ParsedTableUpdate)dbOps.UpdateForTable(this);
            foreach (var rowSet in update.Rows)
            {
                if (rowSet is TableUpdateRows.PersistentTable(var persistent))
                {
                    // Because we are accumulating into a delta that will be applied all-at-once
                    // to the table, it doesn't matter that we call Add before Remove here.
                    var (insertReader, insertRowCount) = CompressionHelpers.ParseRowList(persistent.Inserts);
                    var (deleteReader, deleteRowCount) = CompressionHelpers.ParseRowList(persistent.Deletes);
                    delta.Reserve(insertRowCount, deleteRowCount);
                    for (var i = 0; i < insertRowCount; i++)
                    {
                        CompressionHelpers.SeekRow(insertReader, persistent.Inserts, i);
                        var row = DecodeValue(insertReader);
                        delta.Insert(in row);
                    }

                    for (var i = 0; i < deleteRowCount; i++)
                    {
                        CompressionHelpers.SeekRow(deleteReader, persistent.Deletes, i);
                        var row = DecodeValue(deleteReader);
                        delta.Delete(in row);
                    }
                }
                else if (rowSet is TableUpdateRows.EventTable(var events))
                {
                    var (eventReader, eventRowCount) = CompressionHelpers.ParseRowList(events.Events);
                    delta.Reserve(eventRowCount, 0);
                    for (var i = 0; i < eventRowCount; i++)
                    {
                        CompressionHelpers.SeekRow(eventReader, events.Events, i);
                        var row = DecodeValue(eventReader);
                        delta.Insert(in row);
                    }
                }
            }

        }

        public delegate void RowEventHandler(EventContext context, Row row);
        private CustomRowEventHandler OnInsertHandler { get; } = new();
        public event RowEventHandler OnInsert
        {
            add => OnInsertHandler.AddListener(value);
            remove => OnInsertHandler.RemoveListener(value);
        }
        public delegate void UpdateEventHandler(EventContext context, Row oldRow, Row newRow);

        public abstract int Count { get; }

        public Task<Row[]> RemoteQuery(string query) =>
            conn.RemoteQuery<Row>($"SELECT {RemoteSqlTableName}.* FROM {RemoteSqlTableName} {query}");

        void InvokeInsert(IEventContext context, in Row row)
        {
            try
            {
                OnInsertHandler.Invoke((EventContext)context, row);
            }
            catch (Exception e)
            {
                Log.Exception(e);
            }
        }

        protected virtual void InvokeDelete(IEventContext context, in Row row) { }

        protected virtual void InvokeBeforeDelete(IEventContext context, in Row row) { }

        /// <summary>
        /// Whether anything listens to OnBeforeDelete. If not, PreApply doesn't work out which rows will be deleted.
        /// </summary>
        private protected virtual bool HasBeforeDeleteListeners => false;

        protected virtual void InvokeUpdate(IEventContext context, in Row oldRow, in Row newRow) { }

        // The rows the update being applied will delete, for OnBeforeDelete.
        readonly RefList<Row> willRemove = new();
        readonly RefList<Row> wasInserted = new();
        readonly RefList<(Row OldRow, Row NewRow)> wasUpdated = new();
        readonly RefList<Row> wasRemoved = new();

        /// <summary>
        /// Invoked before applying the parsed table update (delta) to this table.
        /// This is called for all tables before any updates are applied, allowing OnBeforeDelete callbacks to be triggered for rows that will be removed.
        /// Calling the OnBeforeDelete callbacks allows the user to read the old values of the rows that will be removed, before they are actually removed.
        /// Should be called before Apply and PostApply.
        /// </summary>
        void IRemoteTableHandle.PreApply(IEventContext context, IParsedTableUpdate parsedTableUpdate)
        {
            // Fully qualified to avoid clash with UnityEngine.Debug
            System.Diagnostics.Debug.Assert(wasInserted.Count == 0 && wasUpdated.Count == 0 && wasRemoved.Count == 0, "Call Apply and PostApply before calling PreApply again");
            if (!HasBeforeDeleteListeners)
            {
                return;
            }

            try
            {
                AddWillRemove((ParsedTableUpdate)parsedTableUpdate, willRemove);
                for (var i = 0; i < willRemove.Count; i++)
                {
                    InvokeBeforeDelete(context, in willRemove[i]);
                }
            }
            finally
            {
                willRemove.Clear();
            }
        }

        /// <summary>
        /// Applies the parsed table update (delta) to this table.
        /// This updates the internal data structures and indices, but does not invoke user callbacks.
        /// Should be called before PostApply, after PreApply.
        /// </summary>
        void IRemoteTableHandle.Apply(IEventContext context, IParsedTableUpdate parsedTableUpdate)
        {
            var delta = (ParsedTableUpdate)parsedTableUpdate;

            try
            {
                ApplyToCache(delta, wasInserted, wasUpdated, wasRemoved);
            }
            catch (Exception e)
            {
                var deltaString = parsedTableUpdate.ToString() ?? "";
                deltaString = deltaString[..Math.Min(deltaString.Length, 10_000)];
                var entriesString = CacheToString();
                entriesString = entriesString[..Math.Min(entriesString.Length, 10_000)];
                throw new Exception($"While table `{RemoteTableName}` was applying:\n{deltaString} \nto:\n{entriesString}", e);
            }

            if (IsEventTable)
            {
                // Event tables keep no rows, so their indices stay empty.
                return;
            }

            // Update indices.
            // This is a local operation -- it only looks at our indices and doesn't invoke user code.
            // So we don't need to wait for other tables to be updated to do it.
            // (And we need to do it before any PostApply is called.)
            // Reminder: We need to loop through the removed entries to delete them prior to inserting the new entries,
            // in order to avoid keys an error with the same key already added.
            for (var i = 0; i < wasRemoved.Count; i++)
            {
                onInternalDelete?.Invoke(in wasRemoved[i]);
            }
            for (var i = 0; i < wasInserted.Count; i++)
            {
                onInternalInsert?.Invoke(in wasInserted[i]);
            }
            for (var i = 0; i < wasUpdated.Count; i++)
            {
                ref readonly var update = ref wasUpdated[i];
                onInternalDelete?.Invoke(in update.OldRow);
                onInternalInsert?.Invoke(in update.NewRow);
            }
        }

        /// <summary>
        /// Invoked after applying the parsed table update (delta) to this table.
        /// This is when user callbacks (such as OnInsert, OnUpdate, and OnDelete) are actually triggered for the affected rows.
        /// All <see cref="IRemoteTableHandle.Apply"/> operations should be complete before calling PostApply,
        /// so that data structures across all tables are fully updated before invoking user callbacks.
        /// Should be called after PreApply and Apply.
        /// </summary>
        void IRemoteTableHandle.PostApply(IEventContext context)
        {
            for (var i = 0; i < wasInserted.Count; i++)
            {
                InvokeInsert(context, in wasInserted[i]);
            }
            for (var i = 0; i < wasUpdated.Count; i++)
            {
                ref readonly var update = ref wasUpdated[i];
                InvokeUpdate(context, in update.OldRow, in update.NewRow);
            }
            for (var i = 0; i < wasRemoved.Count; i++)
            {
                InvokeDelete(context, in wasRemoved[i]);
            }
            wasInserted.Clear();
            wasUpdated.Clear();
            wasRemoved.Clear();
        }

        void IRemoteTableHandle.ReleaseParsedTableUpdate(IParsedTableUpdate parsedTableUpdate)
        {
            // Keep the update for the next update of this table, unless it's large.
            var update = (ParsedTableUpdate)parsedTableUpdate;
            if (update.ReservedRows <= MaxReusedUpdateRows)
            {
                update.Clear();
                Volatile.Write(ref spareUpdate, update);
            }
        }

        protected class CustomRowEventHandler
        {
            private EventListeners<RowEventHandler> Listeners { get; } = new();

            public void Invoke(EventContext ctx, Row row)
            {
                for (var i = Listeners.Count - 1; i >= 0; i--)
                {
                    Listeners[i]?.Invoke(ctx, row);
                }
            }

            public bool HasListeners => Listeners.Count > 0;

            public void AddListener(RowEventHandler listener) => Listeners.Add(listener);
            public void RemoveListener(RowEventHandler listener) => Listeners.Remove(listener);
        }
        protected class CustomUpdateEventHandler
        {
            private EventListeners<UpdateEventHandler> Listeners { get; } = new();

            public void Invoke(EventContext ctx, Row oldRow, Row newRow)
            {
                for (var i = Listeners.Count - 1; i >= 0; i--)
                {
                    Listeners[i]?.Invoke(ctx, oldRow, newRow);
                }
            }

            public void AddListener(UpdateEventHandler listener) => Listeners.Add(listener);
            public void RemoveListener(UpdateEventHandler listener) => Listeners.Remove(listener);
        }
    }

    /// <summary>
    /// Base class for persistent tables, exposing insert/delete/update callbacks.
    /// </summary>
    public abstract class RemotePersistentTableHandleBase<EventContext, Row> : RemoteTableHandleBase<EventContext, Row>
        where EventContext : class, IEventContext
        where Row : IStructuralReadWrite, new()
    {
        private protected RemotePersistentTableHandleBase(IDbConnection conn) : base(conn) { }

        private CustomRowEventHandler OnDeleteHandler { get; } = new();
        public event RowEventHandler OnDelete
        {
            add => OnDeleteHandler.AddListener(value);
            remove => OnDeleteHandler.RemoveListener(value);
        }
        private CustomRowEventHandler OnBeforeDeleteHandler { get; } = new();
        public event RowEventHandler OnBeforeDelete
        {
            add => OnBeforeDeleteHandler.AddListener(value);
            remove => OnBeforeDeleteHandler.RemoveListener(value);
        }
        private CustomUpdateEventHandler OnUpdateHandler { get; } = new();
        public event UpdateEventHandler OnUpdate
        {
            add => OnUpdateHandler.AddListener(value);
            remove => OnUpdateHandler.RemoveListener(value);
        }

        protected override void InvokeDelete(IEventContext context, in Row row)
        {
            try
            {
                OnDeleteHandler.Invoke((EventContext)context, row);
            }
            catch (Exception e)
            {
                Log.Exception(e);
            }
        }

        private protected override bool HasBeforeDeleteListeners => OnBeforeDeleteHandler.HasListeners;

        protected override void InvokeBeforeDelete(IEventContext context, in Row row)
        {
            try
            {
                OnBeforeDeleteHandler.Invoke((EventContext)context, row);
            }
            catch (Exception e)
            {
                Log.Exception(e);
            }
        }

        protected override void InvokeUpdate(IEventContext context, in Row oldRow, in Row newRow)
        {
            try
            {
                OnUpdateHandler.Invoke((EventContext)context, oldRow, newRow);
            }
            catch (Exception e)
            {
                Log.Exception(e);
            }
        }
    }

    /// <summary>
    /// A table handle for persistent tables with a primary key. The cache keys rows by it.
    /// </summary>
    /// <typeparam name="Key">The type of the primary key.</typeparam>
    public abstract class RemoteTableHandle<EventContext, Row, Key> : RemotePersistentTableHandleBase<EventContext, Row>
        where EventContext : class, IEventContext
        where Row : IStructuralReadWrite, new()
        where Key : notnull
    {
        protected RemoteTableHandle(IDbConnection conn) : base(conn) { }

        /// <summary>
        /// The primary key of <paramref name="row"/>. Generated code overrides this.
        /// </summary>
        protected abstract Key GetPrimaryKey(in Row row);

        private readonly MultiDictionary<Key, Row> Entries = new(EqualityComparer<Key>.Default, EqualityComparer<Row>.Default);

        /// <summary>
        /// Reads the delta's rows from <see cref="KeyedTableUpdate.Rows"/>, and collects the changed rows into lists without their keys.
        /// </summary>
        private readonly struct RowTarget : MultiDictionary<Key, Row>.IApplyTarget<int>
        {
            private readonly RefList<Row> rows;
            private readonly RefList<Row> wasInserted;
            private readonly RefList<(Row OldRow, Row NewRow)> wasUpdated;
            private readonly RefList<Row> wasRemoved;

            public RowTarget(RefList<Row> rows, RefList<Row> wasInserted, RefList<(Row OldRow, Row NewRow)> wasUpdated, RefList<Row> wasRemoved)
            {
                this.rows = rows;
                this.wasInserted = wasInserted;
                this.wasUpdated = wasUpdated;
                this.wasRemoved = wasRemoved;
            }

            public ref readonly Row Resolve(in int index) => ref rows[index];
            public void Inserted(in Key key, in Row row) => wasInserted.Add(in row);
            public void Updated(in Key key, in Row oldRow, in Row newRow) => wasUpdated.Add((oldRow, newRow));
            public void Removed(in Key key, in Row row) => wasRemoved.Add(in row);
        }

        private sealed class KeyedTableUpdate : ParsedTableUpdate
        {
            private readonly RemoteTableHandle<EventContext, Row, Key> table;

            // Each parsed row, stored once. Delta refers to rows by their index in this list rather than holding
            // them: a delta entry can hold two rows (an update's old and new row), which is costly when Row is a struct.
            internal readonly RefList<Row> Rows = new();

            internal MultiDictionaryDelta<Key, int> Delta;

            internal KeyedTableUpdate(RemoteTableHandle<EventContext, Row, Key> table)
            {
                this.table = table;
                Delta = new(EqualityComparer<Key>.Default, new RowIndexComparer(Rows));
            }

            internal override void ReserveCore(int inserts, int deletes)
            {
                Rows.EnsureCapacity(Rows.Count + inserts + deletes);
                // An update deletes and inserts a row with the same key, so it takes one entry.
                Delta.EnsureCapacity(Delta.Count + Math.Max(inserts, deletes));
            }

            internal override void Insert(in Row row) => Delta.Add(table.GetPrimaryKey(in row), AddRow(in row));

            internal override void Delete(in Row row) => Delta.Remove(table.GetPrimaryKey(in row), AddRow(in row));

            internal int AddRow(in Row row)
            {
                Rows.Add(in row);
                return Rows.Count - 1;
            }

            internal override void ClearCore()
            {
                Rows.Clear();
                Delta.Clear();
            }

            public override string ToString() => $"{Delta} with rows [{string.Join(", ", Rows)}]";
        }

        /// <summary>
        /// Compares indices into a list of rows by the rows they refer to.
        /// </summary>
        private sealed class RowIndexComparer : IEqualityComparer<int>
        {
            private readonly RefList<Row> rows;

            internal RowIndexComparer(RefList<Row> rows)
            {
                this.rows = rows;
            }

            public bool Equals(int x, int y) => x == y || EqualityComparer<Row>.Default.Equals(rows[x], rows[y]);

            public int GetHashCode(int index) => EqualityComparer<Row>.Default.GetHashCode(rows[index]);
        }

        public override int Count => (int)Entries.CountDistinct;

        public IEnumerable<Row> Iter() => Entries.Values;

        private protected override ParsedTableUpdate NewParsedTableUpdate() => new KeyedTableUpdate(this);

        private protected override void AddCachedRowsAsDeletes(ParsedTableUpdate update)
        {
            var keyedUpdate = (KeyedTableUpdate)update;
            keyedUpdate.Reserve(0, (int)Entries.CountDistinct);
            foreach (var entry in Entries.Entries)
            {
                var index = keyedUpdate.AddRow(entry.Value);
                var multiplicity = Entries.Multiplicity(entry.Key);
                for (var i = 0u; i < multiplicity; i++)
                {
                    keyedUpdate.Delta.Remove(entry.Key, index);
                }
            }
        }

        private protected override void AddWillRemove(ParsedTableUpdate update, RefList<Row> willRemove)
        {
            var keyedUpdate = (KeyedTableUpdate)update;
            Entries.WillRemove(keyedUpdate.Delta, new RowTarget(keyedUpdate.Rows, null!, null!, willRemove));
        }

        private protected override void ApplyToCache(ParsedTableUpdate update, RefList<Row> wasInserted, RefList<(Row OldRow, Row NewRow)> wasUpdated, RefList<Row> wasRemoved)
        {
            var keyedUpdate = (KeyedTableUpdate)update;
            Entries.Apply(keyedUpdate.Delta, new RowTarget(keyedUpdate.Rows, wasInserted, wasUpdated, wasRemoved));
        }

        private protected override string CacheToString() => Entries.ToString();
    }

    /// <summary>
    /// A table handle for persistent tables without a primary key.
    /// A row is its own key, so the cache stores each row once, with its number of copies.
    /// </summary>
    public abstract class RemoteTableHandle<EventContext, Row> : RemotePersistentTableHandleBase<EventContext, Row>
        where EventContext : class, IEventContext
        where Row : IStructuralReadWrite, new()
    {
        protected RemoteTableHandle(IDbConnection conn) : base(conn) { }

        private readonly MultiSet<Row> Entries = new(EqualityComparer<Row>.Default);

        private sealed class KeylessTableUpdate : ParsedTableUpdate
        {
            internal MultiSetDelta<Row> Delta = new(EqualityComparer<Row>.Default);

            // Without a primary key, an inserted and a deleted row are different values.
            internal override void ReserveCore(int inserts, int deletes) => Delta.EnsureCapacity(Delta.Count + inserts + deletes);

            internal override void ClearCore() => Delta.Clear();

            internal override void Insert(in Row row) => Delta.Add(in row);

            internal override void Delete(in Row row) => Delta.Remove(in row);

            public override string ToString() => Delta.ToString();
        }

        public override int Count => (int)Entries.CountDistinct;

        public IEnumerable<Row> Iter() => Entries.Values;

        private protected override ParsedTableUpdate NewParsedTableUpdate() => new KeylessTableUpdate();

        private protected override void AddCachedRowsAsDeletes(ParsedTableUpdate update)
        {
            var keylessUpdate = (KeylessTableUpdate)update;
            keylessUpdate.Reserve(0, (int)Entries.CountDistinct);
            var delta = keylessUpdate.Delta;
            foreach (var (row, multiplicity) in Entries.Entries)
            {
                for (var i = 0u; i < multiplicity; i++)
                {
                    delta.Remove(in row);
                }
            }
        }

        private protected override void AddWillRemove(ParsedTableUpdate update, RefList<Row> willRemove) =>
            Entries.WillRemove(((KeylessTableUpdate)update).Delta, willRemove);

        // A row without a primary key can't be updated: a changed row is a different row.
        private protected override void ApplyToCache(ParsedTableUpdate update, RefList<Row> wasInserted, RefList<(Row OldRow, Row NewRow)> wasUpdated, RefList<Row> wasRemoved) =>
            Entries.Apply(((KeylessTableUpdate)update).Delta, wasInserted, wasRemoved);

        private protected override string CacheToString() => Entries.ToString();
    }

    /// <summary>
    /// A table handle for event tables, which only expose OnInsert callbacks.
    /// Event tables do not persist rows in the client cache and do not support
    /// OnDelete, OnBeforeDelete, or OnUpdate callbacks.
    /// </summary>
    public abstract class RemoteEventTableHandle<EventContext, Row> : RemoteTableHandleBase<EventContext, Row>
        where EventContext : class, IEventContext
        where Row : IStructuralReadWrite, new()
    {
        protected RemoteEventTableHandle(IDbConnection conn) : base(conn, isEventTable: true) { }

        // Event tables keep no cache: an update only carries the event rows, which are all inserts.
        private sealed class EventTableUpdate : ParsedTableUpdate
        {
            internal readonly RefList<Row> Rows = new();

            internal override void ReserveCore(int inserts, int deletes) => Rows.EnsureCapacity(Rows.Count + inserts);

            internal override void ClearCore() => Rows.Clear();

            internal override void Insert(in Row row) => Rows.Add(in row);

            internal override void Delete(in Row row) { }

            public override string ToString() => $"[{string.Join(", ", Rows)}]";
        }

        public override int Count => 0;

        public IEnumerable<Row> Iter() => Array.Empty<Row>();

        private protected override ParsedTableUpdate NewParsedTableUpdate() => new EventTableUpdate();

        private protected override void AddCachedRowsAsDeletes(ParsedTableUpdate update) { }

        private protected override void AddWillRemove(ParsedTableUpdate update, RefList<Row> willRemove) { }

        // Every event is reported as inserted, for the OnInsert callbacks.
        private protected override void ApplyToCache(ParsedTableUpdate update, RefList<Row> wasInserted, RefList<(Row OldRow, Row NewRow)> wasUpdated, RefList<Row> wasRemoved)
        {
            var rows = ((EventTableUpdate)update).Rows;
            wasInserted.EnsureCapacity(wasInserted.Count + rows.Count);
            for (var i = 0; i < rows.Count; i++)
            {
                wasInserted.Add(in rows[i]);
            }
        }

        private protected override string CacheToString() => "";
    }

#if UNITY_5_3_OR_NEWER
    /// <summary>
    /// Provides a mechanism for registering and invoking static reset callbacks
    /// during Unity's subsystem registration phase.
    /// This is because Unity's RuntimeInitializeOnLoadMethod can't be used in generic classes
    /// One way we can get around this in the future is using <see href="https://docs.unity3d.com/6000.5/Documentation/ScriptReference/Unity.Scripting.LifecycleManagement.AutoStaticsCleanupAttribute.html">AutoStaticsCleanup</see>
    /// But that requires Unity 6.5
    /// </summary>
    /// <remarks>
    /// Our generic static constructor doesn't necessarily execute for every table type before Unity's SubsystemRegistration callback runs
    /// So this will only reset types that have already been initialized/registered. Which should be okay.
    /// </remarks>
    internal static class RemoteTableHandleStaticReset
    {
        private static readonly List<Action> Resets = new();

        internal static void Register(Action reset)
        {
            Resets.Add(reset);
        }

        [RuntimeInitializeOnLoadMethod(RuntimeInitializeLoadType.SubsystemRegistration)]
        private static void Reset()
        {
            foreach (var reset in Resets)
            {
                reset();
            }
        }
    }
#endif
}
#nullable disable
