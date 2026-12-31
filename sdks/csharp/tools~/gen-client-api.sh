#!/usr/bin/env bash

set -ueo pipefail

SDK_PATH="$(dirname "$0")/.."
SDK_PATH="$(realpath "$SDK_PATH")"
STDB_PATH="$SDK_PATH/../.."

cargo build --manifest-path "$STDB_PATH/crates/standalone/Cargo.toml"

cargo run --manifest-path $STDB_PATH/crates/client-api-messages/Cargo.toml --example get_ws_schema_v2 |
cargo run --manifest-path $STDB_PATH/crates/cli/Cargo.toml -- generate -l csharp --namespace SpacetimeDB.ClientApi \
  --module-def --classes-only \
  -o $SDK_PATH/src/SpacetimeDB/ClientApi/.output

mv $SDK_PATH/src/SpacetimeDB/ClientApi/.output/Types/* $SDK_PATH/src/SpacetimeDB/ClientApi/
rm -rf $SDK_PATH/src/SpacetimeDB/ClientApi/.output
