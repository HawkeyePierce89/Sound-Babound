//! The Sound-Babound Mic driver the macOS app bundle carries, and whether
//! it can be installed: pure but for the injected tree check.
//!
//! `scripts/bundle-macos.sh` copies the signed driver to
//! `Contents/PlugIns/SoundBaboundMic.driver` and builds its manifest into the
//! executable ([`super::driver_manifest`]). [`payload`] finds the driver
//! next to the running executable (so a relocated bundle works), checks
//! that the manifest has a slice for the machine's native architecture and
//! that the bundled tree matches the manifest exactly. The app runs it once
//! at startup (`platform::driver_payload`) and again right before the
//! install asks for authorization.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use super::manifest::{Arch, Manifest, Mismatch, MismatchKind, qualifies, verify_tree};

/// The driver bundle's directory name, in the app's `Contents/PlugIns`.
pub const DRIVER_BUNDLE: &str = "SoundBaboundMic.driver";

/// Where the app bundle that holds the executable `exe` keeps the driver:
/// `…/X.app/Contents/MacOS/<exe>` gives
/// `…/X.app/Contents/PlugIns/SoundBaboundMic.driver`. `None` when `exe` is
/// not the executable of an app bundle (a bare build, say).
pub fn bundle_driver_path(exe: &Path) -> Option<PathBuf> {
    exe.file_name()?;
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()? != "app" {
        return None;
    }
    Some(contents.join("PlugIns").join(DRIVER_BUNDLE))
}

/// A bundled driver that matched its manifest: what the install copies.
// Read by Task 5 (the install runner); until then only the tests read it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverPayload {
    /// The bundled driver's directory.
    pub source: PathBuf,
    /// The manifest bound into the executable.
    pub manifest: &'static str,
}

/// Why there is no driver to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// This build has no bound manifest (not built by `bundle-macos.sh`).
    NoManifest,
    /// The bound manifest does not parse (the build checked it, so this
    /// means a broken build).
    BadManifest(String),
    /// The running executable could not be found.
    NoExecutable(String),
    /// The executable is not inside an app bundle.
    NotInBundle(PathBuf),
    /// The driver has no slice for the machine's architecture.
    NoNativeSlice(Arch),
    /// The bundle has no driver.
    Missing(PathBuf),
    /// The bundled driver differs from the manifest.
    Mismatch(Mismatch),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NoManifest => {
                f.write_str("this build carries no driver manifest (not an app bundle build)")
            }
            Unavailable::BadManifest(error) => {
                write!(f, "the driver manifest of this build is broken: {error}")
            }
            Unavailable::NoExecutable(error) => {
                write!(f, "cannot find the running executable: {error}")
            }
            Unavailable::NotInBundle(exe) => {
                write!(f, "{} is not inside an app bundle", exe.display())
            }
            Unavailable::NoNativeSlice(arch) => {
                write!(f, "the bundled driver has no {} slice", arch.as_str())
            }
            Unavailable::Missing(source) => {
                write!(f, "the bundled driver {} is missing", source.display())
            }
            Unavailable::Mismatch(mismatch) => {
                write!(
                    f,
                    "the bundled driver does not match its manifest: {mismatch}"
                )
            }
        }
    }
}

/// The bundled driver the executable `exe` can install, given the bound
/// `manifest`, the machine's `native` architecture and the tree check
/// `verify` (`manifest::verify_tree` in the app). Checked in that order:
/// a manifest, a bundle, a native slice, then the whole tree.
pub fn payload(
    exe: &Path,
    manifest: Option<&'static str>,
    native: Arch,
    verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
) -> Result<DriverPayload, Unavailable> {
    let text = manifest.ok_or(Unavailable::NoManifest)?;
    let parsed = Manifest::parse(text).map_err(|e| Unavailable::BadManifest(e.to_string()))?;
    let source = bundle_driver_path(exe).ok_or_else(|| Unavailable::NotInBundle(exe.into()))?;
    if !qualifies(&parsed, native) {
        return Err(Unavailable::NoNativeSlice(native));
    }
    match verify(&source, &parsed) {
        Ok(()) => Ok(DriverPayload {
            source,
            manifest: text,
        }),
        Err(Mismatch {
            path,
            kind: MismatchKind::Missing,
        }) if path.is_empty() => Err(Unavailable::Missing(source)),
        Err(mismatch) => Err(Unavailable::Mismatch(mismatch)),
    }
}

