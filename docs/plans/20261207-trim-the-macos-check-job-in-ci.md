# Trim the macOS check job in CI: drop the bundle gate and the Windows cross-check

## Overview

The `macos` check job of `.github/workflows/ci.yml` loses two steps: "Windows check" (`cargo check --workspace --target x86_64-pc-windows-msvc`) and "Bundle gate" (`SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`). Its toolchain step stops installing `x86_64-pc-windows-msvc`. Both commands stay documented as local gates.

The bundle gate test (`crates/app/tests/bundle_macos.rs`) gains a second mode that checks an existing bundle, the output of a finished `scripts/bundle-macos.sh` run, without building anything. `release-macos` runs the gate in that mode on `target/release/Sound-Babound.app`. The step comes after "Build the app bundle" and before "Package and verify", so the shipped artifact keeps every check the gate makes and the bundle is not built a second time.

`CLAUDE.md`'s "Verification" section marks each fenced command as CI or local-only. `crates/app/tests/ci_workflow.rs` reads that marking, pins the local-only set and checks the new rules across the whole workflow.

## Context

- Files involved:
  - Modify: `crates/app/tests/bundle_macos.rs`, `.github/workflows/ci.yml`, `crates/app/tests/ci_workflow.rs`, `CLAUDE.md`
  - Check only: `README.md`. Its CI text (the "CI builds" section, line 21, line 427) makes no claim about the bundle gate or the Windows cross-check. It changes only if it turns out to carry such a claim.
  - Read only, not changed: `scripts/bundle-macos.sh` (writes `$release/Sound-Babound.app` and the bound `$release/driver-manifest.txt` next to it), `scripts/package-macos.sh`, `scripts/check-macos-archive.sh`, `scripts/driver-common.sh`
- Related patterns:
  - The gate is selected by an environment variable, prints a one-line skip note when no mode is selected, and keeps its scratch files under `CARGO_TARGET_TMPDIR` (`bundle-check-package`, `bundle-check-thin`).
  - `ci_workflow.rs` reads the workflow as text with small parsers (`jobs`, `steps`, `run_lines`, `step_value`, `job_value`). `verification()` already reads the fenced `sh` blocks and drops trailing ` # comment`s. Pure helpers have their own small tests (`the_clippy_line_gains_deny_warnings`, `a_comment_does_not_hide_a_value`). Strict whole-file counts already exist, for example `build-windows.ps1` must appear exactly once.
  - `the_release_jobs_build_with_the_scripts` checks the order of each release job's run lines as a subsequence.
- Dependencies: none new. No new action is introduced, and the existing pins stay.

## Decisions

- New mode variable: `SOUND_BABOUND_BUNDLE_CHECK_APP=<path to the .app>`.
  - It names the app bundle. The bound manifest is the `driver-manifest.txt` next to it, which is where `bundle-macos.sh` writes it (`$release/driver-manifest.txt` beside `$release/Sound-Babound.app`), so one variable names both outputs of the run.
  - A relative path is resolved against the repository root, not the test's working directory (Cargo runs tests from `crates/app`). This lets the workflow line and the local command both say `target/release/Sound-Babound.app`.
- Mode selection is one pure function:
  - the variable set and not empty: existing-bundle mode;
  - the variable set but empty: fails, because it names no bundle;
  - both variables set: fails, because the modes are exclusive;
  - only `SOUND_BABOUND_BUNDLE_CHECK=1`: build mode, as today;
  - neither: the one-line skip, as today.
- A missing app directory or a missing manifest file fails the test with the path in the message. It never skips.
- The workflow step in `release-macos` is named "Bundle gate on the built bundle". Its run line is exactly `SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Sound-Babound.app cargo test -p sound-babound --test bundle_macos`.
  - The variable is set inline, never in an `env:` block.
  - The step has no `if:` and no `continue-on-error`, so a failure skips "Artifact name", "Package and verify" and "Upload".
  - It uses the default (dev) test profile. It writes only `target/debug` and `target/tmp`, never `target/release`. The extra compile is cached under the job's existing `-release-` key.
