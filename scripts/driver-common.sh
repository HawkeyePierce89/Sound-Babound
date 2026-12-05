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
# How long install and uninstall wait, from the restart request, for a new
# audio server and the device list to change, in s.
DEVICE_WAIT_SECONDS=30
# The bound on one trigger listing while no audio server runs, in s.
TRIGGER_SECONDS=5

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

# The outcomes of restart_and_confirm, one exit status each.
RESTART_CONFIRMED=0
RESTART_REPLACEMENT_UNCONFIRMED=1
RESTART_UID_UNCONFIRMED=2
RESTART_FAILED=3
# What the install and uninstall scripts advise when an outcome is not
# confirmed. Advice, not a promise.
RESTART_ADVICE="Restarting the Mac, which also restarts the audio server, may help."

# Prints the current time in whole seconds. Tests override it.
now_seconds() {
    date +%s
}

# Prints the pid of the one running coreaudiod; fails when there is none or
# more than one (a handover). Tests override it.
audio_server_pid() {
    local pids
    pids="$(pgrep -x coreaudiod 2>/dev/null)" || return 1
    [[ "$pids" =~ ^[0-9]+$ ]] || return 1
    echo "$pids"
}

# Succeeds while the process <pid> exists. `ps` rather than `kill -0`, which
# fails for a process the caller may not signal. Tests override it.
process_alive() {
    ps -p "$1" >/dev/null 2>&1
}

# Restarts coreaudiod, which reloads the HAL plug-ins. All audio on the
# machine stops for a moment. From macOS 14.4 `launchctl kickstart` on the
# service is refused, so `killall` comes first there (launchd restarts the
# daemon); before 14.4 it is the other way round. Fails when both commands
# fail.
restart_audio_server() {
    echo "Restarting the audio server (coreaudiod)…"
    if macos_at_least 14 4; then
        killall coreaudiod || launchctl kickstart -k "$COREAUDIOD_SERVICE" || return 1
    else
        launchctl kickstart -k "$COREAUDIOD_SERVICE" || killall coreaudiod || return 1
    fi
    return 0
}

# The trigger when there is no listing tool: system_profiler's audio report
# is a HAL client too, so it makes launchd start coreaudiod. Its output is
# never read (it shows no UIDs). `exec`, so that listing_within's kill at the
# deadline reaches system_profiler itself. Tests override it.
audio_trigger() {
    exec system_profiler SPAudioDataType
}

# Runs <tool> in the background and polls it until <deadline> (in
# now_seconds), killing a listing still running then. Returns 0 for "listed"
# (the listing exited 0 and has a line whose first field is exactly the
# device UID), 1 for "not listed" (it exited 0 without one) and 2 for
# "unavailable" (the listing failed or timed out), which never counts as
# present or absent.
listing_within() {
    local deadline="$1" tool="$2" out pid status
    (($(now_seconds) < deadline)) || return 2
    out="$(mktemp "${TMPDIR:-/tmp}/sound-babound-listing.XXXXXX")" || return 2
    "$tool" >"$out" 2>/dev/null &
    pid=$!
    while kill -0 "$pid" 2>/dev/null; do
        if (($(now_seconds) >= deadline)); then
            {
                kill -KILL "$pid"
                wait "$pid"
            } 2>/dev/null
            rm -f "$out"
            return 2
        fi
        sleep 0.1
    done
    status=0
    wait "$pid" 2>/dev/null || status=$?
    if [[ "$status" -ne 0 ]]; then
        rm -f "$out"
        return 2
    fi
    status=1
    if awk -F'\t' -v uid="$DEVICE_UID" '$1 == uid { found = 1 } END { exit !found }' "$out"; then
        status=0
    fi
    rm -f "$out"
    return "$status"
}

# Restarts the audio server and confirms that it really restarted and that
# the device is then <present|absent> in a listing by <tool> (none when
# <tool> is empty). Everything happens within one DEVICE_WAIT_SECONDS window
# from the restart request, the time inside listings included:
#   - the old coreaudiod pid is read first; when it cannot be, the restart is
#     still requested, but the replacement cannot be confirmed;
#   - a replacement counts only once the old process is gone and a live
#     coreaudiod with another pid runs (no pid during the handover is not
#     evidence);
#   - launchd starts coreaudiod on demand (Mach services only, no KeepAlive
#     or RunAtLoad), so with no other audio client nothing would start the
#     replacement: while the old process is gone and no server runs, a
#     listing by <tool> (a HAL client), or audio_trigger without one, runs
#     as a trigger, bounded by TRIGGER_SECONDS and the window; its result is
#     ignored;
#   - only then is the device listed, each listing bounded by what is left of
#     the window, until a successful listing shows the wanted result.
# Returns RESTART_CONFIRMED, RESTART_REPLACEMENT_UNCONFIRMED,
# RESTART_UID_UNCONFIRMED (also with no <tool>) or RESTART_FAILED (both
# restart commands failed).
restart_and_confirm() {
    local want="$1" tool="$2" old_pid deadline pid status trigger_deadline
    old_pid="$(audio_server_pid)" || old_pid=""
    deadline=$(($(now_seconds) + DEVICE_WAIT_SECONDS))
    restart_audio_server || return "$RESTART_FAILED"
    [[ -n "$old_pid" ]] || return "$RESTART_REPLACEMENT_UNCONFIRMED"
    while :; do
        if ! process_alive "$old_pid"; then
            if pid="$(audio_server_pid)"; then
                if [[ "$pid" != "$old_pid" ]] && process_alive "$pid"; then
                    break
                fi
            elif (($(now_seconds) < deadline)); then
                # No server: a HAL client makes launchd start one. Only a
                # later listing, after the new pid is seen, confirms anything.
                trigger_deadline=$(($(now_seconds) + TRIGGER_SECONDS))
                ((trigger_deadline <= deadline)) || trigger_deadline="$deadline"
                listing_within "$trigger_deadline" "${tool:-audio_trigger}" || true
            fi
        fi
        (($(now_seconds) < deadline)) || return "$RESTART_REPLACEMENT_UNCONFIRMED"
        sleep 1
    done
    [[ -n "$tool" ]] || return "$RESTART_UID_UNCONFIRMED"
    while :; do
        status=0
        listing_within "$deadline" "$tool" || status=$?
        if [[ "$want" == present && "$status" -eq 0 ]]; then
            return "$RESTART_CONFIRMED"
        fi
        if [[ "$want" == absent && "$status" -eq 1 ]]; then
            return "$RESTART_CONFIRMED"
        fi
        (($(now_seconds) < deadline)) || return "$RESTART_UID_UNCONFIRMED"
        sleep 1
    done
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
