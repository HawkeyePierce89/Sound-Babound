# Downloads the pinned VB-CABLE driver pack (crates/app/vbcable-release.toml)
# into crates/app/vendor/vbcable/, where build.rs embeds it in the Windows x64
# build. The download goes to a temp file, which is renamed only after its
# length and SHA-256 match the pin; a verified copy already there means
# nothing is downloaded. The Windows counterpart of fetch-vbcable.sh.
#
# Overrides, for tests only:
#   VBCABLE_PIN   the pin file
#   VBCABLE_DEST  the destination directory
#   VBCABLE_URL   the URL (HTTPS, or file:// for a local fixture)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
$pin = if ($env:VBCABLE_PIN) { $env:VBCABLE_PIN } else { Join-Path $root 'crates\app\vbcable-release.toml' }
$dest = if ($env:VBCABLE_DEST) { $env:VBCABLE_DEST } else { Join-Path $root 'crates\app\vendor\vbcable' }

function Fail([string] $message) {
    [Console]::Error.WriteLine("fetch-vbcable: error: $message")
    exit 1
}

if (-not (Test-Path -LiteralPath $pin -PathType Leaf)) { Fail "no pin file at $pin" }
$pinLines = Get-Content -LiteralPath $pin

# The value of `key = "value"` in the pin.
function PinValue([string] $key) {
    $pattern = '^\s*' + [regex]::Escape($key) + '\s*=\s*"([^"]*)"\s*(#.*)?$'
    $found = @($pinLines | Where-Object { $_ -match $pattern } | ForEach-Object { [regex]::Match($_, $pattern).Groups[1].Value })
    if ($found.Count -eq 0 -or $found[0] -eq '') { Fail "the pin has no $key" }
    if ($found.Count -gt 1) { Fail "the pin repeats $key" }
    return $found[0]
}

$pinUrl = PinValue 'url'
$file = PinValue 'file'
$length = PinValue 'length'
$sha256 = (PinValue 'sha256').ToLowerInvariant()

if ($file -notmatch '^[A-Za-z0-9._-]+$' -or $file -eq '.' -or $file -eq '..') { Fail "the pin's file is not a plain file name: $file" }
if ($length -notmatch '^[0-9]+$') { Fail "the pin's length is not a decimal number: $length" }
if ($sha256 -notmatch '^[0-9a-f]{64}$') { Fail "the pin's sha256 is not 64 hex digits: $sha256" }
if (-not $pinUrl.StartsWith('https://')) { Fail "the pin's url is not HTTPS: $pinUrl" }

if ($env:VBCABLE_URL) {
    $url = $env:VBCABLE_URL
    if (-not ($url.StartsWith('https://') -or $url.StartsWith('file://'))) { Fail "VBCABLE_URL must be https:// or file://: $url" }
} else {
    $url = $pinUrl
}

# Why the file does not match the pin, or $null when it does.
function Mismatch([string] $path) {
    $actual = (Get-Item -LiteralPath $path).Length
    if ([string] $actual -ne $length) { return "it is $actual bytes long, the pin says $length" }
    $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $sha256) { return "its SHA-256 is $actual, the pin says $sha256" }
    return $null
}

$target = Join-Path $dest $file
if (Test-Path -LiteralPath $target) {
    $reason = Mismatch $target
    if ($null -eq $reason) {
        Write-Output "fetch-vbcable: $target is already the pinned pack"
        exit 0
    }
    Fail "$target does not match the pin ($reason); delete it and run this again"
}

New-Item -ItemType Directory -Force -Path $dest | Out-Null
$tmp = Join-Path $dest (".$file." + [guid]::NewGuid().ToString('N'))
try {
    Write-Output "fetch-vbcable: downloading $url"
    if ($url.StartsWith('file://')) {
        Copy-Item -LiteralPath ([uri] $url).LocalPath -Destination $tmp
    } else {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $ProgressPreference = 'SilentlyContinue'
        # A redirect may leave HTTPS; the length and SHA-256 check below is
        # what makes the file trusted, wherever it came from.
        Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing -MaximumRedirection 5
    }
    $reason = Mismatch $tmp
    if ($null -ne $reason) { Fail "the download of $url does not match the pin ($reason)" }
    Move-Item -LiteralPath $tmp -Destination $target
    Write-Output "fetch-vbcable: $target is the pinned pack"
} catch {
    Fail "the download of $url failed: $_"
} finally {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
}
# An explicit exit sets $LASTEXITCODE for a caller under strict mode
# (build-windows.ps1), which a script that just ends would leave unset.
exit 0
