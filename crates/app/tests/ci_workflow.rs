//! Text-only checks of the GitHub Actions workflow `.github/workflows/ci.yml`:
//! its safety rules (read-only permissions, pinned actions, no persisted
//! credentials, no event data, no VB-CABLE fetch outside the Windows release
//! job, no run line that plays audio, runs ignored tests, runs the
//! human-only driver scripts or elevates beyond the package manager), that
//! the release jobs wait for every check job and run only on `master` pushes
//! and dispatches with caches of their own, that its macOS job carries every
//! CI command of `CLAUDE.md`'s "Verification" section (a fenced command whose
//! trailing comment starts with `local only` is local-only, every other one
//! is a CI command), that the local-only set is exactly the Windows
//! cross-check and the bundle gate, that no job runs the Windows cross-check,
//! that the bundle gate runs only in `release-macos`, on the bundle it built,
//! before packaging, and that `.gitattributes` checks text out with LF (the
//! Windows jobs run bash scripts). Nothing here runs a workflow or a command;
//! it reads files, so it runs on every OS.

use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(relative: &str) -> String {
    let path = repo().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn workflow() -> String {
    read(".github/workflows/ci.yml")
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn is_comment_or_blank(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// The workflow's lines that are neither blank nor whole-line comments.
fn code_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| !is_comment_or_blank(l)).collect()
}

/// A line's mapping key and its value, with a leading `- ` (a sequence item)
/// dropped and a trailing ` # comment` kept in the value.
fn key_value(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let trimmed = trimmed.strip_prefix("- ").unwrap_or(trimmed);
    let (key, value) = trimmed.split_once(':')?;
    if key.is_empty() || key.contains(' ') {
        return None;
    }
    Some((key, value.trim()))
}

struct Job<'a> {
    name: &'a str,
    lines: Vec<&'a str>,
}

/// The jobs under the top-level `jobs:` key, each with its body's code lines.
fn jobs(text: &str) -> Vec<Job<'_>> {
    let lines = code_lines(text);
    let start = lines
        .iter()
        .position(|l| *l == "jobs:")
        .expect("no top-level jobs:");
    let mut jobs: Vec<Job> = Vec::new();
    for line in &lines[start + 1..] {
        match indent(line) {
            0 => break,
            2 => {
                let name = line.trim().strip_suffix(':').expect("a job key");
                jobs.push(Job {
                    name,
                    lines: Vec::new(),
                });
            }
            _ => jobs.last_mut().expect("a job").lines.push(line),
        }
    }
    jobs
}

/// A job's steps, each as its lines (the `- ` line first).
fn steps<'a>(job: &Job<'a>) -> Vec<Vec<&'a str>> {
    let Some(start) = job.lines.iter().position(|l| l.trim() == "steps:") else {
        return Vec::new();
    };
    let base = indent(job.lines[start]);
    let mut steps: Vec<Vec<&str>> = Vec::new();
    for line in &job.lines[start + 1..] {
        if indent(line) <= base && !line.trim_start().starts_with("- ") {
            break;
        }
        if line.trim_start().starts_with("- ") && indent(line) <= base + 2 {
            steps.push(vec![line]);
        } else {
            steps.last_mut().expect("a step").push(line);
        }
    }
    steps
}

/// A step's `run:` text: the inline value, or a block scalar's lines.
fn run_lines<'a>(step: &[&'a str]) -> Vec<&'a str> {
    let Some(at) = step
        .iter()
        .position(|l| key_value(l).is_some_and(|(k, _)| k == "run"))
    else {
        return Vec::new();
    };
    let (_, value) = key_value(step[at]).expect("a run key");
    if value.starts_with('|') || value.starts_with('>') {
        let key_column = indent(step[at])
            + if step[at].trim_start().starts_with("- ") {
                2
            } else {
                0
            };
        step[at + 1..]
            .iter()
            .take_while(|l| indent(l) > key_column)
            .map(|l| l.trim())
            .collect()
    } else {
        vec![value]
    }
}

