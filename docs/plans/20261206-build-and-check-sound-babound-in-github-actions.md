# Build and check Sound-Babound in GitHub Actions

## Overview

Add one GitHub Actions workflow, `.github/workflows/ci.yml`. It has three check jobs (macOS, Linux, Windows) that run on every pull request, every push to `master` and every manual dispatch. It also has three release build jobs that run only on `master` pushes and manual dispatches, after all three check jobs of the same commit have passed. The release jobs upload a universal ad hoc signed `Sound-Babound.app`, the Windows x64 `sound-babound.exe` with VB-CABLE embedded, and a Linux x64 tarball as workflow artifacts.

The build logic lives in small scripts under `scripts/` that run the same way locally. The workflow only installs the toolchain, restores caches, calls the scripts and uploads.

Other changes in this plan:

- `scripts/bundle-macos.sh` builds the app executable universal whenever the driver is universal. The bundle gate checks the app executable's slices.
- The test fixtures that are not portable to Windows are fixed.
- A text-level test guards the workflow's safety rules.
- `README.md` and `CLAUDE.md` describe the CI builds and the new exceptions to the safety rules.

## Context

- Files involved:
  - Create: `.github/workflows/ci.yml`, `scripts/ci-toolchain.sh`, `scripts/ci-artifact-name.sh`, `scripts/package-macos.sh`, `scripts/check-macos-archive.sh`, `scripts/package-linux.sh`, `crates/app/tests/ci_scripts.rs`, `crates/app/tests/ci_workflow.rs`
  - Modify: `scripts/bundle-macos.sh`, `crates/app/tests/bundle_macos.rs`, `crates/app/src/platform/mod.rs` (test fixtures around lines 852 and 1080), other shared tests that turn out not to be portable, `.gitignore` (`/dist/`), `README.md`, `CLAUDE.md`
  - Read only: `scripts/build-windows.ps1`, `scripts/fetch-vbcable.ps1`, `crates/app/vbcable-release.toml`, `scripts/build-driver-macos.sh`, `scripts/driver-common.sh`, `Cargo.toml`
- Related patterns:
  - Scripts read the version with `cargo pkgid` and source `driver-common.sh` for `die`, `require_macos`, `DRIVER_BUNDLE` and `DRIVER_EXECUTABLE`.
  - `build-driver-macos.sh` already chooses universal or host-only by checking `rustup target list --installed` for both Darwin targets.
  - The bundle gate is env-gated (`SOUND_BABOUND_BUNDLE_CHECK=1`) and builds under `CARGO_TARGET_TMPDIR`.
  - `install::fetch_script_tests` shows how script tests run from Rust (`cfg(unix)`).
- Dependencies:
  - GitHub-hosted runners with pinned labels: `macos-15` (arm64), `ubuntu-24.04` (x64), `windows-2025` (x64). Labels are pinned, not `-latest`, so the README can name the Ubuntu version.
  - Three actions, each pinned to a full commit SHA with the version in a comment: `actions/checkout`, `actions/cache` and `actions/upload-artifact`.
  - rustup and Git Bash as the runner images provide them.

## Decisions

