#!/usr/bin/env bash
# Checks a zipped Sound-Babound.app, as CI uploads it:
#
#   scripts/check-macos-archive.sh <zip>
#
# It unpacks the archive with ditto into a fresh temp dir (removed on exit)
# and requires exactly one top-level entry, Sound-Babound.app; the arm64 and
# x86_64 slices in both the app executable and the bundled driver's
# executable; and a signature that verifies with --strict --deep. Each
# failure says what failed. It only reads: nothing is installed or launched.
set -euo pipefail

repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

(($# == 1)) || die "usage: $(basename "$0") <zip>"
zip="$1"
[[ -f "$zip" ]] || die "no archive at $zip"

work="$(mktemp -d "${TMPDIR:-/tmp}/sound-babound-archive.XXXXXX")"
trap 'rm -rf "$work"' EXIT

ditto -x -k "$zip" "$work" || die "cannot unpack $zip"

shopt -s nullglob dotglob
entries=("$work"/*)
shopt -u nullglob dotglob
# Before the loop: macOS's bash 3.2 treats an empty array as unbound under -u.
((${#entries[@]})) || die "$zip must hold exactly one top-level entry, Sound-Babound.app (has: nothing)"
names=()
for entry in "${entries[@]}"; do
    names+=("$(basename "$entry")")
done
((${#entries[@]} == 1)) && [[ "${names[0]}" == "Sound-Babound.app" ]] ||
    die "$zip must hold exactly one top-level entry, Sound-Babound.app (has: ${names[*]:-nothing})"
app="$work/Sound-Babound.app"
[[ -d "$app" && ! -L "$app" ]] || die "Sound-Babound.app in $zip is not a directory"

# Requires both Darwin slices in a Mach-O file; $2 names it in the message.
require_universal() {
    local file="$1" what="$2" archs
    [[ -f "$file" ]] || die "$zip lacks the $what ($file)"
    archs="$(lipo -archs "$file")" || die "cannot read the slices of the $what"
    local slice
    for slice in arm64 x86_64; do
        [[ " $archs " == *" $slice "* ]] ||
            die "the $what lacks the $slice slice (has: $archs)"
    done
}
require_universal "$app/Contents/MacOS/sound-babound" "app executable"
require_universal "$app/Contents/PlugIns/$DRIVER_BUNDLE/Contents/MacOS/$DRIVER_EXECUTABLE" \
    "driver executable"

codesign --verify --strict --deep "$app" ||
    die "the signature of Sound-Babound.app in $zip does not verify (--strict --deep)"

echo "checked $zip: Sound-Babound.app, universal app and driver, signature verifies"