/// Every `run:` line of a job.
fn job_runs<'a>(job: &Job<'a>) -> Vec<&'a str> {
    steps(job).iter().flat_map(|s| run_lines(s)).collect()
}

fn job<'a>(jobs: &'a [Job<'a>], name: &str) -> &'a Job<'a> {
    jobs.iter()
        .find(|j| j.name == name)
        .unwrap_or_else(|| panic!("no job {name}"))
}

#[test]
fn the_parsers_see_the_three_check_jobs() {
    let text = workflow();
    let jobs = jobs(&text);
    for name in ["macos", "linux", "windows"] {
        let job = job(&jobs, name);
        assert!(!steps(job).is_empty(), "{name} has no steps");
        assert!(job_runs(job).contains(&"cargo test --workspace"), "{name}");
    }
    let linux = job(&jobs, "linux");
    let apt = job_runs(linux);
    assert!(apt.contains(&"sudo apt-get update"), "{apt:?}");
}

#[test]
fn permissions_are_read_only() {
    let text = workflow();
    let lines = code_lines(&text);
    let at: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| key_value(l).is_some_and(|(k, _)| k == "permissions"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        at.len(),
        1,
        "exactly one permissions: key, no job widens it"
    );
    let i = at[0];
    assert_eq!(lines[i], "permissions:", "permissions: is top-level");
    assert_eq!(lines[i + 1], "  contents: read");
    assert_eq!(indent(lines[i + 2]), 0, "contents: read is the only grant");
    for line in &lines {
        let value = key_value(line).map(|(_, v)| without_comment(v));
        assert!(
            value != Some("write") && !line.contains("write-all"),
            "grants write: {line}"
        );
    }
}

/// A value without its trailing ` # comment`.
fn without_comment(value: &str) -> &str {
    value.find(" #").map_or(value, |at| value[..at].trim_end())
}

#[test]
fn a_comment_does_not_hide_a_value() {
    assert_eq!(without_comment("write # widened"), "write");
    assert_eq!(without_comment("write"), "write");
    assert_eq!(without_comment("read"), "read");
}

#[test]
fn no_pull_request_target_and_no_event_data() {
    let text = workflow();
    for banned in ["pull_request_target", "github.event.", "github.head_ref"] {
        assert!(!text.contains(banned), "the workflow names {banned}");
    }
}

