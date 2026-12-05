#!/usr/bin/env bash
# Builds the Sound-Babound Mic driver: target/release/SoundBaboundMic.driver
# and the listing tool target/release/sound-babound-mic-list, both signed.
#
# - Universal (arm64 + x86_64) when both Rust targets are installed, else the
#   host architecture only (with a note).
# - Signed with Developer ID (hardened runtime, secure timestamp) when
#   SOUND_BABOUND_SIGN_IDENTITY is set, otherwise ad hoc, for local testing
#   only.
#
# Builds and signs only: it installs nothing, restarts no audio server and
# runs neither the driver nor the tool.
#
# The shipped binaries carry no path from the build machine: every crate is
# built with the home directory (and CARGO_HOME and RUSTUP_HOME when they lie
# outside it) and the checkout remapped, the driver gets the neutral install
# name @rpath/SoundBaboundMic, and the signed artifacts are scanned for those
# prefixes (a hit fails the build).
set -euo pipefail

# The physical path: Cargo and rustc see the working directory through
# getcwd, so this is the spelling their paths carry.
repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

# `cargo pkgid` prints e.g. `path+file:///…/crates/mic-driver#sound-babound-mic@0.1.0`.
pkgid="$(cargo pkgid -p sound-babound-mic)"
version="${pkgid##*[#@]}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "cannot read the version from '$pkgid'"

export MACOSX_DEPLOYMENT_TARGET=11.0