- Marking in `CLAUDE.md`: a fenced command whose trailing comment starts with `local only` is local-only, and every other fenced command is a CI command. The marked lines are:
  - `cargo check --workspace --target x86_64-pc-windows-msvc # local only: ...`
  - `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos # local only: ...`

  `ci_workflow.rs` parses the marker before it drops the comment. `# zero warnings` on the clippy line stays a plain comment.
- Inside the workflow file, the strings `SOUND_BABOUND_BUNDLE_CHECK` and `bundle_macos` each appear exactly once, comments included: in the `release-macos` gate run line. The `ci.yml` header comment names the gate in words only.
- Existing-bundle mode records a snapshot of the named app tree before its checks and again at the end, and asserts the two are equal. The snapshot holds each entry's relative path, type, permission bits, file contents and link target. The test asserts the same for the manifest file. This makes "never modifies the named bundle" a check of the test itself, not only a manual step.

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next.
- Follow `CLAUDE.md`'s "No real audio from agents". Running `scripts/bundle-macos.sh` and the bundle gate (build and ad hoc signing only) is allowed. No fetch, no elevation, nothing launched or installed.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Existing-bundle mode of the bundle gate

**Files:**
- Modify: `crates/app/tests/bundle_macos.rs`

- [x] Add `const APP: &str = "SOUND_BABOUND_BUNDLE_CHECK_APP"` and a pure `fn mode(gate: Option<&OsStr>, app: Option<&OsStr>, repo: &Path) -> Result<Mode, String>`, with `enum Mode { Skip, Build, Existing { app: PathBuf, manifest: PathBuf } }`, following the rules under Decisions. The manifest is `app.parent()/driver-manifest.txt`.
- [x] Split the test body:
  - `build_bundle(repo) -> (app, manifest)` holds today's `bundle-macos.sh` run, unchanged: same env removals, same `CARGO_TARGET_DIR` under `CARGO_TARGET_TMPDIR`.
  - `check_bundle(repo, app, manifest)` holds every existing assertion, unchanged and in the same order: `PlugIns` contents, `codesign --verify --strict --deep`, the manifest regenerated from the bundled driver equal to the bound one, slices equal to the driver's and universal when both Darwin targets are installed, the digest lines in every slice, the archive cases for a universal app (on copies under `CARGO_TARGET_TMPDIR`), and the path scan of the bundled driver.
  - The test reads the mode, panics with the message on `Err`, keeps the skip note for `Skip`, and calls `build_bundle` then `check_bundle` for `Build`.
  - For `Existing`, it asserts `app.is_dir()` and `manifest.is_file()` (a failure names the path), takes the snapshot, runs `check_bundle` with no `bundle-macos.sh` and no cargo build, then asserts that the snapshot and the manifest bytes are unchanged.
- [x] Add a snapshot helper (`fn tree_snapshot(root) -> Vec<Entry>`) that walks with `symlink_metadata`, never follows a link, and sorts by relative path. It uses std only.
- [x] Update the module docs:
  - the two modes and the variable;
  - that a relative path resolves against the repository root;
  - that the manifest is taken from beside the app;
  - that a missing path fails, never skips;
  - that the named bundle is never modified (the snapshot check);
  - that `release-macos` runs this mode on the bundle it built.
- [x] Write pure tests of `mode` that always run on macOS and need no environment:
  - skip with nothing set, and with a gate value other than `1`;
  - build with `1`;
  - existing with an absolute path and with a relative one (resolved against the repo), and the manifest path beside the app;
  - errors for an empty app value and for both variables set.

  Write a test of `tree_snapshot` on a small temp tree (a file, a directory, a symlink) that detects a changed byte and a changed mode.
- [x] Run `cargo test --workspace` and confirm that the gate still prints its skip note and builds nothing. Run `cargo clippy --workspace --all-targets` and `cargo fmt --all -- --check`. All must pass before Task 2.

### Task 2: The workflow, the marked Verification commands and the workflow test

**Files:**
- Modify: `.github/workflows/ci.yml`
- Modify: `CLAUDE.md` (only the two fenced lines of "Verification" in this task)
- Modify: `crates/app/tests/ci_workflow.rs`

- [x] `ci.yml`, the `macos` job:
  - remove the "Windows check" and "Bundle gate" steps;
  - change the toolchain line to `bash scripts/ci-toolchain.sh aarch64-apple-darwin x86_64-apple-darwin`;
  - leave every other step in place and in order (format, clippy, tests, the driver loom check, the driver no-panic build, the two syntax checks).
