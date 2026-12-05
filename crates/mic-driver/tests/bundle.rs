#![cfg(target_os = "macos")]
//! Loads the built driver as a bundle into an ordinary process, through
//! CFPlugIn, the way `coreaudiod` would: no audio server is involved, and no
//! `Initialize` or IO is called.
//!
//! The library is the package's cdylib, which Cargo builds before it runs
//! the package's integration tests, into the directory whose `deps/` holds
//! this test binary. Run it through `cargo test -p sound-babound-mic`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// The library's file name.
const DYLIB: &str = "libsound_babound_mic.dylib";

/// The text of `src/ids.rs`. The cdylib cannot be linked into this test, so
/// the identifiers are read from their one definition.
const IDS: &str = include_str!("../src/ids.rs");

/// The value of `pub const <name>: &str = "<value>";` in `src/ids.rs`.
fn id(name: &str) -> &'static str {
    let prefix = format!("pub const {name}: &str = \"");
    let start = IDS
        .find(&prefix)
        .unwrap_or_else(|| panic!("no string constant {name} in src/ids.rs"))
        + prefix.len();
    let len = IDS[start..].find('"').unwrap();
    &IDS[start..start + len]
}

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "sound-babound-mic-bundle-{}-{}",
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

/// The candidate paths of the library, in the order they are tried:
/// `deps/libsound_babound_mic.dylib` next to this test binary, then the
/// uplifted one in the profile directory.
fn candidates(test_exe: &Path) -> [PathBuf; 2] {
    let deps = test_exe.parent().unwrap_or(Path::new(""));
    let profile = deps.parent().unwrap_or(Path::new(""));
    [deps.join(DYLIB), profile.join(DYLIB)]
}

/// The library Cargo built for this test run; never skips.
fn locate_library() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let candidates = candidates(&exe);
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "the driver library is in neither {} nor {}; run this test through \
                 `cargo test -p sound-babound-mic`, which builds the cdylib first",
                candidates[0].display(),
                candidates[1].display()
            )
        })
}

/// Runs `xcrun <args>`, failing clearly when `xcrun` is missing or the
/// command fails; returns its stdout.
fn xcrun(args: &[&str]) -> String {
    let output = Command::new("xcrun")
        .args(args)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "cannot run xcrun ({e}): the bundle test needs Xcode or the Command Line \
             Tools (xcrun clang with the macOS SDK)"
            )
        });
    assert!(
        output.status.success(),
        "xcrun {}: {}{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Assembles `SoundBaboundMic.driver/Contents/{Info.plist, MacOS/<exe>}` in
/// `dir`, with the version substituted; returns the bundle and the
/// executable.
fn assemble(dir: &Path, library: &Path) -> (PathBuf, PathBuf) {
    let bundle = dir.join("SoundBaboundMic.driver");
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    fs::create_dir_all(&macos).unwrap();
    let template = include_str!("../Info.plist");
    assert!(template.contains("@VERSION@"));
    fs::write(
        contents.join("Info.plist"),
        template.replace("@VERSION@", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let executable = macos.join(id("EXECUTABLE"));
    fs::copy(library, &executable).unwrap();
    (bundle, executable)
}

#[test]
fn the_library_is_found_first_in_deps_then_in_the_profile_directory() {
    let [deps, profile] = candidates(Path::new("/t/debug/deps/bundle-0123"));
    assert_eq!(deps, Path::new("/t/debug/deps").join(DYLIB));
    assert_eq!(profile, Path::new("/t/debug").join(DYLIB));
}

#[test]
fn the_identifiers_are_read_from_ids_rs() {
    assert_eq!(id("EXECUTABLE"), "SoundBaboundMic");
    assert_eq!(id("FACTORY_SYMBOL"), "SoundBaboundMicFactory");
    assert_eq!(id("DEVICE_NAME"), "Sound-Babound Mic");
    assert_eq!(id("FACTORY_UUID").len(), 36);
}

#[test]
fn the_bundle_loads_through_cfplugin() {
    let library = locate_library();
    let dir = TempDir::new();
    let (bundle, executable) = assemble(&dir.0, &library);

    // The version is substituted and the plist still lints.
    let plist = bundle.join("Contents/Info.plist");
    let lint = Command::new("/usr/bin/plutil")
        .arg("-lint")
        .arg(&plist)
        .output()
        .unwrap();
    assert!(lint.status.success(), "{lint:?}");
    let version = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleVersion", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        env!("CARGO_PKG_VERSION")
    );

    // The factory is the only exported symbol.
    let symbols = xcrun(&["nm", "-gU", executable.to_str().unwrap()]);
    let exported: Vec<&str> = symbols
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .collect();
    assert_eq!(
        exported,
        [format!("_{}", id("FACTORY_SYMBOL"))],
        "nm -gU {}:\n{symbols}",
        executable.display()
    );

    // Compile the loader and run it on the bundle.
    let loader = dir.0.join("load_bundle");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/load_bundle.c");
    xcrun(&[
        "clang",
        "-Wall",
        "-Werror",
        "-framework",
        "CoreFoundation",
        "-o",
        loader.to_str().unwrap(),
        source.to_str().unwrap(),
    ]);
    let run = Command::new(&loader)
        .arg(&bundle)
        .arg(id("FACTORY_UUID"))
        .arg(id("DEVICE_NAME"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success() && stdout.trim() == "ok",
        "load_bundle {}: {}\nstdout: {stdout}\nstderr: {}",
        bundle.display(),
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}