- **One workflow file.** The release jobs use `needs: [macos, linux, windows]`, which ties them to the checks of the same commit with no `workflow_run` indirection. A dispatch runs the checks on the selected commit first, because the check jobs have no `if`.
- **Triggers:** `pull_request`, `push` with `branches: [master]`, and `workflow_dispatch`.
- **Concurrency:** `group: ${{ github.workflow }}-${{ github.ref }}` with `cancel-in-progress: true`. For a pull request, `github.ref` is `refs/pull/N/merge`.
- **Release jobs** have `if: github.event_name == 'workflow_dispatch' || (github.event_name == 'push' && github.ref == 'refs/heads/master')`.
- **Permissions:** `permissions: contents: read` at the top level, and no job widens it. There are no secrets. Every checkout sets `persist-credentials: false`. No `run:` text contains a `${{ }}` expression drawn from event data. The commit hash comes from `git rev-parse` inside a script, and the version from `cargo pkgid`.
- **Toolchain:** `scripts/ci-toolchain.sh` reads `rust-version` from `[workspace.package]` in `Cargo.toml` and installs that toolchain with rustup (minimal profile, rustfmt, clippy, plus the requested targets). Only when `GITHUB_ENV` is set does it append `RUSTUP_TOOLCHAIN=<version>` and `RUSTC_VERSION=<rustc -V version>`. Run locally, it installs the toolchain but changes no default, and there is no `rust-toolchain.toml`. Child processes inherit `RUSTUP_TOOLCHAIN`: the bundle gate's `bundle-macos.sh`, `build-driver-macos.sh`'s `rustup target list --installed`, and `build-windows.ps1`'s cargo.
- **Clippy** runs as `cargo clippy --workspace --all-targets -- -D warnings`. No `deny` is added to the code.
- **Cargo caches:** `actions/cache` with paths `~/.cargo/registry/index`, `~/.cargo/registry/cache`, `~/.cargo/git/db` and `target`. The key is `cargo-<runner.os>-<runner.arch>-<RUSTC_VERSION>-<use>-<hashFiles('Cargo.lock')>`, where `<use>` is `check` or `release`, with no `restore-keys`. `CARGO_INCREMENTAL=0` keeps the caches small.
  - Release jobs use only `release` keys, which no check job writes.
  - Release jobs run only on `master` pushes and dispatches, so their cache scope is `master`, or a dispatched branch whose scope only dispatches write. `push` triggers only on `master`, and pull-request runs write to `refs/pull/N/merge`, a scope those runs cannot read.
- **VB-CABLE cache:** only in the Windows release job. Path `crates/app/vendor/vbcable/*.zip` (on a fresh runner that is only the fetched pack), key `vbcable-${{ hashFiles('crates/app/vbcable-release.toml') }}`, no `restore-keys`. `pwsh -File scripts/build-windows.ps1` always runs, and its fetch script verifies a restored file before skipping the download.
  - The workflow never names `SOUND_BABOUND_REQUIRE_VBCABLE` or `fetch-vbcable`.
  - The check jobs never fetch.
- **Artifacts:**
  - Names: `sound-babound-<version>-<sha7>-<platform>`, with platform `macos-universal`, `windows-x64` or `linux-x64`.
  - `retention-days: 14`, stated in the workflow.
  - macOS uploads `dist/<name>.zip`, made with `ditto -c -k --keepParent` and checked after unpacking. If the pinned `upload-artifact` version supports uploading a single file without zipping it again (`archive: false`), use that. Otherwise the download is a zip around that archive, and the README says so.
- **Job timeouts:** set `timeout-minutes` on every job (macOS 120, others 60).

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next.
- Follow `CLAUDE.md`. Shared code gets no `cfg(target_os)`; the new script tests are `#![cfg(unix)]` like the existing script tests.
- None of the no-audio rules of `CLAUDE.md` are relaxed for local work. Agents never run `fetch-vbcable.*` or `build-windows.ps1`, and never elevate.
- A local universal build needs `rustup target add x86_64-apple-darwin`. This adds a target and does not change the default toolchain.
- Run `bash -n` on every new or changed script.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Portable test fixtures for Windows

**Files:**
- Modify: `crates/app/src/platform/mod.rs`
- Modify: other shared test modules found by the audit (candidates: `crates/app/src/window/model.rs` around line 1102, `crates/app/src/config_edit.rs` around line 678, `crates/app/src/install/driver.rs` around line 566)

