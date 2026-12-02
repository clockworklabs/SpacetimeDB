[CmdletBinding()]
param(
    [ValidateSet("http-handlers", "indexes", "idc")]
    [string]$Suite = "http-handlers"
)

$ErrorActionPreference = "Stop"

function Find-Emcmake {
    $candidates = @(
        (Get-Command emcmake.bat -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1),
        (Get-Command emcmake -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
    ) | Where-Object { $_ }

    if ($candidates.Count -eq 0) {
        throw "Unable to locate emcmake or emcmake.bat."
    }

    return $candidates[0]
}

function Invoke-LoggedCommand {
    param(
        [Parameter(Mandatory = $true)]
        [string]$FilePath,
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments,
        [Parameter(Mandatory = $true)]
        [string]$LogPath,
        [string]$WorkingDirectory
    )

    if ($WorkingDirectory) {
        Push-Location $WorkingDirectory
    }

    try {
        $quotedParts = @($FilePath) + $Arguments | ForEach-Object {
            '"' + ($_ -replace '"', '\"') + '"'
        }
        $commandLine = ($quotedParts -join ' ') + " > `"$LogPath`" 2>&1"

        cmd /c $commandLine | Out-Null
        return $LASTEXITCODE
    } finally {
        if ($WorkingDirectory) {
            Pop-Location
        }
    }
}

function New-CompileCase {
    param(
        [string]$Name,
        [string]$RelativePath,
        [ValidateSet("success", "failure")]
        [string]$Expectation,
        [string]$Marker = ""
    )

    return [pscustomobject]@{
        Name = $Name
        RelativePath = $RelativePath
        Expectation = $Expectation
        Marker = $Marker
    }
}

function Convert-ToCMakePath {
    param([Parameter(Mandatory = $true)][string]$Path)
    return $Path.Replace('\', '/')
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$bindingsRoot = Split-Path -Parent (Split-Path -Parent $scriptDir)
$repoRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $bindingsRoot))
$includeDir = Join-Path $bindingsRoot "include"
$fixturesDir = Join-Path $bindingsRoot "tests/fixtures/idc_receiver"
$buildRoot = Join-Path $scriptDir "build"
$libraryBuildDir = Join-Path $buildRoot "library"
$libraryLogDir = Join-Path $buildRoot "logs"
$templatePath = Join-Path $scriptDir "CMakeLists.module.txt"
$emcmake = Find-Emcmake

$cases = switch ($Suite) {
    "http-handlers" {
        @(
            (New-CompileCase "ok_http_handlers_basic" "cases/http-handlers/ok_http_handlers_basic.cpp" "success")
            (New-CompileCase "error_http_handler_no_args" "cases/http-handlers/error_http_handler_no_args.cpp" "failure" "too few arguments provided to function-like macro invocation")
            (New-CompileCase "error_http_handler_immutable_ctx" "cases/http-handlers/error_http_handler_immutable_ctx.cpp" "failure" "First parameter of HTTP handler must be HandlerContext")
            (New-CompileCase "error_http_handler_wrong_ctx" "cases/http-handlers/error_http_handler_wrong_ctx.cpp" "failure" "First parameter of HTTP handler must be HandlerContext")
            (New-CompileCase "error_http_handler_no_request_arg" "cases/http-handlers/error_http_handler_no_request_arg.cpp" "failure" "too few arguments provided to function-like macro invocation")
            (New-CompileCase "error_http_handler_wrong_request_arg_type" "cases/http-handlers/error_http_handler_wrong_request_arg_type.cpp" "failure" "Second parameter of HTTP handler must be HttpRequest")
            (New-CompileCase "error_http_handler_no_return_type" "cases/http-handlers/error_http_handler_no_return_type.cpp" "failure" "non-void function does not return a value")
            (New-CompileCase "error_http_handler_wrong_return_type" "cases/http-handlers/error_http_handler_wrong_return_type.cpp" "failure" "no viable conversion from returned value of type 'unsigned int' to function return type 'SpacetimeDB::HttpResponse'")
            (New-CompileCase "error_http_handler_no_connection_id" "cases/http-handlers/error_http_handler_no_connection_id.cpp" "failure" "no member named 'connection_id' in 'SpacetimeDB::HandlerContext'")
            (New-CompileCase "error_http_handler_no_db" "cases/http-handlers/error_http_handler_no_db.cpp" "failure" "no member named 'db' in 'SpacetimeDB::HandlerContext'")
            (New-CompileCase "error_http_router_not_a_function" "cases/http-handlers/error_http_router_not_a_function.cpp" "failure" "illegal initializer")
            (New-CompileCase "error_http_router_with_args" "cases/http-handlers/error_http_router_with_args.cpp" "failure" "too many arguments provided to function-like macro invocation")
            (New-CompileCase "error_http_router_wrong_return_type" "cases/http-handlers/error_http_router_wrong_return_type.cpp" "failure" "no viable conversion from returned value of type 'unsigned int' to function return type 'SpacetimeDB::Router'")
        )
    }
    "indexes" {
        @(
            (New-CompileCase "ok_multi_column_range_prefixes" "cases/indexes/ok_multi_column_range_prefixes.cpp" "success")
            (New-CompileCase "ok_autoinc_same_line" "cases/indexes/ok_autoinc_same_line.cpp" "success")
            (New-CompileCase "error_multi_column_range_not_terminal" "cases/indexes/error_multi_column_range_not_terminal.cpp" "failure" "Range<T> in a multi-column index filter must be the final supplied element")
        )
    }
    "idc" {
        @(
            (New-CompileCase "ok_receiver_bindings" "cases/idc/ok_receiver_bindings.cpp" "success")
            (New-CompileCase "error_identity_from_other_dependency" "cases/idc/error_identity_from_other_dependency.cpp" "failure" "no viable conversion from 'RemoteIdentity<other::detail::module_tag>' to 'RemoteIdentity<receiver::detail::module_tag>'")
            (New-CompileCase "error_identity_implicit_conversion" "cases/idc/error_identity_implicit_conversion.cpp" "failure" "no viable conversion from 'Identity' to 'receiver::Identity'")
            (New-CompileCase "ok_manual_outbox" "cases/idc/ok_manual_outbox.cpp" "success")
            (New-CompileCase "error_outbox_delete" "cases/idc/error_outbox_delete.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "error_outbox_delete_by_name" "cases/idc/error_outbox_delete_by_name.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "error_outbox_delete_by_multi_column_index" "cases/idc/error_outbox_delete_by_multi_column_index.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "error_outbox_update_by_key" "cases/idc/error_outbox_update_by_key.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "error_outbox_target_wrong_type" "cases/idc/error_outbox_target_wrong_type.cpp" "failure" "The outbox target column 'target' must have the receiver bindings' Identity type (SpacetimeDB::Identity for a local outbox).")
            (New-CompileCase "error_outbox_target_on_regular_table" "cases/idc/error_outbox_target_on_regular_table.cpp" "failure" "FIELD_Target applies only to outbox tables declared with SPACETIMEDB_OUTBOX_TABLE.")
            (New-CompileCase "error_outbox_param_unknown" "cases/idc/error_outbox_param_unknown.cpp" "failure" "the receiver reducer has no parameter named 'text'.")
            (New-CompileCase "error_outbox_param_wrong_type" "cases/idc/error_outbox_param_wrong_type.cpp" "failure" "the column's type doesn't match the receiver parameter's type.")
            (New-CompileCase "error_outbox_receiver_not_handle" "cases/idc/error_outbox_receiver_not_handle.cpp" "failure" "The outbox receiver must be a reducer handle from generated receiver bindings")
            (New-CompileCase "error_on_result_wrong_row" "cases/idc/error_on_result_wrong_row.cpp" "failure" "The second parameter of an on_result reducer must be the outbox table's row type.")
            (New-CompileCase "error_on_result_wrong_result" "cases/idc/error_on_result_wrong_result.cpp" "failure" "The third parameter of an on_result reducer must be SpacetimeDB::OutboxResult.")
            (New-CompileCase "error_on_result_regular_table" "cases/idc/error_on_result_regular_table.cpp" "failure" "SPACETIMEDB_REDUCER_ON_RESULT requires an outbox table declared with SPACETIMEDB_OUTBOX_TABLE.")
            (New-CompileCase "ok_generated_outbox" "cases/idc/ok_generated_outbox.cpp" "success")
            (New-CompileCase "error_generated_outbox_update" "cases/idc/error_generated_outbox_update.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "ok_shared_outbox_row" "cases/idc/ok_shared_outbox_row.cpp" "success")
            (New-CompileCase "error_shared_outbox_row_update" "cases/idc/error_shared_outbox_row_update.cpp" "failure" "attempt to use a deleted function")
            (New-CompileCase "ok_local_outbox" "cases/idc/ok_local_outbox.cpp" "success")
            (New-CompileCase "error_local_outbox_target_wrong_type" "cases/idc/error_local_outbox_target_wrong_type.cpp" "failure" "The outbox target column 'target' must have the receiver bindings' Identity type (SpacetimeDB::Identity for a local outbox).")
            (New-CompileCase "error_local_outbox_update" "cases/idc/error_local_outbox_update.cpp" "failure" "attempt to use a deleted function")
        )
    }
}

New-Item -ItemType Directory -Force -Path $buildRoot | Out-Null
New-Item -ItemType Directory -Force -Path $libraryLogDir | Out-Null

$libraryConfigureLog = Join-Path $libraryLogDir "library-configure.log"
$libraryBuildLog = Join-Path $libraryLogDir "library-build.log"

Write-Host "Building bindings library..."
$configureExit = Invoke-LoggedCommand -FilePath $emcmake -Arguments @(
    "cmake",
    "-S", $bindingsRoot,
    "-B", $libraryBuildDir
) -LogPath $libraryConfigureLog -WorkingDirectory $scriptDir

if ($configureExit -ne 0) {
    Write-Host "Library configure failed. See $libraryConfigureLog"
    exit 1
}

$buildExit = Invoke-LoggedCommand -FilePath "cmake" -Arguments @(
    "--build", $libraryBuildDir
) -LogPath $libraryBuildLog -WorkingDirectory $scriptDir

if ($buildExit -ne 0) {
    Write-Host "Library build failed. See $libraryBuildLog"
    exit 1
}

$results = @()

foreach ($case in $cases) {
    $caseSource = Join-Path $scriptDir $case.RelativePath
    $caseBuildDir = Join-Path $buildRoot $case.Name
    $configureLog = Join-Path $caseBuildDir "configure.log"
    $buildLog = Join-Path $caseBuildDir "build.log"
    $caseSourceCMake = Convert-ToCMakePath $caseSource
    $libraryBuildDirCMake = Convert-ToCMakePath $libraryBuildDir
    $includeDirCMake = Convert-ToCMakePath $includeDir
    $fixturesDirCMake = Convert-ToCMakePath $fixturesDir

    if (Test-Path $caseBuildDir) {
        Remove-Item $caseBuildDir -Recurse -Force
    }

    New-Item -ItemType Directory -Force -Path $caseBuildDir | Out-Null
    Copy-Item $templatePath (Join-Path $caseBuildDir "CMakeLists.txt")

    Write-Host "Running $($case.Name)..."
    $configureExit = Invoke-LoggedCommand -FilePath $emcmake -Arguments @(
        "cmake",
        "-S", $caseBuildDir,
        "-B", $caseBuildDir,
        "-DMODULE_SOURCE=$caseSourceCMake",
        "-DOUTPUT_NAME=$($case.Name)",
        "-DSPACETIMEDB_LIBRARY_DIR=$libraryBuildDirCMake",
        "-DEXTRA_INCLUDE_DIR=$fixturesDirCMake",
        "-DSPACETIMEDB_INCLUDE_DIR=$includeDirCMake"
    ) -LogPath $configureLog -WorkingDirectory $scriptDir

    $buildExit = 0
    if ($configureExit -eq 0) {
        $buildExit = Invoke-LoggedCommand -FilePath "cmake" -Arguments @(
            "--build", $caseBuildDir
        ) -LogPath $buildLog -WorkingDirectory $scriptDir
    }

    $combinedLog = ""
    if (Test-Path $configureLog) {
        $combinedLog += Get-Content $configureLog -Raw
    }
    if (Test-Path $buildLog) {
        $combinedLog += "`n"
        $combinedLog += Get-Content $buildLog -Raw
    }

    $passed = $false
    $detail = ""
    if ($case.Expectation -eq "success") {
        $passed = ($configureExit -eq 0 -and $buildExit -eq 0)
        if (-not $passed) {
            $detail = "Expected build success."
        }
    } else {
        $failedBuild = ($configureExit -ne 0 -or $buildExit -ne 0)
        $matchedMarker = ($case.Marker -and $combinedLog.Contains($case.Marker))
        $passed = ($failedBuild -and $matchedMarker)
        if (-not $passed) {
            if (-not $failedBuild) {
                $detail = "Expected build failure."
            } else {
                $detail = "Expected marker not found: $($case.Marker)"
            }
        }
    }

    if (-not $passed -and -not $detail) {
        $detail = (($combinedLog -split "`r?`n" | Where-Object { $_.Trim() }) | Select-Object -First 8) -join " "
    }

    $results += [pscustomobject]@{
        Case = $case.Name
        Expectation = $case.Expectation
        Result = if ($passed) { "PASS" } else { "FAIL" }
        Detail = $detail
    }
}

$results | Format-Table -AutoSize

if ($results.Result -contains "FAIL") {
    Write-Host ""
    Write-Host "Failures:"
    $results | Where-Object Result -eq "FAIL" | ForEach-Object {
        Write-Host "- $($_.Case): $($_.Detail)"
    }
    exit 1
}

Write-Host ""
Write-Host "All compile tests passed."
