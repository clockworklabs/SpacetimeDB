import type { ChatRequest, ChatStream } from './ai.ts';
import * as stream from 'spacetime:sys@2.3';
import {
  decodeResponse,
  enableStreaming,
  encodeRequest,
  streamingResponse,
} from './http_internal.ts';

declare module './http_internal.ts' {
  interface HttpClient {
    /** Read chunks outside transactions with one timeout for the entire response. */
    readonly fetchStreaming: import('./http_internal.ts').FetchStreaming;
  }
}

declare module './ai.ts' {
  interface Ai {
    chatStream(request: ChatRequest): ChatStream;
  }
}

// Only modules that opt in should require the streaming ABI.
enableStreaming((url, init) => {
  const uri = String(url);
  const [headers, id] = stream.procedure_http_stream_open(
    ...encodeRequest(uri, init)
  );
  return streamingResponse(
    decodeResponse(headers, uri),
    () => stream.procedure_http_stream_read(id),
    () => stream.procedure_http_stream_close(id)
  );
});