#[test]
fn no_run_text_holds_an_expression() {
    let text = workflow();
    for job in jobs(&text) {
        for run in job_runs(&job) {
            assert!(!run.contains("${{"), "{}: {run}", job.name);
        }
    }
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `owner/repo@<40 hex> # v…`
fn pinned(value: &str) -> bool {
    let Some((action, rest)) = value.split_once('@') else {
        return false;
    };
    let Some((owner, repo)) = action.split_once('/') else {
        return false;
    };
    let Some((sha, comment)) = rest.split_once(" # v") else {
        return false;
    };
    is_slug(owner)
        && is_slug(repo)
        && sha.len() == 40
        && sha.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        && comment.starts_with(|c: char| c.is_ascii_digit())
}

#[test]
fn every_action_is_pinned_to_a_commit() {
    let text = workflow();
    let uses: Vec<&str> = code_lines(&text)
        .into_iter()
        .filter_map(key_value)
        .filter(|(k, _)| *k == "uses")
        .map(|(_, v)| v)
        .collect();
    assert!(!uses.is_empty());
    for value in uses {
        assert!(pinned(value), "not pinned to a full commit SHA: {value}");
    }
}

#[test]
fn the_pin_check_refuses_tags_and_short_hashes() {
    let sha = "3d3c42e5aac5ba805825da76410c181273ba90b1";
    assert!(pinned(&format!("actions/checkout@{sha} # v7.0.1")));
    assert!(!pinned("actions/checkout@v7"));
    assert!(!pinned("actions/checkout@3d3c42e # v7.0.1"));
    assert!(!pinned(&format!("actions/checkout@{sha}")));
    assert!(!pinned(&format!("checkout@{sha} # v7.0.1")));
    assert!(!pinned(&format!(
        "actions/checkout@{} # v7.0.1",
        sha.to_uppercase()
    )));
}

#[test]
fn every_checkout_keeps_no_credentials() {
    let text = workflow();
    let mut checkouts = 0;
    for job in jobs(&text) {
        for step in steps(&job) {
            if uses_action(&step, "actions/checkout") {
                checkouts += 1;
                assert_eq!(
                    step_value(&step, "persist-credentials").map(without_comment),
                    Some("false"),
                    "{}: a checkout keeps its credentials",
                    job.name
                );
            }
        }
    }
    let uses = code_lines(&text)
        .into_iter()
        .filter_map(key_value)
        .filter(|(k, v)| *k == "uses" && v.starts_with("actions/checkout@"))
        .count();
    assert!(checkouts > 0);
    assert_eq!(checkouts, uses, "a checkout outside a job's steps");
}

#[test]
fn every_job_has_a_timeout() {
    let text = workflow();
    for job in jobs(&text) {
        assert!(
            job.lines.iter().any(
                |l| indent(l) == 4 && key_value(l).is_some_and(|(k, _)| k == "timeout-minutes")
            ),
            "{} has no timeout-minutes",
            job.name
        );
    }
}

#[test]
fn vb_cable_is_fetched_only_by_the_windows_release_build() {
    let text = workflow();
    for banned in ["SOUND_BABOUND_REQUIRE_VBCABLE", "fetch-vbcable"] {
        assert!(!text.contains(banned), "the workflow names {banned}");
    }
    // The file names the script exactly once, comments included: the run
    // line of the Windows release job.
    assert_eq!(
        text.matches("build-windows.ps1").count(),
        1,
        "build-windows.ps1 appears exactly once"
    );
    let jobs = jobs(&text);
    let runs = job_runs(job(&jobs, "release-windows"));
    assert!(
        runs.contains(&"pwsh -File scripts/build-windows.ps1"),
        "{runs:?}"
    );
}

/// Commands, scripts and options no job may run: the app and its headless
/// commands, ignored (real-device) tests, the human-only driver scripts and
/// the listing tool, elevation and the Linux virtual device.
const FORBIDDEN_IN_RUN: [&str; 14] = [
    "--ignored",
    "--include-ignored",
    "install-driver-macos.sh",
    "uninstall-driver-macos.sh",
    "notarize-driver-macos.sh",
    "sound-babound-mic-list",
    "mic-check",
    "sound-babound play",
    "cargo run",
    "osascript",
    "pactl",
    "coreaudiod",
    "runas",
    "notarytool",
];

/// Why a run line breaks the no-real-audio rules, if it does.
fn forbidden(run: &str) -> Option<String> {
    if let Some(banned) = FORBIDDEN_IN_RUN.iter().find(|b| run.contains(**b)) {
        return Some(format!("runs {banned}"));
    }
    let elevates = run
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | '`'))
        .any(|word| word == "sudo");
    if elevates && !run.starts_with("sudo apt-get ") {
        return Some("sudo outside the package manager".to_owned());
    }
    None
}

#[test]
fn no_job_runs_audio_devices_ignored_tests_or_elevation() {
    let text = workflow();
    for job in jobs(&text) {
        for run in job_runs(&job) {
            assert_eq!(forbidden(run), None, "{}: {run}", job.name);
        }
    }
}

#[test]
fn the_forbidden_check_finds_what_it_names() {
    for bad in [
        "cargo test -p babound-engine -- --ignored",
        "cargo test --workspace -- --include-ignored",
        "sudo bash scripts/install-driver-macos.sh",
        "target/release/sound-babound play",
        "cargo run -p sound-babound -- mic-check",
        "pactl load-module module-null-sink",
        "echo ok && sudo killall coreaudiod",
        "sudo true",
        "x; sudo apt-get install foo",
    ] {
        assert!(forbidden(bad).is_some(), "accepted: {bad}");
    }
    for good in [
        "sudo apt-get update",
        "sudo apt-get install -y --no-install-recommends pkg-config",
        "cargo test --workspace",
        "bash scripts/bundle-macos.sh",
        "pwsh -File scripts/build-windows.ps1",
    ] {
        assert_eq!(forbidden(good), None, "{good}");
    }
}

