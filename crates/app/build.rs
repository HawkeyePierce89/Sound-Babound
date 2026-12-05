//! Embeds the pinned VB-CABLE driver pack in the Windows x64 build.
//!
//! Only for `x86_64-pc-windows-msvc` does it look for
//! `crates/app/vendor/vbcable/<file>` (`scripts/fetch-vbcable.sh` or `.ps1`
//! puts it there). A file with the pinned length and SHA-256 is copied to
//! `OUT_DIR` and the generated `pack.rs` includes it; a missing file
//! generates `None` with a warning (a build failure with
//! `SOUND_BABOUND_REQUIRE_VBCABLE=1`), and a file that does not match fails
//! the build. Every other target gets `None`. It never touches the network.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[allow(dead_code)]
#[path = "src/install/pin.rs"]
mod pin;

const REQUIRE: &str = "SOUND_BABOUND_REQUIRE_VBCABLE";

fn main() -> ExitCode {
    // `pin.rs` compiles its pack check only outside the app's own build
    // (here, and in the app's tests), since `sha2` is not a dependency of the
    // shipped app.
    println!("cargo::rustc-cfg=babound_app");
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let manifest = PathBuf::from(var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(var("OUT_DIR")?);
    let pin_path = manifest.join("vbcable-release.toml");
    println!("cargo::rerun-if-changed={}", pin_path.display());
    println!("cargo::rerun-if-env-changed={REQUIRE}");

    let text = fs::read_to_string(&pin_path)
        .map_err(|e| format!("cannot read {}: {e}", pin_path.display()))?;
    let pin = pin::Pin::parse(&text).map_err(|e| format!("{}: {e}", pin_path.display()))?;

    let embeds = env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
        && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let generated = if embeds {
        embed(&manifest, &out_dir, &pin)?
    } else {
        "None".to_owned()
    };
    let pack_rs = out_dir.join("pack.rs");
    fs::write(&pack_rs, generated).map_err(|e| format!("cannot write {}: {e}", pack_rs.display()))
}

/// The generated expression for the Windows x64 build.
fn embed(manifest: &Path, out_dir: &Path, pin: &pin::Pin) -> Result<String, String> {
    let vendor = manifest.join("vendor").join("vbcable");
    let source = vendor.join(&pin.file);
    watch(manifest, &source);

    let bytes = match fs::read(&source) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot read {}: {e}", source.display())),
    };
    match pin::check(bytes.as_deref(), pin) {
        pin::PackCheck::Embedded => {
            let copy = out_dir.join(&pin.file);
            // The bytes that were checked, not a second read of the file.
            let verified = bytes.as_deref().unwrap_or_default();
            fs::write(&copy, verified)
                .map_err(|e| format!("cannot write {}: {e}", copy.display()))?;
            // The pin allows only plain file names, so `{:?}` is the literal.
            Ok(format!(
                "Some(&include_bytes!(concat!(env!(\"OUT_DIR\"), \"/\", {:?}))[..])",
                pin.file
            ))
        }
        pin::PackCheck::Missing if require() => Err(format!(
            "{REQUIRE}=1 but there is no VB-CABLE pack at {}: run scripts/fetch-vbcable.ps1 \
             (or scripts/fetch-vbcable.sh) first",
            source.display()
        )),
        pin::PackCheck::Missing => {
            println!(
                "cargo::warning=no VB-CABLE pack at {}, so this build links to the vendor page \
                 instead of installing it (run scripts/fetch-vbcable.ps1 or \
                 scripts/fetch-vbcable.sh to embed it)",
                source.display()
            );
            Ok("None".to_owned())
        }
        pin::PackCheck::Mismatch(reason) => Err(format!(
            "{} is not the pinned VB-CABLE pack {}: {reason}; delete it and fetch it again",
            source.display(),
            pin.version
        )),
    }
}

/// Reruns when the pack appears, changes or goes away. Cargo reruns a
/// build script on every build while a watched path is missing, so until the
/// file exists the nearest existing directory above it is watched instead
/// (cargo scans a directory for changed files).
fn watch(manifest: &Path, source: &Path) {
    let watched = source
        .ancestors()
        .find(|path| path.exists())
        .filter(|path| path.starts_with(manifest))
        .unwrap_or(manifest);
    println!("cargo::rerun-if-changed={}", watched.display());
}

fn require() -> bool {
    env::var(REQUIRE).is_ok_and(|value| value.trim() == "1")
}

fn var(name: &str) -> Result<String, String> {
    env::var(name).map_err(|e| format!("{name}: {e}"))
}
