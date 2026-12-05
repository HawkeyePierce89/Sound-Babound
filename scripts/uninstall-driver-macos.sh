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

dest="$HAL_PLUGIN_DIR/$DRIVER_BUNDLE"
if [[ ! -e "$dest" ]]; then
    echo "$dest is not installed; nothing to remove."
    exit 0
fi

echo "Removing $dest"
echo "warning: all audio on this Mac stops for a moment while the audio server restarts" >&2
rm -rf "$dest"

restart_audio_server

if [[ -z "$tool" || ! -x "$tool" ]]; then
    echo "Removed $dest, but the removal is not confirmed: no $LIST_TOOL found${given:+ in $given}." >&2
    exit 1
fi

# Only a listing that exited 0 and lacks the device counts.
echo "Waiting up to ${DEVICE_WAIT_SECONDS} s for \"Sound-Babound Mic\" to disappear…"
if ! wait_for_device absent "$tool"; then
    echo "Removed $dest, but the removal is not confirmed: the device was still listed, or the listing failed, for ${DEVICE_WAIT_SECONDS} s." >&2
    exit 1
fi

echo "Uninstalled: \"Sound-Babound Mic\" is gone."
