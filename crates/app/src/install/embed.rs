//! Whether and how the build embeds the VB-CABLE driver pack, pure but for
//! the pack's read and its verified copy.
//!
//! `build.rs` includes this file through `#[path]` (as it does `pin.rs`) and
//! only reads the environment, prints the `rerun-if` lines and watches the
//! pack, then prints [`Decision::warning`] and writes
//! [`Decision::generated`] to `pack.rs`. The app compiles it only in its
//! tests, since it needs [`pin::check`], which the shipped app never has.
//!
//! Only `x86_64-pc-windows-msvc` embeds ([`embeds`]): the pinned setup is
//! the x64 one, and the install's OS calls are written for MSVC Windows. A
//! pack with the pinned length and SHA-256 is copied to `OUT_DIR` and the
//! generated expression includes that copy; a missing pack gives `None` with
//! a warning, or fails when the pack is required; a pack that does not
//! match always fails. Every other target gives `None` without reading the
//! pack, and fails at once when the pack is required, since a release build
//! for another target would otherwise ship without the one-click install.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use super::pin;

/// The variable that makes a missing pack (or a target that cannot embed
/// it) fail the build.
pub const REQUIRE: &str = "SOUND_BABOUND_REQUIRE_VBCABLE";

/// The generated expression when nothing is embedded.
const NONE: &str = "None";

/// The target being built, from Cargo's `CARGO_CFG_TARGET_{ARCH,OS,ENV}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub arch: String,
    pub os: String,
    pub env: String,
}

/// What the build does with the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The body of `pack.rs`: the `Option<&'static [u8]>` expression.
    pub generated: String,
    /// A warning for Cargo to show, if any.
    pub warning: Option<String>,
}

/// Whether a build for `target` embeds the pack: only
/// `x86_64-pc-windows-msvc`.
pub fn embeds(target: &Target) -> bool {
    target.arch == "x86_64" && target.os == "windows" && target.env == "msvc"
}

