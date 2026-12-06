# The Sound-Babound Mic driver install's root transaction. POSIX sh, run as
#
#   /bin/bash -p -c <this text> sound-babound-driver-install <profile…> <source> <manifest>
#
# (bash by its own path, since /bin/sh may select dash, which has no -p) by
# the elevation wrapper (`do shell script … with administrator
# privileges`), with the profile `system`, or by the app's tests with the
# profile `test <root> <bin> <expected-euid>`, unprivileged, in a temp dir.
# <source> is the absolute path of the bundled SoundBaboundMic.driver and
# <manifest> the v1 manifest text built into the app.
#
# In order: the privilege check, the manifest, the root-private directory and
# its ancestors, the per-boot guard, the HAL folder's and the staging
# parent's ancestors and volume, the recovery of abandoned staging, a fresh
# staging directory, the bounded copy of exactly the manifest's entries, the
# ownership, modes and quarantine, the check against the manifest and the
# signature, the commit (with a rollback), the cleanup, and the restart
# request. It prints the diagnostic line `SBUID1 ruid=<n> euid=<n>` and then
# exactly one result line starting with `SBTX1 ` (see
# crates/app/src/install/driver.rs), and exits 0 after it.
#
# Every tool runs through its absolute-path variable; no further shell is
# ever started (the bounded copy jobs are subshells, which are forks). No
# `set -e`: every step is checked explicitly.
#
# The `NAME=value` constants below mirror scripts/driver-common.sh; a test in
# crates/app/src/install/driver.rs checks that they agree.

set -u
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
IFS='
	 '
umask 077
LC_ALL=C
export LC_ALL

HAL_PLUGIN_DIR=/Library/Audio/Plug-Ins/HAL
DRIVER_BUNDLE=SoundBaboundMic.driver
DRIVER_EXECUTABLE=SoundBaboundMic
COREAUDIOD_SERVICE=system/com.apple.audio.coreaudiod
PRIVATE_DIR='/Library/Application Support/Sound-Babound'
DRIVER_INSTALL_GUARD_PREFIX=driver-install.
DIR_MODE=755
FILE_MODE=644
EXEC_MODE=755
KILLALL_FIRST_MAJOR=14
KILLALL_FIRST_MINOR=4
MANIFEST_HEADER='sound-babound-mic-manifest 1'
MANIFEST_MAX_ENTRIES=64
MANIFEST_MAX_FILE_BYTES=33554432

# The probe's directory (for the root-only operation), the staging parent's
# name, the bound on one file copy (in 0.1 s ticks of the watchdog's sleep)
# and the quarantine attribute.
PROBE_DIR=/private/tmp
STAGING_NAME=driver-staging
COPY_SECONDS=10
QUARANTINE=com.apple.quarantine

NL='
'
# The manifest's path alphabet in byte order, for the order check.
ALPHA='+-./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz'

STAGE=
LOCK=

# Prints the result line and ends the transaction.
finish() {
    printf 'SBTX1 %s\n' "$1"
    exit 0
}

# Removes this attempt's staging directory, if any, and reports <step> as
# the step that stopped the transaction before anything was committed.
fail() {
    if [ -n "$STAGE" ]; then
        "$RM" -rf "$STAGE" >/dev/null 2>&1
    fi
    finish "not-committed $1"
}

# The EXIT trap: releases the guard, but only while the lock still holds our
# pid.
# shellcheck disable=SC2329 # the EXIT trap calls it
release_guard() {
    if [ -n "$LOCK" ]; then
        held=
        { read -r held <"$LOCK" || [ -n "$held" ]; } 2>/dev/null
        if [ "$held" = "$$" ]; then
            "$RM" -f "$LOCK" >/dev/null 2>&1
        fi
    fi
}

# ---- The profile ------------------------------------------------------------

PROFILE_OK=no
ROOT=
BIN=
EXPECTED_EUID=
SRC=
MANIFEST=
case "${1-}" in
system)
    if [ "$#" -eq 3 ]; then
        PROFILE='system'
        SRC=$2
        MANIFEST=$3
        PROFILE_OK=yes
    fi
    ;;
test)
    if [ "$#" -eq 6 ]; then
        PROFILE='test'
        ROOT=$2
        BIN=$3
        EXPECTED_EUID=$4
        SRC=$5
        MANIFEST=$6
        PROFILE_OK=yes
    fi
    ;;
