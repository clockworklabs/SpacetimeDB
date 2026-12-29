namespace SpacetimeDB.Internal;

using System.Runtime.InteropServices;
using System.Runtime.InteropServices.Marshalling;
// .NET 8 has no WasmImportLinkageAttribute, so declare a stand-in there.
#if NET10_0_OR_GREATER
using WasmImportLinkageAttribute = System.Runtime.InteropServices.WasmImportLinkageAttribute;
#else
[AttributeUsage(AttributeTargets.Method, AllowMultiple = false)]
file sealed class WasmImportLinkageAttribute : Attribute { }
#endif

// This type is outside of the hidden `FFI` class because for now we need to do some public
// forwarding in the codegen for `__describe_module__` and `__call_reducer__` exports which both
// use this type.
[StructLayout(LayoutKind.Sequential)]
public readonly record struct BytesSource(uint Handle)
{
    public static readonly BytesSource INVALID = new(0);
}

// This type is outside of the hidden `FFI` class because for now we need to do some public
// forwarding in the codegen for `__describe_module__` and `__call_reducer__` exports which both
// use this type.
[StructLayout(LayoutKind.Sequential)]
public readonly record struct BytesSink(uint Handle) { }

public enum Errno : short
{
    EXHAUSTED = -1,
    OK = 0,
    HOST_CALL_FAILURE = 1,
    NOT_IN_TRANSACTION = 2,
    BSATN_DECODE_ERROR = 3,
    NO_SUCH_TABLE = 4,
    NO_SUCH_INDEX = 5,
    NO_SUCH_ITER = 6,
    NO_SUCH_CONSOLE_TIMER = 7,
    NO_SUCH_BYTES = 8,
    NO_SPACE = 9,
    BUFFER_TOO_SMALL = 11,
    UNIQUE_ALREADY_EXISTS = 12,
    SCHEDULE_AT_DELAY_TOO_LONG = 13,
    INDEX_NOT_UNIQUE = 14,
    NO_SUCH_ROW = 15,
    AUTO_INC_OVERFLOW = 16,
    WOULD_BLOCK_TRANSACTION = 17,
    TRANSACTION_NOT_ANONYMOUS = 18,
    TRANSACTION_IS_READ_ONLY = 19,
    TRANSACTION_IS_MUT = 20,
    HTTP_ERROR = 21,
}

internal static class ErrnoExtensions
{
    public static void Check(this Errno status) => FFI.ErrnoHelpers.ThrowIfError(status);
}

#pragma warning disable IDE1006 // Naming Styles - Not applicable to FFI stuff.
internal static partial class FFI
{
    // For now this must match the name of the `.c` file (`bindings.c`).
    // In the future C# will allow to specify Wasm import namespace in
    // `LibraryImport` directly.
    const string StdbNamespace10_0 =
#if NET10_0_OR_GREATER
        "spacetime_10.0"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_1 =
#if NET10_0_OR_GREATER
        "spacetime_10.1"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_2 =
#if NET10_0_OR_GREATER
        "spacetime_10.2"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_3 =
#if NET10_0_OR_GREATER
        "spacetime_10.3"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_4 =
#if NET10_0_OR_GREATER
        "spacetime_10.4"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_5 =
#if NET10_0_OR_GREATER
        "spacetime_10.5"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_6 =
#if NET10_0_OR_GREATER
        "spacetime_10.6"
#else
        "bindings"
#endif
    ;

