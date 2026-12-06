#!/usr/bin/env bash
# Installs the Sound-Babound Mic driver into /Library/Audio/Plug-Ins/HAL and
# restarts the audio server so it loads. Human only, with sudo:
#
#   sudo scripts/install-driver-macos.sh [<dir or SoundBaboundMic.driver>]
#
# The bundle and sound-babound-mic-list are taken from the argument, else
# from next to this script (the DMG), else from <repo>/target/release (after
# scripts/build-driver-macos.sh).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=driver-common.sh
source "$here/driver-common.sh"

require_macos
require_root

given="${1:-}"
dir="$(find_artifact_dir "$DRIVER_BUNDLE" "$given" "$here" "$here/../target/release")" ||
    die "no $DRIVER_BUNDLE found${given:+ in $given}; build it with scripts/build-driver-macos.sh or pass its directory"
bundle="$dir/$DRIVER_BUNDLE"
tool="$dir/$LIST_TOOL"
[[ -x "$tool" ]] || die "no $LIST_TOOL next to $bundle"

# Check the source before touching anything.
codesign --verify --strict "$bundle" || die "the signature of $bundle does not verify"
codesign --verify --strict "$tool" || die "the signature of $tool does not verify"
if is_ad_hoc "$bundle"; then
    echo "warning: $bundle is signed ad hoc (a local build); macOS may refuse to load it" >&2
fi

# The guard the app's install takes too, so no two installs or removals run
# at once.
guard=0
take_install_guard || guard=$?
case "$guard" in
0) ;;
2) die "another Sound-Babound Mic install or removal is running; try again once it has finished" ;;
*) die "cannot take the driver install guard in $PRIVATE_DIR" ;;
esac

echo "Installing $bundle"
echo "warning: all audio on this Mac stops for a moment while the audio server restarts" >&2

dest="$HAL_PLUGIN_DIR/$DRIVER_BUNDLE"
mkdir -p "$HAL_PLUGIN_DIR"
rm -rf "$dest"
# ditto keeps the extended attributes, the quarantine attribute included.
ditto "$bundle" "$dest"
chown -R root:wheel "$dest"
find "$dest" -type d -exec chmod "$DIR_MODE" {} +
find "$dest" -type f -exec chmod "$FILE_MODE" {} +
chmod "$EXEC_MODE" "$dest/Contents/MacOS/$DRIVER_EXECUTABLE"

status=0
echo "Waiting up to ${DEVICE_WAIT_SECONDS} s for the audio server to restart and \"Sound-Babound Mic\" to appear…"
restart_and_confirm present "$tool" || status=$?
case "$status" in
"$RESTART_CONFIRMED") ;;
"$RESTART_REPLACEMENT_UNCONFIRMED")
    die "the driver files were already copied to $dest, but the restart of the audio server is not confirmed: no new coreaudiod process was seen replacing the old one within ${DEVICE_WAIT_SECONDS} s. $RESTART_ADVICE"
    ;;
"$RESTART_UID_UNCONFIRMED")
    die "the driver files were already copied to $dest and the audio server restarted, but \"Sound-Babound Mic\" was not confirmed: it was not listed, or the listing failed, within ${DEVICE_WAIT_SECONDS} s; check Console.app for coreaudiod messages about $DRIVER_BUNDLE. $RESTART_ADVICE"
    ;;
*)
    die "the driver files were already copied to $dest, but the audio server was not restarted: both restart commands (killall coreaudiod and launchctl kickstart) failed. $RESTART_ADVICE"
    ;;
esac

echo "Installed: \"Sound-Babound Mic\" is available."
echo "Apps that were already running may need a restart to see the device."
