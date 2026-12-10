//! The bundle gate: checks a `Sound-Babound.app` (built here with
//! `scripts/bundle-macos.sh`, or one a finished run of it built): that it
//! carries exactly the signed driver its executable was built against, and
//! that the app executable has the driver's slices (universal, arm64 and
//! x86_64, when both Darwin targets are installed).
//! A universal app is also zipped with `scripts/package-macos.sh`, which
//! must pass its own archive check, and `scripts/check-macos-archive.sh`
//! must refuse a copy thinned to one slice (and `package-macos.sh` must
//! remove that archive), an archive with a second top-level entry, one whose
//! only entry has another name and a copy whose signature no longer
//! verifies. A host-only app skips the archive checks with a note. Its
//! `Contents/Resources` must hold exactly the Russian microphone text
//! (`ru.lproj/InfoPlist.strings`, which parses and equals the source's), and
//! its plist must declare English and Russian and keep the template's
//! English microphone text.
//!
//! It has two modes, and does nothing (but print a one-line note) unless one
//! is selected, so a plain `cargo test --workspace` runs no packaging build:
//!
//! - `SOUND_BABOUND_BUNDLE_CHECK=1` builds the bundle and checks it:
//!
//!   ```sh
//!   SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos
//!   ```
//!
//!   The script runs in a target directory of its own under Cargo's test
//!   temp dir, kept between runs, with no signing identity and no manifest
//!   given, so it signs ad hoc.
//! - `SOUND_BABOUND_BUNDLE_CHECK_APP=<app>` checks a bundle a finished
//!   `scripts/bundle-macos.sh` run built, without building anything (no
//!   script run, no cargo build):
//!
//!   ```sh
//!   bash scripts/bundle-macos.sh
//!   SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Sound-Babound.app cargo test -p sound-babound --test bundle_macos
//!   ```
//!
//!   A relative path resolves against the repository root (Cargo runs the
//!   test from `crates/app`). The bound manifest is the
//!   `driver-manifest.txt` beside the app, where the script writes it. A
//!   missing app or manifest fails the test, naming the path; it never
//!   skips. The named bundle and manifest are never modified: the test
//!   snapshots the app tree (paths, types, permission bits, contents and
//!   link targets) and the manifest's bytes before its checks and fails if
//!   either differs afterwards. `release-macos` in CI runs this mode on the
//!   bundle it built, before it packages anything.
//!
//! Setting both variables, or `SOUND_BABOUND_BUNDLE_CHECK_APP` to an empty
//! value, fails: the modes are exclusive and an empty value names no bundle.
//!
//! The gate only builds, signs and zips (the archive cases work on copies
//! under Cargo's test temp dir): nothing is installed or launched and no
//! audio server is touched.
#![cfg(target_os = "macos")]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Selects the build mode with `1`.
const GATE: &str = "SOUND_BABOUND_BUNDLE_CHECK";
/// Selects the existing-bundle mode and names the app bundle.
const APP: &str = "SOUND_BABOUND_BUNDLE_CHECK_APP";

/// What the gate does in this run.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    /// Print the one-line note and check nothing.
    Skip,
    /// Build the bundle with `bundle-macos.sh`, then check it.
    Build,
    /// Check the built `app` and its bound `manifest`, building nothing.
    Existing { app: PathBuf, manifest: PathBuf },
}

/// The mode from the gate's and the app's variables (`None` when unset). A
/// relative app path resolves against `repo`; the manifest is the
/// `driver-manifest.txt` beside the app.
fn mode(gate: Option<&OsStr>, app: Option<&OsStr>, repo: &Path) -> Result<Mode, String> {
    match (gate, app) {
        (Some(_), Some(_)) => Err(format!(
            "{GATE} and {APP} are both set; the modes are exclusive, set one"
        )),
        (None, Some(app)) if app.is_empty() => Err(format!(
            "{APP} is set but empty; it must name the app bundle"
        )),
        (None, Some(app)) => {
            let app = repo.join(app);
            let manifest = app
                .parent()
                .ok_or_else(|| format!("{APP}={} has no parent directory", app.display()))?
                .join("driver-manifest.txt");
            Ok(Mode::Existing { app, manifest })
        }
        (Some(gate), None) if gate == "1" => Ok(Mode::Build),
        (_, None) => Ok(Mode::Skip),
    }
}