- [x] Fix the two tests near lines 852 and 1080 (`device_lock_path`, `instance_dir`). Build the runtime and cache directories under a root that is absolute on the running OS, such as `std::env::temp_dir()` joined with `run/user/1000` and `home/ann/.cache`. Compare against paths joined from that root. Keep every check, including that a relative runtime directory falls back to the cache, and that a relative cache directory gives none.
- [x] Audit every non-`cfg(unix)` test in `crates/app` and `crates/engine` that builds paths from Unix-only literals and then calls `is_absolute`, `canonicalize`, `parent`, `file_stem` or `join`, and compares the result. Wherever the outcome differs on Windows, give the test a portable fixture. Leave a test alone when the literal is only opaque data, such as a stored config string or a refused archive name like `/etc/evil`. (Audit result: only the two `platform/mod.rs` tests depended on `is_absolute`; the other Unix literals are opaque strings or compare paths built the same way, which `Path` equality treats alike on Windows.)
- [x] Run `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` locally. It works from macOS and type-checks the Windows tests. It must be clean.
- [x] Run the project's test suite; it must pass before Task 2.

### Task 2: Universal app in the bundle and the bundle gate

**Files:**
- Modify: `scripts/bundle-macos.sh`
- Modify: `crates/app/tests/bundle_macos.rs`

- [x] In `bundle-macos.sh`, after the driver is built, take the driver executable's slices (already read with `lipo -archs`).
  - When the slices are exactly `arm64` and `x86_64`, build the app with `SOUND_BABOUND_DRIVER_MANIFEST="$manifest" cargo build --release -p sound-babound --target aarch64-apple-darwin --target x86_64-apple-darwin`. Combine `$target_dir/<triple>/release/sound-babound` with `lipo -create` into the staged executable, and check that it has both slices.
  - Otherwise keep the host build as today. The driver build has already printed its host-only note; add one line saying the app follows it.
  - Fail unless the app executable's `lipo -archs` equals the driver's. The universal build follows from the driver build's rule, since both use the same installed targets.
  - Update the header comment and the final `built …` line, which names the app's slices too.
- [x] In `bundle_macos.rs`:
  - Assert that the app executable's slices equal the driver's.
  - When `rustup target list --installed` lists both Darwin targets, assert that the slices are exactly `arm64` and `x86_64`.
  - Run the manifest check (every `file` line of the bound manifest is present) on each slice of the app executable, thinned with `lipo -thin` into the test's temp directory, instead of on the fat file.
- [x] Run `bash -n scripts/bundle-macos.sh`.
- [x] Run `rustup target add x86_64-apple-darwin`, then `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`. It must pass with a universal app.
- [x] Run the project's test suite; it must pass before Task 3.

### Task 3: CI helper scripts

**Files:**
- Create: `scripts/ci-toolchain.sh`, `scripts/ci-artifact-name.sh`, `scripts/package-macos.sh`, `scripts/check-macos-archive.sh`, `scripts/package-linux.sh`
- Create: `crates/app/tests/ci_scripts.rs`
- Modify: `crates/app/tests/bundle_macos.rs`, `.gitignore`

- [ ] `scripts/ci-toolchain.sh [--print] [target…]` (bash, `set -euo pipefail`):
  - Reads `rust-version` from the `[workspace.package]` table of `Cargo.toml` with awk, and requires `^[0-9]+\.[0-9]+(\.[0-9]+)?$`.
  - `--print` prints the version and stops.
  - Otherwise it runs `rustup toolchain install "$v" --profile minimal --no-self-update -c rustfmt -c clippy`, adding `-t <target>` for each given target.
  - When `GITHUB_ENV` is set, it appends `RUSTUP_TOOLCHAIN` and `RUSTC_VERSION`. It never runs `rustup default`.
