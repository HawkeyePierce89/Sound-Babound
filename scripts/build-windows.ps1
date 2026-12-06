# Builds the shipped Windows release: fetches the pinned VB-CABLE driver pack
# first, then builds for x86_64-pc-windows-msvc with
# SOUND_BABOUND_REQUIRE_VBCABLE=1, so build.rs fails instead of building
# without the one-click install (also when the target could not embed it).
# The variable is set only around that build and restored afterwards, on
# success and on failure, to its previous value or its absence. The output is
# target/x86_64-pc-windows-msvc/release/sound-babound.exe.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'

& (Join-Path $PSScriptRoot 'fetch-vbcable.ps1')
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$hadRequire = Test-Path Env:SOUND_BABOUND_REQUIRE_VBCABLE
$previousRequire = $env:SOUND_BABOUND_REQUIRE_VBCABLE
$code = 1
Push-Location $root
try {
    $env:SOUND_BABOUND_REQUIRE_VBCABLE = '1'
    cargo build --release -p sound-babound --target $target
    $code = $LASTEXITCODE
} finally {
    if ($hadRequire) {
        $env:SOUND_BABOUND_REQUIRE_VBCABLE = $previousRequire
    } else {
        Remove-Item Env:SOUND_BABOUND_REQUIRE_VBCABLE -ErrorAction SilentlyContinue
    }
    Pop-Location
}

if ($code) { exit $code }
Write-Host "Built $(Join-Path $root "target\$target\release\sound-babound.exe")"
exit 0