#[test]
fn text_files_check_out_with_lf_on_every_os() {
    // A Windows runner's git may set core.autocrlf; a CRLF checkout breaks
    // `bash scripts/…` there (`set -euo pipefail\r`).
    let attributes = read(".gitattributes");
    assert!(
        attributes.lines().any(|l| l.trim() == "* text=auto eol=lf"),
        "{attributes}"
    );
}

#[test]
fn every_upload_keeps_its_retention() {
    let text = workflow();
    for job in jobs(&text) {
        for step in steps(&job) {
            let uploads = step.iter().any(|l| {
                key_value(l)
                    .is_some_and(|(k, v)| k == "uses" && v.starts_with("actions/upload-artifact@"))
            });
            if uploads {
                assert!(
                    step.iter()
                        .any(|l| key_value(l).is_some_and(|(k, _)| k == "retention-days")),
                    "{}: an upload without retention-days",
                    job.name
                );
            }
        }
    }
}

/// Where a Verification command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// The `macos` check job runs it.
    Ci,
    /// Its trailing comment starts with `local only`: no check job runs it.
    LocalOnly,
}

/// The command lines of a section's `sh` blocks, each with its gate (read
/// from the trailing ` # comment` before it is dropped). Other blocks are
/// ignored.
fn verification_commands(section: &str) -> Vec<(String, Gate)> {
    let mut commands = Vec::new();
    let mut in_block = false;
    for line in section.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_block = !in_block && trimmed == "```sh";
            continue;
        }
        if in_block && !trimmed.is_empty() {
            let (command, comment) = match trimmed.find(" #") {
                Some(at) => (&trimmed[..at], trimmed[at + 2..].trim_start()),
                None => (trimmed, ""),
            };
            let gate = if comment.starts_with("local only") {
                Gate::LocalOnly
            } else {
                Gate::Ci
            };
            commands.push((command.trim().to_owned(), gate));
        }
    }
    commands
}

#[test]
fn verification_commands_read_the_local_only_marker() {
    let section = "Prose.\n\n```sh\ncargo fmt --all -- --check\ncargo clippy --workspace   # zero warnings\n\ncargo check --target x   # local only: after every change\n```\n\n```toml\nkey = 1 # local only\n```\n";
    assert_eq!(
        verification_commands(section),
        [
            ("cargo fmt --all -- --check".to_owned(), Gate::Ci),
            ("cargo clippy --workspace".to_owned(), Gate::Ci),
            ("cargo check --target x".to_owned(), Gate::LocalOnly),
        ]
    );
}

/// The commands of `CLAUDE.md`'s "Verification" section with their gates,
/// and the section's prose.
fn verification() -> (Vec<(String, Gate)>, String) {
    let text = read("CLAUDE.md");
    let mut section = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("## ") {
            inside = line.trim_end() == "## Verification";
            continue;
        }
        if inside {
            section.push_str(line);
            section.push('\n');
        }
    }
    assert!(!section.is_empty(), "no Verification section in CLAUDE.md");
    (verification_commands(&section), section)
}

/// The Verification commands of one gate.
fn commands_of(commands: &[(String, Gate)], gate: Gate) -> Vec<&str> {
    commands
        .iter()
        .filter(|(_, g)| *g == gate)
        .map(|(c, _)| c.as_str())
        .collect()
}

/// The workflow's form of a Verification command: clippy denies warnings.
fn in_workflow(command: &str) -> String {
    if command.starts_with("cargo clippy ") && !command.contains("-D warnings") {
        format!("{command} -- -D warnings")
    } else {
        command.to_owned()
    }
}