- [ ] `scripts/ci-artifact-name.sh <platform>`: the platform must match `^[a-z0-9-]+$`. The version comes from `cargo pkgid -p sound-babound`, parsed as the other scripts do, and the hash from `git rev-parse --short=7 HEAD`. It prints `sound-babound-<version>-<sha7>-<platform>`.
- [ ] `scripts/check-macos-archive.sh <zip>` (macOS, sources `driver-common.sh`):
  - Unpacks with `ditto -x -k` into a fresh `mktemp -d`, removed on exit.
  - Requires exactly one top-level entry, `Sound-Babound.app`.
  - Requires `arm64` and `x86_64` in both `Contents/MacOS/sound-babound` and `Contents/PlugIns/$DRIVER_BUNDLE/Contents/MacOS/$DRIVER_EXECUTABLE`.
  - Runs `codesign --verify --strict --deep` on the unpacked app.
  - Each failure says what failed.
- [ ] `scripts/package-macos.sh <app> <out.zip>` (macOS): refuses an existing output, runs `ditto -c -k --keepParent <app> <out.zip>`, then runs `check-macos-archive.sh` on that very archive.
- [ ] `scripts/package-linux.sh <binary> <out.tar.gz>`:
  - Requires a regular executable file.
  - Writes a gzip tar with one top-level directory, named after the archive without its suffix, that holds `sound-babound` at mode 0755.
  - Verifies the entry's mode with `tar -tvzf`.
  - Prints `ldd` output when `ldd` exists (on Linux, for the job log).
- [ ] Add `/dist/` to `.gitignore`. The workflow writes its archives there.
- [ ] Tests in `crates/app/tests/ci_scripts.rs` (`#![cfg(unix)]`, scripts run with bash and never install anything):
  - `ci-toolchain.sh --print` equals `env!("CARGO_PKG_RUST_VERSION")`.
  - `ci-artifact-name.sh linux-x64` equals the name built from `CARGO_PKG_VERSION` and `git rev-parse --short=7 HEAD`, and a platform with a space or a slash is refused.
  - `package-linux.sh` on a fake executable in a temp dir gives an archive whose one file entry is `<name>/sound-babound` at mode `-rwxr-xr-x`. A missing or non-executable binary is refused.
- [ ] Extend the bundle gate: when the built app is universal, run `package-macos.sh` on it into the test's temp dir, which must pass. Then repack a copy whose app executable is thinned to one slice, and check that `check-macos-archive.sh` refuses it.
- [ ] Run `bash -n` on the new scripts and the bundle gate as in Task 2.
- [ ] Run the project's test suite; it must pass before Task 4.

### Task 4: The workflow's check jobs

**Files:**
- Create: `.github/workflows/ci.yml`
- Create: `crates/app/tests/ci_workflow.rs`

- [ ] Write the header: `name`, the triggers, `concurrency`, `permissions: contents: read`, and `env` (`CARGO_TERM_COLOR: always`, `CARGO_INCREMENTAL: 0`).
- [ ] Job `macos` (`macos-15`). Steps, in order:
  1. Checkout with `persist-credentials: false`.
  2. `bash scripts/ci-toolchain.sh aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc`.
  3. The `check` cache.
  4. Named `shell: bash` steps, one command each:
     - `cargo fmt --all -- --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo test --workspace`
     - `cargo check --workspace --target x86_64-pc-windows-msvc`
     - `RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom`
     - `RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`
     - `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`
     - `for f in scripts/*.sh; do bash -n "$f"; done`
     - `sh -n crates/app/macos/driver-install.sh`
- [ ] Job `linux` (`ubuntu-24.04`):
  1. Checkout.
  2. `sudo apt-get update` and `sudo apt-get install -y --no-install-recommends pkg-config libasound2-dev libgtk-3-dev libayatana-appindicator3-dev`, plus anything the first run shows is missing.
  3. The toolchain.
  4. The `check` cache.
  5. Clippy with `-D warnings`, then `cargo test --workspace`.
