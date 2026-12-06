#!/usr/bin/env bash
# Zips a built Sound-Babound.app for upload and checks the archive:
#
#   scripts/package-macos.sh <app> <out.zip>
#
# It refuses an existing output, runs `ditto -c -k --keepParent`, then
# scripts/check-macos-archive.sh on that very archive; an archive that ditto
# could not finish or that fails the check is removed. It only reads the app:
# nothing is installed or launched.
set -euo pipefail

repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

(($# == 2)) || die "usage: $(basename "$0") <app> <out.zip>"
app="$1"
out="$2"
[[ -d "$app" ]] || die "no app bundle at $app"
[[ "$out" == *.zip ]] || die "the output must end in .zip: $out"
[[ ! -e "$out" && ! -L "$out" ]] || die "$out already exists"
mkdir -p "$(dirname "$out")"

# $out did not exist above, so a partial zip ditto leaves is ours to remove.
if ! ditto -c -k --keepParent "$app" "$out"; then
    rm -f "$out"
    die "ditto could not zip $app"
fi
if ! bash "$repo/scripts/check-macos-archive.sh" "$out"; then
    rm -f "$out"
    die "the archive failed its check and was removed"
fi
echo "packaged $out"
