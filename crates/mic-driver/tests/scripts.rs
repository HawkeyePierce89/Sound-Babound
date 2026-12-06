#![cfg(target_os = "macos")]
//! The helpers of `scripts/driver-common.sh`, sourced by bash with fake tools
//! in a temp dir: `find_artifact_dir`, `listing_within` and
//! `restart_and_confirm` (with a fake clock that a stubbed `sleep` advances,
//! fake `audio_server_pid` and `process_alive` timelines, a server started
//! on demand by a trigger listing or, without a tool, by `audio_trigger`,
//! and fake restart commands), `macos_at_least` (with `sw_vers` stubbed) and
//! the signature checks `is_ad_hoc` and `has_developer_id` (with `codesign`
//! faked), the manifest generator `write_driver_manifest` (against the
//! app's fixture bundle and its checked-in manifest), the install guard
//! `take_install_guard` (with a fake `shlock` and `sysctl` in a temp root:
//! taken, busy, released, refused, and the same lock path as the app's root
//! transaction, run with its test profile), plus one run of
//! `scripts/build-driver-macos.sh` (ad hoc) whose artifacts are
//! checked for the install name, build machine paths and signatures. Nothing
//! here restarts the audio server or runs the real listing tool or
//! `system_profiler`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The device UID, read from its one definition in `src/ids.rs`.
fn device_uid() -> &'static str {
    const IDS: &str = include_str!("../src/ids.rs");
    let prefix = "pub const DEVICE_UID: &str = \"";
    let start = IDS.find(prefix).expect("DEVICE_UID in src/ids.rs") + prefix.len();
    let len = IDS[start..].find('"').unwrap();
    &IDS[start..start + len]
}

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "sound-babound-mic-scripts-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `script` in bash after sourcing `driver-common.sh`, with `args` as
/// `$1`, `$2`, …; returns the exit status and stdout.
fn run(script: &str, args: &[&str]) -> (i32, String) {
    let common = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/driver-common.sh");
    let output = Command::new("bash")
        .arg("-c")
        .arg(format!("set -u; source \"$0\"; {script}"))
        .arg(common)
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Asserts that `find_artifact_dir` printed `want`.
fn assert_found(found: (i32, String), want: &Path) {
    assert_eq!(found.0, 0, "{found:?}");
    assert_eq!(
        fs::canonicalize(found.1.trim()).unwrap(),
        fs::canonicalize(want).unwrap()
    );
}

/// Writes an executable fake listing tool printing `listing` and exiting
/// with `status`; every run appends a line to `<path>.runs`.
fn fake_tool(dir: &Path, name: &str, listing: &str, status: i32) -> PathBuf {
    let path = dir.join(name);
    let script = format!(
        "#!/bin/sh\necho run >> '{}.runs'\nprintf '%b' '{listing}'\nexit {status}\n",
        path.display()
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn runs(tool: &Path) -> usize {
    fs::read_to_string(format!("{}.runs", tool.display()))
        .map(|runs| runs.lines().count())
        .unwrap_or(0)
}

#[test]
fn find_artifact_dir_takes_a_directory_or_a_bundle_path_with_or_without_a_slash() {
    let tmp = TempDir::new();
    let release = tmp.0.join("release");
    let bundle = release.join("SoundBaboundMic.driver");
    fs::create_dir_all(bundle.join("Contents")).unwrap();
    fs::write(release.join("sound-babound-mic-list"), "").unwrap();
    let find = "find_artifact_dir \"$1\" \"$2\" \"${@:3}\"";

    for given in [
        text(&release).to_string(),
        format!("{}/", text(&release)),
        format!("{}//", text(&release)),
        text(&bundle).to_string(),
        format!("{}/", text(&bundle)),
    ] {
        for name in ["SoundBaboundMic.driver", "sound-babound-mic-list"] {
            assert_found(run(find, &[name, &given]), &release);
        }
    }
    // A path inside the directory, such as the tool itself.
    let tool = release.join("sound-babound-mic-list");
    assert_found(
        run(find, &["SoundBaboundMic.driver", text(&tool)]),
        &release,
    );

    // A given directory that lacks it fails, without trying the fallbacks.
    let empty = tmp.0.join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert_eq!(
        run(
            find,
            &["SoundBaboundMic.driver", text(&empty), text(&release)]
        )
        .0,
        1
    );

    // Nothing given: the first fallback that holds it.
    assert_found(
        run(
            find,
            &["SoundBaboundMic.driver", "", text(&empty), text(&release)],
        ),
        &release,
    );
    assert_eq!(
        run(find, &["SoundBaboundMic.driver", "", text(&empty)]).0,
        1
    );
}

/// The fakes `restart_and_confirm` runs against, defined in bash before the
/// call. They keep their state in files under `$fake` (the first argument),
/// since some are called in command substitutions:
/// - the clock, in tenths of a second: `now_seconds` prints whole seconds,
///   and the stubbed `sleep` advances it by its argument (0.1 or 1) after a
///   real pause (50 ms for a listing poll, 10 ms otherwise), so a background
///   listing gets real time to run: a listing that takes up to 2 s in real
///   time still fits the window, also under the load of parallel tests;
/// - the coreaudiod timeline: line `n` of `$fake/pids` is the server's pid
///   during second `n` (the last line holds from then on, an empty line means
///   no server); `audio_server_pid` prints the current one and
///   `process_alive` succeeds for it only; a server started on demand: when
///   `$fake/demand` holds a pid, it runs in place of "no server" once
///   `$fake/triggered` exists (which a trigger tool creates, and so does
///   `audio_trigger`, the trigger without a tool, which also appends to
///   `$fake/audio-trigger`, so the real `system_profiler` never runs);
/// - `killall` and `launchctl` append their names to `$fake/calls` and exit
///   with `$fake/killall` and `$fake/launchctl` (0 when missing);
///   `macos_at_least` says 14.4 or later unless `$fake/older` exists.
const FAKES: &str = r#"
fake="$1"
DEVICE_WAIT_SECONDS=5
echo 0 > "$fake/clock"
now_seconds() { echo $(( $(cat "$fake/clock") / 10 )); }
sleep() {
    local step=10 pause=0.01
    if [[ "$1" == 0.1 ]]; then step=1; pause=0.05; fi
    /bin/sleep "$pause"
    echo $(( $(cat "$fake/clock") + step )) > "$fake/clock"
}
server_pid() { sed -n "$(( $(now_seconds) + 1 ))p" "$fake/pids"; }
current_pid() {
    local pid lines
    lines="$(wc -l < "$fake/pids")"
    if (( $(now_seconds) < lines )); then pid="$(server_pid)"; else pid="$(tail -n 1 "$fake/pids")"; fi
    if [[ -z "$pid" && -e "$fake/demand" && -e "$fake/triggered" ]]; then pid="$(cat "$fake/demand")"; fi
    echo "$pid"
}
audio_server_pid() { local pid; pid="$(current_pid)"; [[ -n "$pid" ]] || return 1; echo "$pid"; }
process_alive() { [[ "$1" == "$(current_pid)" ]]; }
killall() { echo killall >> "$fake/calls"; return "$(cat "$fake/killall" 2>/dev/null || echo 0)"; }
launchctl() { echo launchctl >> "$fake/calls"; return "$(cat "$fake/launchctl" 2>/dev/null || echo 0)"; }
macos_at_least() { [[ ! -e "$fake/older" ]]; }
audio_trigger() { echo run >> "$fake/audio-trigger"; touch "$fake/triggered"; }
"#;

/// What one `restart_and_confirm` call did.
#[derive(Debug)]
struct Confirm {
    status: i32,
    /// The fake clock when it returned, in whole seconds.
    ended_at: u64,
    /// The restart commands it ran, in order.
    calls: Vec<String>,
}

/// Runs `restart_and_confirm <want> <tool>` under `set -euo pipefail`, as the
/// install scripts do, against the fakes of [`FAKES`] in `dir`, with the
/// server timeline `pids` (one entry per second).
fn confirm(dir: &Path, pids: &[&str], want: &str, tool: &str) -> Confirm {
    fs::create_dir_all(dir).unwrap();
    let mut timeline = pids.join("\n");
    timeline.push('\n');
    fs::write(dir.join("pids"), timeline).unwrap();
    let script = format!(
        "set -eo pipefail; {FAKES}\nstatus=0; restart_and_confirm \"$2\" \"$3\" || status=$?; echo \"result $status $(now_seconds)\""
    );
    let (code, stdout) = run(&script, &[text(dir), want, tool]);
    assert_eq!(code, 0, "{stdout}");
    let last = stdout.lines().last().unwrap();
    let mut fields = last.strip_prefix("result ").unwrap().split(' ');
    let status = fields.next().unwrap().parse().unwrap();
    let ended_at = fields.next().unwrap().parse().unwrap();
    let calls = fs::read_to_string(dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    Confirm {
        status,
        ended_at,
        calls,
    }
}

const CONFIRMED: i32 = 0;
const REPLACEMENT_UNCONFIRMED: i32 = 1;
const UID_UNCONFIRMED: i32 = 2;
const RESTART_FAILED: i32 = 3;
/// `DEVICE_WAIT_SECONDS` in [`FAKES`].
const WINDOW: u64 = 5;

#[test]
fn the_outcome_codes_match_the_helpers() {
    let (code, stdout) = run(
        "echo $RESTART_CONFIRMED $RESTART_REPLACEMENT_UNCONFIRMED $RESTART_UID_UNCONFIRMED $RESTART_FAILED",
        &[],
    );
    assert_eq!(code, 0);
    assert_eq!(
        stdout.trim(),
        format!("{CONFIRMED} {REPLACEMENT_UNCONFIRMED} {UID_UNCONFIRMED} {RESTART_FAILED}")
    );
}

#[test]
fn a_new_server_and_a_listing_with_the_device_confirm_the_install() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let tool = fake_tool(&tmp.0, "present", &format!("{uid}\\tMic\\n"), 0);
    let result = confirm(
        &tmp.0.join("fake"),
        &["100", "", "200"],
        "present",
        text(&tool),
    );
    assert_eq!(result.status, CONFIRMED, "{result:?}");
    assert_eq!(result.calls, ["killall"]);
    assert!(result.ended_at <= WINDOW, "{result:?}");
    // One trigger while no server ran, one confirming listing.
    assert_eq!(runs(&tool), 2);
}

#[test]
fn a_listing_starts_a_server_launchd_runs_on_demand() {
    let tmp = TempDir::new();
    let fake = tmp.0.join("fake");
    fs::create_dir_all(&fake).unwrap();
    // No server comes up on its own: only a client asking for one starts it.
    fs::write(fake.join("demand"), "200").unwrap();
    let tool = tmp.0.join("trigger");
    let uid = device_uid();
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\necho run >> '{0}.runs'\ntouch '{1}/triggered'\nprintf '%b' '{uid}\\tMic\\n'\nexit 0\n",
            tool.display(),
            fake.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let result = confirm(&fake, &["100", ""], "present", text(&tool));
    assert_eq!(result.status, CONFIRMED, "{result:?}");
    assert!(result.ended_at <= WINDOW, "{result:?}");
    // The trigger listed the device too, but only the listing after the new
    // pid was seen confirmed it.
    assert_eq!(runs(&tool), 2);
}

#[test]
fn the_old_server_still_running_leaves_the_replacement_unconfirmed() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let tool = fake_tool(&tmp.0, "present", &format!("{uid}\\tMic\\n"), 0);
    let result = confirm(&tmp.0.join("fake"), &["100"], "present", text(&tool));
    assert_eq!(result.status, REPLACEMENT_UNCONFIRMED, "{result:?}");
    assert_eq!(result.ended_at, WINDOW, "{result:?}");
    // No listing before a replacement is seen.
    assert_eq!(runs(&tool), 0);

    // No server at all after the old one is not a replacement either, even
    // though the trigger listings, whose results count for nothing, list the
    // device.
    let result = confirm(&tmp.0.join("gone"), &["100", ""], "present", text(&tool));
    assert_eq!(result.status, REPLACEMENT_UNCONFIRMED, "{result:?}");
    assert_eq!(result.ended_at, WINDOW, "{result:?}");
    assert!(runs(&tool) >= 1);
}

#[test]
fn an_unreadable_old_pid_still_restarts_but_confirms_no_replacement() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let tool = fake_tool(&tmp.0, "present", &format!("{uid}\\tMic\\n"), 0);
    let result = confirm(&tmp.0.join("fake"), &["", "200"], "present", text(&tool));
    assert_eq!(result.status, REPLACEMENT_UNCONFIRMED, "{result:?}");
    assert_eq!(result.calls, ["killall"]);
    assert_eq!(runs(&tool), 0);
}

#[test]
fn both_restart_commands_failing_is_a_failed_restart() {
    let tmp = TempDir::new();
    let fake = tmp.0.join("fake");
    fs::create_dir_all(&fake).unwrap();
    fs::write(fake.join("killall"), "1").unwrap();
    fs::write(fake.join("launchctl"), "1").unwrap();
    let uid = device_uid();
    let tool = fake_tool(&tmp.0, "present", &format!("{uid}\\tMic\\n"), 0);
    let result = confirm(&fake, &["100", "", "200"], "present", text(&tool));
    assert_eq!(result.status, RESTART_FAILED, "{result:?}");
    assert_eq!(result.calls, ["killall", "launchctl"]);
    assert_eq!(runs(&tool), 0);

    // One failing command falls back to the other.
    let fake = tmp.0.join("fallback");
    fs::create_dir_all(&fake).unwrap();
    fs::write(fake.join("killall"), "1").unwrap();
    let result = confirm(&fake, &["100", "", "200"], "present", text(&tool));
    assert_eq!(result.status, CONFIRMED, "{result:?}");
    assert_eq!(result.calls, ["killall", "launchctl"]);
}

#[test]
fn before_macos_14_4_launchctl_comes_first_with_killall_as_the_fallback() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let tool = fake_tool(&tmp.0, "present", &format!("{uid}\\tMic\\n"), 0);
    let older = |name: &str| {
        let fake = tmp.0.join(name);
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join("older"), "").unwrap();
        fake
    };

    let result = confirm(&older("clean"), &["100", "", "200"], "present", text(&tool));
    assert_eq!(result.status, CONFIRMED, "{result:?}");
    assert_eq!(result.calls, ["launchctl"]);

    let fake = older("fallback");
    fs::write(fake.join("launchctl"), "1").unwrap();
    let result = confirm(&fake, &["100", "", "200"], "present", text(&tool));
    assert_eq!(result.status, CONFIRMED, "{result:?}");
    assert_eq!(result.calls, ["launchctl", "killall"]);

    let fake = older("failed");
    fs::write(fake.join("launchctl"), "1").unwrap();
    fs::write(fake.join("killall"), "1").unwrap();
    let result = confirm(&fake, &["100", "", "200"], "present", text(&tool));
    assert_eq!(result.status, RESTART_FAILED, "{result:?}");
    assert_eq!(result.calls, ["launchctl", "killall"]);
}