- [ ] Job `windows` (`windows-2025`, `defaults.run.shell: bash`): checkout, the toolchain, the `check` cache, clippy with `-D warnings`, `cargo test --workspace`. No fetch and no `SOUND_BABOUND_REQUIRE_VBCABLE`.
- [ ] Add a comment at the top of the file: the no-real-audio rules apply, with the two exceptions named in Task 5.
- [ ] `crates/app/tests/ci_workflow.rs` is a text-only test that runs on every OS. It reads `.github/workflows/ci.yml` and `CLAUDE.md` from `CARGO_MANIFEST_DIR/../..` and asserts:
  - the top-level `permissions:` is `contents: read`, and no line grants `write`;
  - there is no `pull_request_target`;
  - every `uses:` is `owner/repo@<40 hex> # v…`;
  - the number of `persist-credentials: false` lines equals the number of `actions/checkout` uses;
  - there is no `github.event.` and no `github.head_ref`;
  - `SOUND_BABOUND_REQUIRE_VBCABLE` and `fetch-vbcable` never appear, and `build-windows.ps1` appears exactly once;
  - every `upload-artifact` step sets `retention-days`;
  - every command line of the sh blocks in `CLAUDE.md`'s "Verification" section appears in the workflow. The clippy line is matched with `-- -D warnings` appended, and the `bash -n`/`sh -n` sentence is matched by the two script-syntax commands.
- [ ] Run `actionlint .github/workflows/ci.yml` (installed locally); it must be clean.
- [ ] Run the project's test suite; it must pass before Task 5.

### Task 5: The workflow's release jobs

**Files:**
- Modify: `.github/workflows/ci.yml`
- Modify: `crates/app/tests/ci_workflow.rs`

- [ ] Job `release-macos` (`macos-15`, `needs: [macos, linux, windows]`, the release `if`):
  1. Checkout, the toolchain with both Darwin targets, and the `release` cache.
  2. `bash scripts/bundle-macos.sh`.
  3. `name="$(bash scripts/ci-artifact-name.sh macos-universal)"` written to `GITHUB_OUTPUT`.
  4. `bash scripts/package-macos.sh target/release/Sound-Babound.app "dist/$name.zip"`, which also unpacks and verifies.
  5. Upload `dist/<name>.zip` with `retention-days: 14`.
- [ ] Job `release-windows` (`windows-2025`, same `needs` and `if`):
  1. Checkout, the toolchain with `x86_64-pc-windows-msvc`, the `release` cache, and the VB-CABLE cache (path and key as in Decisions, no `restore-keys`).
  2. A step with `shell: pwsh` running `pwsh -File scripts/build-windows.ps1`, unchanged. This is the only step that contacts the vendor.
  3. The name step (`shell: bash`).
  4. Upload `target/x86_64-pc-windows-msvc/release/sound-babound.exe`, failing if the file is missing.
- [ ] Job `release-linux` (`ubuntu-24.04`, same `needs` and `if`):
  1. The apt step, the toolchain, and the `release` cache.
  2. `cargo build --release -p sound-babound`.
  3. The name step.
  4. `bash scripts/package-linux.sh target/release/sound-babound "dist/$name.tar.gz"`.
  5. Upload with `retention-days: 14`.
- [ ] Extend `ci_workflow.rs`:
  - every job whose name starts with `release-` has `needs: [macos, linux, windows]` and the release `if`;
  - `cache` keys containing `-release-` appear only in release jobs;
  - the `vbcable-` cache appears only in `release-windows`, keyed on `hashFiles('crates/app/vbcable-release.toml')` alone, without `restore-keys`;
  - `pwsh` names its shell.
- [ ] Run `actionlint` again; it must be clean.
- [ ] Run the project's test suite; it must pass before Task 6.

### Task 6: Verify acceptance criteria

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` (zero warnings)
- [ ] `cargo test --workspace`
- [ ] `cargo check --workspace --target x86_64-pc-windows-msvc`, plus `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
- [ ] The loom run and the no-panic build, with their target dirs
- [ ] `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`, with a universal app
- [ ] `bash -n scripts/*.sh` and `sh -n crates/app/macos/driver-install.sh`
- [ ] The stub-pkg-config Linux cross-check: `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`
- [ ] `actionlint` on the workflow
- [ ] Check that every new script and test is covered by a test or gate above

