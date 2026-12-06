#!/usr/bin/env bash
# Packs the Linux binary for upload:
#
#   scripts/package-linux.sh <binary> <out.tar.gz>
#
# The archive is a gzip tar with one top-level directory, named after the
# archive without .tar.gz, holding `sound-babound` at mode 0755. The entry's
# mode is verified with `tar -tvzf`. Where `ldd` exists (Linux), its output
# for the binary is printed, for the job log.
set -euo pipefail

die() {
    echo "$(basename "$0"): $*" >&2
    exit 1
}

(($# == 2)) || die "usage: $(basename "$0") <binary> <out.tar.gz>"
binary="$1"
out="$2"
[[ -f "$binary" ]] || die "no regular file at $binary"
[[ -x "$binary" ]] || die "$binary is not executable"
[[ "$out" == *.tar.gz ]] || die "the output must end in .tar.gz: $out"
name="$(basename "$out" .tar.gz)"
[[ "$name" =~ ^[A-Za-z0-9_][A-Za-z0-9._+-]*$ ]] || die "not a usable directory name: '$name'"
[[ ! -e "$out" && ! -L "$out" ]] || die "$out already exists"
mkdir -p "$(dirname "$out")"

stage="$(mktemp -d "${TMPDIR:-/tmp}/sound-babound-package.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "$binary" "$stage/$name/sound-babound"
chmod 0755 "$stage/$name" "$stage/$name/sound-babound"
# No AppleDouble (._) entries or extended attributes from macOS's tar.
COPYFILE_DISABLE=1 tar -C "$stage" -czf "$out" "$name"

# The archive holds the directory and the binary, nothing else.
fail() {
    rm -f "$out"
    die "$*"
}
listing="$(tar -tzf "$out")" || fail "cannot list $out"
while IFS= read -r entry; do
    [[ "$entry" == "$name/" || "$entry" == "$name" || "$entry" == "$name/sound-babound" ]] ||
        fail "unexpected entry in $out: $entry"
done <<<"$listing"
verbose="$(tar -tvzf "$out")" || fail "cannot list $out"
mode=""
while read -r line; do
    [[ "$line" == *" $name/sound-babound" ]] && mode="${line%% *}"
done <<<"$verbose"
[[ "$mode" == "-rwxr-xr-x" ]] || fail "$name/sound-babound has mode '$mode' in $out, not -rwxr-xr-x"

if command -v ldd >/dev/null 2>&1; then
    echo "ldd $binary:"
    ldd "$binary" || true
fi
echo "packaged $out"
