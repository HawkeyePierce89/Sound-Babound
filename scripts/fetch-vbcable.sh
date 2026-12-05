#!/usr/bin/env bash
# Downloads the pinned VB-CABLE driver pack (crates/app/vbcable-release.toml)
# into crates/app/vendor/vbcable/, where build.rs embeds it in the Windows x64
# build. The download goes to a temp file, which is renamed only after its
# length and SHA-256 match the pin; a verified copy already there means
# nothing is downloaded.
#
# Overrides, for tests only:
#   VBCABLE_PIN   the pin file
#   VBCABLE_DEST  the destination directory
#   VBCABLE_URL   the URL (HTTPS, or file:// for a local fixture)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="${VBCABLE_PIN:-$root/crates/app/vbcable-release.toml}"
dest="${VBCABLE_DEST:-$root/crates/app/vendor/vbcable}"

die() {
    echo "fetch-vbcable: error: $*" >&2
    exit 1
}

[ -f "$pin" ] || die "no pin file at $pin"

# The value of `key = "value"` in the pin.
pin_value() {
    local value
    value="$(sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\"\([^\"]*\)\"[[:space:]]*\(#.*\)\{0,1\}$/\1/p" "$pin")"
    [ -n "$value" ] || die "the pin has no $1"
    [ "$(printf '%s\n' "$value" | wc -l | tr -d ' ')" = 1 ] || die "the pin repeats $1"
    printf '%s' "$value"
}

pin_url="$(pin_value url)"
file="$(pin_value file)"
length="$(pin_value length)"
sha256="$(pin_value sha256 | tr 'A-F' 'a-f')"

[[ "$file" =~ ^[A-Za-z0-9._-]+$ && "$file" != . && "$file" != .. ]] \
    || die "the pin's file is not a plain file name: $file"
[[ "$length" =~ ^[0-9]+$ ]] || die "the pin's length is not a decimal number: $length"
[[ "$sha256" =~ ^[0-9a-f]{64}$ ]] || die "the pin's sha256 is not 64 hex digits: $sha256"
[[ "$pin_url" == https://* ]] || die "the pin's url is not HTTPS: $pin_url"

if [ -n "${VBCABLE_URL:-}" ]; then
    url="$VBCABLE_URL"
    protocols="=https,file"
    [[ "$url" == https://* || "$url" == file://* ]] || die "VBCABLE_URL must be https:// or file://: $url"
else
    url="$pin_url"
    protocols="=https"
fi

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print $1 }'
    else
        shasum -a 256 "$1" | awk '{ print $1 }'
    fi
}

length_of() {
    wc -c <"$1" | tr -d ' '
}

# Prints why the file does not match the pin, or nothing when it does.
mismatch() {
    local actual
    actual="$(length_of "$1")"
    if [ "$actual" != "$length" ]; then
        echo "it is $actual bytes long, the pin says $length"
        return
    fi
    actual="$(sha256_of "$1")"
    if [ "$actual" != "$sha256" ]; then
        echo "its SHA-256 is $actual, the pin says $sha256"
    fi
}

target="$dest/$file"
if [ -e "$target" ]; then
    reason="$(mismatch "$target")"
    if [ -z "$reason" ]; then
        echo "fetch-vbcable: $target is already the pinned pack"
        exit 0
    fi
    die "$target does not match the pin ($reason); delete it and run this again"
fi

mkdir -p "$dest"
tmp="$(mktemp "$dest/.$file.XXXXXX")"
trap 'rm -f "$tmp"' EXIT

echo "fetch-vbcable: downloading $url"
curl --fail --silent --show-error --location \
    --proto "$protocols" --proto-redir "$protocols" \
    --output "$tmp" "$url" || die "the download of $url failed"

reason="$(mismatch "$tmp")"
[ -z "$reason" ] || die "the download of $url does not match the pin ($reason)"

mv -f "$tmp" "$target"
trap - EXIT
echo "fetch-vbcable: $target is the pinned pack"