#[test]
fn the_macos_job_runs_every_ci_verification_command() {
    let (commands, prose) = verification();
    let commands = commands_of(&commands, Gate::Ci);
    assert!(
        commands.len() >= 5,
        "too few CI Verification commands: {commands:?}"
    );
    let text = workflow();
    let jobs = jobs(&text);
    let runs = job_runs(job(&jobs, "macos"));
    for command in &commands {
        let expected = in_workflow(command);
        assert!(
            runs.contains(&expected.as_str()),
            "the macos job does not run `{expected}`"
        );
    }
    // The script syntax sentence.
    assert!(prose.contains("`bash -n`") && prose.contains("`scripts/*.sh`"));
    assert!(runs.contains(&r#"for f in scripts/*.sh; do bash -n "$f"; done"#));
    assert!(prose.contains("`sh -n crates/app/macos/driver-install.sh`"));
    assert!(runs.contains(&"sh -n crates/app/macos/driver-install.sh"));
}

const WINDOWS_CHECK: &str = "cargo check --workspace --target x86_64-pc-windows-msvc";
const LOCAL_BUNDLE_GATE: &str =
    "SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos";
const RELEASE_BUNDLE_GATE: &str = "SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Sound-Babound.app cargo test -p sound-babound --test bundle_macos";
const MACOS_TOOLCHAIN: &str =
    "bash scripts/ci-toolchain.sh aarch64-apple-darwin x86_64-apple-darwin";

#[test]
fn the_local_only_gates_are_the_windows_check_and_the_bundle_gate() {
    let (commands, _) = verification();
    let mut local = commands_of(&commands, Gate::LocalOnly);
    local.sort_unstable();
    let mut expected = vec![WINDOWS_CHECK, LOCAL_BUNDLE_GATE];
    expected.sort_unstable();
    assert_eq!(local, expected);
}

#[test]
fn no_job_runs_the_windows_cross_check() {
    let (commands, _) = verification();
    let local = commands_of(&commands, Gate::LocalOnly);
    assert!(!local.is_empty());
    let text = workflow();
    let jobs = jobs(&text);
    for job in &jobs {
        for run in job_runs(job) {
            for command in &local {
                assert!(
                    !run.contains(command),
                    "{} runs the local-only `{command}`",
                    job.name
                );
            }
            if run.contains("x86_64-pc-windows-msvc") {
                assert_eq!(job.name, "release-windows", "{}: {run}", job.name);
            }
        }
    }
    let toolchain: Vec<&str> = job_runs(job(&jobs, "macos"))
        .into_iter()
        .filter(|r| r.contains("ci-toolchain.sh"))
        .collect();
    assert_eq!(toolchain, [MACOS_TOOLCHAIN]);
}

#[test]
fn only_release_macos_runs_the_bundle_gate_on_its_bundle() {
    let text = workflow();
    // Comments included: the header names the gate in words only.
    for name in ["SOUND_BABOUND_BUNDLE_CHECK", "bundle_macos"] {
        assert_eq!(text.matches(name).count(), 1, "{name} appears exactly once");
    }
    let jobs = jobs(&text);
    let mut gates = Vec::new();
    for job in &jobs {
        for (index, step) in steps(job).into_iter().enumerate() {
            if run_lines(&step)
                .iter()
                .any(|r| r.contains("--test bundle_macos"))
            {
                gates.push((job.name, index, step));
            }
        }
    }
    assert_eq!(gates.len(), 1, "exactly one gate step");
    let (name, gate_at, gate) = &gates[0];
    assert_eq!(*name, "release-macos");
    assert_eq!(run_lines(gate), [RELEASE_BUNDLE_GATE]);
    assert_eq!(step_value(gate, "if"), None, "the gate step has an if");
    assert_eq!(
        step_value(gate, "continue-on-error"),
        None,
        "the gate step may fail silently"
    );
    let release = job(&jobs, "release-macos");
    // A failed build must stop the job: `target` is cached, so a bundle
    // left by an earlier run would otherwise pass the gate and be packaged.
    assert_eq!(job_value(release, "continue-on-error"), None);
    let steps = steps(release);
    let position = |needle: &str| {
        steps
            .iter()
            .position(|s| run_lines(s).iter().any(|r| r.contains(needle)))
            .unwrap_or_else(|| panic!("release-macos runs no {needle}"))
    };
    let build_at = position("bash scripts/bundle-macos.sh");
    let package_at = position("package-macos.sh");
    assert!(
        build_at < *gate_at,
        "the gate runs before the bundle is built"
    );
    assert!(*gate_at < package_at, "the gate runs after packaging");
    for key in ["if", "continue-on-error"] {
        assert_eq!(
            step_value(&steps[build_at], key),
            None,
            "the build step has {key}"
        );
    }
    assert_eq!(step_value(&steps[package_at], "if"), None);
    let upload = steps
        .iter()
        .find(|s| uses_action(s, "actions/upload-artifact"))
        .expect("an upload step");
    assert_eq!(step_value(upload, "if"), None);
}

#[test]
fn the_other_check_jobs_run_clippy_and_the_tests() {
    let text = workflow();
    let jobs = jobs(&text);
    for name in ["linux", "windows"] {
        let runs = job_runs(job(&jobs, name));
        assert!(
            runs.contains(&"cargo clippy --workspace --all-targets -- -D warnings"),
            "{name}"
        );
        assert!(runs.contains(&"cargo test --workspace"), "{name}");
    }
}

#[test]
fn the_clippy_line_gains_deny_warnings() {
    assert_eq!(
        in_workflow("cargo clippy --workspace --all-targets"),
        "cargo clippy --workspace --all-targets -- -D warnings"
    );
    assert_eq!(
        in_workflow("cargo test --workspace"),
        "cargo test --workspace"
    );
}

const RELEASE_IF: &str = "github.event_name == 'workflow_dispatch' || (github.event_name == 'push' && github.ref == 'refs/heads/master')";

/// The value of a job-level key (indent 4).
fn job_value<'a>(job: &Job<'a>, key: &str) -> Option<&'a str> {
    job.lines
        .iter()
        .filter(|l| indent(l) == 4)
        .filter_map(|l| key_value(l))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// The value of a key anywhere in a step (its own keys and its `with:`).
fn step_value<'a>(step: &[&'a str], key: &str) -> Option<&'a str> {
    step.iter()
        .filter_map(|l| key_value(l))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

