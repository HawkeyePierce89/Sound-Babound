//! Embeds the pinned VB-CABLE driver pack in the Windows x64 build.
//!
//! The decision is `src/install/embed.rs` (included here through `#[path]`,
//! as `src/install/pin.rs` is, and tested in the app's tests): only
//! `x86_64-pc-windows-msvc` embeds `crates/app/vendor/vbcable/<file>`
//! (`scripts/fetch-vbcable.sh` or `.ps1` puts it there), copied to `OUT_DIR`
//! once it has the pinned length and SHA-256; a missing file gives `None`
//! with a warning, and a file that does not match fails the build. With
//! `SOUND_BABOUND_REQUIRE_VBCABLE=1` a missing file, or a target that cannot
//! embed, fails too. This script only reads the environment, prints the
//! `rerun-if` lines, watches the pack and prints the decision's warning and
//! `pack.rs`. It never touches the network.
//!
//! It also binds the Sound-Babound Mic driver manifest: the decision is
//! `src/install/driver_embed.rs` (included the same way, with
//! `src/install/manifest.rs`), which writes `driver_manifest.rs`, `None`
//! unless `SOUND_BABOUND_DRIVER_MANIFEST` names a valid manifest in a macOS
//! build (`scripts/bundle-macos.sh` sets it).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[allow(dead_code)]
#[path = "src/install/pin.rs"]
mod pin;

#[path = "src/install/embed.rs"]
mod embed;

#[allow(dead_code)]
#[path = "src/install/manifest.rs"]
mod manifest;

#[path = "src/install/driver_embed.rs"]
mod driver_embed;

fn main() -> ExitCode {
    // `pin.rs` compiles its pack check only outside the app's own build
    // (here, and in the app's tests), since the shipped app never checks the
    // pack against the pin.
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
    println!("cargo::rerun-if-env-changed={}", embed::REQUIRE);

    let text = fs::read_to_string(&pin_path)
        .map_err(|e| format!("cannot read {}: {e}", pin_path.display()))?;
    let pin = pin::Pin::parse(&text).map_err(|e| format!("{}: {e}", pin_path.display()))?;

    let target = embed::Target {
        arch: target_cfg("CARGO_CFG_TARGET_ARCH"),
        os: target_cfg("CARGO_CFG_TARGET_OS"),
        env: target_cfg("CARGO_CFG_TARGET_ENV"),
    };
    let require = env::var(embed::REQUIRE).is_ok_and(|value| value.trim() == "1");
    let source = manifest.join("vendor").join("vbcable").join(&pin.file);
    if embed::embeds(&target) {
        watch(&manifest, &source);
    }

    let decision = embed::decide(&target, require, &source, &out_dir, &pin)?;
    if let Some(warning) = &decision.warning {
        println!("cargo::warning={warning}");
    }
    let pack_rs = out_dir.join("pack.rs");
    fs::write(&pack_rs, decision.generated)
        .map_err(|e| format!("cannot write {}: {e}", pack_rs.display()))?;

    bind_driver_manifest(&out_dir)
}

/// Writes `driver_manifest.rs` from [`driver_embed::decide`]. An empty
/// variable counts as unset. Watching the variable makes switching back to
/// no manifest rebuild; watching the file makes a new manifest rebuild.
fn bind_driver_manifest(out_dir: &Path) -> Result<(), String> {
    println!("cargo::rerun-if-env-changed={}", driver_embed::VARIABLE);
    let path = env::var_os(driver_embed::VARIABLE)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    if let Some(path) = &path {
        println!("cargo::rerun-if-changed={}", path.display());
    }
    let generated =
        driver_embed::decide(&target_cfg("CARGO_CFG_TARGET_OS"), path.as_deref(), out_dir)?;
    let driver_rs = out_dir.join("driver_manifest.rs");
    fs::write(&driver_rs, generated)
        .map_err(|e| format!("cannot write {}: {e}", driver_rs.display()))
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

/// A target cfg Cargo sets for build scripts; empty when unset (such as
/// `target_env` on a target without one).
fn target_cfg(name: &str) -> String {
    env::var(name).unwrap_or_default()
}

fn var(name: &str) -> Result<String, String> {
    env::var(name).map_err(|e| format!("{name}: {e}"))
}
