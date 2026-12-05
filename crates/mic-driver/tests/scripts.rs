#![cfg(target_os = "macos")]
//! The helpers of `scripts/driver-common.sh`, sourced by bash with fake tools
//! in a temp dir: `find_artifact_dir`, `device_listed`, `wait_for_device`
//! (with `sleep` stubbed), `macos_at_least` (with `sw_vers` stubbed) and the
//! signature checks `is_ad_hoc` and `has_developer_id` (with `codesign` faked).
//! Nothing here restarts the audio server or runs the real listing tool.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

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

#[test]
fn device_listed_counts_only_a_successful_listing() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let present = fake_tool(&tmp.0, "present", &format!("Other\\tA\\n{uid}\\tMic\\n"), 0);
    let absent = fake_tool(
        &tmp.0,
        "absent",
        &format!("Other\\t{uid}\\n{uid}2\\tNot it\\n"),
        0,
    );
    let empty = fake_tool(&tmp.0, "empty", "", 0);
    let failing = fake_tool(&tmp.0, "failing", &format!("{uid}\\tMic\\n"), 1);
    let listed = "device_listed \"$1\"";
    assert_eq!(run(listed, &[text(&present)]).0, 0);
    assert_eq!(run(listed, &[text(&absent)]).0, 1);
    assert_eq!(run(listed, &[text(&empty)]).0, 1);
    assert_eq!(run(listed, &[text(&failing)]).0, 2);
}

#[test]
fn wait_for_device_never_counts_a_failed_listing() {
    let tmp = TempDir::new();
    let uid = device_uid();
    let wait = "sleep() { :; }; DEVICE_WAIT_SECONDS=3; wait_for_device \"$1\" \"$2\"";
    let cases = [
        ("present", format!("{uid}\\tMic\\n"), 0, 0, 1),
        ("present", String::new(), 0, 1, 3),
        ("present", format!("{uid}\\tMic\\n"), 1, 1, 3),
        ("absent", String::new(), 0, 0, 1),
        ("absent", format!("{uid}\\tMic\\n"), 0, 1, 3),
        ("absent", String::new(), 1, 1, 3),
    ];
    for (index, (want, listing, tool_status, status, listings)) in cases.into_iter().enumerate() {
        let tool = fake_tool(&tmp.0, &format!("tool{index}"), &listing, tool_status);
        assert_eq!(
            run(wait, &[want, text(&tool)]).0,
            status,
            "{want} {listing:?} {tool_status}"
        );
        assert_eq!(runs(&tool), listings, "{want} {listing:?} {tool_status}");
    }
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
