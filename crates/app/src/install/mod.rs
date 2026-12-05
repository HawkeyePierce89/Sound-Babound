//! The one-click VB-CABLE install (Windows x64).
//!
//! The pinned driver pack (`crates/app/vbcable-release.toml`, parsed by
//! [`pin`]) is embedded at build time by `build.rs`, only in the
//! `x86_64-pc-windows-msvc` build and only if it has the pinned length and
//! SHA-256; [`embedded_pack`] gives it, and the missing-device block offers
//! the install button only when there is one.

// The install runner reads the pin at runtime; until then only the tests and
// `build.rs` use it.
#[cfg_attr(not(test), allow(dead_code))]
mod pin;

/// The pin file's text, as checked in.
#[cfg_attr(not(test), allow(dead_code))]
const PIN_TEXT: &str = include_str!("../../vbcable-release.toml");

/// The pinned release, parsed from the checked-in pin file (which `build.rs`
/// has already parsed, so this fails only if the two disagree).
#[cfg_attr(not(test), allow(dead_code))]
pub fn release_pin() -> anyhow::Result<pin::Pin> {
    Ok(pin::Pin::parse(PIN_TEXT)?)
}

/// The driver pack embedded in this build: `Some` only in a Windows x64
/// build made with a verified pack in `crates/app/vendor/vbcable/`.
pub fn embedded_pack() -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/pack.rs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_pin_parses() {
        let pin = release_pin().unwrap();
        assert_eq!(pin.setup_x64, "VBCABLE_Setup_x64.exe");
    }

    #[test]
    fn only_a_windows_x64_build_can_embed_the_pack() {
        if !cfg!(all(
            target_arch = "x86_64",
            target_os = "windows",
            target_env = "msvc"
        )) {
            assert_eq!(embedded_pack(), None);
        }
    }
}

/// `scripts/fetch-vbcable.sh`, run against a local fixture through `file://`
/// overrides; it never contacts the vendor.
#[cfg(all(test, unix))]
mod fetch_script_tests {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use sha2::{Digest, Sha256};

    use crate::test_support::TempDir;

    fn script() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/fetch-vbcable.sh")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A pin for `bytes` named `pack.zip`, written into `dir`.
    fn write_pin(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("pin.toml");
        let text = format!(
            "# test pin\nurl = \"https://example.invalid/pack.zip\"\nfile = \"pack.zip\"\n\
             version = \"1\"\nlength = \"{}\"\nsha256 = \"{}\"\n\
             setup_x64 = \"setup.exe\"\ninstall_args = \"-i -h\"\n",
            bytes.len(),
            hex(Sha256::digest(bytes).as_slice())
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    fn fetch(pin: &Path, dest: &Path, source: &Path) -> Output {
        Command::new("bash")
            .arg(script())
            .env("VBCABLE_PIN", pin)
            .env("VBCABLE_DEST", dest)
            .env("VBCABLE_URL", format!("file://{}", source.display()))
            .output()
            .unwrap()
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_script_parses() {
        let status = Command::new("bash")
            .arg("-n")
            .arg(script())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_matching_pack_is_installed_once() {
        let tmp = TempDir::new("fetch-match");
        let bytes = b"a tiny stand-in for the driver pack".repeat(100);
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, &bytes).unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let first = fetch(&pin, &dest, &source);
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert_eq!(std::fs::read(dest.join("pack.zip")).unwrap(), bytes);
        assert_eq!(files_in(&dest), ["pack.zip"]);

        // With the source gone, a download would fail: the second run must
        // not try one.
        std::fs::remove_file(&source).unwrap();
        let second = fetch(&pin, &dest, &source);
        assert!(
            second.status.success(),
            "{}",
            String::from_utf8_lossy(&second.stderr)
        );
        assert_eq!(std::fs::read(dest.join("pack.zip")).unwrap(), bytes);
    }

    #[test]
    fn a_mismatching_pack_fails_and_leaves_no_file() {
        let tmp = TempDir::new("fetch-mismatch");
        let bytes = b"the pinned pack".to_vec();
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, b"another pack!!!").unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let out = fetch(&pin, &dest, &source);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("does not match"));
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }

    #[test]
    fn a_pack_of_another_length_fails_and_leaves_no_file() {
        let tmp = TempDir::new("fetch-length");
        let bytes = b"the pinned pack".to_vec();
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, b"short").unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let out = fetch(&pin, &dest, &source);
        assert!(!out.status.success());
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }

    #[test]
    fn a_plain_http_override_is_refused() {
        let tmp = TempDir::new("fetch-http");
        let bytes = b"the pinned pack".to_vec();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");
        let out = Command::new("bash")
            .arg(script())
            .env("VBCABLE_PIN", &pin)
            .env("VBCABLE_DEST", &dest)
            .env("VBCABLE_URL", "http://127.0.0.1:9/pack.zip")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }
}
