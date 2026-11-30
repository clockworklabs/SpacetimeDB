#!/usr/bin/env bash
# Builds ai_wire_test.cpp with Emscripten and runs it with Node.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
em++ -std=c++20 -O1 -fno-exceptions -I "$here/../../include" "$here/ai_wire_test.cpp" -o "$out/ai_wire_test.js"
node "$out/ai_wire_test.js"