/// The driver bundled next to the running executable (canonicalized, so a
/// symlink to it finds the real bundle), checked in full against the
/// manifest bound into this build, for the machine's `native` architecture.
pub fn bundled(native: Arch) -> Result<DriverPayload, Unavailable> {
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| Unavailable::NoExecutable(e.to_string()))?;
    payload(&exe, super::driver_manifest(), native, verify_tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_driver_lies_in_the_bundles_plugins() {
        assert_eq!(
            bundle_driver_path(Path::new(
                "/Applications/Sound-Babound.app/Contents/MacOS/sound-babound"
            )),
            Some(PathBuf::from(
                "/Applications/Sound-Babound.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
    }

    #[test]
    fn a_relocated_or_renamed_bundle_still_finds_its_driver() {
        assert_eq!(
            bundle_driver_path(Path::new("/Users/me/Downloads/Copy.app/Contents/MacOS/x")),
            Some(PathBuf::from(
                "/Users/me/Downloads/Copy.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
        assert_eq!(
            bundle_driver_path(Path::new("Rel.app/Contents/MacOS/x")),
            Some(PathBuf::from(
                "Rel.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
    }

    #[test]
    fn spaces_quotes_and_a_newline_in_the_path_are_kept() {
        let base = "/Volumes/My \"Disk\"/it's\nhere/Sound Babound.app";
        assert_eq!(
            bundle_driver_path(&Path::new(base).join("Contents/MacOS/sound-babound")),
            Some(Path::new(base).join("Contents/PlugIns/SoundBaboundMic.driver"))
        );
    }

    #[test]
    fn an_executable_outside_a_bundle_has_no_driver() {
        for exe in [
            "/usr/local/bin/sound-babound",
            "/repo/target/release/sound-babound",
            "/X.app/Contents/Resources/sound-babound",
            "/X.app/Other/MacOS/sound-babound",
            "/X.bundle/Contents/MacOS/sound-babound",
            "/Contents/MacOS/sound-babound",
            "Contents/MacOS/sound-babound",
            "MacOS/sound-babound",
            "sound-babound",
            "/",
            "",
        ] {
            assert_eq!(bundle_driver_path(Path::new(exe)), None, "{exe:?}");
        }
    }

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/driver-fixture")
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    fn fixture_manifest() -> &'static str {
        leak(fs::read_to_string(fixture_dir().join("manifest.txt")).unwrap())
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for item in fs::read_dir(from).unwrap() {
            let item = item.unwrap();
            let target = to.join(item.file_name());
            if item.file_type().unwrap().is_dir() {
                copy_tree(&item.path(), &target);
            } else {
                fs::copy(item.path(), &target).unwrap();
            }
        }
    }

    /// An app bundle in a temp dir with an executable and, when
    /// `with_driver`, the fixture driver in its `PlugIns`. Gives the
    /// executable's path.
    fn app(dir: &TempDir, with_driver: bool) -> PathBuf {
        let app = dir.path().join("My App.app");
        let exe = app.join("Contents/MacOS/sound-babound");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"exe").unwrap();
        if with_driver {
            copy_tree(
                &fixture_dir().join("Fixture.driver"),
                &app.join("Contents/PlugIns").join(DRIVER_BUNDLE),
            );
        }
        exe
    }

    #[test]
    fn a_matching_bundled_driver_is_the_payload() {
        let dir = TempDir::new("payload-ok");
        let exe = app(&dir, true);
        let manifest = fixture_manifest();
        for native in [Arch::Arm64, Arch::X86_64] {
            assert_eq!(
                payload(&exe, Some(manifest), native, verify_tree),
                Ok(DriverPayload {
                    source: dir
                        .path()
                        .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver"),
                    manifest,
                })
            );
        }
    }

    #[test]
    fn a_build_without_a_manifest_has_no_payload() {
        let dir = TempDir::new("payload-no-manifest");
        let exe = app(&dir, true);
        let result = payload(&exe, None, Arch::Arm64, |_, _| panic!("not verified"));
        assert_eq!(result, Err(Unavailable::NoManifest));
    }

    #[test]
    fn a_broken_manifest_has_no_payload() {
        let dir = TempDir::new("payload-bad-manifest");
        let exe = app(&dir, true);
        let result = payload(&exe, Some("nonsense\n"), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert!(
            matches!(result, Err(Unavailable::BadManifest(_))),
            "{result:?}"
        );
    }

    #[test]
    fn an_executable_outside_a_bundle_has_no_payload() {
        let dir = TempDir::new("payload-no-bundle");
        let exe = dir.path().join("sound-babound");
        fs::write(&exe, b"exe").unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NotInBundle(exe)));
    }

    #[test]
    fn a_driver_without_the_native_slice_has_no_payload() {
        let dir = TempDir::new("payload-no-slice");
        let exe = app(&dir, true);
        let intel_only = leak(fixture_manifest().replace("arch arm64\n", ""));
        let result = payload(&exe, Some(intel_only), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NoNativeSlice(Arch::Arm64)));
        let arm_only = leak(fixture_manifest().replace("arch x86_64\n", ""));
        let result = payload(&exe, Some(arm_only), Arch::X86_64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NoNativeSlice(Arch::X86_64)));
        assert!(payload(&exe, Some(arm_only), Arch::Arm64, verify_tree).is_ok());
    }

    #[test]
    fn a_bundle_without_the_driver_has_no_payload() {
        let dir = TempDir::new("payload-missing");
        let exe = app(&dir, false);
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Missing(
                dir.path()
                    .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver")
            ))
        );
    }

    #[test]
    fn a_driver_that_differs_from_the_manifest_has_no_payload() {
        let dir = TempDir::new("payload-mismatch");
        let exe = app(&dir, true);
        let executable = dir
            .path()
            .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver/Contents/MacOS/Fixture");
        let mut bytes = fs::read(&executable).unwrap();
        bytes[0] ^= 1;
        fs::write(&executable, bytes).unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Mismatch(Mismatch {
                path: "Contents/MacOS/Fixture".into(),
                kind: MismatchKind::Digest,
            }))
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Contents/MacOS/Fixture")
        );
    }

    #[test]
    fn an_extra_file_in_the_driver_has_no_payload() {
        let dir = TempDir::new("payload-extra");
        let exe = app(&dir, true);
        fs::write(
            dir.path()
                .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver/Contents/extra"),
            b"x",
        )
        .unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::X86_64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Mismatch(Mismatch {
                path: "Contents/extra".into(),
                kind: MismatchKind::Extra,
            }))
        );
    }

    #[test]
    fn the_test_binary_carries_no_driver() {
        // The test build binds no manifest (and is no app bundle).
        assert!(bundled(Arch::Arm64).is_err());
    }

    #[test]
    fn every_reason_reads_as_a_sentence() {
        for reason in [
            Unavailable::NoManifest,
            Unavailable::BadManifest("x".into()),
            Unavailable::NoExecutable("x".into()),
            Unavailable::NotInBundle("/x".into()),
            Unavailable::NoNativeSlice(Arch::Arm64),
            Unavailable::Missing("/x".into()),
            Unavailable::Mismatch(Mismatch {
                path: "a".into(),
                kind: MismatchKind::Extra,
            }),
        ] {
            assert!(!reason.to_string().is_empty());
        }
    }
}
