//! The CI helper scripts under `scripts/`, run with bash: the toolchain
//! version (`ci-toolchain.sh --print`, which installs nothing), the artifact
//! name and the Linux tarball. Nothing here installs a toolchain, fetches or
//! packages the app; the macOS archive scripts are exercised by the bundle
//! gate (`bundle_macos.rs`).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

fn repo() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

fn script(name: &str) -> PathBuf {
    repo().join("scripts").join(name)
}

/// A fresh directory under Cargo's test temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ci-scripts-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(script: &Path, args: &[&str]) -> Output {
    Command::new("bash")
        .arg(script)
        .args(args)
        .env_remove("GITHUB_ENV")
        .output()
        .unwrap()
}

fn stdout_line(output: &Output) -> String {
    assert!(
        output.status.success(),
        "failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .trim_end()
        .to_owned()
}

const NEW_SCRIPTS: [&str; 5] = [
    "ci-toolchain.sh",
    "ci-artifact-name.sh",
    "check-macos-archive.sh",
    "package-macos.sh",
    "package-linux.sh",
];

#[test]
fn the_scripts_parse_and_are_executable() {
    for name in NEW_SCRIPTS {
        let path = script(name);
        let status = Command::new("bash").arg("-n").arg(&path).status().unwrap();
        assert!(status.success(), "{name} does not parse");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{name} is not executable");
    }
}

#[test]
fn the_toolchain_is_the_workspace_rust_version() {
    let printed = stdout_line(&run(&script("ci-toolchain.sh"), &["--print"]));
    assert_eq!(printed, env!("CARGO_PKG_RUST_VERSION"));
}

/// Runs a copy of `ci-toolchain.sh --print` over a `Cargo.toml` of our own.
fn print_with(cargo_toml: &str) -> Output {
    let tmp = Scratch::new("toolchain");
    let scripts = tmp.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    fs::copy(script("ci-toolchain.sh"), scripts.join("ci-toolchain.sh")).unwrap();
    fs::write(tmp.path().join("Cargo.toml"), cargo_toml).unwrap();
    run(&scripts.join("ci-toolchain.sh"), &["--print"])
}

#[test]
fn the_toolchain_version_comes_from_the_workspace_package_table_only() {
    let toml = "[package]\nrust-version = \"1.50\"\n\n\
                [workspace.package] # shared\nversion = \"0.1.0\"\n\
                rust-version = \"1.91.1\" # pinned\n\n\
                [workspace.dependencies]\nrust-version = \"1.60\"\n";
    assert_eq!(stdout_line(&print_with(toml)), "1.91.1");

    for bad in [
        "[workspace.package]\nversion = \"0.1.0\"\n",
        "[package]\nrust-version = \"1.50\"\n",
        "[workspace.package]\nrust-version = \"stable\"\n",
        "[workspace.package]\nrust-version = \"1.98; rm -rf /\"\n",
    ] {
        let output = print_with(bad);
        assert!(!output.status.success(), "accepted:\n{bad}");
        assert!(output.stdout.is_empty(), "{bad}");
    }
}

#[test]
fn the_toolchain_script_refuses_a_bad_target_before_installing() {
    let output = run(&script("ci-toolchain.sh"), &["x86_64-apple-darwin; true"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a target triple"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_artifact_name_carries_the_version_hash_and_platform() {
    let sha = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .current_dir(repo())
        .output()
        .unwrap();
    assert!(sha.status.success());
    let sha = String::from_utf8(sha.stdout).unwrap();
    let expected = format!(
        "sound-babound-{}-{}-linux-x64",
        env!("CARGO_PKG_VERSION"),
        sha.trim()
    );
    let name = stdout_line(&run(&script("ci-artifact-name.sh"), &["linux-x64"]));
    assert_eq!(name, expected);
}

#[test]
fn the_artifact_name_refuses_a_bad_platform() {
    for bad in ["linux x64", "linux/x64", "Linux-x64", "", "../x"] {
        let output = run(&script("ci-artifact-name.sh"), &[bad]);
        assert!(!output.status.success(), "accepted '{bad}'");
        assert!(output.stdout.is_empty(), "'{bad}'");
    }
    let output = run(&script("ci-artifact-name.sh"), &[]);
    assert!(!output.status.success());
}

fn fake_binary(dir: &Path, mode: u32) -> PathBuf {
    let path = dir.join("bin");
    fs::write(&path, "#!/bin/sh\necho fake\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

#[test]
fn the_linux_archive_holds_the_binary_at_0755_in_one_directory() {
    let tmp = Scratch::new("linux-tar");
    let binary = fake_binary(tmp.path(), 0o700);
    let name = "sound-babound-0.1.0-abcdef0-linux-x64";
    let out = tmp.path().join("dist").join(format!("{name}.tar.gz"));
    let output = run(
        &script("package-linux.sh"),
        &[binary.to_str().unwrap(), out.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "package-linux.sh failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let listed = Command::new("tar").arg("-tvzf").arg(&out).output().unwrap();
    assert!(listed.status.success());
    let listed = String::from_utf8(listed.stdout).unwrap();
    let files: Vec<(&str, &str)> = listed
        .lines()
        .filter(|line| !line.starts_with('d'))
        .map(|line| {
            let mode = line.split_whitespace().next().unwrap();
            let path = line.split_whitespace().last().unwrap();
            (mode, path)
        })
        .collect();
    let entry = format!("{name}/sound-babound");
    assert_eq!(files, [("-rwxr-xr-x", entry.as_str())], "{listed}");
    for line in listed.lines().filter(|line| line.starts_with('d')) {
        let path = line.split_whitespace().last().unwrap();
        assert_eq!(path.trim_end_matches('/'), name, "{listed}");
    }

    // The archive is refused as an existing output.
    let again = run(
        &script("package-linux.sh"),
        &[binary.to_str().unwrap(), out.to_str().unwrap()],
    );
    assert!(!again.status.success());
}

#[test]
fn the_linux_archive_refuses_a_missing_or_non_executable_binary() {
    let tmp = Scratch::new("linux-refuse");
    let out = tmp.path().join("sound-babound-x-linux-x64.tar.gz");
    let missing = tmp.path().join("missing");
    let not_executable = fake_binary(tmp.path(), 0o644);
    for binary in [&missing, &not_executable, &tmp.path().to_path_buf()] {
        let output = run(
            &script("package-linux.sh"),
            &[binary.to_str().unwrap(), out.to_str().unwrap()],
        );
        assert!(!output.status.success(), "accepted {}", binary.display());
        assert!(!out.exists());
    }
}