### Task 7: Update documentation

- [ ] `README.md`, platform-status paragraph: Windows x64, Linux x64 and macOS are built and tested in CI on every pull request. The real-machine checks stay outstanding:
  - the driver has not been loaded by a real audio server;
  - neither the in-app driver install nor the one-click VB-CABLE install has been tried on a real machine;
  - the pin's installer arguments still await a human check;
  - Windows arm64 and Linux aarch64 are untried.
- [ ] `README.md`, a new "CI builds" section (not "releases"):
  - where to download them (the workflow run's artifacts on `master`), the naming, and the 14-day retention;
  - macOS: the universal ad hoc signed `.app` with the driver inside, in a `ditto` zip. Gatekeeper may require the user's override, depending on quarantine and local policy. `scripts/check-macos-archive.sh` verifies a downloaded archive;
  - Windows: `sound-babound.exe` x64, carrying VB-CABLE (VB-Audio, donationware, credited with a link to https://www.vb-cable.com);
  - Linux: the x64 binary in a tarball, built on Ubuntu 24.04 (so it needs glibc 2.39 or newer), with its runtime libraries: ALSA (`libasound2t64`), GTK 3 (`libgtk-3-0t64`), an AppIndicator library (`libayatana-appindicator3-1` or `libappindicator3-1`), and an OpenGL/EGL driver.
- [ ] `CLAUDE.md`, "Verification": the workflow `.github/workflows/ci.yml` runs these gates on macOS (all of them), Linux and Windows (clippy and tests). A change to the gates is made in both places, and `crates/app/tests/ci_workflow.rs` checks that the workflow carries every listed command. Add the local Windows clippy pre-check.
- [ ] `CLAUDE.md`, "No real audio from agents": the rules apply to CI too, with two exceptions:
  - the Windows release job runs `scripts/build-windows.ps1`, the only step in any job that contacts the vendor;
  - the Linux jobs use `sudo` for the package manager.

  List what stays forbidden in every job. Agents working locally still never fetch and never elevate.
- [ ] `CLAUDE.md`, scripts and layout:
  - describe the CI scripts, `ci_scripts.rs` and `ci_workflow.rs`;
  - describe the universal app in `bundle-macos.sh` and the bundle gate's slice and archive checks;
  - the `x86_64-apple-darwin` target is needed for a universal local build.

## Post-Completion

These cannot be verified locally by an agent:

- The Actions setup itself: the triggers, concurrency cancellation, the `needs` gating, the caches (keys, scopes, hits), and the uploads and their names.
- The Linux and Windows check jobs. The pull request that adds the workflow is their first run. It is not merged until all three check jobs are green. Failures are fixed on the same branch under requirement 4's rule:
  - a real defect in platform code is fixed;
  - a portable test with a non-portable fixture gets a portable fixture;
  - only a named test whose required service is demonstrably unavailable on the hosted runner is gated for CI, with the reason stated next to it and its local coverage kept;
  - no test is deleted, and `#[ignore]` stays excluded.

  Likely candidates: the Windows MMDevice listener tests, and the Linux poller tests without a sound server.
- The release jobs. They first run on the `master` push of the merge, since a manual dispatch needs the workflow on the default branch. A human then checks the three artifacts:
  - the unpacked `.app` verifies and is universal (`scripts/check-macos-archive.sh`);
  - the `.exe` exists (the job fails without a verified pack);
  - the Linux binary keeps its executable bit.

  Failures are fixed in a follow-up pull request.
- The size of the repository's GitHub cache: if the macOS check cache pushes the repository near the 10 GB limit, the owner decides whether to trim the cached paths.
- Branch protection, which the owner sets by hand.
