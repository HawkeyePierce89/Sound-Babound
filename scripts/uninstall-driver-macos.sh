#!/usr/bin/env bash
# Removes the Sound-Babound Mic driver from /Library/Audio/Plug-Ins/HAL and
# restarts the audio server. Human only, with sudo:
#
#   sudo scripts/uninstall-driver-macos.sh [<dir holding sound-babound-mic-list>]
#
# sound-babound-mic-list, which confirms the removal, is taken from the
# argument, else from next to this script (the DMG), else from
# <repo>/target/release.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=driver-common.sh
source "$here/driver-common.sh"

require_macos
require_root

given="${1:-}"
tool=""
if dir="$(find_artifact_dir "$LIST_TOOL" "$given" "$here" "$here/../target/release")"; then
    tool="$dir/$LIST_TOOL"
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

dest="$HAL_PLUGIN_DIR/$DRIVER_BUNDLE"
if [[ ! -e "$dest" ]]; then
    echo "$dest is not installed; nothing to remove."
    exit 0
fi

echo "Removing $dest"
echo "warning: all audio on this Mac stops for a moment while the audio server restarts" >&2
rm -rf "$dest"

have_tool=1
if [[ -z "$tool" || ! -x "$tool" ]]; then
    have_tool=0
    tool=""
fi

status=0
echo "Waiting up to ${DEVICE_WAIT_SECONDS} s for the audio server to restart${tool:+ and \"Sound-Babound Mic\" to disappear}…"
restart_and_confirm absent "$tool" || status=$?
case "$status" in
"$RESTART_CONFIRMED") ;;
"$RESTART_REPLACEMENT_UNCONFIRMED")
    die "removed $dest, but the restart of the audio server is not confirmed: no new coreaudiod process was seen replacing the old one within ${DEVICE_WAIT_SECONDS} s. $RESTART_ADVICE"
    ;;
"$RESTART_UID_UNCONFIRMED")
    if [[ "$have_tool" -eq 0 ]]; then
        die "removed $dest and the audio server restarted, but the removal is not confirmed: no $LIST_TOOL found${given:+ in $given}. $RESTART_ADVICE"
    fi
    # Only a listing that exited 0 and lacks the device counts.
    die "removed $dest and the audio server restarted, but the removal is not confirmed: the device was still listed, or the listing failed, for ${DEVICE_WAIT_SECONDS} s. $RESTART_ADVICE"
    ;;
*)
    die "removed $dest, but the audio server was not restarted: both restart commands (killall coreaudiod and launchctl kickstart) failed. $RESTART_ADVICE"
    ;;
esac

echo "Uninstalled: \"Sound-Babound Mic\" is gone."