#[test]
fn failed_listings_until_the_deadline_leave_the_device_unconfirmed() {
    let tmp = TempDir::new();
    let uid = device_uid();
    for (index, want) in ["present", "absent"].into_iter().enumerate() {
        let tool = fake_tool(
            &tmp.0,
            &format!("failing{index}"),
            &format!("{uid}\\tMic\\n"),
            1,
        );
        let result = confirm(
            &tmp.0.join(format!("fake{index}")),
            &["100", "200"],
            want,
            text(&tool),
        );
        assert_eq!(result.status, UID_UNCONFIRMED, "{want} {result:?}");
        assert_eq!(result.ended_at, WINDOW, "{want} {result:?}");
        // However many listings fit, depending on how long each took.
        assert!(runs(&tool) >= 1, "{want} {result:?}");
    }
}

#[test]
fn a_stalled_listing_is_killed_at_the_deadline() {
    let tmp = TempDir::new();
    let tool = tmp.0.join("stalled");
    let pid_file = tmp.0.join("stalled.pid");
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 600\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();

    let started = Instant::now();
    let result = confirm(&tmp.0.join("fake"), &["100", "200"], "present", text(&tool));
    assert_eq!(result.status, UID_UNCONFIRMED, "{result:?}");
    // The whole call ends within the window, on the fake clock and well
    // before the tool would have.
    assert_eq!(result.ended_at, WINDOW, "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(60));
    let pid = fs::read_to_string(&pid_file).unwrap();
    let alive = Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "the stalled listing {} still runs", pid.trim());
}