/// What a snapshot records of one entry.
#[derive(PartialEq, Eq)]
enum Kind {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
    Other,
}

impl std::fmt::Debug for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Kind::Dir => write!(f, "directory"),
            Kind::File(bytes) => write!(f, "file of {} bytes", bytes.len()),
            Kind::Link(target) => write!(f, "link to {}", target.display()),
            Kind::Other => write!(f, "special file"),
        }
    }
}

/// One entry of a tree: its path relative to the root (empty for the root),
/// what it is and its permission bits.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    path: PathBuf,
    kind: Kind,
    mode: u32,
}

/// Every entry under `root`, the root included, sorted by relative path.
/// It walks with `symlink_metadata` and never follows a link.
fn tree_snapshot(root: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let path = root.join(&relative);
        let metadata = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink() {
            Kind::Link(fs::read_link(&path).unwrap())
        } else if file_type.is_dir() {
            for item in fs::read_dir(&path).unwrap() {
                pending.push(relative.join(item.unwrap().file_name()));
            }
            Kind::Dir
        } else if file_type.is_file() {
            Kind::File(fs::read(&path).unwrap())
        } else {
            Kind::Other
        };
        entries.push(Entry {
            path: relative,
            kind,
            mode: metadata.permissions().mode() & 0o7777,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

/// The first difference between two snapshots, naming the entry, or `None`
/// when they are equal.
fn first_difference(before: &[Entry], after: &[Entry]) -> Option<String> {
    let mut before = before.iter().peekable();
    let mut after = after.iter().peekable();
    loop {
        match (before.peek(), after.peek()) {
            (None, None) => return None,
            (Some(old), None) => return Some(format!("{} was removed", old.path.display())),
            (None, Some(new)) => return Some(format!("{} was added", new.path.display())),
            (Some(old), Some(new)) if old.path < new.path => {
                return Some(format!("{} was removed", old.path.display()));
            }
            (Some(old), Some(new)) if old.path > new.path => {
                return Some(format!("{} was added", new.path.display()));
            }
            (Some(old), Some(new)) => {
                if old.kind != new.kind {
                    return Some(format!(
                        "{} changed from {:?} to {:?}",
                        old.path.display(),
                        old.kind,
                        new.kind
                    ));
                }
                if old.mode != new.mode {
                    return Some(format!(
                        "{} changed mode from {:o} to {:o}",
                        old.path.display(),
                        old.mode,
                        new.mode
                    ));
                }
            }
        }
        before.next();
        after.next();
    }
}

fn repo() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The slices of a Mach-O file, sorted.
fn slices_of(file: &Path) -> Vec<String> {
    let output = Command::new("lipo")
        .arg("-archs")
        .arg(file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "lipo -archs {} failed:\n{}",
        file.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let mut slices: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    slices.sort();
    slices
}

/// Whether rustup lists both Darwin targets as installed (the condition
/// under which the driver, and so the app, is built universal).
fn both_darwin_targets_installed() -> bool {
    let Ok(output) = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
    else {
        return false;
    };
    let installed = String::from_utf8_lossy(&output.stdout);
    output.status.success()
        && ["aarch64-apple-darwin", "x86_64-apple-darwin"]
            .iter()
            .all(|target| installed.lines().any(|line| line.trim() == *target))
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

/// Runs `scripts/<name>` with bash.
fn run_script(repo: &Path, name: &str, args: &[&Path]) -> Output {
    Command::new("bash")
        .arg(repo.join("scripts").join(name))
        .args(args)
        .output()
        .unwrap()
}

/// Runs `program` and requires success.
fn run_ok(program: &str, args: &[&OsStr]) {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Zips the universal `app` with `package-macos.sh`, which must pass, and
/// checks that `check-macos-archive.sh` refuses a copy whose app executable
/// is thinned to one slice and an archive with a second top-level entry.
fn check_the_archive_scripts(repo: &Path, app: &Path) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-check-package");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let zip = dir.join("Sound-Babound.zip");
    let packaged = run_script(repo, "package-macos.sh", &[app, &zip]);
    assert!(
        packaged.status.success(),
        "package-macos.sh failed:\n{}",
        String::from_utf8_lossy(&packaged.stderr)
    );
    assert!(zip.is_file());
    let again = run_script(repo, "package-macos.sh", &[app, &zip]);
    assert!(
        !again.status.success(),
        "an existing output was overwritten"
    );
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );

    // A copy whose app executable has only the arm64 slice, signed again
    // (ad hoc, never --deep) so only the slice is wrong.
    let thin_parent = dir.join("thin");
    fs::create_dir_all(&thin_parent).unwrap();
    let thin_app = thin_parent.join("Sound-Babound.app");
    run_ok("ditto", &[app.as_os_str(), thin_app.as_os_str()]);
    let exe = thin_app.join("Contents/MacOS/sound-babound");
    let thinned = dir.join("sound-babound-arm64");
    run_ok(
        "lipo",
        &[
            exe.as_os_str(),
            "-thin".as_ref(),
            "arm64".as_ref(),
            "-output".as_ref(),
            thinned.as_os_str(),
        ],
    );
    fs::rename(&thinned, &exe).unwrap();
    assert_eq!(slices_of(&exe), ["arm64"]);
    run_ok(
        "codesign",
        &[
            "--force".as_ref(),
            "--sign".as_ref(),
            "-".as_ref(),
            thin_app.as_os_str(),
        ],
    );
    let thin_zip = dir.join("thin.zip");
    run_ok(
        "ditto",
        &[
            "-c".as_ref(),
            "-k".as_ref(),
            "--keepParent".as_ref(),
            thin_app.as_os_str(),
            thin_zip.as_os_str(),
        ],
    );
    let refused = run_script(repo, "check-macos-archive.sh", &[&thin_zip]);
    assert!(!refused.status.success(), "a one-slice app was accepted");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("app executable lacks the x86_64 slice"),
        "{stderr}"
    );
    // package-macos.sh runs the same check and removes the failing archive.
    let thin_out = dir.join("thin-packaged.zip");
    let refused = run_script(repo, "package-macos.sh", &[&thin_app, &thin_out]);
    assert!(!refused.status.success(), "a one-slice app was packaged");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("failed its check"), "{stderr}");
    assert!(!thin_out.exists(), "the failing archive was kept");

    // Two top-level entries: the app and a stray file.
    let two = dir.join("two");
    fs::create_dir_all(&two).unwrap();
    run_ok(
        "ditto",
        &[app.as_os_str(), two.join("Sound-Babound.app").as_os_str()],
    );
    fs::write(two.join("extra.txt"), "stray").unwrap();
    let two_zip = dir.join("two.zip");
    run_ok(
        "ditto",
        &[
            "-c".as_ref(),
            "-k".as_ref(),
            two.as_os_str(),
            two_zip.as_os_str(),
        ],
    );
    let refused = run_script(repo, "check-macos-archive.sh", &[&two_zip]);
    assert!(
        !refused.status.success(),
        "a second top-level entry was accepted"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("exactly one top-level entry"), "{stderr}");

    // A changed Info.plist, not signed again: the signature no longer
    // verifies.
    let tampered_parent = dir.join("tampered");
    fs::create_dir_all(&tampered_parent).unwrap();
    let tampered = tampered_parent.join("Sound-Babound.app");
    run_ok("ditto", &[app.as_os_str(), tampered.as_os_str()]);
    let plist = tampered.join("Contents/Info.plist");
    let mut bytes = fs::read(&plist).unwrap();
    bytes.extend_from_slice(b"\n");
    fs::write(&plist, bytes).unwrap();
    let tampered_zip = dir.join("tampered.zip");
    zip_keep_parent(&tampered, &tampered_zip);
    let refused = run_script(repo, "check-macos-archive.sh", &[&tampered_zip]);
    assert!(!refused.status.success(), "a broken signature was accepted");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("does not verify"), "{stderr}");

    // One top-level entry under another name.
    let other_parent = dir.join("other");
    fs::create_dir_all(&other_parent).unwrap();
    let other = other_parent.join("Other.app");
    run_ok("ditto", &[app.as_os_str(), other.as_os_str()]);
    let other_zip = dir.join("other.zip");
    zip_keep_parent(&other, &other_zip);
    let refused = run_script(repo, "check-macos-archive.sh", &[&other_zip]);
    assert!(!refused.status.success(), "Other.app was accepted");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("has: Other.app"), "{stderr}");

    fs::remove_dir_all(&dir).unwrap();
}

