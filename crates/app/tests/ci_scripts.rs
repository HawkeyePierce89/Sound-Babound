//! The CI helper scripts under `scripts/`, run with bash: the toolchain
//! script (its version, its install command and what it exports to later
//! steps, against stub `rustup` and `rustc` first on `PATH`), the artifact
//! name and the Linux tarball (a failed `tar` leaves no partial archive,
//! against a stub `tar` first on `PATH`). Nothing here installs a
//! toolchain, fetches or packages the app; the macOS archive scripts are
//! exercised by the bundle gate (`bundle_macos.rs`).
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

/// Stub `rustup` and `rustc` first on `PATH`, so no test can install a
/// toolchain even if the script regressed. Both append their calls to `log`
/// (`rustc` with the `RUSTUP_TOOLCHAIN` it saw); `rustc -V` prints
/// `rustc_says`.
struct FakeTools {
    dir: Scratch,
    log: PathBuf,
}

impl FakeTools {
    fn new(rustc_says: &str) -> Self {
        let dir = Scratch::new("tools");
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let log = dir.path().join("calls.log");
        let stub = |name: &str, body: String| {
            let path = bin.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let quoted_log = format!("'{}'", log.display());
        stub(
            "rustup",
            format!(r#"printf '%s\n' "rustup $*" >>{quoted_log}"#),
        );
        stub(
            "rustc",
            format!(
                r#"printf '%s\n' "rustc RUSTUP_TOOLCHAIN=$RUSTUP_TOOLCHAIN $*" >>{quoted_log}
echo '{rustc_says}'"#
            ),
        );
        Self { dir, log }
    }

    /// The calls the stubs saw, one per line.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Runs `script` with the stubs first on `PATH`, and `GITHUB_ENV` set
    /// only when `github_env` is given.
    fn run(&self, script: &Path, args: &[&str], github_env: Option<&Path>) -> Output {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![self.dir.path().join("bin")];
        dirs.extend(std::env::split_paths(&path));
        let mut command = Command::new("bash");
        command
            .arg(script)
            .args(args)
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .env_remove("GITHUB_ENV")
            .env_remove("RUSTUP_TOOLCHAIN");
        if let Some(file) = github_env {
            command.env("GITHUB_ENV", file);
        }
        command.output().unwrap()
    }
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
    let tools = FakeTools::new("rustc 1.91.1 (abcdef012 2025-01-01)");
    let printed = stdout_line(&tools.run(&script("ci-toolchain.sh"), &["--print"], None));
    assert_eq!(printed, env!("CARGO_PKG_RUST_VERSION"));
    assert_eq!(tools.calls(), Vec::<String>::new(), "--print installed");
}

#[test]
fn the_toolchain_is_installed_with_the_targets_and_exported_to_later_steps() {
    let version = env!("CARGO_PKG_RUST_VERSION");
    let tools = FakeTools::new("rustc 1.91.1 (abcdef012 2025-01-01)");
    let github_env = tools.dir.path().join("github_env");
    fs::write(&github_env, "EARLIER=1\n").unwrap();
    let output = tools.run(
        &script("ci-toolchain.sh"),
        &["aarch64-apple-darwin", "x86_64-pc-windows-msvc"],
        Some(&github_env),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        tools.calls(),
        [
            format!(
                "rustup toolchain install {version} --profile minimal --no-self-update \
                 -c rustfmt -c clippy -t aarch64-apple-darwin -t x86_64-pc-windows-msvc"
            ),
            format!("rustc RUSTUP_TOOLCHAIN={version} -V"),
        ]
    );
    assert_eq!(
        fs::read_to_string(&github_env).unwrap(),
        format!("EARLIER=1\nRUSTUP_TOOLCHAIN={version}\nRUSTC_VERSION=1.91.1\n")
    );
}

#[test]
fn the_toolchain_is_installed_without_exports_outside_actions() {
    let version = env!("CARGO_PKG_RUST_VERSION");
    let tools = FakeTools::new("rustc 1.91.1 (abcdef012 2025-01-01)");
    let output = tools.run(&script("ci-toolchain.sh"), &[], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Only the install: no `rustup default`, no rustc call, nothing exported.
    assert_eq!(
        tools.calls(),
        [format!(
            "rustup toolchain install {version} --profile minimal --no-self-update \
             -c rustfmt -c clippy"
        )]
    );
}

#[test]
fn an_unreadable_rustc_version_exports_nothing() {
    let tools = FakeTools::new("garbage");
    let github_env = tools.dir.path().join("github_env");
    fs::write(&github_env, "EARLIER=1\n").unwrap();
    let output = tools.run(&script("ci-toolchain.sh"), &[], Some(&github_env));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot read the rustc version"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(&github_env).unwrap(), "EARLIER=1\n");
}

/// Runs a copy of `ci-toolchain.sh --print` over a `Cargo.toml` of our own.
fn print_with(cargo_toml: &str) -> Output {
    let tmp = Scratch::new("toolchain");
    let scripts = tmp.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    fs::copy(script("ci-toolchain.sh"), scripts.join("ci-toolchain.sh")).unwrap();
    fs::write(tmp.path().join("Cargo.toml"), cargo_toml).unwrap();
    let tools = FakeTools::new("rustc 1.91.1 (abcdef012 2025-01-01)");
    let output = tools.run(&scripts.join("ci-toolchain.sh"), &["--print"], None);
    assert_eq!(tools.calls(), Vec::<String>::new(), "--print installed");
    output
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
    let tools = FakeTools::new("rustc 1.91.1 (abcdef012 2025-01-01)");
    let output = tools.run(
        &script("ci-toolchain.sh"),
        &["x86_64-apple-darwin; true"],
        None,
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a target triple"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(tools.calls(), Vec::<String>::new(), "installed anyway");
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
    // Every entry is owned by uid and gid 0 (GNU tar lists `0/0`, bsdtar
    // `0 0`), never by the account that packed it.
    for line in listed.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert!(
            fields[1] == "0/0" || (fields[2] == "0" && fields[3] == "0"),
            "not owned by 0:0: {line}"
        );
    }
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
    for (binary, reason) in [
        (&missing, "no regular file"),
        (&not_executable, "is not executable"),
        (&tmp.path().to_path_buf(), "no regular file"),
    ] {
        let output = run(
            &script("package-linux.sh"),
            &[binary.to_str().unwrap(), out.to_str().unwrap()],
        );
        assert!(!output.status.success(), "accepted {}", binary.display());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{}: {stderr}", binary.display());
        assert!(!out.exists());
    }
}

#[test]
fn the_linux_archive_refuses_a_bad_output_name() {
    let tmp = Scratch::new("linux-name");
    let binary = fake_binary(tmp.path(), 0o755);
    for (out, reason) in [
        ("sound-babound.zip", "must end in .tar.gz"),
        ("sound babound.tar.gz", "not a usable directory name"),
        (".hidden.tar.gz", "not a usable directory name"),
    ] {
        let out = tmp.path().join(out);
        let output = run(
            &script("package-linux.sh"),
            &[binary.to_str().unwrap(), out.to_str().unwrap()],
        );
        assert!(!output.status.success(), "accepted {}", out.display());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{}: {stderr}", out.display());
        assert!(!out.exists());
    }
}

#[test]
fn a_failed_tar_leaves_no_partial_archive_behind() {
    let tmp = Scratch::new("linux-tar-fails");
    let binary = fake_binary(tmp.path(), 0o755);
    // A `tar` first on `PATH` that writes part of its archive, then fails.
    let bin = tmp.path().join("stub-bin");
    fs::create_dir(&bin).unwrap();
    let tar = bin.join("tar");
    fs::write(
        &tar,
        "#!/bin/bash\nprev=\"\"\nfor arg in \"$@\"; do\n    \
         if [[ \"$prev\" == -*f ]]; then printf partial >\"$arg\"; fi\n    \
         prev=\"$arg\"\ndone\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&tar, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![bin.clone()];
    dirs.extend(std::env::split_paths(&path));

    let out = tmp.path().join("sound-babound-x-linux-x64.tar.gz");
    let output = Command::new("bash")
        .arg(script("package-linux.sh"))
        .args([binary.to_str().unwrap(), out.to_str().unwrap()])
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("tar could not write"), "{stderr}");
    assert!(!out.exists(), "the partial archive was left behind");
}