esac
[ "$PROFILE_OK" = yes ] || PROFILE=none

# Prints the tool <name>: the test profile's stub in <bin> when there is one,
# otherwise <system path>.
pick() {
    if [ "$PROFILE" = test ] && [ -x "$BIN/$1" ]; then
        printf '%s' "$BIN/$1"
    else
        printf '%s' "$2"
    fi
}

ID=$(pick id /usr/bin/id)
SYSCTL=$(pick sysctl /usr/sbin/sysctl)
SHLOCK=$(pick shlock /usr/bin/shlock)
HEAD=$(pick head /usr/bin/head)
SHASUM=$(pick shasum /usr/bin/shasum)
STAT=$(pick stat /usr/bin/stat)
FIND=$(pick find /usr/bin/find)
XATTR=$(pick xattr /usr/bin/xattr)
CODESIGN=$(pick codesign /usr/bin/codesign)
CHOWN=$(pick chown /usr/sbin/chown)
CHMOD=$(pick chmod /bin/chmod)
MKDIR=$(pick mkdir /bin/mkdir)
MV=$(pick mv /bin/mv)
RM=$(pick rm /bin/rm)
MKTEMP=$(pick mktemp /usr/bin/mktemp)
SLEEP=$(pick sleep /bin/sleep)
PGREP=$(pick pgrep /usr/bin/pgrep)
KILLALL=$(pick killall /usr/bin/killall)
LAUNCHCTL=$(pick launchctl /bin/launchctl)
SW_VERS=$(pick sw_vers /usr/bin/sw_vers)

# Succeeds when <text> is a plain decimal number.
is_number() {
    case "$1" in
    '' | *[!0-9]*) return 1 ;;
    esac
    return 0
}

# ---- The privilege check ----------------------------------------------------

RUID=$("$ID" -ru 2>/dev/null)
EUID_NOW=$("$ID" -u 2>/dev/null)
if ! is_number "$RUID" || ! is_number "$EUID_NOW"; then
    finish "not-committed privileges"
fi
printf 'SBUID1 ruid=%s euid=%s\n' "$RUID" "$EUID_NOW"

case "$PROFILE" in
system)
    [ "$EUID_NOW" -eq 0 ] || finish "not-committed privileges"
    OWNER_UID=0
    OWNER_GID=0
    STOP=/
    ;;
test)
    # Never as root, and only with the root directory real and the
    # dangerous tools stubbed.
    is_number "$EXPECTED_EUID" || finish "not-committed privileges"
    [ "$EXPECTED_EUID" -ne 0 ] || finish "not-committed privileges"
    [ "$EUID_NOW" -ne 0 ] || finish "not-committed privileges"
    [ "$EUID_NOW" -eq "$EXPECTED_EUID" ] || finish "not-committed privileges"
    for stub in chown killall launchctl pgrep sw_vers sysctl; do
        [ -x "$BIN/$stub" ] || finish "not-committed privileges"
    done
    case "$ROOT" in
    /*) ;;
    *) finish "not-committed privileges" ;;
    esac
    case "$ROOT" in
    */) finish "not-committed privileges" ;;
    esac
    ROOT_INFO=$("$STAT" -f '%HT|%g' "$ROOT" 2>/dev/null) || finish "not-committed privileges"
    case "$ROOT_INFO" in
    'Directory|'*) ;;
    *) finish "not-committed privileges" ;;
    esac
    OWNER_UID=$EUID_NOW
    OWNER_GID=${ROOT_INFO#*|}
    STOP=$ROOT
    ;;
*)
    finish "not-committed privileges"
    ;;
esac

# The root-only operation: only root may give a file away.
PROBE=$("$MKTEMP" "$ROOT$PROBE_DIR/sound-babound-priv.XXXXXX" 2>/dev/null) ||
    finish "not-committed privileges"
if ! "$CHOWN" 1:1 "$PROBE" >/dev/null 2>&1; then
    "$RM" -f "$PROBE" >/dev/null 2>&1
    finish "not-committed privileges"
fi
"$RM" -f "$PROBE" >/dev/null 2>&1