/// Zips `app` as the archive's one top-level entry, as package-macos.sh does.
fn zip_keep_parent(app: &Path, zip: &Path) {
    run_ok(
        "ditto",
        &[
            "-c".as_ref(),
            "-k".as_ref(),
            "--keepParent".as_ref(),
            app.as_os_str(),
            zip.as_os_str(),
        ],
    );
}

/// Builds the bundle with `scripts/bundle-macos.sh` in a target directory
/// of its own under Cargo's test temp dir (kept between runs), ad hoc, and
/// returns the app and the bound manifest it wrote beside it.
fn build_bundle(repo: &Path) -> (PathBuf, PathBuf) {
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-check");
    let output = Command::new("bash")
        .arg(repo.join("scripts/bundle-macos.sh"))
        .current_dir(repo)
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
    (
        release.join("Sound-Babound.app"),
        release.join("driver-manifest.txt"),
    )
}

/// The value at `key` of the property list (or strings) `file`, read with
/// `plutil -extract` in `format` (`raw` or `json`).
fn plist_extract(file: &Path, key: &str, format: &str) -> String {
    let output = Command::new("plutil")
        .args(["-extract", key, format, "-o", "-"])
        .arg(file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "plutil cannot read {key} from {}:\n{}",
        file.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end_matches('\n')
        .to_owned()
}

/// Every entry below `dir`, as sorted relative paths, never following a
/// link.
fn entries_below(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(current) = pending.pop() {
        for item in fs::read_dir(&current).unwrap() {
            let path = item.unwrap().path();
            let relative = path.strip_prefix(dir).unwrap().to_str().unwrap().to_owned();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path);
            }
            found.push(relative);
        }
    }
    found.sort();
    found
}

