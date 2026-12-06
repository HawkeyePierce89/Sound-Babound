//! Whether the build binds a Sound-Babound Mic driver manifest, pure but for
//! the manifest's read and its checked copy.
//!
//! `build.rs` includes this file through `#[path]` (as it does `embed.rs`)
//! and only reads the environment and prints the `rerun-if` lines, then
//! writes the generated text to `driver_manifest.rs`, which
//! `install::driver_manifest()` includes. The app compiles it only in its
//! tests.
//!
//! `scripts/bundle-macos.sh` sets [`VARIABLE`] to the manifest it wrote for
//! the driver it bundles. Without it nothing is bound (`None`). With it, on
//! macOS, the file must be a valid v1 manifest (otherwise the build fails);
//! its checked bytes are copied to `OUT_DIR` and the generated expression
//! includes that copy. With it on any other target the build fails, since
//! only macOS bundles the driver.

use std::fs;
use std::path::Path;

use super::manifest::Manifest;

/// The variable naming the manifest file to bind.
pub const VARIABLE: &str = "SOUND_BABOUND_DRIVER_MANIFEST";

/// The name of the manifest's copy in `OUT_DIR`.
pub const COPY: &str = "driver-manifest.txt";

/// The generated expression when nothing is bound.
const NONE: &str = "None";

/// Decides what the build binds and returns the body of
/// `driver_manifest.rs`, the `Option<&'static str>` expression. `target_os`
/// is Cargo's `CARGO_CFG_TARGET_OS`, `manifest_path` the variable's value
/// (`None` when unset or empty), `out_dir` where the checked copy goes. An
/// `Err` fails the build with its text.
pub fn decide(
    target_os: &str,
    manifest_path: Option<&Path>,
    out_dir: &Path,
) -> Result<String, String> {
    let Some(path) = manifest_path else {
        return Ok(NONE.to_owned());
    };
    if target_os != "macos" {
        return Err(format!(
            "{VARIABLE} is set, but only a macOS build bundles the Sound-Babound Mic driver \
             (the target OS is {target_os}); unset it"
        ));
    }
    let bytes =
        fs::read(path).map_err(|e| format!("{VARIABLE}: cannot read {}: {e}", path.display()))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| format!("{VARIABLE}: {} is not UTF-8: {e}", path.display()))?;
    Manifest::parse(text).map_err(|e| {
        format!(
            "{VARIABLE}: {} is not a driver manifest: {e}",
            path.display()
        )
    })?;
    let copy = out_dir.join(COPY);
    // The bytes that were checked, not a second read of the file.
    fs::write(&copy, &bytes).map_err(|e| format!("cannot write {}: {e}", copy.display()))?;
    Ok(format!(
        "Some(include_str!(concat!(env!(\"OUT_DIR\"), \"/{COPY}\")))"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::path::PathBuf;

    fn fixture_manifest() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/driver-fixture/manifest.txt")
    }

    fn out_dir(dir: &TempDir) -> PathBuf {
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        out
    }

    fn out_entries(out: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(out)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn without_the_variable_nothing_is_bound_on_any_target() {
        let dir = TempDir::new("driver-embed-none");
        let out = out_dir(&dir);
        for os in ["macos", "windows", "linux"] {
            assert_eq!(decide(os, None, &out).unwrap(), "None");
        }
        assert!(out_entries(&out).is_empty());
    }

    #[test]
    fn a_valid_manifest_on_macos_is_copied_and_included() {
        let dir = TempDir::new("driver-embed-ok");
        let out = out_dir(&dir);
        let generated = decide("macos", Some(&fixture_manifest()), &out).unwrap();
        assert_eq!(
            generated,
            "Some(include_str!(concat!(env!(\"OUT_DIR\"), \"/driver-manifest.txt\")))"
        );
        assert_eq!(out_entries(&out), vec![COPY.to_owned()]);
        assert_eq!(
            fs::read(out.join(COPY)).unwrap(),
            fs::read(fixture_manifest()).unwrap()
        );
    }

    #[test]
    fn a_malformed_manifest_fails_the_build_and_copies_nothing() {
        let dir = TempDir::new("driver-embed-bad");
        let out = out_dir(&dir);
        let bad = dir.path().join("bad.txt");
        fs::write(&bad, "sound-babound-mic-manifest 1\ndir Contents\n").unwrap();
        let error = decide("macos", Some(&bad), &out).unwrap_err();
        assert!(error.contains("is not a driver manifest"), "{error}");
        assert!(error.contains(VARIABLE), "{error}");

        let not_utf8 = dir.path().join("binary.txt");
        fs::write(&not_utf8, b"\xff\xfe\n").unwrap();
        let error = decide("macos", Some(&not_utf8), &out).unwrap_err();
        assert!(error.contains("not UTF-8"), "{error}");
        assert!(out_entries(&out).is_empty());
    }

    #[test]
    fn a_missing_manifest_fails_the_build() {
        let dir = TempDir::new("driver-embed-missing");
        let out = out_dir(&dir);
        let error = decide("macos", Some(&dir.path().join("absent.txt")), &out).unwrap_err();
        assert!(error.contains("cannot read"), "{error}");
        assert!(out_entries(&out).is_empty());
    }

    #[test]
    fn the_variable_on_another_target_fails_the_build_before_reading() {
        let dir = TempDir::new("driver-embed-other");
        let out = out_dir(&dir);
        for os in ["windows", "linux", ""] {
            // Even a valid manifest, and even one that does not exist: the
            // file is never read.
            for path in [fixture_manifest(), dir.path().join("absent.txt")] {
                let error = decide(os, Some(&path), &out).unwrap_err();
                assert!(error.contains("only a macOS build"), "{error}");
            }
        }
        assert!(out_entries(&out).is_empty());
    }
}