#[test]
fn absent_is_confirmed_only_by_a_successful_listing_without_the_device() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let cases = [
        ("gone", "Other\\tA\\n".to_string(), 0, CONFIRMED),
        ("empty", String::new(), 0, CONFIRMED),
        ("listed", format!("{uid}\\tMic\\n"), 0, UID_UNCONFIRMED),
        ("failed", String::new(), 1, UID_UNCONFIRMED),
    ];
    for (name, listing, tool_status, want) in cases {
        let tool = fake_tool(&tmp.0, name, &listing, tool_status);
        let result = confirm(
            &tmp.0.join(format!("fake-{name}")),
            &["100", "200"],
            "absent",
            text(&tool),
        );
        assert_eq!(result.status, want, "{name} {result:?}");
        assert!(result.ended_at <= WINDOW, "{name} {result:?}");
    }

    // A present device is confirmed only by a listing with it.
    let tool = fake_tool(&tmp.0, "without", "Other\\tA\\n", 0);
    let result = confirm(
        &tmp.0.join("fake-without"),
        &["100", "200"],
        "present",
        text(&tool),
    );
    assert_eq!(result.status, UID_UNCONFIRMED, "{result:?}");
}

#[test]
fn no_listing_tool_confirms_the_replacement_but_not_the_device() {
    let tmp = TempDir::new();
    let result = confirm(&tmp.0.join("fake"), &["100", "200"], "absent", "");
    assert_eq!(result.status, UID_UNCONFIRMED, "{result:?}");
    // It returned as soon as the replacement was seen.
    assert!(result.ended_at < WINDOW, "{result:?}");

    let result = confirm(&tmp.0.join("old"), &["100"], "absent", "");
    assert_eq!(result.status, REPLACEMENT_UNCONFIRMED, "{result:?}");
}

