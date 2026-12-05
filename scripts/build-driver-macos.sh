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
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

# `cargo pkgid` prints e.g. `path+file:///…/crates/mic-driver#sound-babound-mic@0.1.0`.
pkgid="$(cargo pkgid -p sound-babound-mic)"
version="${pkgid##*[#@]}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "cannot read the version from '$pkgid'"

export MACOSX_DEPLOYMENT_TARGET=11.0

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

rm -rf "$stage"
echo "built $bundle and $tool ($version, $(lipo -archs "$tool"), signed $signed_with)"
if [[ "$signed_with" == "ad hoc" ]]; then
    echo "note: the ad hoc signature is for local testing only; set" \
        "SOUND_BABOUND_SIGN_IDENTITY to a Developer ID Application identity for a release" >&2
fi