fn uses_action(step: &[&str], action: &str) -> bool {
    step_value(step, "uses").is_some_and(|v| v.starts_with(&format!("{action}@")))
}

#[test]
fn the_release_jobs_wait_for_every_check_on_master_or_a_dispatch() {
    let text = workflow();
    let jobs = jobs(&text);
    let release: Vec<&str> = jobs
        .iter()
        .map(|j| j.name)
        .filter(|n| n.starts_with("release-"))
        .collect();
    assert_eq!(
        release,
        ["release-macos", "release-windows", "release-linux"]
    );
    for job in &jobs {
        let needs = job_value(job, "needs");
        let condition = job_value(job, "if");
        if job.name.starts_with("release-") {
            assert_eq!(needs, Some("[macos, linux, windows]"), "{}", job.name);
            assert_eq!(condition, Some(RELEASE_IF), "{}", job.name);
        } else {
            // A check job runs on every trigger, a dispatch included.
            assert_eq!(condition, None, "{} has an if", job.name);
        }
    }
}

#[test]
fn release_caches_are_only_the_release_jobs() {
    let text = workflow();
    let jobs = jobs(&text);
    let mut release_keys = 0;
    for job in &jobs {
        let release = job.name.starts_with("release-");
        for step in steps(job) {
            if !uses_action(&step, "actions/cache") {
                continue;
            }
            let key = step_value(&step, "key").expect("a cache key");
            if key.starts_with("cargo-") {
                let used = if release { "-release-" } else { "-check-" };
                assert!(key.contains(used), "{}: {key}", job.name);
            }
            if key.contains("-release-") {
                assert!(release, "{} uses a release key: {key}", job.name);
                release_keys += 1;
            }
        }
    }
    assert_eq!(release_keys, 3, "one release cargo cache per release job");
    assert!(!text.contains("restore-keys"), "a cache has restore-keys");
}

