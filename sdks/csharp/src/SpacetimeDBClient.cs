using System;
using System.Buffers;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
#if UNITY_5_3_OR_NEWER
using UnityEngine;
#endif
using SpacetimeDB.BSATN;
using SpacetimeDB.ClientApi;
using Thread = System.Threading.Thread;

namespace SpacetimeDB
{
    public sealed class DbConnectionBuilder<DbConnection>
        where DbConnection : IDbConnection, new()
    {
        readonly DbConnection conn = new();

        string? uri;
        string? nameOrAddress;
        string? token;
        Compression? compression;
        bool light;
        bool? confirmedReads;
        bool automaticReconnect;
        (TimeSpan Min, TimeSpan Max) reconnectDelays = (ReconnectPolicy.DefaultMinDelay, ReconnectPolicy.DefaultMaxDelay);
        Func<Task<string>>? tokenProvider;
        TimeSpan pingInterval = NetworkStatsTracker.DefaultPingInterval;
        TimeSpan pingTimeout = NetworkStatsTracker.DefaultPingTimeout;

        public DbConnection Build()
        {
            if (uri == null)
            {
                throw new InvalidOperationException("Building DbConnection with a null uri. Call WithUri() first.");
            }
            if (nameOrAddress == null)
            {
                throw new InvalidOperationException("Building DbConnection with a null nameOrAddress. Call WithDatabaseName() first.");
            }
            conn.ConfigureReconnect(automaticReconnect, tokenProvider, reconnectDelays.Min, reconnectDelays.Max);
            conn.ConfigurePings(pingInterval, pingTimeout);
            conn.Connect(token, uri, nameOrAddress, compression ?? Compression.Brotli, light, confirmedReads);
#if UNITY_5_3_OR_NEWER
            if (SpacetimeDBNetworkManager._instance != null)
            {
                SpacetimeDBNetworkManager._instance.AddConnection(conn);
            }
#endif
            return conn;
        }

        public DbConnectionBuilder<DbConnection> WithUri(string uri)
        {
            this.uri = uri;
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithDatabaseName(string nameOrAddress)
        {
            this.nameOrAddress = nameOrAddress;
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithToken(string? token)
        {
            this.token = token;
            return this;
        }

        /// <summary>
        /// Reconnect after an established connection drops, preserving handles and callbacks.
        /// Retries use exponential backoff from <c>MinDelay</c> (default 1 s) up to <c>MaxDelay</c>
        /// (default 30 s). Values below the 500 ms and 1 s floors are raised with a warning, so
        /// that retrying clients cannot overwhelm the database.
        /// </summary>
        public DbConnectionBuilder<DbConnection> WithAutomaticReconnect(AutomaticReconnectOptions? options = null)
        {
            automaticReconnect = true;
            if (options != null)
            {
                reconnectDelays = ReconnectPolicy.Resolve(options);
            }
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithTokenProvider(Func<Task<string>> provider)
        {
            tokenProvider = provider ?? throw new ArgumentNullException(nameof(provider));
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithCompression(Compression compression)
        {
            this.compression = compression;
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithLightMode(bool light)
        {
            this.light = light;
            return this;
        }

        public DbConnectionBuilder<DbConnection> WithConfirmedReads(bool confirmedReads)
        {
            this.confirmedReads = confirmedReads;
            return this;
        }

        /// <summary>
        /// Sets how often the connection pings the server to measure network statistics,
        /// exposed as <c>conn.stats.Network</c>. Defaults to 1 second.
        ///
        /// The first Ping is sent as soon as the connection is established, then one every
        /// <paramref name="interval"/>, checked on each <c>FrameTick()</c>.
        /// <see cref="TimeSpan.Zero"/> disables periodic pinging: <c>conn.stats.Network</c> then stays
        /// null unless an explicit <c>conn.Ping()</c> is answered.
        /// </summary>
        public DbConnectionBuilder<DbConnection> WithPingInterval(TimeSpan interval)
        {
            if (interval < TimeSpan.Zero)
            {
                throw new ArgumentOutOfRangeException(nameof(interval), "Ping interval must not be negative.");
            }
            pingInterval = interval;
            return this;
        }

        /// <summary>
        /// Sets how long the periodic Pings may go unanswered before the connection is treated as lost.
        /// Defaults to 10 seconds.
        ///
        /// Only takes effect in Unity WebGL players, as the browser's WebSocket can't detect a silently
        /// failed network itself.
        ///
        /// Once the oldest unanswered Ping is older than this timeout (or than four RFC 6298
        /// retransmission timeouts, if that is longer) and at least one Ping has been sent since it,
        /// the connection is closed as lost: it reconnects if automatic reconnect is enabled,
        /// and disconnects with an error otherwise. The check runs once per Ping interval,
        /// so detection can take up to one interval longer than the timeout.
        /// It is off when periodic pinging is disabled.
        /// </summary>
        public DbConnectionBuilder<DbConnection> WithPingTimeout(TimeSpan timeout)
        {
            if (timeout <= TimeSpan.Zero)
            {
                throw new ArgumentOutOfRangeException(nameof(timeout), "Ping timeout must be positive.");
            }
            pingTimeout = timeout;
            return this;
        }

        public delegate void ConnectCallback(DbConnection conn, Identity identity, string token);

        public DbConnectionBuilder<DbConnection> OnConnect(ConnectCallback cb)
        {
            conn.AddOnConnect((identity, token) => cb(conn, identity, token));
            return this;
        }

        public DbConnectionBuilder<DbConnection> OnAutomaticReconnect(ConnectCallback cb)
        {
            conn.AddOnAutomaticReconnect((identity, token) => cb(conn, identity, token));
            return this;
        }

        public delegate void ConnectErrorCallback(Exception e);
        public delegate void ConnectErrorWithReconnectCallback(Exception e, NextReconnect? nextReconnect);

        public DbConnectionBuilder<DbConnection> OnConnectError(ConnectErrorCallback cb) =>
            OnConnectError((e, _) => cb(e));

        public DbConnectionBuilder<DbConnection> OnConnectError(ConnectErrorWithReconnectCallback cb)
        {
            conn.AddOnConnectError((e, next) => cb(e, next));
            return this;
        }

        public delegate void DisconnectCallback(DbConnection conn, Exception? e);
        public delegate void DisconnectWithReconnectCallback(DbConnection conn, Exception? e, NextReconnect? nextReconnect);

        public DbConnectionBuilder<DbConnection> OnDisconnect(DisconnectCallback cb) =>
            OnDisconnect((conn, e, _) => cb(conn, e));

        public DbConnectionBuilder<DbConnection> OnDisconnect(DisconnectWithReconnectCallback cb)
        {
            conn.AddOnDisconnect((e, next) => cb(conn, e, next));
            return this;
        }
    }

    public interface IDbConnection
    {
        internal void Connect(string? token, string uri, string addressOrName, Compression compression, bool light, bool? confirmedReads);

        internal void AddOnConnect(Action<Identity, string> cb);
        internal void AddOnAutomaticReconnect(Action<Identity, string> cb);
        internal void AddOnConnectError(Action<Exception, NextReconnect?> cb);
        internal void AddOnDisconnect(Action<Exception?, NextReconnect?> cb);
        internal void ConfigureReconnect(bool enabled, Func<Task<string>>? provider, TimeSpan minDelay, TimeSpan maxDelay);
        internal void ConfigurePings(TimeSpan interval, TimeSpan timeout);
        bool IsReconnecting { get; }
        internal bool AutomaticReconnectEnabled { get; }

        internal QuerySetId? Subscribe(ISubscriptionHandle handle, string[] querySqls);
        internal void Unsubscribe(QuerySetId queryId);
        void FrameTick();
        void Disconnect();

        internal Task<T[]> RemoteQuery<T>(string query) where T : IStructuralReadWrite, new();
        void InternalCallReducer<T>(T args)
            where T : IReducerArgs, new();

        void InternalCallProcedure<TArgs, TReturn>(
            TArgs args,
            ProcedureCallback<TReturn> callback)
            where TArgs : IProcedureArgs, new()
            where TReturn : IStructuralReadWrite, new();
    }

    public abstract class DbConnectionBase<DbConnection, Tables, Reducer> : IDbConnection
        where DbConnection : DbConnectionBase<DbConnection, Tables, Reducer>, new()
        where Tables : RemoteTablesBase
    {
        /// <remarks>
        /// This isn't reset since [RuntimeInitializeOnLoadMethod] methods cannot be in generic types
        /// We assume that the user will reset this if needed; Unity will give an error about this field not being reset.
        /// One way we can get around this in the future is using <see href="https://docs.unity3d.com/6000.5/Documentation/ScriptReference/Unity.Scripting.LifecycleManagement.AutoStaticsCleanupAttribute.html">AutoStaticsCleanup</see>
        /// But that requires Unity 6.5
        /// </remarks>
        internal static bool IsTesting { get; set; } = false;

        public static DbConnectionBuilder<DbConnection> Builder() => new();

        internal event Action<Identity, string>? onConnect;
        private event Action<Identity, string>? onAutomaticReconnect;

        /// <summary>
        /// Called when an exception occurs when sending a message.
        /// </summary>
        [Obsolete]
        public event Action<Exception>? onSendError;

        /// <summary>
        /// Dictionary of subscriptions, keyed by query ID.
        /// </summary>
        private readonly Dictionary<uint, ISubscriptionHandle> subscriptions = new();

        /// <summary>
        /// Allocates query IDs.
        /// </summary>
        private UintAllocator querySetIdAllocator;

        public ConnectionId ConnectionId { get; private set; } = ConnectionId.Random();
        public Identity? Identity { get; private set; }
        private ConnectionId? initialConnectionId;
        // Volatile because Ping() reads it from any thread: once it reads true, it also sees
        // the webSocket that was assigned before the InitialConnection that set it.
        private volatile bool connectionEstablished;

        // Created by StartSocket when Connect is first called.
        internal WebSocket? webSocket;
        private bool connectionClosed;

        // State for automatic reconnect: retries, authentication, socket generations, and subscription replay.
        private bool automaticReconnect;
        private TimeSpan reconnectMinDelay = ReconnectPolicy.DefaultMinDelay;
        private TimeSpan reconnectMaxDelay = ReconnectPolicy.DefaultMaxDelay;
        private Func<Task<string>>? tokenProvider;
        private string? retainedToken;
        private readonly ConnectionId sessionId = ConnectionId.Random();
        private (string Uri, string Database, Compression Compression, bool Light, bool? Confirmed) connectionOptions;
        private bool hasEverConnected;
        private bool preparingReplay;
        private bool forceTokenRefresh;
        private bool usedFreshToken;
        private int reconnectAttempt;
        private double? reconnectAt;
        private Task<string>? tokenTask;
        private volatile int socketGeneration;
        private uint? replayRequestId;
        private HashSet<uint>? replayQueryIds;
        private readonly System.Random reconnectRandom = new();
        private readonly Dictionary<uint, List<string>> subscriptionQueries = new();
        private readonly HashSet<uint> unsubscribeRequested = new();
        private event Action<Exception, NextReconnect?>? onConnectError;
        private event Action<Exception?, NextReconnect?>? onDisconnect;

        internal Func<double> ReconnectClock = () => Stopwatch.GetTimestamp() / (double)Stopwatch.Frequency;
        internal Func<WebSocket> SocketFactory = () => new WebSocket(new WebSocket.ConnectOptions { Protocol = "v2.bsatn.spacetimedb" });

        public abstract Tables Db { get; }

        protected abstract IEventContext ToEventContext(Event<Reducer> Event);
        protected abstract IReducerEventContext ToReducerEventContext(ReducerEvent<Reducer> reducerEvent);
        protected abstract ISubscriptionEventContext MakeSubscriptionEventContext();
        protected abstract IErrorContext ToErrorContext(Exception errorContext);
        protected abstract IProcedureEventContext ToProcedureEventContext(ProcedureEvent procedureEvent);

        private readonly ConcurrentDictionary<uint, TaskCompletionSource<OneOffQueryResult>> waitingOneOffQueries = new();

        private readonly ConcurrentDictionary<uint, PendingReducerCall> pendingReducerCalls = new();

        private sealed class PendingReducerCall
        {
            public Reducer Reducer = default!;
        }

        private readonly ProcedureCallbacks procedureCallbacks = new();

        // Pings: periodic ones on a timer driven by FrameTick, and on-demand ones from Ping().
        private TimeSpan pingInterval = NetworkStatsTracker.DefaultPingInterval;
#if UNITY_WEBGL && !UNITY_EDITOR
        private TimeSpan pingTimeout = NetworkStatsTracker.DefaultPingTimeout;
#endif
        private long nextPingAt;
        // Incremented with Interlocked, as Ping() may run on any thread. The Ping's request ID is
        // this as a uint: Interlocked has no uint overload on .NET Standard 2.1.
        private int lastPingRequestId;
        private readonly ConcurrentDictionary<uint, TaskCompletionSource<PingResult>> pendingPings = new();

        private void FailPendingOperations(Exception error)
        {
            stats.ClearRequestsAwaitingResponse();

            // Network stats describe one socket. Callers have already bumped socketGeneration,
            // so after this reset HandlePong can't record a late Pong from the old socket, and
            // SendPing can't record a Ping, or leave one registered below, for the old socket.
            lock (stats.NetworkTracker)
            {
                stats.NetworkTracker.Reset();
            }
            foreach (var (requestId, _) in pendingPings.ToArray())
            {
                if (pendingPings.TryRemove(requestId, out var pending))
                {
                    pending.TrySetException(new OperationCanceledException("Connection closed before the Pong arrived."));
                }
            }

            foreach (var (requestId, _) in waitingOneOffQueries.ToArray())
            {
                if (waitingOneOffQueries.TryRemove(requestId, out var resultSource))
                {
                    resultSource.TrySetException(error);
                }
            }

            foreach (var entry in pendingReducerCalls.ToArray())
            {
                if (!pendingReducerCalls.TryRemove(entry.Key, out var pending) || !automaticReconnect)
                {
                    continue;
                }
                try
                {
                    var reducerEvent = new ReducerEvent<Reducer>(default, new Status.UnknownResult(default),
                        Identity ?? default, ConnectionId, null, pending.Reducer);
                    Dispatch(ToReducerEventContext(reducerEvent), pending.Reducer);
                }
                catch (Exception e) { Log.Exception(e); }
            }

            try
            {
                var procedureEvent = new ProcedureEvent(
                    default,
                    new ProcedureStatus.InternalError(error.Message),
                    Identity ?? default,
                    ConnectionId,
                    default,
                    0
                );
                var ctx = ToProcedureEventContext(procedureEvent);
                procedureCallbacks.FailAll(ctx, error);
            }
            catch
            {
                // If we cannot construct a procedure context, still avoid retaining stale callbacks.
                procedureCallbacks.Clear();
            }
        }

        private volatile bool isClosing;
#if !(UNITY_WEBGL && !UNITY_EDITOR)
        private readonly Thread networkMessageParseThread;
#endif
        public readonly Stats stats = new();

        protected DbConnectionBase()
        {
#if UNITY_WEBGL && !UNITY_EDITOR
            if (SpacetimeDBNetworkManager._instance != null)
            {
                SpacetimeDBNetworkManager._instance.StartCoroutine(ParseMessages());
            }
#endif

#if !(UNITY_WEBGL && !UNITY_EDITOR)
            // For targets other than webgl we start a thread to parse messages
            networkMessageParseThread = new Thread(ParseMessages);
            networkMessageParseThread.Name = "SpacetimeDB Network Thread";
            networkMessageParseThread.Start();
#endif
        }

        internal struct UnparsedMessage
        {
            /// <summary>
            /// The bytes of the message.
            /// </summary>
            public byte[] bytes;
            public int generation;
            public Action? action;

            /// <summary>
            /// The timestamp the message came off the wire.
            /// </summary>
            public DateTime timestamp;

            /// <summary>
            /// The <see cref="Stopwatch.GetTimestamp"/> reading taken as the message came off the wire.
            /// </summary>
            public long receivedAt;

            /// <summary>
            /// The ID assigned by the message parsing queue tracker.
            /// </summary>
            public uint parseQueueTrackerId;
        }

        internal struct ParsedMessage
        {
            public ServerMessage message;
            public int generation;
            public Action? action;
            public Exception? error;
            public Status? reducerStatus;
            public ParsedDatabaseUpdate dbOps;
            public DateTime receiveTimestamp;
            public uint applyQueueTrackerId;
        }

        private readonly BlockingCollection<UnparsedMessage> _parseQueue =
            new(new ConcurrentQueue<UnparsedMessage>());

        private readonly BlockingCollection<ParsedMessage> _applyQueue =
            new(new ConcurrentQueue<ParsedMessage>());

        internal bool HasMessageToApply => _applyQueue.Count > 0;

        private readonly CancellationTokenSource _parseCancellationTokenSource = new();
        private CancellationToken _parseCancellationToken => _parseCancellationTokenSource.Token;

        private static readonly Status Committed = new Status.Committed(default);

        /// <summary>
        /// Get a description of a message suitable for storing in the tracker metadata.
        /// </summary>
        /// <param name="message"></param>
        /// <returns></returns>
        internal string TrackerMetadataForMessage(ServerMessage message) => message switch
        {
            ServerMessage.TransactionUpdate(var transactionUpdate) => $"type={nameof(ServerMessage.TransactionUpdate)},query_sets={transactionUpdate.QuerySets.Count}",
            ServerMessage.ReducerResult(var reducerResult) => $"type={nameof(ServerMessage.ReducerResult)},request_id={reducerResult.RequestId}",
            _ => $"type={message.GetType().Name}"
        };

#if UNITY_WEBGL && !UNITY_EDITOR
        internal System.Collections.IEnumerator ParseMessages()
#else
        internal void ParseMessages()
#endif
        {
            IEnumerable<(IRemoteTableHandle, TableUpdate)> GetTables(IEnumerable<TableUpdate> updates)
            {
                foreach (var update in updates)
                {
                    var tableName = update.TableName;
                    var table = Db.GetTable(tableName);
                    if (table == null)
                    {
                        Log.Error($"Unknown table name: {tableName}");
                        continue;
                    }
                    yield return (table, update);
                }
            }

            void ParseSubscribeRows(QueryRows queryRows, ParsedDatabaseUpdate dbOps)
            {
                foreach (var tableRows in queryRows.Tables)
                {
                    var table = Db.GetTable(tableRows.Table);
                    if (table == null)
                    {
                        Log.Error($"Unknown table name: {tableRows.Table}");
                        continue;
                    }
                    table.ParseInsertOnly(tableRows.Rows, dbOps);
                }
            }

            void ParseUnsubscribeRows(QueryRows queryRows, ParsedDatabaseUpdate dbOps)
            {
                foreach (var tableRows in queryRows.Tables)
                {
                    var table = Db.GetTable(tableRows.Table);
                    if (table == null)
                    {
                        Log.Error($"Unknown table name: {tableRows.Table}");
                        continue;
                    }
                    table.ParseDeleteOnly(tableRows.Rows, dbOps);
                }
            }

            void ParseTransactionUpdate(TransactionUpdate update, ParsedDatabaseUpdate dbOps)
            {
                foreach (var set in update.QuerySets)
                {
                    foreach (var (table, tableUpdate) in GetTables(set.Tables))
                    {
                        table.Parse(tableUpdate, dbOps);
                    }
                }
            }

            string DecodeReducerError(List<byte> bytes)
            {
                try
                {
                    using var stream = BSATNHelpers.MakePooledListStream(bytes, out var pooledBuffer);
                    try
                    {
                        using var reader = new BinaryReader(stream);
                        return new SpacetimeDB.BSATN.String().Read(reader);
                    }
                    finally
                    {
                        ArrayPool<byte>.Shared.Return(pooledBuffer);
                    }
                }
                catch
                {
                    return $"Reducer returned undecodable BSATN string bytes (len={bytes.Count})";
                }
            }

            while (!isClosing)
            {

#if UNITY_WEBGL && !UNITY_EDITOR
                yield return null;
                while (_parseQueue.Count > 0)
                {
#endif
                try
                {
                    var message = _parseQueue.Take(_parseCancellationToken);
                    if (message.generation != socketGeneration)
                    {
                        continue;
                    }
                    ParsedMessage? parsedMessage;
                    try
                    {
                        parsedMessage = message.action != null
                            ? new ParsedMessage { action = message.action, generation = message.generation }
                            : ParseMessage(message);
                    }
                    catch (Exception e)
                    {
                        parsedMessage = new ParsedMessage { error = e, generation = message.generation };
                    }
                    if (parsedMessage is ParsedMessage parsed)
                    {
                        try
                        {
                            _applyQueue.Add(parsed, _parseCancellationToken);
                        }
                        catch
                        {
                            parsed.dbOps.Release();
                            throw;
                        }
                    }
                }
                catch (OperationCanceledException)
                {
#if UNITY_WEBGL && !UNITY_EDITOR
                    break;
#else
                    return; // Normal shutdown
#endif
                }
                catch (Exception e)
                {
                    Log.Exception(e);
                    _applyQueue.Add(new ParsedMessage { error = e, generation = socketGeneration });
#if UNITY_WEBGL && !UNITY_EDITOR
                    break;
#else
                    return;
#endif
                }
#if UNITY_WEBGL && !UNITY_EDITOR
                }
#endif
            }

            // Returns null for a message that has nothing to apply on the main thread.
            ParsedMessage? ParseMessage(UnparsedMessage unparsed)
            {
                var message = CompressionHelpers.DecompressDecodeMessage(unparsed.bytes);
                if (message is ServerMessage.Pong(var pong))
                {
                    // Pongs are measured by stats.Network, so they're kept out of the request trackers.
                    stats.ParseMessageQueueTracker.RemoveRequestAwaitingResponse(unparsed.parseQueueTrackerId);
                    HandlePong(pong, unparsed.receivedAt, unparsed.generation);
                    return null;
                }
                var trackerMetadata = TrackerMetadataForMessage(message);

                stats.ParseMessageQueueTracker.FinishTrackingRequest(unparsed.parseQueueTrackerId, trackerMetadata);
                var parseStart = DateTime.UtcNow;

                Status? reducerStatus = null;
                var dbOps = ParsedDatabaseUpdate.New();
                try
                {
                    ParseMessageRows(message, unparsed, dbOps, ref reducerStatus);
                }
                catch
                {
                    dbOps.Release();
                    throw;
                }

                stats.ParseMessageTracker.InsertRequest(parseStart, trackerMetadata);
                var applyTracker = stats.ApplyMessageQueueTracker.StartTrackingRequest(trackerMetadata);

                return new ParsedMessage { generation = unparsed.generation, reducerStatus = reducerStatus, message = message, dbOps = dbOps, receiveTimestamp = unparsed.timestamp, applyQueueTrackerId = applyTracker };
            }

            void ParseMessageRows(ServerMessage message, UnparsedMessage unparsed, ParsedDatabaseUpdate dbOps, ref Status? reducerStatus)
            {
                switch (message)
                {
                    case ServerMessage.InitialConnection:
                        break;
                    case ServerMessage.SubscribeApplied(var subscribeApplied):
                        stats.SubscriptionRequestTracker.FinishTrackingRequest(subscribeApplied.RequestId, unparsed.timestamp);
                        ParseSubscribeRows(subscribeApplied.Rows, dbOps);
                        break;
                    case ServerMessage.SubscribeBatchApplied(var batch):
                        stats.SubscriptionRequestTracker.FinishTrackingRequest(batch.RequestId, unparsed.timestamp);
                        foreach (var result in batch.Results)
                        {
                            if (result.Outcome is SubscribeSetOutcome.Applied(var rows))
                            {
                                ParseSubscribeRows(rows, dbOps);
                            }
                        }
                        break;
                    case ServerMessage.UnsubscribeApplied(var unsubscribeApplied):
                        stats.SubscriptionRequestTracker.FinishTrackingRequest(unsubscribeApplied.RequestId, unparsed.timestamp);
                        if (unsubscribeApplied.Rows != null)
                        {
                            ParseUnsubscribeRows(unsubscribeApplied.Rows, dbOps);
                        }
                        break;
                    case ServerMessage.SubscriptionError(var subscriptionError):
                        if (subscriptionError.RequestId.HasValue)
                        {
                            stats.SubscriptionRequestTracker.FinishTrackingRequest(subscriptionError.RequestId.Value, unparsed.timestamp);
                        }
                        break;
                    case ServerMessage.TransactionUpdate(var transactionUpdate):
                        ParseTransactionUpdate(transactionUpdate, dbOps);
                        break;
                    case ServerMessage.OneOffQueryResult(var resp):
                        // Queries do not mutate the client cache and must complete without FrameTick.
                        // Recheck after decoding in case the socket was replaced while parsing.
                        if (!isClosing && unparsed.generation == socketGeneration &&
                            waitingOneOffQueries.TryRemove(resp.RequestId, out var completion))
                        {
                            completion.TrySetResult(resp);
                        }
                        break;
                    case ServerMessage.ReducerResult(var reducerResult):
                        if (!stats.ReducerRequestTracker.FinishTrackingRequest(reducerResult.RequestId, unparsed.timestamp))
                        {
                            Log.Warn($"Failed to finish tracking reducer request: {reducerResult.RequestId}");
                        }

                        reducerStatus = reducerResult.Result switch
                        {
                            ReducerOutcome.Ok => Committed,
                            ReducerOutcome.OkEmpty => Committed,
                            ReducerOutcome.Err(var err) => new Status.Failed(DecodeReducerError(err)),
                            ReducerOutcome.InternalError(var err) => new Status.Failed(err),
                            _ => new Status.Failed("Unknown reducer result"),
                        };

                        if (reducerResult.Result is ReducerOutcome.Ok(var ok))
                        {
                            ParseTransactionUpdate(ok.TransactionUpdate, dbOps);
                        }

                        break;
                    case ServerMessage.ProcedureResult(var procedureResult):
                        if (!stats.ProcedureRequestTracker.FinishTrackingRequest(procedureResult.RequestId, unparsed.timestamp))
                        {
                            Log.Warn($"Failed to finish tracking procedure request: {procedureResult.RequestId}");
                        }

                        break;
                    default:
                        throw new InvalidOperationException();
                }
            }
        }

        public void Disconnect()
        {
            if (isClosing)
            {
                return;
            }
            EndConnection();
            onDisconnect?.Invoke(null, null);
        }

        /// <summary>
        /// Connect to a remote spacetime instance.
        /// </summary>
        /// <param name="uri"> URI of the SpacetimeDB server (ex: https://maincloud.spacetimedb.com)
        /// <param name="addressOrName">The name or address of the database to connect to</param>
        /// <param name="compression">The compression settings to use</param>
        /// <param name="light">Whether or not to request light updates</param>
        /// <param name="confirmedReads">
        /// If set to true, instruct the server to send updates for transactions
        /// only after they are confirmed to be durable.
        ///
        /// What durable means depends on the server configuration. In general,
        /// a transaction is durable when it has been written to disk on one or
        /// more servers.
        ///
        /// If set to false, instruct the server to send updates as soon as
        /// transactions are committed in memory.
        ///
        /// If not set, the server chooses the default.
        /// </param>
        void IDbConnection.Connect(string? token, string uri, string addressOrName, Compression compression, bool light, bool? confirmedReads)
        {
            retainedToken = token;
            uri = uri.Replace("http://", "ws://");
            uri = uri.Replace("https://", "wss://");
            if (!uri.StartsWith("ws://") && !uri.StartsWith("wss://"))
            {
                uri = $"ws://{uri}";
            }
            // Things fail surprisingly if we have a trailing slash, because we later manually append strings
            // like `/foo` and then end up with `//` in the URI.
            uri = uri.TrimEnd('/');

            connectionOptions = (uri, addressOrName, compression, light, confirmedReads);
            preparingReplay = automaticReconnect;
            StartSocket();
        }

        bool IDbConnection.AutomaticReconnectEnabled => automaticReconnect;

        public bool IsReconnecting => automaticReconnect && hasEverConnected && !connectionEstablished && !isClosing;

        void IDbConnection.ConfigureReconnect(bool enabled, Func<Task<string>>? provider, TimeSpan minDelay, TimeSpan maxDelay)
        {
            automaticReconnect = enabled;
            tokenProvider = provider;
            reconnectMinDelay = minDelay;
            reconnectMaxDelay = maxDelay;
        }

        void IDbConnection.ConfigurePings(TimeSpan interval, TimeSpan timeout)
        {
            pingInterval = interval;
#if UNITY_WEBGL && !UNITY_EDITOR
            pingTimeout = timeout;
#endif
        }

        private WebSocket CreateWebSocket()
        {
            var socket = SocketFactory();
            var generation = socketGeneration;
            socket.OnMessage += (bytes, timestamp, receivedAt) => EnqueueMessage(bytes, timestamp, receivedAt, generation);
            socket.OnClose += error => EnqueueSocketAction(() => HandleSocketFailure(error), generation);
            socket.OnConnectError += error => EnqueueSocketAction(() => HandleSocketFailure(error), generation);
            socket.OnSendError += error => EnqueueSocketAction(() =>
            {
                onSendError?.Invoke(error);
                HandleSocketFailure(error);
            }, generation);
            return socket;
        }

        private void EnqueueMessage(byte[] bytes, DateTime timestamp, long receivedAt, int generation)
        {
            if (isClosing || generation != socketGeneration)
            {
                return;
            }
            _parseQueue.Add(new UnparsedMessage
            {
                bytes = bytes,
                timestamp = timestamp,
                receivedAt = receivedAt,
                generation = generation,
                parseQueueTrackerId = stats.ParseMessageQueueTracker.StartTrackingRequest()
            });
        }

        private void EnqueueSocketAction(Action action, int generation)
        {
            if (!isClosing && generation == socketGeneration)
            {
                _parseQueue.Add(new UnparsedMessage { action = action, generation = generation });
            }
        }

        private void StartSocket()
        {
            if (isClosing)
            {
                return;
            }
            connectionClosed = false;
            connectionEstablished = false;
            initialConnectionId = null;
            if (hasEverConnected)
            {
                ConnectionId = ConnectionId.Random();
            }
            socketGeneration++;
            webSocket?.Abort();
            webSocket = CreateWebSocket();
            Log.Info($"SpacetimeDBClient: Connecting to {connectionOptions.Uri} {connectionOptions.Database}");
            if (IsTesting)
            {
                return;
            }
            var socket = webSocket;
            var connectionId = ConnectionId;
            var generation = socketGeneration;
            async Task ConnectSocket()
            {
                try
                {
                    await socket.Connect(retainedToken, connectionOptions.Uri, connectionOptions.Database,
                        connectionId, connectionOptions.Compression, connectionOptions.Light, connectionOptions.Confirmed,
                        automaticReconnect ? sessionId : null);
                }
                catch (Exception error)
                {
                    EnqueueSocketAction(() => HandleSocketFailure(error), generation);
                }
            }
#if UNITY_WEBGL && !UNITY_EDITOR
            _ = ConnectSocket();
#else
            _ = Task.Run(ConnectSocket);
#endif
        }

        private void HandleInitialConnection(InitialConnection initial)
        {
            if (automaticReconnect && (connectionEstablished || initial.ConnectionId != ConnectionId ||
                (Identity is Identity identity && identity != initial.Identity)))
            {
                HandleSocketFailure(new ConnectionProtocolException("Unexpected identity or connection ID in InitialConnection."));
                return;
            }
            if (!automaticReconnect && ((Identity.HasValue && Identity.Value != initial.Identity) ||
                (initialConnectionId.HasValue && initialConnectionId.Value != initial.ConnectionId)))
            {
                Log.Error("Received InitialConnection with an unexpected identity or connection ID.");
                return;
            }
            if (connectionEstablished)
            {
                return;
            }
            var reconnect = hasEverConnected;
            Identity = initial.Identity;
            initialConnectionId = initial.ConnectionId;
            ConnectionId = initial.ConnectionId;
            if (string.IsNullOrEmpty(retainedToken))
            {
                retainedToken = initial.Token;
            }
            hasEverConnected = true;
            connectionEstablished = true;
            reconnectAttempt = 0;
            reconnectAt = null;
            if (pingInterval > TimeSpan.Zero && CanPing)
            {
                SendPeriodicPing();
            }
            try
            {
                var callback = reconnect ? onAutomaticReconnect : onConnect;
                callback?.Invoke(initial.Identity, automaticReconnect ? retainedToken! : initial.Token);
            }
            catch (Exception error)
            {
                Log.Exception(error);
            }
            finally
            {
                onConnect = null;
                if (!isClosing && automaticReconnect)
                {
                    if (reconnect)
                    {
                        ReplaySubscriptions();
                    }
                    else
                    {
                        preparingReplay = false;
                        foreach (var id in subscriptions.Keys.ToArray())
                        {
                            SendSubscription(id, subscriptionQueries[id]);
                        }
                    }
                }
            }
        }

        private void HandleSocketFailure(Exception? error)
        {
            if (isClosing || connectionClosed)
            {
                return;
            }
            var established = connectionEstablished;
            connectionClosed = true;
            connectionEstablished = false;
            socketGeneration++;
            webSocket?.Abort();
            preparingReplay = automaticReconnect;
            replayRequestId = null;
            replayQueryIds = null;
            tokenTask = null;
            var authError = error is WebSocket.ConnectException { StatusCode: 400 or 401 or 403 };
            var terminal = error is ConnectionProtocolException ||
                (authError && (tokenProvider == null || usedFreshToken));
            NextReconnect? next = null;
            if (automaticReconnect && hasEverConnected && !terminal)
            {
                if (authError)
                {
                    forceTokenRefresh = true;
                }
                var sessionBusy = !established && error is WebSocket.CloseException { Code: 4000 };
                if (!sessionBusy)
                {
                    reconnectAttempt = reconnectAttempt == int.MaxValue ? int.MaxValue : reconnectAttempt + 1;
                }
                var delay = ReconnectPolicy.Delay(sessionBusy ? 1 : reconnectAttempt, reconnectRandom.NextDouble(), reconnectMinDelay, reconnectMaxDelay);
                reconnectAt = ReconnectClock() + delay.TotalSeconds;
                next = new NextReconnect(reconnectAttempt, delay);
            }
            else
            {
                EndConnection();
            }
            FailPendingOperations(automaticReconnect ? new UnknownResultException() : new OperationCanceledException("Connection closed."));
            foreach (var id in unsubscribeRequested.ToArray())
            {
                EndSubscription(id);
            }
            if (isClosing && next != null)
            {
                return;
            }
            if (established)
            {
                onDisconnect?.Invoke(error, next);
            }
            else
            {
                onConnectError?.Invoke(error ?? new SpacetimeDBException("Connection closed before InitialConnection."), next);
            }
        }

        private void TickReconnect()
        {
            if (isClosing)
            {
                return;
            }
            if (tokenTask != null)
            {
                if (!tokenTask.IsCompleted)
                {
                    return;
                }
                var completed = tokenTask;
                tokenTask = null;
                try
                {
                    retainedToken = completed.GetAwaiter().GetResult();
                    if (string.IsNullOrEmpty(retainedToken))
                    {
                        throw new InvalidOperationException("Token provider returned an empty token.");
                    }
                    forceTokenRefresh = false;
                    usedFreshToken = true;
                    StartSocket();
                }
                catch (Exception error)
                {
                    connectionClosed = false;
                    HandleSocketFailure(error);
                }
                return;
            }
            if (reconnectAt is not double due || ReconnectClock() < due)
            {
                return;
            }
            reconnectAt = null;
            usedFreshToken = false;
            if (tokenProvider != null && (forceTokenRefresh || ReconnectPolicy.TokenNeedsRefresh(retainedToken, DateTimeOffset.UtcNow)))
            {
                try
                {
                    tokenTask = tokenProvider() ?? Task.FromException<string>(new InvalidOperationException("Token provider returned no task."));
                }
                catch (Exception error)
                {
                    connectionClosed = false;
                    HandleSocketFailure(error);
                }
            }
            else
            {
                StartSocket();
            }
        }

        private void EndConnection()
        {
            isClosing = true;
            connectionClosed = true;
            connectionEstablished = false;
            reconnectAt = null;
            tokenTask = null;
            socketGeneration++;
            webSocket?.Abort();
            _parseCancellationTokenSource.Cancel();
            while (_parseQueue.TryTake(out _)) { }
            while (_applyQueue.TryTake(out var dropped))
            {
                dropped.dbOps.Release();
            }
            FailPendingOperations(automaticReconnect ? new UnknownResultException() : new OperationCanceledException("Connection closed."));
#if UNITY_5_3_OR_NEWER
            SpacetimeDBNetworkManager._instance?.RemoveConnection(this);
#endif
        }

        private void SendSubscription(uint id, List<string> queries)
        {
            webSocket!.Send(new ClientMessage.Subscribe(new Subscribe(
                stats.SubscriptionRequestTracker.StartTrackingRequest(), new QuerySetId(id), queries)));
        }

        private void RemoveSubscription(uint id)
        {
            subscriptions.Remove(id);
            subscriptionQueries.Remove(id);
            unsubscribeRequested.Remove(id);
        }

        private void EndSubscription(uint id)
        {
            if (!subscriptions.TryGetValue(id, out var handle))
            {
                return;
            }
            RemoveSubscription(id);
            try { handle.OnEnded(MakeSubscriptionEventContext()); }
            catch (Exception error) { Log.Exception(error); }
        }

        private void ReplaySubscriptions()
        {
            var entries = subscriptions.Select(entry => (entry.Value, subscriptionQueries[entry.Key])).ToArray();
            subscriptions.Clear();
            subscriptionQueries.Clear();
            var sets = new List<SubscribeSet>();
            foreach (var (handle, queries) in entries)
            {
                var id = querySetIdAllocator.Next();
                handle.RebindQuerySetId(new QuerySetId(id));
                subscriptions[id] = handle;
                subscriptionQueries[id] = queries;
                sets.Add(new SubscribeSet(new QuerySetId(id), queries));
            }
            preparingReplay = false;
            replayRequestId = stats.SubscriptionRequestTracker.StartTrackingRequest();
            replayQueryIds = new HashSet<uint>(subscriptions.Keys);
            if (sets.Count == 0)
            {
                stats.SubscriptionRequestTracker.FinishTrackingRequest(replayRequestId.Value);
                var update = ParsedDatabaseUpdate.New();
                try
                {
                    ApplyReplayBatch(new SubscribeBatchApplied(replayRequestId.Value, new()), update);
                }
                finally
                {
                    update.Release();
                }
                return;
            }
            webSocket!.Send(new ClientMessage.SubscribeBatch(new SubscribeBatch(replayRequestId.Value, sets)));
        }

        private void ApplyReplayBatch(SubscribeBatchApplied batch, ParsedDatabaseUpdate update)
        {
            var ids = new HashSet<uint>(batch.Results.Select(result => result.QuerySetId.Id));
            if (batch.RequestId != replayRequestId || replayQueryIds == null ||
                ids.Count != batch.Results.Count || !ids.SetEquals(replayQueryIds))
            {
                HandleSocketFailure(new ConnectionProtocolException("Unexpected subscription replay response."));
                return;
            }
            replayRequestId = null;
            replayQueryIds = null;
            foreach (var table in Db.AllTables)
            {
                table.AddSnapshotDeletes(update);
            }
            ApplyUpdate(ToEventContext(new Event<Reducer>.SubscribeApplied()), update);
            foreach (var result in batch.Results)
            {
                if (!subscriptions.TryGetValue(result.QuerySetId.Id, out var handle))
                {
                    continue;
                }
                try
                {
                    if (result.Outcome is SubscribeSetOutcome.Error(var message))
                    {
                        RemoveSubscription(result.QuerySetId.Id);
                        handle.OnError(ToErrorContext(new SpacetimeDBException(message)));
                    }
                    else
                    {
                        handle.OnApplied(MakeSubscriptionEventContext());
                    }
                }
                catch (Exception error)
                {
                    Log.Exception(error);
                }
            }
        }

        private void ApplyUpdate(IEventContext eventContext, ParsedDatabaseUpdate dbOps)
        {
            // First trigger OnBeforeDelete
            foreach (var (table, update) in dbOps.Updates)
            {
                table.PreApply(eventContext, update);
            }

            foreach (var (table, update) in dbOps.Updates)
            {
                table.Apply(eventContext, update);
            }

            foreach (var (table, _) in dbOps.Updates)
            {
                table.PostApply(eventContext);
            }
        }

        protected abstract bool Dispatch(IReducerEventContext context, Reducer reducer);

        private void ApplyMessage(ParsedMessage parsed)
        {
            if (parsed.generation != socketGeneration || isClosing)
            {
                return;
            }
            if (parsed.action != null)
            {
                parsed.action();
                return;
            }
            if (parsed.error != null)
            {
                HandleSocketFailure(new ConnectionProtocolException("Could not parse server message.", parsed.error));
                return;
            }
            if (automaticReconnect && !connectionEstablished && parsed.message is not ServerMessage.InitialConnection)
            {
                HandleSocketFailure(new ConnectionProtocolException("Expected InitialConnection."));
                return;
            }
            var message = parsed.message;
            var dbOps = parsed.dbOps;
            var timestamp = parsed.receiveTimestamp;

            stats.ApplyMessageQueueTracker.FinishTrackingRequest(parsed.applyQueueTrackerId);
            var applyStart = DateTime.UtcNow;

            switch (message)
            {
                case ServerMessage.SubscribeBatchApplied(var batch):
                    ApplyReplayBatch(batch, dbOps);
                    break;
                case ServerMessage.SubscribeApplied(var subscribeApplied):
                    {
                        var eventContext = MakeSubscriptionEventContext();
                        var legacyEventContext = ToEventContext(new Event<Reducer>.SubscribeApplied());
                        ApplyUpdate(legacyEventContext, dbOps);
                        if (subscriptions.TryGetValue(subscribeApplied.QuerySetId.Id, out var subscription))
                        {
                            try
                            {
                                subscription.OnApplied(eventContext);
                            }
                            catch (Exception e)
                            {
                                Log.Exception(e);
                            }
                        }
                        else
                        {
                            Log.Warn($"Received SubscribeApplied for unknown query_set_id={subscribeApplied.QuerySetId.Id}");
                        }

                        break;
                    }

                case ServerMessage.SubscriptionError(var subscriptionError):
                    {
                        Log.Warn($"Subscription Error: ${subscriptionError.Error}");

                        // TODO: should I use a more specific exception type here?
                        var exception = new Exception(subscriptionError.Error);
                        var eventContext = ToErrorContext(exception);
                        var legacyEventContext = ToEventContext(new Event<Reducer>.SubscribeError(exception));
                        ApplyUpdate(legacyEventContext, dbOps);
                        if (subscriptions.TryGetValue(subscriptionError.QuerySetId.Id, out var subscription))
                        {
                            try
                            {
                                subscription.OnError(eventContext);
                            }
                            catch (Exception e)
                            {
                                Log.Exception(e);
                            }

                            RemoveSubscription(subscriptionError.QuerySetId.Id);
                        }
                        else
                        {
                            Log.Warn($"Received SubscriptionError for unknown query_set_id={subscriptionError.QuerySetId.Id}");
                        }

                        break;
                    }

                case ServerMessage.UnsubscribeApplied(var unsubscribeApplied):
                    {
                        var eventContext = MakeSubscriptionEventContext();
                        var legacyEventContext = ToEventContext(new Event<Reducer>.UnsubscribeApplied());
                        ApplyUpdate(legacyEventContext, dbOps);
                        if (subscriptions.TryGetValue(unsubscribeApplied.QuerySetId.Id, out var subscription))
                        {
                            try
                            {
                                subscription.OnEnded(eventContext);
                            }
                            catch (Exception e)
                            {
                                Log.Exception(e);
                            }
                        }

                        RemoveSubscription(unsubscribeApplied.QuerySetId.Id);
                    }
                    break;

                case ServerMessage.TransactionUpdate(var transactionUpdate):
                    {
                        var legacyEventContext = ToEventContext(new Event<Reducer>.Transaction());
                        ApplyUpdate(legacyEventContext, dbOps);
                        break;
                    }
                case ServerMessage.ReducerResult(var reducerResult):
                    {
                        if (pendingReducerCalls.TryRemove(reducerResult.RequestId, out var pending))
                        {
                            var reducerEvent = new ReducerEvent<Reducer>(
                                (DateTimeOffset)reducerResult.Timestamp, parsed.reducerStatus!,
                                Identity ?? default, ConnectionId, null, pending.Reducer);
                            var legacyEventContext = ToEventContext(new Event<Reducer>.Reducer(reducerEvent));
                            ApplyUpdate(legacyEventContext, dbOps);
                            var eventContext = ToReducerEventContext(reducerEvent);
                            Dispatch(eventContext, reducerEvent.Reducer);
                        }
                        else
                        {
                            HandleSocketFailure(new ConnectionProtocolException($"Reducer result for unknown request_id {reducerResult.RequestId}."));
                        }
                        break;
                    }
                case ServerMessage.InitialConnection(var initialConnection):
                    HandleInitialConnection(initialConnection);
                    break;

                case ServerMessage.OneOffQueryResult:
                    /* OneOffQuery is async and handles its own responses */
                    break;
                case ServerMessage.ProcedureResult(var procedureResult):
                    var procedureEventContext = ToProcedureEventContext(new ProcedureEvent(
                        procedureResult.Timestamp, procedureResult.Status, Identity ?? default,
                        ConnectionId, procedureResult.TotalHostExecutionDuration, procedureResult.RequestId));
                    if (!procedureCallbacks.TryResolveCallback(procedureEventContext, procedureResult.RequestId, procedureResult))
                    {
                        Log.Warn($"Received ProcedureResult for unknown request ID: {procedureResult.RequestId}");
                    }
                    break;
                default:
                    throw new InvalidOperationException();
            }

            stats.ApplyMessageTracker.InsertRequest(applyStart, TrackerMetadataForMessage(message));
        }

        // Note: this method is called from unit tests.
        internal void OnMessageReceived(byte[] bytes, DateTime timestamp)
        {
            EnqueueMessage(bytes, timestamp, Stopwatch.GetTimestamp(), socketGeneration);
        }

        void IDbConnection.InternalCallReducer<T>(T args)
        {
            if (automaticReconnect && !IsActive)
            {
                throw new InvalidOperationException("Not connected to server.");
            }
            if (webSocket?.IsConnected != true)
            {
                Log.Error("Cannot call reducer, not connected to server!");
                return;
            }

            var requestId = stats.ReducerRequestTracker.StartTrackingRequest(args.ReducerName);
            if (args is not Reducer typedReducer)
            {
                throw new InvalidOperationException(
                    $"Reducer arguments type {typeof(T).FullName} is not assignable to {typeof(Reducer).FullName}."
                );
            }

            var encodedArgs = IStructuralReadWrite.ToBytes(args).ToList();
            var pendingReducer = new PendingReducerCall
            {
                Reducer = typedReducer,
            };
            pendingReducerCalls[requestId] = pendingReducer;
            webSocket.Send(new ClientMessage.CallReducer(new CallReducer(
                requestId,
                0, // v2 parity with Rust SDK: always CallReducerFlags::Default.
                args.ReducerName,
                encodedArgs
            )));
        }

        // TODO: Replace with an internal interface 
        void IDbConnection.InternalCallProcedure<TArgs, TReturn>(
            TArgs args,
            ProcedureCallback<TReturn> callback)
        {
            if (automaticReconnect && !IsActive)
            {
                throw new InvalidOperationException("Not connected to server.");
            }
            if (webSocket?.IsConnected != true)
            {
                Log.Error("Cannot call procedure, not connected to server!");
                return;
            }

            var requestId = stats.ProcedureRequestTracker.StartTrackingRequest(args.ProcedureName);
            procedureCallbacks.RegisterCallback(requestId, callback);

            webSocket.Send(new ClientMessage.CallProcedure(new CallProcedure(
                requestId,
                0,
                args.ProcedureName,
                IStructuralReadWrite.ToBytes(args).ToList()
            )));
        }

        QuerySetId? IDbConnection.Subscribe(ISubscriptionHandle handle, string[] querySqls)
        {
            if (!automaticReconnect && webSocket?.IsConnected != true)
            {
                Log.Error("Cannot subscribe, not connected to server!");
                return null;
            }
            if (isClosing)
            {
                throw new InvalidOperationException("Connection closed.");
            }
            var querySetId = querySetIdAllocator.Next();
            subscriptions[querySetId] = handle;
            // Copy once: callers may mutate their array before the asynchronous send or replay.
            var queries = querySqls.ToList();
            if (automaticReconnect)
            {
                subscriptionQueries[querySetId] = queries;
            }
            if (!automaticReconnect || (IsActive && !preparingReplay))
            {
                SendSubscription(querySetId, queries);
            }
            return new QuerySetId(querySetId);
        }

        /// Usage: SpacetimeDBClientBase.instance.OneOffQuery<Message>("SELECT * FROM table WHERE sender = \"bob\"");
        [Obsolete("This is replaced by ctx.Db.TableName.RemoteQuery(\"WHERE ...\")", false)]
        public Task<T[]> OneOffQuery<T>(string query) where T : IStructuralReadWrite, new() =>
            ((IDbConnection)this).RemoteQuery<T>(query);

        async Task<T[]> IDbConnection.RemoteQuery<T>(string query)
        {
            if (!IsActive)
            {
                var error = "Cannot run one-off query, not connected to server!";
                Log.Error(error);
                throw new InvalidOperationException(error);
            }

            var requestId = stats.OneOffRequestTracker.StartTrackingRequest();
            var resultSource = new TaskCompletionSource<OneOffQueryResult>(TaskCreationOptions.RunContinuationsAsynchronously);
            waitingOneOffQueries[requestId] = resultSource;

            try
            {
                webSocket!.Send(new ClientMessage.OneOffQuery(new OneOffQuery
                {
                    RequestId = requestId,
                    QueryString = query,
                }));
            }
            catch
            {
                waitingOneOffQueries.TryRemove(requestId, out _);
                stats.OneOffRequestTracker.RemoveRequestAwaitingResponse(requestId);
                throw;
            }

            // Keep row decoding off the caller's synchronization context (e.g. Unity's main thread).
            var result = await resultSource.Task.ConfigureAwait(false);

            if (!stats.OneOffRequestTracker.FinishTrackingRequest(requestId))
            {
                Log.Warn($"Failed to finish tracking one off request: {requestId}");
            }

            T[] LogAndThrow(string error)
            {
                error = $"While processing one-off-query `{query}`, request_id {requestId}: {error}";
                Log.Error(error);
                throw new Exception(error);
            }

            if (result.Result is Result<QueryRows, string>.ErrR(var err))
            {
                return LogAndThrow($"Server error: {err}");
            }

            if (result.Result is not Result<QueryRows, string>.OkR(var rows))
            {
                return LogAndThrow("Unexpected one-off query result variant");
            }

            var tables = rows.Tables;
            if (tables.Count != 1)
            {
                return LogAndThrow($"Expected a single table, but got {tables.Count}");
            }

            var resultTable = tables[0];
            var cacheTable = Db.GetTable(resultTable.Table);

            if (cacheTable?.ClientTableType != typeof(T))
            {
                return LogAndThrow($"Mismatched result type, expected {typeof(T)} but got {resultTable.Table}");
            }

            var (resultReader, resultCount) = CompressionHelpers.ParseRowList(resultTable.Rows);
            var output = new T[resultCount];
            for (int i = 0; i < resultCount; i++)
            {
                CompressionHelpers.SeekRow(resultReader, resultTable.Rows, i);
                output[i] = IStructuralReadWrite.Read<T>(resultReader);
            }
            return output;
        }

        public bool IsActive => !connectionClosed && webSocket?.IsConnected == true && (!automaticReconnect || connectionEstablished);

        public void FrameTick()
        {
            webSocket?.Update();
            while (_applyQueue.TryTake(out var parsedMessage))
            {
                try
                {
                    ApplyMessage(parsedMessage);
                }
                finally
                {
                    parsedMessage.dbOps.Release();
                }
            }
            TickPings();
            TickReconnect();
        }

        /// <summary>
        /// Send a single Ping now, and complete with the timings from its Pong.
        ///
        /// Its sample also feeds <c>stats.Network</c>, exactly like the periodic Pings,
        /// and this works even when periodic pinging is disabled with <c>WithPingInterval(TimeSpan.Zero)</c>.
        /// Safe to call from any thread, including that task's continuation.
        ///
        /// Like a one-off query, the task completes on the SDK's message parsing thread, without waiting
        /// for <c>FrameTick()</c>. Its continuations run on the thread pool, or on the caller's
        /// <see cref="SynchronizationContext"/> if the <c>await</c> captured one, as Unity's main thread does.
        /// Since WebGL players have no parsing thread, there the task completes on the main thread,
        /// once a <c>FrameTick()</c> has received the Pong.
        ///
        /// Fails immediately with <see cref="InvalidOperationException"/> if the connection isn't established,
        /// and with <see cref="OperationCanceledException"/> if the connection closes before the Pong arrives.
        /// With periodic pinging disabled, unanswered Pings never close the connection,
        /// so on a silently failed network this waits until the socket closes.
        /// </summary>
        public Task<PingResult> Ping()
        {
            // Unlike the rest of the connection, this may be called from any thread, such as the
            // continuation of an earlier Ping(), while FrameTick replaces the socket on the main thread.
            // Read the generation first: the socket read after it belongs to that generation or a later one,
            // and SendPing rechecks the generation before anything is recorded or sent.
            var generation = socketGeneration;
            if (!CanPing || webSocket is not WebSocket socket)
            {
                return Task.FromException<PingResult>(NotConnectedForPing());
            }
            var requestId = NextPingRequestId();
            // Register before sending, as the Pong is handled on the parse thread.
            var result = new TaskCompletionSource<PingResult>(TaskCreationOptions.RunContinuationsAsynchronously);
            pendingPings[requestId] = result;
            if (!SendPing(socket, requestId, Stopwatch.GetTimestamp(), generation))
            {
                pendingPings.TryRemove(requestId, out _);
                return Task.FromException<PingResult>(NotConnectedForPing());
            }
            return result.Task;
        }

        private static InvalidOperationException NotConnectedForPing() => new("Not connected to server.");

        // Pings may only be sent once InitialConnection has arrived.
        private bool CanPing => connectionEstablished && IsActive;

        private uint NextPingRequestId() => unchecked((uint)Interlocked.Increment(ref lastPingRequestId));

        // Records and sends the Ping, unless the socket of `generation` has since been replaced or closed.
        // Each ClientMessage goes out in its own WebSocket message, so this Ping isn't batched with others.
        private bool SendPing(WebSocket socket, uint requestId, long sentAt, int generation)
        {
            var sentUs = NetworkStatsTracker.Micros(sentAt);
            lock (stats.NetworkTracker)
            {
                // Socket failures bump socketGeneration, then reset the tracker under this lock, then fail
                // every pending Ping. So if the generation is unchanged here, a Ping registered before this
                // check is failed by that reset's caller, and this send time is cleared by the reset.
                if (isClosing || generation != socketGeneration)
                {
                    return false;
                }
                // This is the time the Ping was queued, so PongWait includes time in the send queue.
                // The native socket restamps the Ping as it leaves the queue, and its Pong echoes
                // that later time, which still clears this entry.
                stats.NetworkTracker.RecordPing(sentUs);
            }
            socket.Send(new ClientMessage.Ping(new ClientApi.Ping(requestId, sentUs)));
            return true;
        }

        // Only called from the main thread, which is the only thread that replaces the socket.
        private void SendPeriodicPing()
        {
            var sentAt = Stopwatch.GetTimestamp();
            SendPing(webSocket!, NextPingRequestId(), sentAt, socketGeneration);
            nextPingAt = sentAt + (long)(pingInterval.TotalSeconds * Stopwatch.Frequency);
        }

        private void TickPings()
        {
            if (pingInterval <= TimeSpan.Zero || !CanPing || Stopwatch.GetTimestamp() < nextPingAt)
            {
                return;
            }
#if UNITY_WEBGL && !UNITY_EDITOR
            // The browser's WebSocket has no dead-connection check of its own. A silently failed network
            // leaves it open with nothing arriving, so the only sign is Pings going unanswered.
            bool unresponsive;
            double waitedUs;
            lock (stats.NetworkTracker)
            {
                var nowUs = NetworkStatsTracker.Micros(Stopwatch.GetTimestamp());
                unresponsive = stats.NetworkTracker.IsUnresponsive(nowUs, pingTimeout.TotalMilliseconds * 1000);
                waitedUs = stats.NetworkTracker.PongWaitUs(nowUs);
            }
            if (unresponsive)
            {
                var waitedMs = Math.Round(waitedUs / 1000);
                Log.Warn($"No Pong for {waitedMs} ms; closing the connection.");
                HandleSocketFailure(new SpacetimeDBException($"Connection unresponsive: no Pong for {waitedMs} ms."));
                return;
            }
#endif
            SendPeriodicPing();
        }

        // Called on the parse thread, so that Ping() completes without waiting for FrameTick.
        private void HandlePong(Pong pong, long receivedAt, int generation)
        {
            var nowUs = NetworkStatsTracker.Micros(receivedAt);
            double rttUs;
            lock (stats.NetworkTracker)
            {
                // FailPendingOperations resets the stats under this lock after socketGeneration changes,
                // so checking it here keeps a Pong from a replaced socket out of its successor's stats.
                if (isClosing || generation != socketGeneration)
                {
                    return;
                }
                rttUs = stats.NetworkTracker.RecordPong(nowUs, pong.ClientSendTime,
                    pong.ServerReceiveTime.MicrosecondsSinceUnixEpoch, pong.ServerHoldDuration.Microseconds);
            }
            if (pendingPings.TryRemove(pong.RequestId, out var result))
            {
                var roundTrip = NetworkStatsTracker.ToTimeSpan(Math.Max(0, (double)nowUs - pong.ClientSendTime));
                var serverHold = NetworkStatsTracker.ToTimeSpan(pong.ServerHoldDuration.Microseconds);
                // The send time is the one the Pong echoes, stamped as the Ping left the send queue,
                // so that SentAt agrees with RoundTrip. Rtt is the tracker's own sample, so that it
                // always matches stats.Network's RttLatest.
                result.TrySetResult(new PingResult(NetworkStatsTracker.ToTimeSpan(rttUs), roundTrip, serverHold,
                    pong.ServerReceiveTime, NetworkStatsTracker.StopwatchTimestamp(pong.ClientSendTime), receivedAt));
            }
        }

        void IDbConnection.Unsubscribe(QuerySetId queryId)
        {
            if (!subscriptions.ContainsKey(queryId.Id))
            {
                Log.Warn($"Unsubscribing from a subscription that the DbConnection does not know about, with QuerySetId {queryId.Id}");
            }

            unsubscribeRequested.Add(queryId.Id);
            if (automaticReconnect && (!IsActive || preparingReplay))
            {
                EndSubscription(queryId.Id);
                return;
            }
            var requestId = stats.SubscriptionRequestTracker.StartTrackingRequest();

            webSocket?.Send(new ClientMessage.Unsubscribe(new()
            {
                RequestId = requestId,
                QuerySetId = queryId,
                Flags = UnsubscribeFlags.SendDroppedRows,
            }));

        }

        void IDbConnection.AddOnConnect(Action<Identity, string> cb) => onConnect += cb;

        void IDbConnection.AddOnAutomaticReconnect(Action<Identity, string> cb) => onAutomaticReconnect += cb;

        void IDbConnection.AddOnConnectError(Action<Exception, NextReconnect?> cb) => onConnectError += cb;

        void IDbConnection.AddOnDisconnect(Action<Exception?, NextReconnect?> cb) => onDisconnect += cb;
    }

    /// <summary>
    /// Represents the result of parsing a database update message from SpacetimeDB.
    /// Contains updates for all tables affected by the update, with each entry mapping a table handle
    /// to its respective set of row changes (by primary key or row instance).
    ///
    /// Note: Due to C#'s struct constructor limitations, you must use <see cref="ParsedDatabaseUpdate.New"/>
    /// to create new instances.
    /// Do not use the default constructor, as it will not initialize the Updates dictionary.
    /// </summary>
    internal struct ParsedDatabaseUpdate
    {
        // Map: table handles -> (primary key -> IStructuralReadWrite).
        // If a particular table has no primary key, the "primary key" is just the row itself.
        // This is valid because any [SpacetimeDB.Type] automatically has a correct Equals and HashSet implementation.
        public Dictionary<IRemoteTableHandle, IParsedTableUpdate> Updates;

        // Can't override the default constructor. Make sure you use this one!
        public static ParsedDatabaseUpdate New()
        {
            ParsedDatabaseUpdate result;
            result.Updates = new();
            return result;
        }

        /// <summary>
        /// Returns the <see cref="IParsedTableUpdate"/> for the specified table.
        /// If no update exists for the table, a new one is allocated and added to the Updates dictionary.
        /// </summary>
        public IParsedTableUpdate UpdateForTable(IRemoteTableHandle table)
        {
            if (!Updates.TryGetValue(table, out var delta))
            {
                delta = table.MakeParsedTableUpdate();
                Updates[table] = delta;
            }

            return delta;
        }

        /// <summary>
        /// Give each table update back to its table. Call this once the update has been applied,
        /// or when it's dropped without being applied. Releasing twice does nothing.
        /// </summary>
        public void Release()
        {
            if (Updates == null)
            {
                return;
            }
            foreach (var (table, update) in Updates)
            {
                table.ReleaseParsedTableUpdate(update);
            }
            Updates.Clear();
        }
    }

    internal struct UintAllocator
    {
        private uint lastAllocated;

        /// <summary>
        /// Allocate a new ID in a thread-unsafe way.
        /// </summary>
        /// <returns>A previously-unused ID.</returns>
        public uint Next()
        {
            lastAllocated++;
            return lastAllocated;
        }
    }
}
