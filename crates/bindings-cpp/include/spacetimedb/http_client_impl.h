#ifndef SPACETIMEDB_HTTP_CLIENT_IMPL_H
#define SPACETIMEDB_HTTP_CLIENT_IMPL_H

#pragma once

#include "spacetimedb/http_wire.h"
#include "spacetimedb/http_convert.h"
#include "spacetimedb/abi/abi.h"
#include "spacetimedb/bsatn/bsatn.h"
#include "spacetimedb/internal/runtime_registration.h"

namespace SpacetimeDB {

inline std::string http_error(Status status, BytesSource source) {
    if (status.inner == 21) {
        auto bytes = Internal::ConsumeBytes(source);
        bsatn::Reader reader(bytes.data(), bytes.size());
        return bsatn::deserialize<std::string>(reader);
    }
    if (status.inner == 17) {
        return "HTTP requests are blocked inside transactions. Call HTTP before with_tx() or try_with_tx().";
    }
    return "HTTP request failed with status code: " + std::to_string(status.inner);
}

template <typename Response>
inline Outcome<Response> open_http(const HttpRequest& request) {
    bsatn::Writer writer;
    bsatn::serialize(writer, convert::to_wire(request));
    auto request_bytes = writer.take_buffer();
    const auto& body_bytes = request.body.bytes;

    // The host ABI requires a non-null, in-bounds body pointer even when body_len == 0.
    static const uint8_t empty_sentinel = 0;
    const uint8_t* body_ptr = body_bytes.empty() ? &empty_sentinel : body_bytes.data();
    
    BytesSource out[2] = {BytesSource{0}, BytesSource{0}};
    constexpr auto open = std::is_same_v<Response, HttpStream> ? procedure_http_stream_open : procedure_http_request;
    Status status = open(
        request_bytes.data(), request_bytes.size(),
        body_ptr, body_bytes.size(),
        out
    );
    
    if (status.inner != 0) return Err<Response>(http_error(status, out[0]));
    auto bytes = Internal::ConsumeBytes(out[0]);
    bsatn::Reader reader(bytes.data(), bytes.size());
    auto response = convert::from_wire(bsatn::deserialize<wire::HttpResponse>(reader));
    if constexpr (std::is_same_v<Response, HttpStream>) {
        return Ok(HttpStream(std::move(response), out[1].inner));
    } else {
        response.body = HttpBody{Internal::ConsumeBytes(out[1])};
        return Ok(std::move(response));
    }
}

inline Outcome<HttpResponse> HttpClient::send(const HttpRequest& request) {
    return open_http<HttpResponse>(request);
}

inline Outcome<HttpStream> HttpClient::send_streaming(const HttpRequest& request) {
    return open_http<HttpStream>(request);
}

inline void HttpStream::close() {
    if (id_) procedure_http_stream_close(std::exchange(id_, 0));
}

inline Outcome<std::vector<uint8_t>> HttpStream::read() {
    if (!id_) return Ok(std::vector<uint8_t>{});
    BytesSource source{};
    auto status = procedure_http_stream_read(id_, &source);
    if (status.inner != 0) {
        close();
        return Err<std::vector<uint8_t>>(http_error(status, source));
    }
    if (!source.inner) {
        id_ = 0;
        return Ok(std::vector<uint8_t>{});
    }
    return Ok(Internal::ConsumeBytes(source));
}

} // namespace SpacetimeDB

#endif // SPACETIMEDB_HTTP_CLIENT_IMPL_H