    const string StdbNamespace10_8 =
#if NET10_0_OR_GREATER
        "spacetime_10.8"
#else
        "bindings"
#endif
    ;

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_8)]
    public static partial Errno procedure_http_stream_open(
        ReadOnlySpan<byte> request,
        int request_len,
        ReadOnlySpan<byte> body,
        int body_len,
        out BytesSourcePair result
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_8)]
    public static partial Errno procedure_http_stream_read(uint id, out BytesSource chunk);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_8)]
    public static partial void procedure_http_stream_close(uint id);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_6)]
    public static unsafe partial CheckedStatus env_get(
        byte* key,
        uint keyLen,
        out BytesSource source
    );

    [NativeMarshalling(typeof(Marshaller))]
    public struct CheckedStatus
    {
        // This custom marshaller takes care of checking the status code
        // returned from the host and throwing an exception if it's not 0.
        // The only reason it doesn't return `void` is because the C# compiler
        // doesn't treat `void` as a real type and doesn't allow it to be returned
        // from custom marshallers, so we resort to an empty struct instead.
        [CustomMarshaller(
            typeof(CheckedStatus),
            MarshalMode.ManagedToUnmanagedOut,
            typeof(Marshaller)
        )]
        internal static class Marshaller
        {
            public static CheckedStatus ConvertToManaged(Errno status)
            {
                ErrnoHelpers.ThrowIfError(status);
                return default;
            }
        }
    }

    internal static class ErrnoHelpers
    {
        public static void ThrowIfError(Errno status)
        {
            if (status == Errno.OK)
            {
                return;
            }

            throw ToException(status);
        }

        public static Exception ToException(Errno status) =>
            status switch
            {
                Errno.NOT_IN_TRANSACTION => new NotInTransactionException(),
                Errno.BSATN_DECODE_ERROR => new BsatnDecodeException(),
                Errno.NO_SUCH_TABLE => new NoSuchTableException(),
                Errno.NO_SUCH_INDEX => new NoSuchIndexException(),
                Errno.NO_SUCH_ITER => new NoSuchIterException(),
                Errno.NO_SUCH_CONSOLE_TIMER => new NoSuchLogStopwatch(),
                Errno.NO_SUCH_BYTES => new NoSuchBytesException(),
                Errno.NO_SPACE => new NoSpaceException(),
                Errno.BUFFER_TOO_SMALL => new BufferTooSmallException(),
                Errno.UNIQUE_ALREADY_EXISTS => new UniqueConstraintViolationException(),
                Errno.INDEX_NOT_UNIQUE => new IndexNotUniqueException(),
                Errno.NO_SUCH_ROW => new NoSuchRowException(),
                Errno.AUTO_INC_OVERFLOW => new AutoIncOverflowException(),
                Errno.WOULD_BLOCK_TRANSACTION => new TransactionWouldBlockException(),
                Errno.TRANSACTION_NOT_ANONYMOUS => new TransactionNotAnonymousException(),
                Errno.TRANSACTION_IS_READ_ONLY => new TransactionIsReadOnlyException(),
                Errno.TRANSACTION_IS_MUT => new TransactionIsMutableException(),
                Errno.HTTP_ERROR => new HttpException(),
                _ => new UnknownException(status),
            };
    }

    [StructLayout(LayoutKind.Sequential)]
    public readonly struct TableId
    {
        private readonly uint table_id;
    }

    [StructLayout(LayoutKind.Sequential)]
    public readonly struct IndexId
    {
        private readonly uint index_id;
    }

    [StructLayout(LayoutKind.Sequential)]
    public readonly struct ColId(ushort col_id)
    {
        private readonly ushort col_id = col_id;

        public static explicit operator ushort(ColId col_id) => col_id.col_id;
    }

    [StructLayout(LayoutKind.Sequential)]
    public readonly struct IndexType
    {
        private readonly byte index_type;
    }

    [StructLayout(LayoutKind.Sequential)]
    public readonly record struct RowIter(uint Handle)
    {
        public static readonly RowIter INVALID = new(0);
    }

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus table_id_from_name(
        ReadOnlySpan<byte> name,
        int name_len,
        out TableId out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus index_id_from_name(
        ReadOnlySpan<byte> name,
        int name_len,
        out IndexId out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_table_row_count(TableId table_id, out ulong out_);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_table_scan_bsatn(
        TableId table_id,
        out RowIter out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_4)]
    public static partial CheckedStatus datastore_index_scan_point_bsatn(
        IndexId index_id,
        ReadOnlySpan<byte> point,
        int point_len,
        out RowIter out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_4)]
    public static partial CheckedStatus datastore_delete_by_index_scan_point_bsatn(
        IndexId index_id,
        ReadOnlySpan<byte> point,
        int point_len,
        out uint out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_index_scan_range_bsatn(
        IndexId index_id,
        ReadOnlySpan<byte> prefix,
        int prefix_len,
        ColId prefix_elems,
        ReadOnlySpan<byte> rstart,
        int rstart_len,
        ReadOnlySpan<byte> rend,
        int rend_len,
        out RowIter out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial Errno row_iter_bsatn_advance(
        RowIter iter_handle,
        Span<byte> buffer,
        ref int buffer_len
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus row_iter_bsatn_close(RowIter iter_handle);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_insert_bsatn(
        TableId table_id,
        Span<byte> row,
        ref int row_len
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_update_bsatn(
        TableId table_id,
        IndexId index_id,
        Span<byte> row,
        ref int row_len
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_delete_by_index_scan_range_bsatn(
        IndexId index_id,
        ReadOnlySpan<byte> prefix,
        int prefix_len,
        ColId prefix_elems,
        ReadOnlySpan<byte> rstart,
        int rstart_len,
        ReadOnlySpan<byte> rend,
        int rend_len,
        out uint out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus datastore_delete_all_by_eq_bsatn(
        TableId table_id,
        ReadOnlySpan<byte> relation,
        int relation_len,
        out uint out_
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_5)]
    public static partial CheckedStatus datastore_clear(TableId table_id, out ulong out_);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial Errno bytes_source_read(
        BytesSource source,
        Span<byte> buffer,
        ref int buffer_len
    );

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus bytes_sink_write(
        BytesSink sink,
        ReadOnlySpan<byte> buffer,
        ref int buffer_len
    );

    public enum LogLevel : byte
    {
        Error = 0,
        Warn = 1,
        Info = 2,
        Debug = 3,
        Trace = 4,
        Panic = 5,
    }

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial void console_log(
        LogLevel level,
        ReadOnlySpan<byte> target,
        int target_len,
        ReadOnlySpan<byte> filename,
        int filename_len,
        uint line_number,
        ReadOnlySpan<byte> message,
        int message_len
    );

    [NativeMarshalling(typeof(ConsoleTimerIdMarshaller))]
    [StructLayout(LayoutKind.Sequential)]
    public readonly struct ConsoleTimerId
    {
        private readonly uint timer_id;

        private ConsoleTimerId(uint id)
        {
            timer_id = id;
        }

        //LayoutKind.Sequential is apparently not enough for this struct to be returnable in PInvoke, so we need a custom marshaller unfortunately
        [CustomMarshaller(
            typeof(ConsoleTimerId),
            MarshalMode.Default,
            typeof(ConsoleTimerIdMarshaller)
        )]
        internal static class ConsoleTimerIdMarshaller
        {
            public static ConsoleTimerId ConvertToManaged(uint id) => new(id);

            public static uint ConvertToUnmanaged(ConsoleTimerId id) => id.timer_id;
        }
    }

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial ConsoleTimerId console_timer_start(ReadOnlySpan<byte> name, int name_len);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial CheckedStatus console_timer_end(ConsoleTimerId stopwatch_id);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_0)]
    public static partial void volatile_nonatomic_schedule_immediate(
        ReadOnlySpan<byte> name,
        int name_len,
        ReadOnlySpan<byte> args,
        int args_len
    );

    // Note #1: our Identity type has the same layout as a fixed-size 32-byte little-endian buffer,
    // so instead of working around C#'s lack of fixed-size arrays, we just accept the pointer to
    // the Identity itself. In this regard it's different from Rust declaration, but is still
    // functionally the same.
    // Note #2: we can't use `LibraryImport` here due to https://github.com/dotnet/runtime/issues/98616
    // which prevents source-generated PInvokes from working with types from other assemblies, and
    // `Identity` lives in another assembly (`BSATN.Runtime`). Luckily, `DllImport` is enough here.
#pragma warning disable SYSLIB1054 // Suppress "Use 'LibraryImportAttribute' instead of 'DllImportAttribute'" warning.
    [WasmImportLinkage]
    [DllImport(StdbNamespace10_0)]
    public static extern void identity(out Identity dest);
#pragma warning restore SYSLIB1054

    [WasmImportLinkage]
    [DllImport(StdbNamespace10_1)]
    public static extern Errno bytes_source_remaining_length(BytesSource source, ref uint len);

    [WasmImportLinkage]
    [DllImport(StdbNamespace10_2)]
    public static extern Errno get_jwt(ref ConnectionId connectionId, out BytesSource source);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_3, EntryPoint = "procedure_start_mut_tx")]
    public static partial Errno procedure_start_mut_tx(out long micros);

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_3, EntryPoint = "procedure_commit_mut_tx")]
    public static partial Errno procedure_commit_mut_tx();

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_3, EntryPoint = "procedure_abort_mut_tx")]
    public static partial Errno procedure_abort_mut_tx();

    [StructLayout(LayoutKind.Sequential)]
    public readonly struct BytesSourcePair
    {
        public readonly BytesSource A;
        public readonly BytesSource B;
    }

    [WasmImportLinkage]
    [LibraryImport(StdbNamespace10_3, EntryPoint = "procedure_http_request")]
    public static partial Errno procedure_http_request(
        ReadOnlySpan<byte> request,
        int request_len,
        ReadOnlySpan<byte> body,
        int body_len,
        out BytesSourcePair out_
    );
}
