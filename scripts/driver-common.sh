# shellcheck shell=bash disable=SC2034
# Shared by the Sound-Babound Mic driver scripts (build, install, uninstall,
# notarize). Sourced, never run: it only defines constants and functions.
#
# The constants mirror crates/mic-driver/src/ids.rs; a unit test there checks
# that they match.

DRIVER_BUNDLE="SoundBaboundMic.driver"
DRIVER_EXECUTABLE="SoundBaboundMic"
DEVICE_UID="SoundBaboundMic_Device_UID"
FACTORY_UUID="BA6F5269-9AB2-4E56-8777-483C04525CE3"
FACTORY_SYMBOL="SoundBaboundMicFactory"
PLUGIN_TYPE_UUID="443ABAB8-E7B3-491A-B985-BEB9187030DB"
LIST_TOOL="sound-babound-mic-list"
HAL_PLUGIN_DIR="/Library/Audio/Plug-Ins/HAL"
COREAUDIOD_SERVICE="system/com.apple.audio.coreaudiod"
# How long install and uninstall wait for the device list to change, in s.
DEVICE_WAIT_SECONDS=30

# Prints an error naming the calling script and exits 1.
die() {
    echo "$(basename "$0"): $*" >&2
    exit 1
}

require_macos() {
    [[ "$(uname -s)" == "Darwin" ]] || die "macOS only"
}

require_root() {
    [[ "$(id -u)" -eq 0 ]] || die "run it with sudo"
}

# Succeeds when the running macOS is at least <major>.<minor>.
macos_at_least() {
    local want_major="$1" want_minor="$2" version major minor
    version="$(sw_vers -productVersion)"
    IFS=. read -r major minor _ <<<"$version"
    major="${major:-0}"
    minor="${minor:-0}"
    [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] || return 1
    ((major > want_major || (major == want_major && minor >= want_minor)))
}

# Restarts coreaudiod, which reloads the HAL plug-ins. All audio on the
# machine stops for a moment. From macOS 14.4 `launchctl kickstart` on the
# service is refused, so `killall` comes first there (launchd restarts the
# daemon); before 14.4 it is the other way round.
restart_audio_server() {
    echo "Restarting the audio server (coreaudiod)…"
    if macos_at_least 14 4; then
        killall coreaudiod || launchctl kickstart -k "$COREAUDIOD_SERVICE"
    else
        launchctl kickstart -k "$COREAUDIOD_SERVICE" || killall coreaudiod
    fi
}

# Looks for the device in one listing by <tool>. Returns 0 when the listing
# exited 0 and has a line whose first field is exactly the device UID, 1 when
# it exited 0 without one, and 2 when the listing failed (which never counts
# as present or absent).
device_listed() {
    local tool="$1" listing
    listing="$("$tool" 2>/dev/null)" || return 2
    if awk -F'\t' -v uid="$DEVICE_UID" '$1 == uid { found = 1 } END { exit !found }' <<<"$listing"; then
        return 0
    fi
    return 1
}

# Polls <tool> once a second for up to DEVICE_WAIT_SECONDS until the device is
# <present|absent>. Succeeds as soon as one listing shows that, fails on the
# timeout.
wait_for_device() {
    local want="$1" tool="$2" second status
    for ((second = 0; second < DEVICE_WAIT_SECONDS; second++)); do
        status=0
        device_listed "$tool" || status=$?
        if [[ "$want" == present && "$status" -eq 0 ]]; then
            return 0
        fi
        if [[ "$want" == absent && "$status" -eq 1 ]]; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# Prints the directory holding <name> (a file or a directory): <given> (a
# directory, or a path inside it) if set, else the first of the remaining
# arguments that holds it. Fails when none does.
find_artifact_dir() {
    local name="$1" given="$2" dir
    shift 2
    if [[ -n "$given" ]]; then
        # A completed directory name ends in "/".
        while [[ "$given" == */ && "$given" != / ]]; do
            given="${given%/}"
        done
        if [[ "$given" == *".driver" || -f "$given" ]]; then
            given="$(dirname "$given")"
        fi
        if [[ -e "$given/$name" ]]; then
            (cd "$given" && pwd)
            return 0
        fi
        return 1
    fi
    for dir in "$@"; do
        if [[ -e "$dir/$name" ]]; then
            (cd "$dir" && pwd)
            return 0
        fi
    done
    return 1
}

# Prints the signature details of <path> (`codesign -dv`, nothing useful for
# an unsigned one). The details are captured whole before any match: piping
# codesign into `grep -q` would let grep close the pipe at its first match,
# killing codesign with SIGPIPE, which `pipefail` turns into a failed match.
signature_details() {
    codesign -dv --verbose=2 "$1" 2>&1 || true
}

# Succeeds when <path> carries an ad hoc signature.
is_ad_hoc() {
    local details
    details="$(signature_details "$1")"
    grep -q '^Signature=adhoc' <<<"$details"
}

# Succeeds when <path> is signed with a Developer ID Application identity.
has_developer_id() {
    local details
    details="$(signature_details "$1")"
    grep -q '^Authority=Developer ID Application:' <<<"$details"
}
