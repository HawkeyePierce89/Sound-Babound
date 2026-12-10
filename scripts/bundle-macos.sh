#!/usr/bin/env bash
# Builds target/release/Sound-Babound.app: a minimal app bundle, so macOS
# shows the microphone prompt and remembers the answer (TCC binds the
# permission to the bundle's Info.plist and its signature). It carries the
# Sound-Babound Mic driver in Contents/PlugIns/SoundBaboundMic.driver, which
# the app installs with one button, and the driver's manifest is built into
# the executable (SOUND_BABOUND_DRIVER_MANIFEST), so the app checks the
# bundled driver against it.
#
# 1. scripts/build-driver-macos.sh builds and signs the driver (its slice
#    choice, signing rule and checks are kept; its listing tool stays next
#    to it and is not packaged).
# 2. The driver's manifest is written to target/release/driver-manifest.txt.
# 3. The app is built with that manifest bound, with the driver's slices:
#    when the driver is universal (arm64 and x86_64, which the driver build
#    chooses when both Rust targets are installed), the app is built for both
#    targets and combined with lipo; otherwise for the host only. The app's
#    slices must equal the driver's.
# 4. The Info.plist (English, declaring en and ru in CFBundleLocalizations)
#    is written and linted, then the Russian microphone permission text,
#    crates/app/macos/ru.lproj/InfoPlist.strings, is copied to
#    Contents/Resources/ru.lproj without resource forks, extended
#    attributes, ACLs or quarantine and linted.
# 5. The driver is copied into the bundle without resource forks, extended
#    attributes, ACLs or quarantine, its manifest regenerated from the copy
#    and compared with the bound one, and its signature verified.
# 6. The app is signed last (never with --deep), with the driver's identity
#    rule: Developer ID when SOUND_BABOUND_SIGN_IDENTITY is set, otherwise ad
#    hoc (`codesign --sign -`, for the machine that built it), and verified
#    with --strict --deep.
#
# Builds only; it opens no audio device, installs nothing and restarts no
# audio server.
set -euo pipefail

repo="$(cd -P "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

bash "$repo/scripts/build-driver-macos.sh"

# `cargo pkgid` prints e.g. `path+file:///…/crates/app#sound-babound@0.1.0`.
pkgid="$(cargo pkgid -p sound-babound)"
version="${pkgid##*[#@]}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "cannot read the version from '$pkgid'"

target_dir="${CARGO_TARGET_DIR:-$repo/target}"
mkdir -p "$target_dir/release"
# Absolute, since the build script resolves the manifest's path itself.
target_dir="$(cd -P "$target_dir" && pwd)"
release="$target_dir/release"
driver="$release/$DRIVER_BUNDLE"
driver_exe="$driver/Contents/MacOS/$DRIVER_EXECUTABLE"
[[ -d "$driver" && -f "$driver_exe" ]] || die "the driver build left no $driver"

archs="$(lipo -archs "$driver_exe")" || die "cannot read the slices of $driver_exe"
read -r -a slices <<<"$archs"
((${#slices[@]})) || die "$driver_exe has no slices"
manifest="$release/driver-manifest.txt"
write_driver_manifest "$driver" "${slices[@]}" >"$manifest.tmp" ||
    die "cannot write the manifest of $driver"
mv -f "$manifest.tmp" "$manifest"

# The slices as a sorted, space-separated set, for comparing.
slice_set() {
    tr ' ' '\n' <<<"$1" | sed '/^$/d' | LC_ALL=C sort | tr '\n' ' ' | sed 's/ $//'
}
driver_set="$(slice_set "$archs")"

app="$release/Sound-Babound.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/PlugIns"
app_exe="$app/Contents/MacOS/sound-babound"
if [[ "$driver_set" == "arm64 x86_64" ]]; then
    arm="aarch64-apple-darwin"
    intel="x86_64-apple-darwin"
    SOUND_BABOUND_DRIVER_MANIFEST="$manifest" cargo build --release -p sound-babound \
        --target "$arm" --target "$intel"
    lipo -create -output "$app_exe" \
        "$target_dir/$arm/release/sound-babound" "$target_dir/$intel/release/sound-babound"
    built="$(lipo -archs "$app_exe")" || die "cannot read the slices of $app_exe"
    [[ "$(slice_set "$built")" == "arm64 x86_64" ]] ||
        die "the universal app $app_exe lacks a slice (has: $built)"
else
    echo "note: the app follows the driver and is built for the host architecture only ($archs)" >&2
    SOUND_BABOUND_DRIVER_MANIFEST="$manifest" cargo build --release -p sound-babound
    cp "$release/sound-babound" "$app_exe"
fi
app_archs="$(lipo -archs "$app_exe")" || die "cannot read the slices of $app_exe"
[[ "$(slice_set "$app_archs")" == "$driver_set" ]] ||
    die "the app's slices ($app_archs) differ from the driver's ($archs)"
sed "s/@VERSION@/$version/g" crates/app/macos/Info.plist >"$app/Contents/Info.plist"
printf 'APPL????' >"$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist"

# The Russian microphone permission text, before the app is signed, so its
# seal covers it.
mkdir -p "$app/Contents/Resources/ru.lproj"
strings_ru="$app/Contents/Resources/ru.lproj/InfoPlist.strings"
ditto --norsrc --noextattr --noacl --noqtn crates/app/macos/ru.lproj/InfoPlist.strings "$strings_ru"
plutil -lint "$strings_ru"

# The driver, as signed, and nothing else in PlugIns.
copy="$app/Contents/PlugIns/$DRIVER_BUNDLE"
ditto --norsrc --noextattr --noacl --noqtn "$driver" "$copy"
copied="$release/driver-manifest.copy.txt"
write_driver_manifest "$copy" "${slices[@]}" >"$copied" ||
    die "cannot write the manifest of the copy $copy"
cmp -s "$manifest" "$copied" || die "the bundled driver differs from the bound manifest $manifest"
rm -f "$copied"
codesign --verify --strict "$copy"

# The app last, so its seal covers the signed driver; never --deep, which
# would re-sign the driver. No hardened runtime: under it the app would need
# the audio-input entitlement to capture the microphone, and this bundle
# carries no entitlements.
if [[ -n "${SOUND_BABOUND_SIGN_IDENTITY:-}" ]]; then
    sign=(codesign --force --timestamp --sign "$SOUND_BABOUND_SIGN_IDENTITY")
    signed_with="$SOUND_BABOUND_SIGN_IDENTITY"
else
    sign=(codesign --force --sign -)
    signed_with="ad hoc"
fi
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"

echo "built $app ($version, app $app_archs, driver $archs, signed $signed_with)"