#[test]
fn without_a_listing_tool_the_audio_trigger_starts_a_server_launchd_runs_on_demand() {
    let tmp = TempDir::new();
    let fake = tmp.0.join("fake");
    fs::create_dir_all(&fake).unwrap();
    // No server comes up on its own: only a client asking for one starts it.
    fs::write(fake.join("demand"), "200").unwrap();
    let result = confirm(&fake, &["100", ""], "absent", "");
    assert_eq!(result.status, UID_UNCONFIRMED, "{result:?}");
    assert!(result.ended_at < WINDOW, "{result:?}");
    let triggers = fs::read_to_string(fake.join("audio-trigger")).unwrap();
    assert_eq!(triggers.lines().count(), 1, "{triggers}");

    // A replacement that comes up on its own needs no trigger.
    let fake = tmp.0.join("own");
    let result = confirm(&fake, &["100", "200"], "absent", "");
    assert_eq!(result.status, UID_UNCONFIRMED, "{result:?}");
    assert!(!fake.join("audio-trigger").exists());
}

#[test]
fn listing_within_reports_listed_not_listed_and_unavailable() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let within = format!("{FAKES}\nlisting_within 5 \"$2\"");
    let fake = tmp.0.join("fake");
    fs::create_dir_all(&fake).unwrap();
    fs::write(fake.join("pids"), "100\n").unwrap();
    for (name, listing, tool_status, want) in [
        ("listed", format!("Other\\tA\\n{uid}\\tMic\\n"), 0, 0),
        ("not-listed", format!("Other\\t{uid}\\n{uid}2\\tX\\n"), 0, 1),
        ("empty", String::new(), 0, 1),
        ("failed", format!("{uid}\\tMic\\n"), 1, 2),
    ] {
        let tool = fake_tool(&tmp.0, name, &listing, tool_status);
        assert_eq!(run(&within, &[text(&fake), text(&tool)]).0, want, "{name}");
    }
    // A deadline already reached runs nothing.
    let tool = fake_tool(&tmp.0, "late", &format!("{uid}\\tMic\\n"), 0);
    assert_eq!(
        run(
            &format!("{FAKES}\nlisting_within 0 \"$2\""),
            &[text(&fake), text(&tool)]
        )
        .0,
        2
    );
    assert_eq!(runs(&tool), 0);
}