# Path prefixes that must not reach the binaries. A prefix that names an
# existing directory through a symlink is listed in both spellings.
strip_slash() {
    local path="$1"
    while [[ "$path" == */ && "$path" != / ]]; do
        path="${path%/}"
    done
    printf '%s' "$path"
}
spellings() {
    local path physical
    path="$(strip_slash "$1")"
    printf '%s\n' "$path"
    if [[ -d "$path" ]]; then
        physical="$(cd -P "$path" && pwd)"
        [[ "$physical" == "$path" ]] || printf '%s\n' "$physical"
    fi
}
# Whether <path> lies inside <dir> (or is it).
inside() {
    [[ "$1" == "$2" || "$1" == "$2"/* ]]
}

home="$(strip_slash "${HOME:?HOME is not set}")"
[[ "$home" != / ]] || die "HOME is /, so the paths cannot be remapped"
forbidden=()
remaps=()
add_prefix() {
    local to="$1" path
    shift
    while IFS= read -r path; do
        [[ -n "$path" && "$path" != / ]] || continue
        forbidden+=("$path")
        remaps+=("--remap-path-prefix=$path=$to")
    done < <(for path in "$@"; do spellings "$path"; done)
}
add_prefix "~" "$home"
for pair in CARGO_HOME=/cargo-home RUSTUP_HOME=/rustup-home; do
    var="${pair%%=*}"
    value="${!var:-}"
    [[ -n "$value" ]] || continue
    value="$(strip_slash "$value")"
    if inside "$value" "$home"; then
        # Covered by the home remap; still scanned for.
        forbidden+=("$value")
    else
        add_prefix "${pair#*=}" "$value"
    fi
done
# The checkout lies under home: its remap comes last, so it wins (rustc
# applies the last matching prefix).
add_prefix "." "$repo"

# The encoded form (fields separated by 0x1f) keeps paths with spaces whole.
# It replaces RUSTFLAGS and build.rustflags, so flags already given in either
# environment variable are kept in front of the remaps.
sep=$'\x1f'
encoded="${CARGO_ENCODED_RUSTFLAGS:-}"
if [[ -z "$encoded" && -n "${RUSTFLAGS:-}" ]]; then
    read -r -a given_flags <<<"$RUSTFLAGS"
    # A blank RUSTFLAGS gives no flags (and an empty array, which bash 3.2
    # under set -u calls unbound).
    if ((${#given_flags[@]})); then
        encoded="$(IFS="$sep" && printf '%s' "${given_flags[*]}")"
    fi
fi
for flag in "${remaps[@]}"; do
    encoded="${encoded:+$encoded$sep}$flag"
done
export CARGO_ENCODED_RUSTFLAGS="$encoded"
unset RUSTFLAGS

target_dir="${CARGO_TARGET_DIR:-$repo/target}"
release="$target_dir/release"
stage="$target_dir/driver-stage"
rm -rf "$stage"
mkdir -p "$stage" "$release"

lib="libsound_babound_mic.dylib"
arm="aarch64-apple-darwin"
intel="x86_64-apple-darwin"
installed=""
if command -v rustup >/dev/null 2>&1; then
    installed="$(rustup target list --installed)"
fi
has_target() {
    grep -qx "$1" <<<"$installed"
}

if has_target "$arm" && has_target "$intel"; then
    cargo build --release -p sound-babound-mic --target "$arm" --target "$intel"
    for file in "$lib" "$LIST_TOOL"; do
        lipo -create -output "$stage/$file" \
            "$target_dir/$arm/release/$file" "$target_dir/$intel/release/$file"
        archs="$(lipo -archs "$stage/$file")"
        for arch in arm64 x86_64; do
            [[ " $archs " == *" $arch "* ]] || die "$file lacks $arch (has: $archs)"
        done
    done
else
    for target in "$arm" "$intel"; do
        has_target "$target" || missing="${missing:+$missing, }$target"
    done
    echo "note: building for the host architecture only; for a universal build," \
        "install the missing Rust target(s): ${missing:-unknown, rustup not found}" >&2
    cargo build --release -p sound-babound-mic
    cp "$release/$lib" "$stage/$lib"
    cp "$release/$LIST_TOOL" "$stage/$LIST_TOOL"
fi

# The bundle.
bundle="$release/$DRIVER_BUNDLE"
rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS"
cp "$stage/$lib" "$bundle/Contents/MacOS/$DRIVER_EXECUTABLE"
sed "s/@VERSION@/$version/g" crates/mic-driver/Info.plist >"$bundle/Contents/Info.plist"
plist="$bundle/Contents/Info.plist"
plutil -lint "$plist"
[[ "$(plutil -extract "CFPlugInFactories.$FACTORY_UUID" raw -o - "$plist")" == "$FACTORY_SYMBOL" ]] ||
    die "Info.plist does not name $FACTORY_SYMBOL for the factory $FACTORY_UUID"
[[ "$(plutil -extract "CFPlugInTypes.$PLUGIN_TYPE_UUID" json -o - "$plist")" == "[\"$FACTORY_UUID\"]" ]] ||
    die "Info.plist does not list the factory $FACTORY_UUID for the plug-in type"
[[ "$(plutil -extract CFBundleVersion raw -o - "$plist")" == "$version" ]] ||
    die "Info.plist does not carry the version $version"

# A neutral install name instead of the build path, on every slice.
driver_exe="$bundle/Contents/MacOS/$DRIVER_EXECUTABLE"
install_name="@rpath/$DRIVER_EXECUTABLE"
# (Its warning that the linker's signature becomes invalid is expected: the
# bundle is signed below.)
if ! renamed="$(install_name_tool -id "$install_name" "$driver_exe" 2>&1)"; then
    die "install_name_tool failed: $renamed"
fi
ids="$(otool -arch all -D "$driver_exe")"
id_count=0
while IFS= read -r line; do
    # `otool` heads each slice with "<path>:" or "<path> (architecture …):".
    [[ "$line" == "$driver_exe:" || "$line" == "$driver_exe (architecture "*"):" ]] && continue
    [[ "$line" == "$install_name" ]] || die "the driver's install name is '$line', not $install_name"
    id_count=$((id_count + 1))
done <<<"$ids"
slices="$(lipo -archs "$driver_exe" | wc -w | tr -d ' ')"
[[ "$id_count" -eq "$slices" ]] ||
    die "the driver has $id_count install names for $slices slices: $ids"

# The tool, next to the bundle. Removed first: the old file may be a hard
# link to Cargo's own output.
tool="$release/$LIST_TOOL"
rm -f "$tool"
cp "$stage/$LIST_TOOL" "$tool"

# The factory is the only exported symbol (on every architecture).
exported="$(nm -gU "$bundle/Contents/MacOS/$DRIVER_EXECUTABLE" | awk 'NF == 3 { print $3 }' | sort -u)"
[[ "$exported" == "_$FACTORY_SYMBOL" ]] ||
    die "the driver must export only _$FACTORY_SYMBOL, but exports: $(tr '\n' ' ' <<<"$exported")"

# Sign the tool, then the bundle.
if [[ -n "${SOUND_BABOUND_SIGN_IDENTITY:-}" ]]; then
    sign=(codesign --force --options runtime --timestamp --sign "$SOUND_BABOUND_SIGN_IDENTITY")
    signed_with="$SOUND_BABOUND_SIGN_IDENTITY"
else
    sign=(codesign --force --sign -)
    signed_with="ad hoc"
fi
"${sign[@]}" "$tool"
"${sign[@]}" "$bundle"
codesign --verify --strict "$tool"
codesign --verify --strict "$bundle"

# No path from the build machine in the signed artifacts. The prefixes are
# tried last first, so a hit names the checkout rather than home.
for file in "$driver_exe" "$tool"; do
    for ((i = ${#forbidden[@]} - 1; i >= 0; i--)); do
        prefix="${forbidden[i]}"
        if LC_ALL=C grep -aFq -- "$prefix" "$file"; then
            die "$file contains the build machine path $prefix"
        fi
    done
done

rm -rf "$stage"
echo "built $bundle and $tool ($version, $(lipo -archs "$tool"), signed $signed_with)"
if [[ "$signed_with" == "ad hoc" ]]; then
    echo "note: the ad hoc signature is for local testing only; set" \
        "SOUND_BABOUND_SIGN_IDENTITY to a Developer ID Application identity for a release" >&2
fi
