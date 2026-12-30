FROM rust:1.98-bookworm AS sdk
WORKDIR /sdk
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY sdks/rust/ sdks/rust/
COPY tools/xtask-llm-benchmark/src/eval/native/Cargo.toml tools/xtask-llm-benchmark/src/eval/native/
COPY tools/xtask-llm-benchmark/src/eval/native/src/ tools/xtask-llm-benchmark/src/eval/native/src/
WORKDIR /sdk/tools/xtask-llm-benchmark/src/eval/native
RUN cargo build -j 6

FROM sdk AS rust
ENV DEPS=/sdk/tools/xtask-llm-benchmark/src/eval/native/target/debug/deps
WORKDIR /app

FROM sdk AS ffi
RUN rustc --edition 2024 --crate-type cdylib -L dependency=target/debug/deps \
    --extern spacetimedb_lib=$(echo target/debug/deps/libspacetimedb_lib-*.rlib) \
    --extern spacetimedb_primitives=$(echo target/debug/deps/libspacetimedb_primitives-*.rlib) \
    --extern spacetimedb_test_datastore=$(echo target/debug/deps/libspacetimedb_test_datastore-*.rlib) \
    /sdk/crates/test-datastore-ffi/src/lib.rs -o /libspacetimedb_test_datastore_ffi.so

FROM mcr.microsoft.com/dotnet/sdk:10.0 AS csharp
WORKDIR /sdk
COPY crates/bindings-csharp/ crates/bindings-csharp/
RUN dotnet build crates/bindings-csharp/Testing -c Release -o /sdk/lib
COPY --from=ffi /libspacetimedb_test_datastore_ffi.so /usr/lib/
ENV DOTNET_CLI_HOME=/tmp DOTNET_CLI_TELEMETRY_OPTOUT=1
WORKDIR /app