#[test]
fn macos_at_least_compares_major_and_minor() {
    let at_least =
        "fake_version=\"$1\"; sw_vers() { echo \"$fake_version\"; }; macos_at_least \"$2\" \"$3\"";
    for (version, major, minor, ok) in [
        ("14.4", "14", "4", true),
        ("14.4.1", "14", "4", true),
        ("14.10", "14", "4", true),
        ("15.0", "14", "4", true),
        ("26.1", "14", "4", true),
        ("14.3.1", "14", "4", false),
        ("13.7", "14", "4", false),
        ("14", "14", "4", false),
        ("14", "14", "0", true),
        ("garbage", "14", "0", false),
        ("", "11", "0", false),
    ] {
        assert_eq!(
            run(at_least, &[version, major, minor]).0 == 0,
            ok,
            "{version} >= {major}.{minor}"
        );
    }
}

/// Writes an executable fake `codesign` into `dir` that prints `first` on
/// stderr, then many more lines, as the real one does after the line a check
/// matches.
fn fake_codesign(dir: &Path, first: &str) {
    let path = dir.join("codesign");
    let script = format!(
        "#!/bin/sh\n{{ printf '%s\\n' 'Executable=/x' '{first}'; i=0; while [ $i -lt 20000 ]; do echo \"Sealed Resources line $i\"; i=$((i+1)); done; }} >&2\n"
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn signature_checks_match_under_pipefail_with_output_after_the_match() {
    let tmp = TempDir::new();
    let check = "set -o pipefail; PATH=\"$1:$PATH\"; \"$2\" /some/path";
    let cases = [
        ("Signature=adhoc", "is_ad_hoc", 0),
        ("Signature=adhoc", "has_developer_id", 1),
        (
            "Authority=Developer ID Application: Someone (TEAM)",
            "has_developer_id",
            0,
        ),
        (
            "Authority=Developer ID Application: Someone (TEAM)",
            "is_ad_hoc",
            1,
        ),
        (
            "Authority=Apple Development: Someone",
            "has_developer_id",
            1,
        ),
    ];
    for (index, (first, helper, want)) in cases.into_iter().enumerate() {
        let dir = tmp.0.join(format!("case{index}"));
        fs::create_dir_all(&dir).unwrap();
        fake_codesign(&dir, first);
        // Repeated, since the failure it guards against was a race.
        for _ in 0..5 {
            assert_eq!(
                run(check, &[text(&dir), helper]).0,
                want,
                "{helper} {first}"
            );
        }
    }
}

/// Whether `haystack` contains `needle` as bytes.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// `scripts/build-driver-macos.sh` (which only builds and signs, ad hoc here)
/// in a target directory of its own under Cargo's test temp dir, kept between
/// runs so only the first one builds from scratch. Checked independently of
/// the script's own checks: the driver's install name is `@rpath/…` on every
/// slice, neither artifact contains the checkout or the home directory, and
/// both signatures verify.
#[test]
fn the_driver_build_leaves_no_build_machine_path_and_a_neutral_install_name() {
    let repo = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("driver-build");
    let output = Command::new("bash")
        .arg(repo.join("scripts/build-driver-macos.sh"))
        .current_dir(&repo)
        .env("CARGO_TARGET_DIR", &target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("SOUND_BABOUND_SIGN_IDENTITY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let release = target_dir.join("release");
    let bundle = release.join("SoundBaboundMic.driver");
    let driver = bundle.join("Contents/MacOS/SoundBaboundMic");
    let tool = release.join("sound-babound-mic-list");

    let ids = Command::new("otool")
        .args(["-arch", "all", "-D"])
        .arg(&driver)
        .output()
        .unwrap();
    assert!(ids.status.success());
    let ids = String::from_utf8(ids.stdout).unwrap();
    let names: Vec<&str> = ids.lines().filter(|line| !line.ends_with(':')).collect();
    assert!(!names.is_empty(), "{ids}");
    assert!(
        names.iter().all(|name| *name == "@rpath/SoundBaboundMic"),
        "{ids}"
    );

    let home = std::env::var("HOME").unwrap();
    let home = home.trim_end_matches('/');
    let mut prefixes = vec![repo.to_str().unwrap().to_owned(), home.to_owned()];
    if let Ok(physical) = fs::canonicalize(home) {
        prefixes.push(physical.to_str().unwrap().to_owned());
    }
    for file in [&driver, &tool] {
        let bytes = fs::read(file).unwrap();
        for prefix in &prefixes {
            assert!(
                !contains_bytes(&bytes, prefix.as_bytes()),
                "{} contains {prefix}",
                file.display()
            );
        }
    }

    for artifact in [&bundle, &tool] {
        let verified = Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(artifact)
            .status()
            .unwrap();
        assert!(verified.success(), "{} does not verify", artifact.display());
    }
}

/// The app's driver fixture: a tiny bundle and its checked-in manifest.
fn manifest_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/testdata/driver-fixture")
}

const WRITE_MANIFEST: &str = "write_driver_manifest \"$1\" arm64 x86_64";

#[test]
fn the_manifest_generator_reproduces_the_fixture_manifest_byte_for_byte() {
    let fixture = manifest_fixture();
    let want = fs::read_to_string(fixture.join("manifest.txt")).unwrap();
    let bundle = fixture.join("Fixture.driver");
    for given in [text(&bundle).to_string(), format!("{}/", text(&bundle))] {
        assert_eq!(run(WRITE_MANIFEST, &[&given]), (0, want.clone()));
    }
    // The slices are listed as given.
    let (status, out) = run("write_driver_manifest \"$1\" x86_64", &[text(&bundle)]);
    assert_eq!(status, 0);
    assert!(out.starts_with("sound-babound-mic-manifest 1\narch x86_64\ndir Contents\n"));
}

/// The entries come in byte order whatever the caller's locale: a signed
/// bundle's `_CodeSignature` (`_` is 0x5F) sorts after `MacOS`, where a
/// UTF-8 collation would put it first.
#[test]
fn the_manifest_generator_sorts_by_bytes_under_any_locale() {
    let tmp = TempDir::new();
    let bundle = fixture_bundle_copy(&tmp);
    fs::create_dir(bundle.join("Contents/_CodeSignature")).unwrap();
    fs::write(bundle.join("Contents/_CodeSignature/CodeResources"), "x").unwrap();
    fs::write(bundle.join("Contents/a_lower"), "x").unwrap();
    let (status, out) = run(
        &format!("export LANG=en_US.UTF-8 LC_COLLATE=en_US.UTF-8; unset LC_ALL; {WRITE_MANIFEST}"),
        &[text(&bundle)],
    );
    assert_eq!(status, 0);
    let paths: Vec<&str> = out
        .lines()
        .skip(3)
        .map(|line| line.split(' ').nth(1).unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "Contents",
            "Contents/Info.plist",
            "Contents/MacOS",
            "Contents/MacOS/Fixture",
            "Contents/_CodeSignature",
            "Contents/_CodeSignature/CodeResources",
            "Contents/a_lower",
        ],
        "{out}"
    );
}

/// A copy of the fixture bundle in a temp dir.
fn fixture_bundle_copy(tmp: &TempDir) -> PathBuf {
    let bundle = tmp.0.join("Fixture.driver");
    let status = Command::new("cp")
        .arg("-R")
        .arg(manifest_fixture().join("Fixture.driver"))
        .arg(&bundle)
        .status()
        .unwrap();
    assert!(status.success());
    bundle
}

#[test]
fn the_manifest_generator_refuses_links_fifos_and_bad_names() {
    let tmp = TempDir::new();
    let bundle = fixture_bundle_copy(&tmp);
    assert_eq!(run(WRITE_MANIFEST, &[text(&bundle)]).0, 0);

    let refused = |bundle: &Path, what: &str| {
        let (status, out) = run(WRITE_MANIFEST, &[text(bundle)]);
        assert_ne!(status, 0, "{what}");
        assert_eq!(out, "", "{what}: nothing is printed");
    };

    let link = bundle.join("Contents/Resources");
    std::os::unix::fs::symlink("MacOS", &link).unwrap();
    refused(&bundle, "a link");
    fs::remove_file(&link).unwrap();

    let fifo = bundle.join("Contents/MacOS/pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    refused(&bundle, "a FIFO");
    fs::remove_file(&fifo).unwrap();

    for name in [".DS_Store", "-flag", "with space", "new\nline", "café"] {
        let path = bundle.join("Contents").join(name);
        fs::write(&path, "x").unwrap();
        refused(&bundle, name);
        fs::remove_file(&path).unwrap();
    }

    // The bundle itself as a link, and unknown or repeated slices.
    let linked = tmp.0.join("Linked.driver");
    std::os::unix::fs::symlink(&bundle, &linked).unwrap();
    refused(&linked, "a linked bundle");
    for args in ["ppc", "arm64 arm64", ""] {
        let (status, out) = run(
            &format!("write_driver_manifest \"$1\" {args}"),
            &[text(&bundle)],
        );
        assert_ne!(status, 0, "{args:?}");
        assert_eq!(out, "");
    }
    // Everything removed again: the copy is accepted.
    assert_eq!(run(WRITE_MANIFEST, &[text(&bundle)]).0, 0);
}

// ---- The install guard ---------------------------------------------------------

const BOOT: &str = "01234567-89AB-CDEF-0123-456789ABCDEF";

/// A temp root laid out like the system for the guard: `Library/Application
/// Support` and `private/tmp`, every directory 755.
fn guard_root(tmp: &TempDir) -> PathBuf {
    let root = fs::canonicalize(&tmp.0).unwrap().join("root");
    for dir in [
        "",
        "Library",
        "Library/Application Support",
        "private",
        "private/tmp",
    ] {
        let path = if dir.is_empty() {
            root.clone()
        } else {
            root.join(dir)
        };
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    root
}

fn private_dir(root: &Path) -> PathBuf {
    root.join("Library/Application Support/Sound-Babound")
}

fn guard_lock(root: &Path) -> PathBuf {
    private_dir(root).join(format!("driver-install.{BOOT}.lock"))
}

/// Points take_install_guard at the temp root `$1` (owned by the caller and
/// the root's group), with a no-op `chown`, a fixed boot session and a fake
/// `shlock` that records its lock path in `$1/shlock.calls` and fails while
/// the lock exists.
const GUARD_FAKES: &str = r#"
GUARD_ROOT="$1"
GUARD_UID="$(id -u)"
GUARD_GID="$(stat -f %g "$1")"
chown() { :; }
sysctl() { echo 01234567-89AB-CDEF-0123-456789ABCDEF; }
shlock() {
    echo "$4" >> "$GUARD_ROOT/shlock.calls"
    [[ ! -e "$4" ]] || return 1
    echo "$2" > "$4"
}
"#;

fn guard_run(root: &Path, script: &str) -> (i32, String) {
    run(&format!("{GUARD_FAKES}\n{script}"), &[text(root)])
}

#[test]
fn the_guard_is_taken_and_released_on_exit() {
    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let (status, out) = guard_run(
        &root,
        r#"take_install_guard; echo "status=$?"; echo "held=$(cat "$INSTALL_GUARD_LOCK")"; echo "pid=$$""#,
    );
    assert_eq!(status, 0, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "status=0", "{out}");
    assert_eq!(
        lines[1].strip_prefix("held="),
        lines[2].strip_prefix("pid="),
        "{out}"
    );
    assert!(!guard_lock(&root).exists(), "released on exit");
    let private = private_dir(&root);
    let meta = fs::symlink_metadata(&private).unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o700);
}

#[test]
fn a_held_guard_is_busy_and_kept() {
    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let private = private_dir(&root);
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(guard_lock(&root), "1\n").unwrap();
    let (_, out) = guard_run(&root, r#"take_install_guard; echo "status=$?""#);
    assert_eq!(out.trim(), "status=2");
    assert_eq!(fs::read_to_string(guard_lock(&root)).unwrap(), "1\n");
}

#[test]
fn the_guard_is_not_released_once_the_lock_holds_another_pid() {
    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let (status, out) = guard_run(
        &root,
        r#"take_install_guard || exit 9; echo 999999 > "$INSTALL_GUARD_LOCK""#,
    );
    assert_eq!(status, 0, "{out}");
    assert_eq!(fs::read_to_string(guard_lock(&root)).unwrap(), "999999\n");
}

#[test]
fn an_unsafe_private_dir_or_boot_session_refuses_the_guard() {
    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let private = private_dir(&root);
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o770)).unwrap();
    let (_, out) = guard_run(&root, r#"take_install_guard; echo "status=$?""#);
    assert_eq!(out.trim(), "status=1");
    assert!(!root.join("shlock.calls").exists(), "no lock tried");
    assert_eq!(
        fs::symlink_metadata(&private).unwrap().permissions().mode() & 0o7777,
        0o770,
        "never narrowed"
    );

    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    fs::set_permissions(
        root.join("Library/Application Support"),
        fs::Permissions::from_mode(0o775),
    )
    .unwrap();
    let (_, out) = guard_run(&root, r#"take_install_guard; echo "status=$?""#);
    assert_eq!(out.trim(), "status=1");
    assert!(!private_dir(&root).exists());

    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let (_, out) = guard_run(
        &root,
        r#"sysctl() { echo garbage; }; take_install_guard; echo "status=$?""#,
    );
    assert_eq!(out.trim(), "status=1");
    assert!(!root.join("shlock.calls").exists(), "no lock tried");
}

/// Writes an executable stub `name` into `bin`.
fn stub(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_guard_uses_the_same_lock_path_as_the_apps_root_transaction() {
    const TRANSACTION: &str = include_str!("../../app/macos/driver-install.sh");
    let tmp = TempDir::new();
    let root = guard_root(&tmp);
    let bin = fs::canonicalize(&tmp.0).unwrap().join("bin");
    fs::create_dir(&bin).unwrap();
    for name in ["chown", "killall", "launchctl", "pgrep", "sw_vers"] {
        stub(&bin, name, "exit 0");
    }
    stub(&bin, "sysctl", &format!("echo {BOOT}"));
    let calls = root.join("transaction-shlock.calls");
    stub(
        &bin,
        "shlock",
        &format!("echo \"$4\" >> '{}'\nexit 1", calls.display()),
    );
    let euid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
    let output = Command::new("/usr/bin/env")
        .args(["-i", "PATH=/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL=C"])
        .args(["/bin/bash", "-p", "-c", TRANSACTION])
        .arg("sound-babound-driver-install")
        .arg("test")
        .arg(&root)
        .arg(&bin)
        .arg(euid.trim())
        .arg(tmp.0.join("source"))
        .arg("sound-babound-mic-manifest 1\narch arm64\n")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.lines().any(|l| l == "SBTX1 busy"), "{stdout}");
    let transaction_lock = fs::read_to_string(&calls).unwrap();

    let (_, out) = guard_run(&root, r#"take_install_guard; echo "status=$?""#);
    assert_eq!(out.trim(), "status=0");
    let guard_lock_path = fs::read_to_string(root.join("shlock.calls")).unwrap();
    assert_eq!(transaction_lock, guard_lock_path);
    assert_eq!(transaction_lock.trim(), text(&guard_lock(&root)));
}
