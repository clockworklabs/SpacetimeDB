# Builds ai_wire_test.cpp with Emscripten and runs it with Node.
$ErrorActionPreference = "Stop"
$out = Join-Path ([System.IO.Path]::GetTempPath()) ("ai-wire-test-" + [guid]::NewGuid())
New-Item -ItemType Directory $out | Out-Null
try {
    & em++ -std=c++20 -O1 -fno-exceptions -I "$PSScriptRoot/../../include" "$PSScriptRoot/ai_wire_test.cpp" -o "$out/ai_wire_test.js"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & node "$out/ai_wire_test.js"
    exit $LASTEXITCODE
} finally {
    Remove-Item -Recurse -Force $out
}