/// Decides what the build embeds. `source` is the pack's path
/// (`crates/app/vendor/vbcable/<file>`), `out_dir` where its verified copy
/// goes, `require` whether `SOUND_BABOUND_REQUIRE_VBCABLE=1` is set. An
/// `Err` fails the build with its text.
pub fn decide(
    target: &Target,
    require: bool,
    source: &Path,
    out_dir: &Path,
    pin: &pin::Pin,
) -> Result<Decision, String> {
    if !embeds(target) {
        if require {
            return Err(format!(
                "{REQUIRE}=1 but the target {}-{}-{} cannot embed the VB-CABLE pack: only \
                 x86_64-pc-windows-msvc can (build with --target x86_64-pc-windows-msvc)",
                target.arch, target.os, target.env
            ));
        }
        return Ok(Decision {
            generated: NONE.to_owned(),
            warning: None,
        });
    }

    let bytes = match fs::read(source) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot read {}: {e}", source.display())),
    };
    match pin::check(bytes.as_deref(), pin) {
        pin::PackCheck::Embedded => {
            let copy = out_dir.join(&pin.file);
            // The bytes that were checked, not a second read of the file.
            let verified = bytes.unwrap_or_default();
            fs::write(&copy, verified)
                .map_err(|e| format!("cannot write {}: {e}", copy.display()))?;
            // The pin allows only plain file names, so `{:?}` is the literal.
            Ok(Decision {
                generated: format!(
                    "Some(&include_bytes!(concat!(env!(\"OUT_DIR\"), \"/\", {:?}))[..])",
                    pin.file
                ),
                warning: None,
            })
        }
        pin::PackCheck::Missing if require => Err(format!(
            "{REQUIRE}=1 but there is no VB-CABLE pack at {}: run scripts/fetch-vbcable.ps1 \
             (or scripts/fetch-vbcable.sh) first",
            source.display()
        )),
        pin::PackCheck::Missing => Ok(Decision {
            generated: NONE.to_owned(),
            warning: Some(format!(
                "no VB-CABLE pack at {}, so this build links to the vendor page instead of \
                 installing it (run scripts/fetch-vbcable.ps1 or scripts/fetch-vbcable.sh to \
                 embed it)",
                source.display()
            )),
        }),
        pin::PackCheck::Mismatch(reason) => Err(format!(
            "{} is not the pinned VB-CABLE pack {}: {reason}; delete it and fetch it again",
            source.display(),
            pin.version
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    const PACK: &[u8] = b"PK\x03\x04 a fixture standing in for the driver pack";

    fn pin_for(bytes: &[u8]) -> pin::Pin {
        let digest = Sha256::digest(bytes);
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(digest.as_slice());
        pin::Pin {
            url: "https://example.invalid/pack.zip".to_owned(),
            file: "pack.zip".to_owned(),
            version: "46".to_owned(),
            length: bytes.len() as u64,
            sha256,
            setup_x64: "setup.exe".to_owned(),
            install_args: "-i -h".to_owned(),
        }
    }

    fn target(arch: &str, os: &str, env: &str) -> Target {
        Target {
            arch: arch.to_owned(),
            os: os.to_owned(),
            env: env.to_owned(),
        }
    }

    fn windows_x64() -> Target {
        target("x86_64", "windows", "msvc")
    }

    /// A vendor directory and an empty `OUT_DIR`, with the pack written to
    /// the vendor directory when `pack` is given.
    struct Fixture {
        _dir: TempDir,
        source: PathBuf,
        out_dir: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str, pack: Option<&[u8]>) -> Fixture {
            let dir = TempDir::new(tag);
            let vendor = dir.path().join("vendor");
            let out_dir = dir.path().join("out");
            fs::create_dir_all(&vendor).unwrap();
            fs::create_dir_all(&out_dir).unwrap();
            let source = vendor.join("pack.zip");
            if let Some(bytes) = pack {
                fs::write(&source, bytes).unwrap();
            }
            Fixture {
                _dir: dir,
                source,
                out_dir,
            }
        }

        fn out_entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.out_dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    fn corrupt() -> Vec<u8> {
        let mut bytes = PACK.to_vec();
        bytes[5] ^= 0xff;
        bytes
    }

    #[test]
    fn a_valid_pack_is_copied_byte_for_byte_and_included() {
        let pin = pin_for(PACK);
        for require in [false, true] {
            let fixture = Fixture::new("embed-valid", Some(PACK));
            let decision = decide(
                &windows_x64(),
                require,
                &fixture.source,
                &fixture.out_dir,
                &pin,
            )
            .unwrap();
            assert_eq!(decision.warning, None);
            assert_eq!(
                decision.generated,
                "Some(&include_bytes!(concat!(env!(\"OUT_DIR\"), \"/\", \"pack.zip\"))[..])"
            );
            assert_eq!(fixture.out_entries(), ["pack.zip"]);
            assert_eq!(fs::read(fixture.out_dir.join("pack.zip")).unwrap(), PACK);
        }
    }

    #[test]
    fn a_corrupt_pack_fails_even_when_optional() {
        let pin = pin_for(PACK);
        for require in [false, true] {
            let fixture = Fixture::new("embed-corrupt", Some(&corrupt()));
            let error = decide(
                &windows_x64(),
                require,
                &fixture.source,
                &fixture.out_dir,
                &pin,
            )
            .unwrap_err();
            assert!(
                error.contains("is not the pinned VB-CABLE pack 46"),
                "{error}"
            );
            assert!(fixture.out_entries().is_empty());
        }
    }

    #[test]
    fn a_missing_pack_warns_when_optional() {
        let pin = pin_for(PACK);
        let fixture = Fixture::new("embed-missing", None);
        let decision = decide(
            &windows_x64(),
            false,
            &fixture.source,
            &fixture.out_dir,
            &pin,
        )
        .unwrap();
        assert_eq!(decision.generated, "None");
        let warning = decision.warning.unwrap();
        assert!(warning.starts_with("no VB-CABLE pack at "), "{warning}");
        assert!(
            warning.contains(&fixture.source.display().to_string()),
            "{warning}"
        );
        assert!(fixture.out_entries().is_empty());
    }

    #[test]
    fn a_missing_pack_fails_when_required() {
        let pin = pin_for(PACK);
        let fixture = Fixture::new("embed-missing-required", None);
        let error = decide(
            &windows_x64(),
            true,
            &fixture.source,
            &fixture.out_dir,
            &pin,
        )
        .unwrap_err();
        assert!(
            error.starts_with("SOUND_BABOUND_REQUIRE_VBCABLE=1 but there is no VB-CABLE pack"),
            "{error}"
        );
        assert!(error.contains("fetch-vbcable.ps1"), "{error}");
        assert!(fixture.out_entries().is_empty());
    }

    #[test]
    fn an_unreadable_pack_fails() {
        let pin = pin_for(PACK);
        let fixture = Fixture::new("embed-unreadable", None);
        // A directory where the file should be: the read fails, not as
        // "not found".
        fs::create_dir(&fixture.source).unwrap();
        for require in [false, true] {
            let error = decide(
                &windows_x64(),
                require,
                &fixture.source,
                &fixture.out_dir,
                &pin,
            )
            .unwrap_err();
            assert!(error.starts_with("cannot read "), "{error}");
        }
    }

    #[test]
    fn an_optional_unsupported_target_ignores_even_a_corrupt_pack() {
        let pin = pin_for(PACK);
        let fixture = Fixture::new("embed-unsupported", Some(&corrupt()));
        let decision = decide(
            &target("aarch64", "macos", ""),
            false,
            &fixture.source,
            &fixture.out_dir,
            &pin,
        )
        .unwrap();
        assert_eq!(
            decision,
            Decision {
                generated: "None".to_owned(),
                warning: None,
            }
        );
        assert!(fixture.out_entries().is_empty());
    }

    #[test]
    fn a_required_unsupported_target_fails_without_reading_the_pack() {
        let pin = pin_for(PACK);
        // Neither a valid pack nor an unreadable path changes the answer,
        // so the pack is never read.
        let valid = Fixture::new("embed-required-unsupported", Some(PACK));
        let unreadable = Fixture::new("embed-required-unsupported-dir", None);
        fs::create_dir(&unreadable.source).unwrap();
        for fixture in [&valid, &unreadable] {
            let error = decide(
                &target("aarch64", "windows", "msvc"),
                true,
                &fixture.source,
                &fixture.out_dir,
                &pin,
            )
            .unwrap_err();
            assert_eq!(
                error,
                "SOUND_BABOUND_REQUIRE_VBCABLE=1 but the target aarch64-windows-msvc cannot \
                 embed the VB-CABLE pack: only x86_64-pc-windows-msvc can (build with --target \
                 x86_64-pc-windows-msvc)"
            );
            assert!(fixture.out_entries().is_empty());
        }
    }

    #[test]
    fn only_x86_64_windows_msvc_embeds() {
        assert!(embeds(&windows_x64()));
        // Each part varied alone.
        assert!(!embeds(&target("aarch64", "windows", "msvc")));
        assert!(!embeds(&target("x86", "windows", "msvc")));
        assert!(!embeds(&target("x86_64", "linux", "msvc")));
        assert!(!embeds(&target("x86_64", "macos", "msvc")));
        assert!(!embeds(&target("x86_64", "windows", "gnu")));
        assert!(!embeds(&target("x86_64", "windows", "")));
    }

    #[test]
    fn each_unsupported_part_alone_gives_none_without_reading() {
        let pin = pin_for(PACK);
        for other in [
            target("aarch64", "windows", "msvc"),
            target("x86_64", "linux", "msvc"),
            target("x86_64", "windows", "gnu"),
        ] {
            let fixture = Fixture::new("embed-parts", Some(&corrupt()));
            let decision = decide(&other, false, &fixture.source, &fixture.out_dir, &pin).unwrap();
            assert_eq!(decision.generated, "None", "{other:?}");
            assert_eq!(decision.warning, None, "{other:?}");
            assert!(fixture.out_entries().is_empty(), "{other:?}");
        }
    }

    #[test]
    fn the_checked_in_pin_names_the_pack_build_rs_looks_for() {
        let pin = pin::Pin::parse(include_str!("../../vbcable-release.toml")).unwrap();
        let fixture = Fixture::new("embed-checked-in-pin", None);
        let source = fixture.source.with_file_name(&pin.file);
        let decision = decide(&windows_x64(), false, &source, &fixture.out_dir, &pin).unwrap();
        assert_eq!(decision.generated, "None");
        assert!(decision.warning.unwrap().contains(&pin.file));
    }
}