#[test]
fn the_vb_cable_cache_is_only_the_windows_release_job() {
    let text = workflow();
    let jobs = jobs(&text);
    let mut found = 0;
    for job in &jobs {
        for step in steps(job) {
            let Some(key) = step_value(&step, "key") else {
                continue;
            };
            if !key.starts_with("vbcable-") {
                continue;
            }
            found += 1;
            assert_eq!(job.name, "release-windows");
            assert!(uses_action(&step, "actions/cache"));
            assert_eq!(
                key,
                "vbcable-${{ hashFiles('crates/app/vbcable-release.toml') }}"
            );
            assert_eq!(
                step_value(&step, "path"),
                Some("crates/app/vendor/vbcable/*.zip")
            );
        }
    }
    assert_eq!(found, 1);
    assert_eq!(text.matches("vbcable-${{").count(), 1);
}

#[test]
fn pwsh_names_its_shell() {
    let text = workflow();
    let mut found = 0;
    for job in jobs(&text) {
        for step in steps(&job) {
            if run_lines(&step).iter().any(|r| r.contains("pwsh")) {
                found += 1;
                assert_eq!(step_value(&step, "shell"), Some("pwsh"), "{}", job.name);
            }
        }
    }
    assert_eq!(found, 1, "one pwsh step: the Windows release build");
}

#[test]
fn each_release_job_uploads_one_artifact_that_must_exist() {
    let text = workflow();
    for job in jobs(&text) {
        let uploads: Vec<Vec<&str>> = steps(&job)
            .into_iter()
            .filter(|s| uses_action(s, "actions/upload-artifact"))
            .collect();
        if !job.name.starts_with("release-") {
            assert!(uploads.is_empty(), "{} uploads", job.name);
            continue;
        }
        assert_eq!(uploads.len(), 1, "{}", job.name);
        let upload = &uploads[0];
        assert_eq!(step_value(upload, "retention-days"), Some("14"));
        assert_eq!(step_value(upload, "if-no-files-found"), Some("error"));
        // The zip and the tarball go up as is, named after their files; the
        // Windows executable is zipped by the upload.
        let as_is = matches!(job.name, "release-macos" | "release-linux");
        assert_eq!(
            step_value(upload, "archive"),
            as_is.then_some("false"),
            "{}",
            job.name
        );
    }
}

#[test]
fn the_release_jobs_build_with_the_scripts() {
    let text = workflow();
    let jobs = jobs(&text);
    let expect = [
        (
            "release-macos",
            vec![
                MACOS_TOOLCHAIN,
                "bash scripts/bundle-macos.sh",
                RELEASE_BUNDLE_GATE,
                r#"name="$(bash scripts/ci-artifact-name.sh macos-universal)""#,
                r#"bash scripts/package-macos.sh target/release/Sound-Babound.app "dist/$name.zip""#,
            ],
        ),
        (
            "release-windows",
            vec![
                "bash scripts/ci-toolchain.sh x86_64-pc-windows-msvc",
                "pwsh -File scripts/build-windows.ps1",
                r#"name="$(bash scripts/ci-artifact-name.sh windows-x64)""#,
            ],
        ),
        (
            "release-linux",
            vec![
                "bash scripts/ci-toolchain.sh",
                "cargo build --release -p sound-babound",
                r#"name="$(bash scripts/ci-artifact-name.sh linux-x64)""#,
                r#"bash scripts/package-linux.sh target/release/sound-babound "dist/$name.tar.gz""#,
            ],
        ),
    ];
    for (name, commands) in expect {
        let runs = job_runs(job(&jobs, name));
        let mut at = 0;
        for command in commands {
            let found = runs[at..]
                .iter()
                .position(|r| *r == command)
                .unwrap_or_else(|| panic!("{name} does not run `{command}` in order: {runs:?}"));
            at += found + 1;
        }
    }
}
