//! The bundle gate: builds `Sound-Babound.app` with `scripts/bundle-macos.sh`
//! and checks that it carries exactly the signed driver its executable was
//! built against.
//!
//! It does nothing (but print a one-line note) unless
//! `SOUND_BABOUND_BUNDLE_CHECK=1` is set, so a plain `cargo test --workspace`
//! runs no packaging build:
//!
//! ```sh
//! SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos
//! ```
//!
//! The script runs in a target directory of its own under Cargo's test temp
//! dir, kept between runs, with no signing identity and no manifest given,
//! so it signs ad hoc. It only builds and signs: nothing is installed or
//! launched and no audio server is touched.
#![cfg(target_os = "macos")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const GATE: &str = "SOUND_BABOUND_BUNDLE_CHECK";

fn repo() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The v1 manifest of `bundle`, from the same generator the script uses.
fn manifest_of(repo: &Path, bundle: &Path, archs: &str) -> String {
    let output = Command::new("bash")
        .arg("-c")
        .arg(r#"source "$1" && write_driver_manifest "$2" $3"#)
        .arg("bash")
        .arg(repo.join("scripts/driver-common.sh"))
        .arg(bundle)
        .arg(archs)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "write_driver_manifest failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_app_bundle_carries_the_signed_driver_it_was_built_against() {
    if std::env::var(GATE).as_deref() != Ok("1") {
        eprintln!("bundle_macos: skipped; set {GATE}=1 to build and check the app bundle");
        return;
    }
    let repo = repo();
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-check");
    let output = Command::new("bash")
        .arg(repo.join("scripts/bundle-macos.sh"))
        .current_dir(&repo)
        .env("CARGO_TARGET_DIR", &target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("SOUND_BABOUND_SIGN_IDENTITY")
        .env_remove("SOUND_BABOUND_DRIVER_MANIFEST")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "bundle-macos.sh failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let release = target_dir.join("release");
    let app = release.join("Sound-Babound.app");
    let plugins = app.join("Contents/PlugIns");
    let driver = plugins.join("SoundBaboundMic.driver");
    let driver_exe = driver.join("Contents/MacOS/SoundBaboundMic");

    // PlugIns holds the driver and nothing else (the listing tool is not
    // packaged).
    let mut names: Vec<String> = fs::read_dir(&plugins)
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["SoundBaboundMic.driver"]);
    assert!(
        !app.join("Contents/MacOS/sound-babound-mic-list").exists()
            && !app.join("Contents/Resources").exists()
    );

    let verified = Command::new("codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "the app does not verify:\n{}",
        String::from_utf8_lossy(&verified.stderr)
    );

    // The copy's manifest is the one the executable was built against.
    let archs = Command::new("lipo")
        .arg("-archs")
        .arg(&driver_exe)
        .output()
        .unwrap();
    assert!(archs.status.success());
    let archs = String::from_utf8(archs.stdout).unwrap();
    let bound = fs::read_to_string(release.join("driver-manifest.txt")).unwrap();
    assert_eq!(manifest_of(&repo, &driver, archs.trim()), bound);
    assert!(
        bound.contains("file Contents/_CodeSignature/CodeResources "),
        "{bound}"
    );

    // The executable carries the bound manifest: every file line, digest
    // included.
    let exe = fs::read(app.join("Contents/MacOS/sound-babound")).unwrap();
    let digests: Vec<&str> = bound.lines().filter(|l| l.starts_with("file ")).collect();
    assert!(!digests.is_empty(), "{bound}");
    for line in digests {
        assert!(
            contains_bytes(&exe, line.as_bytes()),
            "the executable lacks the manifest line {line}"
        );
    }

    // No build machine path in the bundled driver.
    let home = std::env::var("HOME").unwrap();
    let home = home.trim_end_matches('/');
    let mut prefixes = vec![repo.to_str().unwrap().to_owned(), home.to_owned()];
    if let Ok(physical) = fs::canonicalize(home) {
        prefixes.push(physical.to_str().unwrap().to_owned());
    }
    let bytes = fs::read(&driver_exe).unwrap();
    for prefix in &prefixes {
        assert!(
            !contains_bytes(&bytes, prefix.as_bytes()),
            "{} contains {prefix}",
            driver_exe.display()
        );
    }
}
