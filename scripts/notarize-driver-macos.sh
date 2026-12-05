#!/usr/bin/env bash
# Packs the Developer ID signed driver into a notarized, stapled DMG. Human
# only (a maintainer with a Developer ID and a notarytool keychain profile):
#
#   SOUND_BABOUND_SIGN_IDENTITY="Developer ID Application: …" \
#   SOUND_BABOUND_NOTARY_PROFILE=<keychain profile> \
#       scripts/build-driver-macos.sh
#   SOUND_BABOUND_SIGN_IDENTITY=… SOUND_BABOUND_NOTARY_PROFILE=… \
#       scripts/notarize-driver-macos.sh
#
# The profile is made once with `xcrun notarytool store-credentials`; no
# credentials live in the repository. The DMG holds the bundle, the listing
# tool and the install and uninstall scripts, and is written to
# target/release/SoundBaboundMic-<version>.dmg.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=driver-common.sh
source "$repo/scripts/driver-common.sh"

require_macos

identity="${SOUND_BABOUND_SIGN_IDENTITY:-}"
profile="${SOUND_BABOUND_NOTARY_PROFILE:-}"
[[ -n "$identity" ]] || die "set SOUND_BABOUND_SIGN_IDENTITY to the Developer ID Application identity"
[[ -n "$profile" ]] || die "set SOUND_BABOUND_NOTARY_PROFILE to a notarytool keychain profile"

release="${CARGO_TARGET_DIR:-$repo/target}/release"
bundle="$release/$DRIVER_BUNDLE"
tool="$release/$LIST_TOOL"
[[ -d "$bundle" && -x "$tool" ]] ||
    die "build first: SOUND_BABOUND_SIGN_IDENTITY=… scripts/build-driver-macos.sh"

# Only a Developer ID signature can be notarized.
for path in "$bundle" "$tool"; do
    codesign --verify --strict "$path" || die "the signature of $path does not verify"
    if is_ad_hoc "$path" || ! codesign -dv --verbose=2 "$path" 2>&1 | grep -q '^Authority=Developer ID Application:'; then
        die "$path is not signed with a Developer ID Application identity; rebuild with SOUND_BABOUND_SIGN_IDENTITY set"
    fi
done

version="$(plutil -extract CFBundleShortVersionString raw -o - "$bundle/Contents/Info.plist")"
dmg="$release/SoundBaboundMic-$version.dmg"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
root="$stage/Sound-Babound Mic"
mkdir -p "$root"
ditto "$bundle" "$root/$DRIVER_BUNDLE"
ditto "$tool" "$root/$LIST_TOOL"
for script in install-driver-macos.sh uninstall-driver-macos.sh driver-common.sh; do
    cp "$repo/scripts/$script" "$root/$script"
done
chmod 755 "$root/install-driver-macos.sh" "$root/uninstall-driver-macos.sh"

rm -f "$dmg"
hdiutil create -volname "Sound-Babound Mic" -srcfolder "$root" -format UDZO -ov "$dmg"
codesign --force --timestamp --sign "$identity" "$dmg"
codesign --verify --strict "$dmg"

echo "Submitting $dmg for notarization (this waits for the result)…"
result="$stage/notarytool.json"
xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait --output-format json >"$result" || true
status="$(plutil -extract status raw -o - "$result" 2>/dev/null || true)"
id="$(plutil -extract id raw -o - "$result" 2>/dev/null || true)"
if [[ "$status" != "Accepted" ]]; then
    cat "$result" >&2
    if [[ -n "$id" ]]; then
        echo "The log: xcrun notarytool log $id --keychain-profile \"$profile\"" >&2
    fi
    die "notarization was not accepted (status: ${status:-unknown})"
fi

xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
spctl -a -t open --context context:primary-signature -v "$dmg"

echo "notarized and stapled $dmg"
