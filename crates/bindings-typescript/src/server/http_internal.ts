import BinaryReader from '../lib/binary_reader.ts';
import BinaryWriter from '../lib/binary_writer.ts';
import status from 'statuses';
import * as stream from 'spacetime:sys@2.3';
import { HttpRequest, HttpResponse } from '../lib/autogen/types.ts';
import type { TimeDuration } from '../lib/time_duration.ts';
import { bsatnBaseSize } from '../lib/util.ts';
import {
  type BodyInit,
  type HeadersInit,
  deserializeHeaders,
  Headers,
  makeResponse,
  serializeHeaders,
  serializeMethod,
  SyncResponse,
} from './http_shared.ts';
import { sys } from './runtime.ts';

export { Headers };

const { freeze } = Object;

export interface RequestOptions {
  /** A BodyInit object or null to set request's body. */
  body?: BodyInit | null;
  /** A Headers object, an object literal, or an array of two-item arrays to set request's headers. */
  headers?: HeadersInit;
  /** A string to set request's method. */
  method?: string;
  /** A duration, after which the request will timeout */
  timeout?: TimeDuration;
  // /** A string indicating whether request follows redirects, results in an error upon encountering a redirect, or returns the redirect (in an opaque fashion). Sets request's redirect. */
  // redirect?: RequestRedirect;
}

export interface HttpClient {
  fetch(url: URL | string, init?: RequestOptions): SyncResponse;
  /** Wait for headers, then read chunks outside transactions. The timeout covers the whole response. */
  fetchStreaming(url: URL | string, init?: RequestOptions): StreamingResponse;
}

const requestBaseSize = bsatnBaseSize({ types: [] }, HttpRequest.algebraicType);

function encodeRequest(uri: string, init: RequestOptions = {}) {
  const method = serializeMethod(init.method);
  const headers = serializeHeaders(new Headers(init.headers as any));
  const request: HttpRequest = freeze({
    method,
    headers,
    timeout: init.timeout,
    uri,
    version: { tag: 'Http11' } as const,
  });
  const requestBuf = new BinaryWriter(requestBaseSize);
  HttpRequest.serialize(requestBuf, request);
  const body =
    init.body == null
      ? new Uint8Array()
      : typeof init.body === 'string'
        ? init.body
        : new Uint8Array<ArrayBuffer>(init.body as any);
  return [requestBuf.getBuffer(), body] as const;
}

function decodeResponse(responseBuf: Uint8Array, uri: string) {
  const response = HttpResponse.deserialize(new BinaryReader(responseBuf));
  return {
    type: 'basic' as const,
    url: uri,
    status: response.code,
    // `status(code)` throws for codes it doesn't know, like Cloudflare's 530.
    statusText: status.message[response.code] ?? '',
    headers: deserializeHeaders(response.headers),
    aborted: false,
    version: response.version,
  };
}

function fetch(url: URL | string, init?: RequestOptions) {
  const uri = String(url);
  const [headers, body] = sys.procedure_http_request(
    ...encodeRequest(uri, init)
  );
  return SyncResponse[makeResponse](body, decodeResponse(headers, uri));
}

/** A single pass over the response bytes. A chunk can split a UTF-8 character. */
export interface StreamingResponse extends Iterable<Uint8Array> {
  readonly status: number;
  readonly statusText: string;
  readonly headers: Headers;
  readonly ok: boolean;
  /** Release the response if you stop before starting the loop. Breaking out closes it automatically. */
  close(): void;
}

export function streamingResponse(
  {
    status,
    statusText,
    headers,
  }: Pick<StreamingResponse, 'status' | 'statusText' | 'headers'>,
  read: () => Uint8Array | null,
  release: () => void
): StreamingResponse {
  let closed = false;
  function close() {
    if (!closed) {
      closed = true;
      release();
    }
  }
  return freeze({
    status,
    statusText,
    headers,
    ok: status >= 200 && status < 300,
    close,
    *[Symbol.iterator]() {
      try {
        while (!closed) {
          const chunk = read();
          if (chunk === null) {
            closed = true;
            return;
          }
          yield chunk;
        }
      } finally {
        close();
      }
    },
  });
}

function fetchStreaming(
  url: URL | string,
  init?: RequestOptions
): StreamingResponse {
  const uri = String(url);
  const [headers, id] = stream.procedure_http_stream_open(
    ...encodeRequest(uri, init)
  );
  return streamingResponse(
    decodeResponse(headers, uri),
    () => stream.procedure_http_stream_read(id),
    () => stream.procedure_http_stream_close(id)
  );
}

freeze(fetch);
freeze(fetchStreaming);

export const httpClient: HttpClient = freeze({ fetch, fetchStreaming });
