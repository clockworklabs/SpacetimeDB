declare module 'spacetime:sys@2.0' {
  export type u8 = number;
  export type u16 = number;
  export type u32 = number;
  export type u64 = bigint;
  export type u128 = bigint;
  export type u256 = bigint;

  export const moduleHooks: unique symbol;

  interface ModuleDefaultExport {
    [moduleHooks](exports: object): ModuleHooks;
  }

  export interface ModuleHooks {
    __describe_module__(): Uint8Array;

    __get_error_constructor__(code: number): new (msg: string) => Error;
    __sender_error_class__: new (msg: string) => Error;

    __call_reducer__(
      reducerId: u32,
      sender: u256,
      connId: u128,
      timestamp: bigint,
      argsBuf: DataView
    ): void;

    __call_view__(id: u32, sender: u256, args: Uint8Array): Uint8Array | object;

    __call_view_anon__(id: u32, args: Uint8Array): Uint8Array | object;

    __call_procedure__(
      id: u32,
      sender: u256,
      connection_id: u128,
      timestamp: bigint,
      args: Uint8Array
    ): Uint8Array;

    __call_http_handler__(
      id: u32,
      timestamp: bigint,
      request: Uint8Array,
      body: Uint8Array,
      sender: u256,
      senderJwt: Uint8Array
    ): [response: Uint8Array, body: Uint8Array];
  }

  export function register_hooks(hooks: ModuleHooks);

  export function table_id_from_name(name: string): u32;
  export function index_id_from_name(name: string): u32;
  export function datastore_table_row_count(table_id: u32): u64;
  export function datastore_table_scan_bsatn(table_id: u32): u32;
  export function datastore_index_scan_range_bsatn(
    index_id: u32,
    buf: ArrayBuffer,
    prefix_len: u32,
    prefix_elems: u16,
    rstart_len: u32,
    rend_len: u32
  ): u32;
  export function row_iter_bsatn_advance(iter: u32, buffer: ArrayBuffer): u32;
  export function row_iter_bsatn_close(iter: u32): void;
  export function datastore_insert_bsatn(
    table_id: u32,
    row: ArrayBuffer,
    row_len: u32
  ): u32;
  export function datastore_update_bsatn(
    table_id: u32,
    index_id: u32,
    row: ArrayBuffer,
    row_len: u32
  ): u32;
  export function datastore_delete_by_index_scan_range_bsatn(
    index_id: u32,
    buf: ArrayBuffer,
    prefix_len: u32,
    prefix_elems: u16,
    rstart_len: u32,
    rend_len: u32
  ): u32;
  export function datastore_delete_all_by_eq_bsatn(
    table_id: u32,
    relation: ArrayBuffer,
    relation_len: u32
  ): u32;
  export function volatile_nonatomic_schedule_immediate(
    reducer_name: string,
    args: Uint8Array
  ): void;
  export function console_log(level: u8, message: string): void;
  export function console_timer_start(name: string): u32;
  export function console_timer_end(span_id: u32): void;
  export function identity(): u256;
  export function get_jwt_payload(connection_id: u128): Uint8Array;

  export function procedure_http_request(
    request: Uint8Array,
    body: Uint8Array | string
  ): [response: Uint8Array, body: Uint8Array];

  export function procedure_start_mut_tx(): bigint;

  export function procedure_commit_mut_tx();

  export function procedure_abort_mut_tx();

  export function datastore_index_scan_point_bsatn(
    index_id: u32,
    point: ArrayBuffer,
    point_len: u32
  ): u32;

  export function datastore_delete_by_index_scan_point_bsatn(
    index_id: u32,
    point: ArrayBuffer,
    point_len: u32
  ): u32;
}

declare module 'spacetime:sys@2.1' {
  import type { u32, u64 } from 'spacetime:sys@2.0';
  export function datastore_clear(table_id: u32): u64;
}

declare module 'spacetime:sys@2.2' {
  /** Null means missing; an empty string is a present value. */
  export function env_get(key: string): string | null;
}

declare module 'spacetime:sys@2.3' {
  export function procedure_http_stream_open(
    request: Uint8Array,
    body: Uint8Array | string
  ): [headers: Uint8Array, id: number];
  export function procedure_http_stream_read(id: number): Uint8Array | null;
  export function procedure_http_stream_close(id: number): void;
}