- [x] `ci.yml`, `release-macos`: insert the "Bundle gate on the built bundle" step right after "Build the app bundle", with `shell: bash` and the run line from Decisions. Change nothing else in that job or in any other job.
- [x] `ci.yml`, the header comment:
  - the check jobs run every CI command of "Verification";
  - the two local-only gates are not run by the check jobs;
  - `release-macos` runs the bundle gate on the bundle it built, before it packages anything.

  Use words only: neither `SOUND_BABOUND_BUNDLE_CHECK` nor `bundle_macos` appears in the comment.
- [x] `CLAUDE.md`, "Verification": add the trailing `# local only: …` comment to the Windows `cargo check` line and to the bundle gate line. Keep the comments short: "after every change; no job runs it" and "after a bundle, driver or manifest change; release-macos runs it on its bundle".
- [x] `ci_workflow.rs`, the parsing: replace `verification()`'s command list with a pure `fn verification_commands(section: &str) -> Vec<(String, Gate)>` (`Gate::{Ci, LocalOnly}`, read from the trailing comment before it is dropped), and keep the prose return. Add a test of it on a synthetic section: a CI line, a CI line with a plain comment, a `# local only` line, and a non-`sh` block that is ignored.
- [x] `ci_workflow.rs`, the macOS job: rename `the_macos_job_runs_every_verification_command` to `the_macos_job_runs_every_ci_verification_command`. It requires every CI command (through `in_workflow`) in the `macos` job's runs, asserts at least 5 CI commands instead of 7, and keeps the two syntax-check assertions.
- [x] `ci_workflow.rs`, the local-only set: new test `the_local_only_gates_are_the_windows_check_and_the_bundle_gate`. The local-only set must equal exactly `cargo check --workspace --target x86_64-pc-windows-msvc` and `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`.
- [x] `ci_workflow.rs`, absence of the Windows cross-check: new test `no_job_runs_the_windows_cross_check`. It checks every job of the file:
  - no run line contains a local-only command;
  - every run line naming `x86_64-pc-windows-msvc` belongs to `release-windows`;
  - the `macos` toolchain line is exactly the Darwin-only line.
- [x] `ci_workflow.rs`, the release gate: new test `only_release_macos_runs_the_bundle_gate_on_its_bundle`:
  - `SOUND_BABOUND_BUNDLE_CHECK` and `bundle_macos` each appear exactly once in the whole file, comments included;
  - exactly one step in all jobs has a run line containing `--test bundle_macos`; it is in `release-macos` and its run line equals the constant;
  - its step index is after the step that runs `bash scripts/bundle-macos.sh` and before the step that runs `package-macos.sh`;
  - the gate step has no `if` and no `continue-on-error`, and neither the package step nor the upload step has an `if`.
- [x] `ci_workflow.rs`, the release scripts: add the gate run line to `release-macos`'s expected sequence in `the_release_jobs_build_with_the_scripts`, between `bash scripts/bundle-macos.sh` and the artifact-name line.
- [x] Update the module header of `ci_workflow.rs`:
  - the macOS job carries every CI command of "Verification";
  - the local-only set is pinned;
  - no job runs the Windows cross-check;
  - the gate runs only in `release-macos`, on its bundle, before packaging.
- [x] Keep every other test in `ci_workflow.rs` as it is (safety rules, `the_other_check_jobs_run_clippy_and_the_tests`, caches, uploads, pwsh).
- [x] Prove that the new tests bite:
  - on a scratch copy, put a third command's `# local only` marker, the "Windows check" step, the gate in another job, or the gate after packaging back in, and confirm that the right test fails;
  - restore the files, confirm with `git diff` that no change is left, and run the suite.
- [x] Run `cargo test --workspace`, `cargo clippy --workspace --all-targets` and `cargo fmt --all -- --check`. All must pass before Task 3.

### Task 3: Documentation of the new split

**Files:**
- Modify: `CLAUDE.md`
- Check: `README.md`