/// The bundle's languages: `Contents/Resources` holds exactly the Russian
/// strings file, the plist declares English and Russian, its English
/// microphone text is the template's, and the Russian one parses and is the
/// source strings file's (which a unit test ties to the catalogue).
fn check_localization(repo: &Path, app: &Path) {
    let resources = app.join("Contents/Resources");
    assert_eq!(
        entries_below(&resources),
        ["ru.lproj", "ru.lproj/InfoPlist.strings"]
    );
    let strings = resources.join("ru.lproj/InfoPlist.strings");
    assert!(fs::symlink_metadata(&strings).unwrap().is_file());

    let plist = app.join("Contents/Info.plist");
    let template = repo.join("crates/app/macos/Info.plist");
    let languages = plist_extract(&plist, "CFBundleLocalizations", "json");
    assert_eq!(languages, r#"["en","ru"]"#);
    assert_eq!(
        plist_extract(&plist, "CFBundleDevelopmentRegion", "raw"),
        "en"
    );
    let key = "NSMicrophoneUsageDescription";
    let english = plist_extract(&plist, key, "raw");
    assert_eq!(english, plist_extract(&template, key, "raw"));
    assert!(english.is_ascii() && english.len() > 20, "{english}");

    let russian = plist_extract(&strings, key, "raw");
    let source = repo.join("crates/app/macos/ru.lproj/InfoPlist.strings");
    assert_eq!(russian, plist_extract(&source, key, "raw"));
    assert!(
        russian.contains("микрофон") && russian != english,
        "{russian}"
    );
}

/// Every check of the gate on a built `app` and its bound `manifest`. It
/// only reads them: the archive cases work on copies under Cargo's test
/// temp dir.
fn check_bundle(repo: &Path, app: &Path, manifest: &Path) {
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
    assert!(!app.join("Contents/MacOS/sound-babound-mic-list").exists());
    check_localization(repo, app);

    let verified = Command::new("codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(app)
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
    let bound = fs::read_to_string(manifest).unwrap();
    assert_eq!(manifest_of(repo, &driver, archs.trim()), bound);
    assert!(
        bound.contains("file Contents/_CodeSignature/CodeResources "),
        "{bound}"
    );

    // The app executable has the driver's slices: both Darwin slices when
    // both targets are installed.
    let app_exe = app.join("Contents/MacOS/sound-babound");
    let app_slices = slices_of(&app_exe);
    let driver_slices = slices_of(&driver_exe);
    assert_eq!(
        app_slices, driver_slices,
        "the app's slices differ from the driver's"
    );
    if both_darwin_targets_installed() {
        assert_eq!(app_slices, ["arm64", "x86_64"]);
    }

    // Each slice of the executable carries the bound manifest: every file
    // line, digest included.
    let digests: Vec<&str> = bound.lines().filter(|l| l.starts_with("file ")).collect();
    assert!(!digests.is_empty(), "{bound}");
    let thin_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundle-check-thin");
    fs::create_dir_all(&thin_dir).unwrap();
    for slice in &app_slices {
        let exe = if app_slices.len() == 1 {
            fs::read(&app_exe).unwrap()
        } else {
            let thin = thin_dir.join(format!("sound-babound-{slice}"));
            let _ = fs::remove_file(&thin);
            let thinned = Command::new("lipo")
                .arg(&app_exe)
                .args(["-thin", slice, "-output"])
                .arg(&thin)
                .output()
                .unwrap();
            assert!(
                thinned.status.success(),
                "lipo -thin {slice} failed:\n{}",
                String::from_utf8_lossy(&thinned.stderr)
            );
            assert_eq!(slices_of(&thin), [slice.as_str()]);
            fs::read(&thin).unwrap()
        };
        for line in &digests {
            assert!(
                contains_bytes(&exe, line.as_bytes()),
                "the {slice} slice of the executable lacks the manifest line {line}"
            );
        }
    }

    // A universal app passes the CI packaging and its archive check.
    if app_slices == ["arm64", "x86_64"] {
        check_the_archive_scripts(repo, app);
    } else {
        eprintln!(
            "bundle_macos: the app is not universal ({app_slices:?}); the archive \
             scripts were not checked (install both Darwin targets to check them)"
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

#[test]
fn the_app_bundle_carries_the_signed_driver_it_was_built_against() {
    let repo = repo();
    let selected = mode(
        std::env::var_os(GATE).as_deref(),
        std::env::var_os(APP).as_deref(),
        &repo,
    );
    match selected {
        Err(message) => panic!("bundle_macos: {message}"),
        Ok(Mode::Skip) => {
            eprintln!(
                "bundle_macos: skipped; set {GATE}=1 to build and check the app bundle, \
                 or {APP}=<app> to check a built one"
            );
        }
        Ok(Mode::Build) => {
            let (app, manifest) = build_bundle(&repo);
            check_bundle(&repo, &app, &manifest);
        }
        Ok(Mode::Existing { app, manifest }) => {
            if let Err(message) = check_existing(&app, &manifest, |app, manifest| {
                check_bundle(&repo, app, manifest)
            }) {
                panic!("bundle_macos: {message}");
            }
        }
    }
}

/// The existing-bundle mode around `check`: the app must be a directory and
/// the manifest a file (both resolved through any link, so the snapshot
/// covers the real tree), and neither may differ after `check` ran on them.
fn check_existing(
    app: &Path,
    manifest: &Path,
    check: impl FnOnce(&Path, &Path),
) -> Result<(), String> {
    let app = fs::canonicalize(app)
        .ok()
        .filter(|app| app.is_dir())
        .ok_or_else(|| format!("no app bundle at {}", app.display()))?;
    let manifest = fs::canonicalize(manifest)
        .ok()
        .filter(|manifest| manifest.is_file())
        .ok_or_else(|| format!("no bound manifest at {}", manifest.display()))?;
    let app_before = tree_snapshot(&app);
    let manifest_before = fs::read(&manifest).unwrap();
    check(&app, &manifest);
    if let Some(change) = first_difference(&app_before, &tree_snapshot(&app)) {
        return Err(format!("the check modified {}: {change}", app.display()));
    }
    if fs::read(&manifest).unwrap() != manifest_before {
        return Err(format!("the check modified {}", manifest.display()));
    }
    Ok(())
}

/// A fresh directory under Cargo's test temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("bundle-{name}-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Scratch(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_existing_mode_refuses_a_missing_path_and_sees_a_modification() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("existing");
    let app = scratch.0.join("release/Sound-Babound.app");
    let manifest = scratch.0.join("release/driver-manifest.txt");

    let missing = check_existing(&app, &manifest, |_, _| panic!("checked")).unwrap_err();
    assert!(
        missing.contains("no app bundle") && missing.contains("Sound-Babound.app"),
        "{missing}"
    );
    fs::create_dir_all(app.join("Contents")).unwrap();
    fs::write(app.join("Contents/Info.plist"), b"plist").unwrap();
    let missing = check_existing(&app, &manifest, |_, _| panic!("checked")).unwrap_err();
    assert!(
        missing.contains("no bound manifest") && missing.contains("driver-manifest.txt"),
        "{missing}"
    );
    fs::write(&manifest, b"manifest").unwrap();

    let mut seen = None;
    check_existing(&app, &manifest, |app, manifest| {
        seen = Some((app.to_owned(), manifest.to_owned()));
    })
    .unwrap();
    let (seen_app, seen_manifest) = seen.unwrap();
    assert_eq!(seen_app, fs::canonicalize(&app).unwrap());
    assert_eq!(seen_manifest, fs::canonicalize(&manifest).unwrap());

    let changed = check_existing(&app, &manifest, |app, _| {
        fs::write(app.join("Contents/Info.plist"), b"plisT").unwrap();
    })
    .unwrap_err();
    assert!(changed.contains("Contents/Info.plist"), "{changed}");

    let changed = check_existing(&app, &manifest, |_, manifest| {
        fs::write(manifest, b"manifesT").unwrap();
    })
    .unwrap_err();
    assert!(changed.contains("driver-manifest.txt"), "{changed}");

    // A linked app is checked, and snapshotted, as the tree it points to.
    let linked = scratch.0.join("Linked.app");
    symlink(&app, &linked).unwrap();
    let changed = check_existing(&linked, &manifest, |app, _| {
        fs::write(app.join("Contents/Info.plist"), b"PlisT").unwrap();
    })
    .unwrap_err();
    assert!(changed.contains("Contents/Info.plist"), "{changed}");
}

#[test]
fn nothing_set_or_another_gate_value_skips() {
    let repo = Path::new("/repo");
    assert_eq!(mode(None, None, repo), Ok(Mode::Skip));
    assert_eq!(mode(Some("0".as_ref()), None, repo), Ok(Mode::Skip));
    assert_eq!(mode(Some("".as_ref()), None, repo), Ok(Mode::Skip));
    assert_eq!(mode(Some("yes".as_ref()), None, repo), Ok(Mode::Skip));
}

#[test]
fn the_gate_set_to_one_builds() {
    assert_eq!(
        mode(Some("1".as_ref()), None, Path::new("/repo")),
        Ok(Mode::Build)
    );
}

#[test]
fn an_app_path_checks_that_bundle_and_the_manifest_beside_it() {
    let repo = Path::new("/repo");
    assert_eq!(
        mode(
            None,
            Some("/built/release/Sound-Babound.app".as_ref()),
            repo
        ),
        Ok(Mode::Existing {
            app: PathBuf::from("/built/release/Sound-Babound.app"),
            manifest: PathBuf::from("/built/release/driver-manifest.txt"),
        })
    );
    assert_eq!(
        mode(
            None,
            Some("target/release/Sound-Babound.app".as_ref()),
            repo
        ),
        Ok(Mode::Existing {
            app: PathBuf::from("/repo/target/release/Sound-Babound.app"),
            manifest: PathBuf::from("/repo/target/release/driver-manifest.txt"),
        })
    );
    assert_eq!(
        mode(
            None,
            Some("target/release/Sound-Babound.app/".as_ref()),
            repo
        ),
        Ok(Mode::Existing {
            app: PathBuf::from("/repo/target/release/Sound-Babound.app/"),
            manifest: PathBuf::from("/repo/target/release/driver-manifest.txt"),
        })
    );
}

#[test]
fn an_empty_app_value_or_both_variables_fail() {
    let repo = Path::new("/repo");
    let empty = mode(None, Some("".as_ref()), repo).unwrap_err();
    assert!(empty.contains(APP) && empty.contains("empty"), "{empty}");
    for gate in ["1", "0", ""] {
        let both = mode(Some(gate.as_ref()), Some("x.app".as_ref()), repo).unwrap_err();
        assert!(both.contains(GATE) && both.contains(APP), "{both}");
    }
    let root = mode(None, Some("/".as_ref()), repo).unwrap_err();
    assert!(root.contains("no parent"), "{root}");
}

#[test]
fn the_snapshot_sees_every_kind_of_change() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("snapshot");
    let root = &scratch.0;
    fs::create_dir_all(root.join("dir")).unwrap();
    fs::write(root.join("dir/file"), b"abc").unwrap();
    symlink("dir/file", root.join("link")).unwrap();

    let before = tree_snapshot(root);
    let paths: Vec<&Path> = before.iter().map(|e| e.path.as_path()).collect();
    assert_eq!(
        paths,
        [
            Path::new(""),
            Path::new("dir"),
            Path::new("dir/file"),
            Path::new("link")
        ]
    );
    assert_eq!(before[3].kind, Kind::Link(PathBuf::from("dir/file")));
    assert_eq!(first_difference(&before, &tree_snapshot(root)), None);

    fs::write(root.join("dir/file"), b"abd").unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert!(changed.contains("dir/file"), "{changed}");
    fs::write(root.join("dir/file"), b"abc").unwrap();
    assert_eq!(first_difference(&before, &tree_snapshot(root)), None);

    let file = root.join("dir/file");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_mode(permissions.mode() ^ 0o100);
    fs::set_permissions(&file, permissions.clone()).unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert!(
        changed.contains("dir/file") && changed.contains("mode"),
        "{changed}"
    );

    permissions.set_mode(permissions.mode() ^ 0o100);
    fs::set_permissions(&file, permissions).unwrap();
    assert_eq!(first_difference(&before, &tree_snapshot(root)), None);

    fs::write(root.join("extra"), b"").unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert_eq!(changed, "extra was added");
    fs::remove_file(root.join("extra")).unwrap();
    assert_eq!(first_difference(&before, &tree_snapshot(root)), None);

    fs::remove_file(root.join("link")).unwrap();
    symlink("dir", root.join("link")).unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert_eq!(changed, "link changed from link to dir/file to link to dir");
    fs::remove_file(root.join("link")).unwrap();
    symlink("dir/file", root.join("link")).unwrap();
    assert_eq!(first_difference(&before, &tree_snapshot(root)), None);

    fs::remove_file(&file).unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert_eq!(changed, "dir/file was removed");

    fs::create_dir(&file).unwrap();
    let changed = first_difference(&before, &tree_snapshot(root)).unwrap();
    assert_eq!(
        changed,
        "dir/file changed from file of 3 bytes to directory"
    );
}
