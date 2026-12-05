# Builds the shipped Windows release: fetches the pinned VB-CABLE driver pack
# first, then builds with SOUND_BABOUND_REQUIRE_VBCABLE=1, so build.rs fails
# instead of building without the one-click install.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot

& (Join-Path $PSScriptRoot 'fetch-vbcable.ps1')
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$env:SOUND_BABOUND_REQUIRE_VBCABLE = '1'
Push-Location $root
try {
    cargo build --release -p sound-babound
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}