- [x] "Verification" prose. Keep both local gates with their meaning: the Windows `cargo check` after every change, and the bundle gate after a change to the bundle, the driver, the manifest or their scripts. Add the existing-bundle mode command (`SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Sound-Babound.app cargo test -p sound-babound --test bundle_macos`, after `bash scripts/bundle-macos.sh`) in prose, not in a fenced `sh` block.
- [x] Rewrite the last paragraph of "Verification". It says:
  - the `macos` job runs every CI command of the `sh` blocks (clippy with `-- -D warnings`) and the two syntax checks;
  - the check jobs run neither local-only gate;
  - `release-macos` runs the bundle gate on the bundle it built, before it packages;
  - the Windows cross-check runs only locally, because the native `windows` job already runs clippy and the tests, and on the macOS runner the step cost an extra target and a second whole-workspace compile; only the macOS-to-MSVC cross path, where `build.rs` separates host and target, is left to it;
  - what is no longer caught before a merge: a universal (Intel slice included) compile or link failure of the app and everything the gate checks (the bundle, and the archive scripts' failure cases) now surface in `release-macos` on a `master` push or a manual dispatch, where the job fails and uploads nothing, instead of on the pull request; the macOS-to-MSVC cross build is exercised only locally;
  - `ci_workflow.rs` ties the `macos` job to the CI commands, pins the local-only set through the `# local only` marker, and checks the absence of both gates outside the one `release-macos` step.
- [x] The crate layout:
  - `bundle_macos.rs` (the `macos/Info.plist` bullet): add the existing-bundle mode (the variable, the manifest beside the app, a relative path from the repo root, a missing path fails, the named bundle is never modified, and `release-macos` runs this mode);
  - the CI bullet: `release-macos` runs the gate on its bundle before packaging;
  - the `ci_workflow.rs` entry: replace "the `macos` job runs every command of the `sh` blocks" with the CI or local-only rule, the pinned local-only set and the whole-file absence and placement checks;
  - the sentence "The macOS archive scripts are exercised by the bundle gate": add "which `release-macos` runs on its bundle, and locally".
- [x] Search `CLAUDE.md` for "Windows check", `x86_64-pc-windows-msvc`, "bundle gate" and `BUNDLE_CHECK` and confirm that no text claims that a check job runs the bundle gate or that any job runs the Windows cross-check.
- [x] Check `README.md` for the same claims and change it only if it carries one. Expected: no change.
- [x] Run `cargo test --workspace`. `ci_workflow.rs` reads `CLAUDE.md`, so the test confirms that the marked set and the prose sentences still hold.

### Task 4: Verify acceptance criteria

- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets`: zero warnings.
- [x] `cargo test --workspace`: the gate prints its skip note and builds nothing.
- [x] `cargo check --workspace --target x86_64-pc-windows-msvc`
- [x] `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
- [x] `RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom`
- [x] `RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`
- [x] `for f in scripts/*.sh; do bash -n "$f"; done` and `sh -n crates/app/macos/driver-install.sh`
- [x] The default mode: `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`
- [x] The existing-bundle mode:
  - run `bash scripts/bundle-macos.sh`;
  - record `find target/release/Sound-Babound.app target/release/driver-manifest.txt -type f -print0 | sort -z | xargs -0 shasum -a 256` (and `find … -ls` for modes);
  - run `SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Sound-Babound.app cargo test -p sound-babound --test bundle_macos`; it must pass, and its output shows no `bundle-macos.sh` run and no release build;
  - confirm that the hashes and the listing are identical afterwards.
- [x] A missing bundle: `SOUND_BABOUND_BUNDLE_CHECK_APP=target/release/Missing.app cargo test -p sound-babound --test bundle_macos` fails, naming the path.
- [x] Confirm that the `macos` job has no "Windows check" and no "Bundle gate" step and that its toolchain line names no Windows target.
- [x] Confirm with `git diff` that no other job changed (`linux`, `windows`, `release-windows`, `release-linux`) and that `release-macos` changed only by the new step.

### Task 5: Update documentation

- [x] `README.md`: no user-facing change is expected (checked: no claim about the removed steps, unchanged). Update it only if Task 3's check found a claim about the removed steps.
- [x] `CLAUDE.md`: done in Tasks 2 and 3. Re-read "Verification", the CI entry and the `bundle_macos.rs` description once more for consistency with the final workflow and tests.