PRIVATE=$ROOT$PRIVATE_DIR
HAL=$ROOT$HAL_PLUGIN_DIR
STAGING_PARENT=$PRIVATE/$STAGING_NAME
DEST=$HAL/$DRIVER_BUNDLE

# ---- The manifest -----------------------------------------------------------

# Succeeds when <path> is components matching [A-Za-z0-9_][A-Za-z0-9._+-]*
# joined by "/".
path_ok() {
    case "$1" in
    '' | /* | */ | *//* | *[!A-Za-z0-9._+/-]*) return 1 ;;
    esac
    case "/$1" in
    */[.+-]*) return 1 ;;
    esac
    return 0
}

# Succeeds when the grammar-checked <a> sorts strictly before <b> in byte
# order.
path_before() {
    pb_a=$1
    pb_b=$2
    while :; do
        [ -n "$pb_b" ] || return 1
        [ -n "$pb_a" ] || return 0
        pb_ca=${pb_a%"${pb_a#?}"}
        pb_cb=${pb_b%"${pb_b#?}"}
        if [ "$pb_ca" != "$pb_cb" ]; then
            pb_pa=${ALPHA%%"$pb_ca"*}
            pb_pb=${ALPHA%%"$pb_cb"*}
            [ "${#pb_pa}" -lt "${#pb_pb}" ]
            return
        fi
        pb_a=${pb_a#?}
        pb_b=${pb_b#?}
    done
}

# Checks the manifest against the v1 grammar, the order, the listed parents
# and the limits, and keeps its entries in ENTRIES (`d <path>` or
# `f <path> <length> <sha256>` lines), their paths in NAMES (between
# newlines) and their number in COUNT.
ENTRIES=
NAMES=$NL
COUNT=0
validate_manifest() {
    case "$MANIFEST" in
    *"$NL") ;;
    *) return 1 ;;
    esac
    vm_body=${MANIFEST%"$NL"}
    vm_first=yes
    vm_archs=' '
    vm_prev=
    vm_dirs=$NL
    while IFS= read -r vm_line; do
        if [ "$vm_first" = yes ]; then
            [ "$vm_line" = "$MANIFEST_HEADER" ] || return 1
            vm_first=no
            continue
        fi
        case "$vm_line" in
        '' | ' '* | *' ' | *'  '*) return 1 ;;
        esac
        IFS=' '
        set -f
        # shellcheck disable=SC2086
        set -- $vm_line
        set +f
        IFS=$NL
        case "$1" in
        arch)
            [ "$#" -eq 2 ] || return 1
            [ "$COUNT" -eq 0 ] || return 1
            case "$2" in
            arm64 | x86_64) ;;
            *) return 1 ;;
            esac
            case "$vm_archs" in
            *" $2 "*) return 1 ;;
            esac
            vm_archs="$vm_archs$2 "
            ;;
        dir | file)
            [ "$vm_archs" != ' ' ] || return 1
            if [ "$1" = dir ]; then
                [ "$#" -eq 2 ] || return 1
            else
                [ "$#" -eq 4 ] || return 1
            fi
            path_ok "$2" || return 1
            if [ "$COUNT" -gt 0 ]; then
                path_before "$vm_prev" "$2" || return 1
            fi
            case "$2" in
            */*)
                case "$vm_dirs" in
                *"$NL${2%/*}$NL"*) ;;
                *) return 1 ;;
                esac
                ;;
            esac
            [ "$COUNT" -lt "$MANIFEST_MAX_ENTRIES" ] || return 1
            if [ "$1" = dir ]; then
                vm_dirs="$vm_dirs$2$NL"
                ENTRIES="${ENTRIES}d $2$NL"
            else
                case "$3" in
                0) ;;
                [1-9]*) is_number "$3" || return 1 ;;
                *) return 1 ;;
                esac
                [ "${#3}" -le 9 ] || return 1
                [ "$3" -le "$MANIFEST_MAX_FILE_BYTES" ] || return 1
                [ "${#4}" -eq 64 ] || return 1
                case "$4" in
                *[!0-9a-f]*) return 1 ;;
                esac
                ENTRIES="${ENTRIES}f $2 $3 $4$NL"
            fi
            NAMES="$NAMES$2$NL"
            COUNT=$((COUNT + 1))
            vm_prev=$2
            ;;
        *) return 1 ;;
        esac
    done <<EOF
$vm_body
EOF
    IFS='
	 '
    [ "$vm_first" = no ] || return 1
    [ "$vm_archs" != ' ' ] || return 1
    return 0
}

validate_manifest || {
    IFS='
	 '
    finish "not-committed manifest"
}

# ---- The private directory and the guard -------------------------------------

# Succeeds when <dir> and every ancestor up to STOP are real directories
# (not links) owned by OWNER_UID and not writable by group or other.
chain_ok() {
    co_dir=$1
    while :; do
        co_info=$("$STAT" -f '%HT|%u|%03Lp' "$co_dir" 2>/dev/null) || return 1
        case "$co_info" in
        "Directory|$OWNER_UID|"*) ;;
        *) return 1 ;;
        esac
        case "${co_info##*|}" in
        ?[2367]? | ??[2367]) return 1 ;;
        esac
        [ "$co_dir" != "$STOP" ] || return 0
        [ "$co_dir" != / ] || return 1
        co_dir=${co_dir%/*}
        [ -n "$co_dir" ] || co_dir=/
    done
}

# Succeeds when <dir> is exactly OWNER_UID:OWNER_GID with mode 700, and it
# and its ancestors pass chain_ok.
private_ok() {
    po_info=$("$STAT" -f '%HT|%u|%g|%Mp%03Lp' "$1" 2>/dev/null) || return 1
    [ "$po_info" = "Directory|$OWNER_UID|$OWNER_GID|0700" ] || return 1
    chain_ok "$1"
}

# Creates <dir> (mode 700, OWNER_UID:OWNER_GID) when it is absent; never
# narrows or adopts an existing one.
make_private() {
    if [ ! -e "$1" ] && [ ! -L "$1" ]; then
        "$MKDIR" -m 700 "$1" >/dev/null 2>&1 || return 1
        "$CHOWN" "$OWNER_UID:$OWNER_GID" "$1" >/dev/null 2>&1 || return 1
    fi
    return 0
}

chain_ok "${PRIVATE%/*}" || finish "not-committed ancestors"
make_private "$PRIVATE" || finish "not-committed ancestors"
private_ok "$PRIVATE" || finish "not-committed ancestors"

BOOT=$("$SYSCTL" -n kern.bootsessionuuid 2>/dev/null) || finish "not-committed guard"
H='[0-9A-Fa-f]'
# shellcheck disable=SC2254
case "$BOOT" in
$H$H$H$H$H$H$H$H-$H$H$H$H-$H$H$H$H-$H$H$H$H-$H$H$H$H$H$H$H$H$H$H$H$H) ;;
*) finish "not-committed guard" ;;
esac

GUARD=$PRIVATE/$DRIVER_INSTALL_GUARD_PREFIX$BOOT.lock
# shlock's status does not tell contention from other failures; with the
# directory just checked as root-private, every failure counts as busy.
# Within one boot, shlock itself reclaims a lock whose pid is dead (once the
# lock is more than a second old).
"$SHLOCK" -p "$$" -f "$GUARD" >/dev/null 2>&1 || finish busy
LOCK=$GUARD
trap release_guard EXIT
trap 'exit 1' HUP INT TERM

# Other boots' locks are never consulted; remove them.
for old_lock in "$PRIVATE/$DRIVER_INSTALL_GUARD_PREFIX"*.lock; do
    [ "$old_lock" != "$GUARD" ] || continue
    [ -e "$old_lock" ] || [ -L "$old_lock" ] || continue
    "$RM" -f "$old_lock" >/dev/null 2>&1
done

# ---- The HAL folder, the staging parent and the recovery ---------------------

if [ ! -e "$HAL" ] && [ ! -L "$HAL" ]; then
    chain_ok "${HAL%/*}" || finish "not-committed ancestors"
    "$MKDIR" -m "$DIR_MODE" "$HAL" >/dev/null 2>&1 || finish "not-committed ancestors"
    "$CHOWN" "$OWNER_UID:$OWNER_GID" "$HAL" >/dev/null 2>&1 || finish "not-committed ancestors"
fi
chain_ok "$HAL" || finish "not-committed ancestors"
make_private "$STAGING_PARENT" || finish "not-committed ancestors"
private_ok "$STAGING_PARENT" || finish "not-committed ancestors"

HAL_DEV=$("$STAT" -f %d "$HAL" 2>/dev/null) || finish "not-committed staging"
STAGING_DEV=$("$STAT" -f %d "$STAGING_PARENT" 2>/dev/null) || finish "not-committed staging"
[ "$HAL_DEV" = "$STAGING_DEV" ] || finish "not-committed staging"

# Abandoned staging (an interrupted attempt, a failed cleanup, the old bundle
# of an interrupted reinstall) goes first.
for leftover in "$STAGING_PARENT"/stage-*; do
    [ -e "$leftover" ] || [ -L "$leftover" ] || continue
    "$RM" -rf "$leftover" >/dev/null 2>&1 || finish "not-committed staging"
done

STAGE=$("$MKTEMP" -d "$STAGING_PARENT/stage-XXXXXX" 2>/dev/null) || {
    STAGE=
    finish "not-committed staging"
}
STAGED=$STAGE/$DRIVER_BUNDLE

# ---- The copy -----------------------------------------------------------------

case "$SRC" in
/*) ;;
*) fail copy ;;
esac
[ "$("$STAT" -f %HT "$SRC" 2>/dev/null)" = Directory ] || fail copy
"$MKDIR" "$STAGED" >/dev/null 2>&1 || fail copy

# Copies at most <length>+1 bytes of <from> to <to>, killed after
# COPY_SECONDS, so a FIFO swapped in cannot hang root.
bounded_copy() {
    (exec "$HEAD" -c "$(($3 + 1))") <"$1" >"$2" 2>/dev/null &
    bc_job=$!
    ("$SLEEP" "$COPY_SECONDS" && kill -KILL "$bc_job") >/dev/null 2>&1 &
    bc_dog=$!
    bc_status=0
    wait "$bc_job" || bc_status=$?
    kill "$bc_dog" >/dev/null 2>&1
    wait "$bc_dog" 2>/dev/null
    return "$bc_status"
}

while IFS=' ' read -r kind rel len sum; do
    [ -n "$kind" ] || continue
    from=$SRC/$rel
    to=$STAGED/$rel
    type=$("$STAT" -f %HT "$from" 2>/dev/null) || fail copy
    if [ "$kind" = d ]; then
        [ "$type" = Directory ] || fail copy
        "$MKDIR" "$to" >/dev/null 2>&1 || fail copy
    else
        [ "$type" = 'Regular File' ] || fail copy
        bounded_copy "$from" "$to" "$len" || fail copy
        size=$("$STAT" -f %z "$to" 2>/dev/null) || fail copy
        [ "$size" = "$len" ] || fail copy
    fi
done <<EOF
$ENTRIES
EOF

# Succeeds when the tree at <dir> holds exactly the manifest's paths and
# nothing but directories and regular files.
exact_tree() {
    et_special=$(cd "$1" && "$FIND" . -mindepth 1 ! -type d ! -type f -print 2>/dev/null) || return 1
    [ -z "$et_special" ] || return 1
    et_listing=$(cd "$1" && "$FIND" . -mindepth 1 -print 2>/dev/null) || return 1
    et_count=0
    while IFS= read -r et_line; do
        [ -n "$et_line" ] || continue
        case "$et_line" in
        ./*) ;;
        *) return 1 ;;
        esac
        case "$NAMES" in
        *"$NL${et_line#./}$NL"*) ;;
        *) return 1 ;;
        esac
        et_count=$((et_count + 1))
    done <<EOF
$et_listing
EOF
    [ "$et_count" -eq "$COUNT" ]
}

exact_tree "$SRC" || fail extra-entry

# ---- Ownership, modes and quarantine -----------------------------------------

# Gives the staged <to> its owner and <mode>, no ACL, and the quarantine
# value of <from>, if it carries one.
set_metadata() {
    "$CHOWN" "$OWNER_UID:$OWNER_GID" "$1" >/dev/null 2>&1 || return 1
    "$CHMOD" -N "$1" >/dev/null 2>&1 || return 1
    "$CHMOD" "$3" "$1" >/dev/null 2>&1 || return 1
    sm_names=$("$XATTR" "$2" 2>/dev/null) || return 1
    case "$NL$sm_names$NL" in
    *"$NL$QUARANTINE$NL"*)
        sm_value=$("$XATTR" -p "$QUARANTINE" "$2" 2>/dev/null) || return 1
        "$XATTR" -w "$QUARANTINE" "$sm_value" "$1" >/dev/null 2>&1 || return 1
        ;;
    esac
    return 0
}

set_metadata "$STAGED" "$SRC" "$DIR_MODE" || fail metadata
while IFS=' ' read -r kind rel len sum; do
    [ -n "$kind" ] || continue
    if [ "$kind" = d ]; then
        mode=$DIR_MODE
    elif [ "$rel" = "Contents/MacOS/$DRIVER_EXECUTABLE" ]; then
        mode=$EXEC_MODE
    else
        mode=$FILE_MODE
    fi
    set_metadata "$STAGED/$rel" "$SRC/$rel" "$mode" || fail metadata
done <<EOF
$ENTRIES
EOF

# ---- The check ----------------------------------------------------------------

exact_tree "$STAGED" || fail verify
while IFS=' ' read -r kind rel len sum; do
    [ -n "$kind" ] || continue
    type=$("$STAT" -f %HT "$STAGED/$rel" 2>/dev/null) || fail verify
    if [ "$kind" = d ]; then
        [ "$type" = Directory ] || fail verify
    else
        [ "$type" = 'Regular File' ] || fail verify
        size=$("$STAT" -f %z "$STAGED/$rel" 2>/dev/null) || fail verify
        [ "$size" = "$len" ] || fail verify
        got=$("$SHASUM" -a 256 <"$STAGED/$rel" 2>/dev/null) || fail verify
        [ "${got%% *}" = "$sum" ] || fail verify
    fi
done <<EOF
$ENTRIES
EOF

"$CODESIGN" --verify --strict "$STAGED" >/dev/null 2>&1 || fail signature

# ---- The commit ---------------------------------------------------------------

REPLACED=no
if [ -e "$DEST" ] || [ -L "$DEST" ]; then
    "$MV" "$DEST" "$STAGE/old" >/dev/null 2>&1 || fail commit
    REPLACED=yes
fi
if [ -e "$DEST" ] || [ -L "$DEST" ] || ! "$MV" "$STAGED" "$DEST" >/dev/null 2>&1; then
    if [ "$REPLACED" = yes ]; then
        if [ -e "$DEST" ] || [ -L "$DEST" ] || ! "$MV" "$STAGE/old" "$DEST" >/dev/null 2>&1; then
            # The old bundle stays at its staging path.
            finish nothing-in-place
        fi
    fi
    fail commit
fi

CLEANUP=ok
"$RM" -rf "$STAGE" >/dev/null 2>&1 || CLEANUP=failed
STAGE=

# ---- The restart --------------------------------------------------------------

PID=none
pids=$("$PGREP" -x coreaudiod 2>/dev/null)
if is_number "$pids"; then
    PID=$pids
fi

version=$("$SW_VERS" -productVersion 2>/dev/null)
major=${version%%.*}
minor=${version#"$major"}
minor=${minor#.}
minor=${minor%%.*}
[ -n "$minor" ] || minor=0
killall_first=no
if is_number "$major" && is_number "$minor" && [ "${#major}" -le 4 ] && [ "${#minor}" -le 4 ]; then
    if [ "$major" -gt "$KILLALL_FIRST_MAJOR" ] ||
        { [ "$major" -eq "$KILLALL_FIRST_MAJOR" ] && [ "$minor" -ge "$KILLALL_FIRST_MINOR" ]; }; then
        killall_first=yes
    fi
fi

RESTART=requested
if [ "$killall_first" = yes ]; then
    "$KILLALL" coreaudiod >/dev/null 2>&1 ||
        "$LAUNCHCTL" kickstart -k "$COREAUDIOD_SERVICE" >/dev/null 2>&1 ||
        RESTART=failed
else
    "$LAUNCHCTL" kickstart -k "$COREAUDIOD_SERVICE" >/dev/null 2>&1 ||
        "$KILLALL" coreaudiod >/dev/null 2>&1 ||
        RESTART=failed
fi

finish "committed replaced=$REPLACED pid=$PID restart=$RESTART cleanup=$CLEANUP"
