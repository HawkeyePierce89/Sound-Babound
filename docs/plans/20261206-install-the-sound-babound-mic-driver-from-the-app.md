# Install the Sound-Babound Mic driver from the app on macOS

## Overview

The app bundle carries the Sound-Babound Mic driver (`Contents/PlugIns/SoundBaboundMic.driver`). On macOS, the missing-device block gets one button that installs it.

A manifest of the signed driver is built into the executable. The app checks the bundled driver against that manifest at startup and again at the click. It then runs `/usr/bin/osascript` on a worker thread. The osascript wrapper runs a fixed POSIX `sh` transaction, embedded in the executable, through `do shell script … with administrator privileges`. The transaction:

1. checks that it really runs as root: the effective uid is 0 and a root-only operation works. If not, it reports `not-committed privileges`;
2. takes a machine-wide guard inside its own root-private directory;
3. copies the manifest's entries into a fresh root-private staging directory;
4. checks the staged tree against the manifest and with `codesign`;
5. renames the staged bundle into `/Library/Audio/Plug-Ins/HAL`;
6. samples the `coreaudiod` pid and requests the restart;
7. prints a typed result line.

Back in the app, without privileges, two things are confirmed in order:

- the restart: the returned pid is gone and a different live server runs;
- the device: a fresh lookup finds it by the driver's exact CoreAudio UID.

One 30 s window covers both. When the device is confirmed, the app turns "Mic to call" on if the intent still holds. The post-install note is persisted when the committed result arrives.

Alongside the install:

- The mic sink and presence find the implicit macOS device by its UID everywhere.
- The macOS watcher re-establishes its listeners after an audio server reset.
- The manual scripts take the same guard.

The Windows install's behaviour and its tests do not change.

## Context

- Files involved:
  - Scripts:
    - `scripts/bundle-macos.sh`
    - `scripts/build-driver-macos.sh` (unchanged; the bundle script calls it)
    - `scripts/driver-common.sh`
    - `scripts/install-driver-macos.sh`
    - `scripts/uninstall-driver-macos.sh`
  - App, shared:
    - `crates/app/build.rs`, `crates/app/Cargo.toml`
    - `crates/app/src/install/{mod.rs,flow.rs,note.rs}`
    - `crates/app/src/presence.rs`, `crates/app/src/config.rs`, `crates/app/src/actions.rs`, `crates/app/src/app.rs`
    - `crates/app/src/window/{device_block.rs,view.rs}`
    - `crates/app/src/platform/mod.rs`
  - App, macOS: `crates/app/src/platform/macos.rs`
  - Engine:
    - `crates/engine/src/{cpal_sink.rs,engine.rs,lib.rs,supervisor.rs,test_support.rs}`
    - `crates/engine/src/watcher/{mod.rs,macos.rs}`
  - Driver tests: `crates/mic-driver/tests/scripts.rs`, plus the cross-file test in `crates/mic-driver/src/ids.rs`
  - New:
    - `crates/app/src/install/{manifest.rs,driver_embed.rs,intent.rs,driver.rs,driver_flow.rs,driver_runner.rs}`
    - `crates/app/src/platform/macos_driver.rs` (declared `cfg(target_os = "macos")`)
    - `crates/app/macos/driver-install.sh` (the root transaction)
    - `crates/app/macos/driver-install.applescript` (the wrapper's handlers)
    - `crates/app/testdata/driver-fixture/` (a tiny fixture bundle and its manifest)
    - `crates/app/tests/bundle_macos.rs`: `#![cfg(target_os = "macos")]`. It is the env-gated bundle gate and does nothing unless `SOUND_BABOUND_BUNDLE_CHECK=1` is set.
  - Docs: `CLAUDE.md`, `README.md`
- Related patterns:
  - `install/pin.rs` and `install/embed.rs`, which `build.rs` includes through `#[path]`, and the `pack.rs` generated in `OUT_DIR`.
  - `install/flow.rs`, a pure flow with a fake clock. `runner.rs` runs a detached thread and sends its steps as a `UserEvent`. `fake.rs` is a fake backend.
  - `presence.rs`, whose generation drops stale answers.
  - `listing_within` in `driver-common.sh`: a background job, polled and killed at a deadline.
  - `crates/mic-driver/tests/scripts.rs`, which sources shell helpers with fakes and builds in a target dir under `CARGO_TARGET_TMPDIR` that is kept between runs.
  - The cross-file constant tests in `ids.rs`.
  - `platform/windows_installer.rs`, a separate per-OS platform file.
- Dependencies:
  - `sha2` becomes a regular dependency of the app. Today it is only a build-dependency and a dev-dependency. The unprivileged payload check at startup and at the click needs SHA-256. `sha2` is pure Rust and already in the lock file.
  - No other new crate. `libc`, already an app dependency on Unix, gives `kill(pid, 0)`.
  - The transaction uses only stock macOS tools, all by absolute path: `/usr/bin/id`, `/usr/sbin/sysctl`, `/usr/bin/shlock`, `/usr/bin/head`, `/usr/bin/shasum`, `/usr/bin/stat`, `/usr/bin/find`, `/usr/bin/xattr`, `/usr/bin/codesign`, `/usr/sbin/chown`, `/bin/chmod`, `/bin/mkdir`, `/bin/mv`, `/bin/rm`, `/usr/bin/mktemp`, `/usr/bin/pgrep`, `/usr/bin/killall`, `/bin/launchctl`, `/usr/bin/sw_vers`, `/usr/bin/env`.

## Design decisions

### Manifest (format v1)

- The header line is `sound-babound-mic-manifest 1`.
- One `arch <arm64|x86_64>` line follows for each slice of the driver executable.
- The bundle root is implicit. Every other entry follows in `LC_ALL=C` byte order of its relative path, as `dir <path>` or `file <path> <length> <sha256 hex>`.
- Path rules:
  - Each component matches `[A-Za-z0-9_][A-Za-z0-9._+-]*`: no `.`, no `..`, no leading dot or dash.
  - Components are separated by `/`.
  - Every file's parent directory is listed.
- Limits: at most 64 entries, and at most 32 MiB per file.
- Both the Rust parser and the root transaction enforce this grammar.

### Generator, bound copy and payload check

- **Generator:** `write_driver_manifest <bundle> <archs…>` in `driver-common.sh`. It refuses links, special files and unsafe names.
- **Binding:** `build.rs` reads the path in `SOUND_BABOUND_DRIVER_MANIFEST` and builds the generated text into the executable. The same bytes are copied into the app bundle.
- **Payload check** (`install::driver::payload`, unprivileged):
  - The driver is found from `current_exe`: `…/X.app/Contents/MacOS/<exe>` gives `…/X.app/Contents/PlugIns/SoundBaboundMic.driver`. So a relocated bundle works.
  - The manifest's `arch` lines must include the machine's native architecture. That comes from `hw.optional.arm64`, which also reads 1 under Rosetta, so an Intel-only payload is refused on Apple silicon.
  - The full tree must match the manifest.
  - The check runs once at startup and again on the runner thread right before the prompt.

### Elevation

- The runner thread spawns `/usr/bin/osascript -` with a cleared environment. The script comes from the executable on stdin. Its arguments are the transaction text, the source path and the manifest text.
- The wrapper has two parts, both fixed text:
  - the shared handlers: `build_command(argv)` and the error classification;
  - the privileged `run` handler, which calls `do shell script (build_command …) with administrator privileges with prompt "<DRIVER_PROMPT>" without altering line endings`.
- `build_command` builds this command:

  ```
  /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C /bin/bash -p -c <quoted form of txn> sound-babound-driver-install system <quoted form of source> <quoted form of manifest>
  ```

- **How the command keeps root.** The plan does not assume which uids `do shell script … with administrator privileges` sets. Apple documents an effective uid of root, and the real uid may stay the user's. Two rules follow:
  - `env -i` does not change uids. The nested shell is `/bin/bash` by its own path, run with `-p`, so it does not reset the effective uid to the real one when the two differ. It is never `/bin/sh`: that shim may select dash, whose macOS build rejects `-p` (found while testing Task 6), so the command would fail there.
  - Inside the transaction no further shell is ever started. The bounded copy jobs are subshells, which are forks and not new shell invocations. Every other program it runs is a plain, non-setuid system tool, which inherits both uids.

  The transaction checks the result itself, as its first step: see the privilege check below.
- The wrapper returns exactly one header line:
  - **Success:** `SBOSA1 ok`, followed by the transaction's stdout.
  - **Cancelled:** `SBOSA1 cancelled`, for errors -128 and -60006.
  - **Denied:** `SBOSA1 denied <n>`, for -60005 and -60007.
  - **Any other error:** `SBOSA1 error <n> <message>`.

  The human checklist records the real codes.

### Privilege check (the transaction's first step)

- The transaction reads the real uid (`id -ru`) and the effective uid (`id -u`). Before anything else, it prints the diagnostic line `SBUID1 ruid=<n> euid=<n>`. The runner logs that line at info, and it is not part of the result.
- The `system` profile requires an effective uid of 0. It then proves that a root-only operation works: it creates a probe file with `mktemp /private/tmp/sound-babound-priv.XXXXXX`, gives it away with `chown 1:1` (only root may give a file to another owner), then removes it.
- If either check fails, the result is `not-committed privileges` and nothing else runs.

### Transaction result

- The result is the last stdout line that starts with `SBTX1 ` (with the space). It is one of:
  - `busy`
  - `not-committed <step>`. The step is one of `privileges`, `manifest`, `ancestors`, `guard`, `staging`, `copy`, `extra-entry`, `metadata`, `verify`, `signature`, `commit`.
  - `nothing-in-place`
  - `committed replaced=<yes|no> pid=<n|none> restart=<requested|failed> cleanup=<ok|failed>`
- After any result line, the transaction exits 0.
- The pure `parse_outcome` gives one of:
  - `Cancelled`;
  - `Denied(code)`;
  - `Transaction(result)`;
  - `Unknown(diagnostic)`, for a missing or unparsable result, including a non-zero exit. The commit state is then unknown.

  Diagnostics are a single line, cut to 300 characters.
- **`cleanup=failed`:**
  - The commit stands, and the flow handles it exactly like `cleanup=ok`: the note is armed, then the restart and the device are confirmed.
  - The block shows no extra line, since the user cannot act on it and the leftover is root-private and outside the HAL's discovery.
  - The runner logs a warning that staging was left behind.
  - The next authorized attempt removes the leftover under the guard (see Staging).

### Guard

- **The private directory:** `/Library/Application Support/Sound-Babound` (`PRIVATE_DIR`).
  - It is created, if absent, with mode 700 and owner `root:wheel`.
  - Before the guard is taken, the transaction checks the directory and every ancestor up to `/`. Each must be a real directory (not a link), owned by root, and not writable by group or other. The directory itself must also be exactly `root:wheel` 700.
  - The directory is never narrowed or adopted. Anything else gives `not-committed ancestors`.
  - `/var/run` is not used: it is `root:daemon` 775.
- **The lock:** `/usr/bin/shlock -p $$ -f "$PRIVATE_DIR/driver-install.<boot session>.lock"`, never waited on.
  - The boot session is `sysctl -n kern.bootsessionuuid`. It must match the UUID grammar; if it is unreadable or does not match, the result is `not-committed guard`.
  - A live holder gives `busy`. shlock's exit status does not separate contention from other failures. Since the directory was just checked as root-private, every shlock failure is reported as `busy`.
  - The guard is released by an EXIT trap, and only while the lock still holds our pid.
- **Stale locks:**
  - Within one boot, shlock itself reclaims a lock whose pid is dead, once the lock is more than a second old (macOS shlock counts a lock changed within the last second as possibly fresh, so a reclaim within that second reports `busy`).
  - A lock from an earlier boot carries another boot session in its name, so it is never consulted, even if its pid now belongs to a live process. Under the guard, the transaction removes the other boots' lock files.
- The privileged shell outlives a quitting app, so the guard is held through the replacement, the restart request and the cleanup.
- Why shlock: it is deprecated in favour of `lockf(1)`, but every release the driver supports ships it. Whether macOS 11 has `lockf(1)` is not established.
- The manual install and uninstall scripts take the same guard on the same path: `take_install_guard` in `driver-common.sh` creates and checks `PRIVATE_DIR` with the same rule.

### Staging

- The parent is `$PRIVATE_DIR/driver-staging`, mode 700, `root:wheel`.
  - It must be on the same volume as the HAL folder, checked through `stat -f %d`.
  - The HAL never scans it.
- Ancestor check: the staging parent, the HAL folder and every ancestor of each up to `/` must be a real directory (not a link), owned by root and not writable by group or other.
- Each attempt makes its directory with `mktemp -d …/stage-XXXXXX`, under `umask 077`.
- Under the guard, every leftover `stage-*` is removed first. This recovers abandoned staging and the leftover of a `cleanup=failed`. App startup never touches privileged locations.

### Copy

- Only the entries the manifest names are copied, in order:
  - A directory gets `mkdir`.
  - A source file must be a regular file and not a link, checked through `stat -f %HT`.
    - It is copied with `head -c <length+1>` under a 10 s bound per file. The copy runs as a background subshell that is killed at the deadline, so a FIFO swapped in cannot hang root.
    - The staged length must equal the manifest's length.
- A walk of the source with `find` refuses every entry the manifest does not name, and every link or special file.
- New files carry no ACLs and no extended attributes. Ownership is `root:wheel`, with the modes the install script uses today: 755 for directories, 644 for files, 755 for the executable.
- Quarantine is never silently cleared: every staged entry whose source carries `com.apple.quarantine` gets the same value through `xattr -w`.
- The staged tree is then checked against the manifest (exact entry set, types, lengths, SHA-256), then with `codesign --verify --strict`.
- A source swapped during the copy can only make that check fail.

### Commit

- No stock command-line tool offers an atomic directory exchange: `renamex_np(RENAME_SWAP)` has no front end, and `mv` has no exchange flag. So the transaction uses the smallest alternative:
  - **First install:** one same-volume `mv` of the staged bundle, after checking that the destination does not exist. (If it existed, `mv` would move the bundle inside it.)
  - **Reinstall:** move the old bundle to `stage-*/old`, move the new one in, and on failure move the old one back.
  - If the rollback also fails, the result is `nothing-in-place`, and the old bundle stays at its staging path.
- Crash window: between the two renames, the HAL folder holds no bundle, never a partial one.
  - The next authorized attempt removes the abandoned staging under the guard and installs.
  - Meanwhile the device is absent, so the block offers the install.

### Restart

- After the commit, still under the guard, the transaction samples `pgrep -x coreaudiod`. Exactly one numeric pid is required; otherwise the result reports `none`.
- From macOS 14.4 it runs `killall coreaudiod || launchctl kickstart -k system/com.apple.audio.coreaudiod`. Before 14.4 the order is reversed.

### Test profile

- The transaction's first argument is either `system` or `test <root> <bin> <expected-euid>`.
- `test` maps every path under `<root>`, including the probe's and the private directory's.
  - Each tool is taken from `<bin>` when a stub exists there, otherwise from its system path.
  - The owner checks expect the caller's uid.
  - The privilege step requires the effective uid to equal `<expected-euid>`, and runs the root-only probe through the `chown` from `<bin>`. Tests can therefore fail the step either way.
- `test` refuses an expected or actual effective uid of 0 with `not-committed privileges`.
- The privileged `run` handler hard-codes `system`.

### Confirmation and attribution

- **Window:** the window and every deadline are pure, in `DriverFlow`. The window is one `DEVICE_WAIT` (30 s) from the processing of the committed result.
- **Replacement:**
  - Every 250 ms, the runner thread polls `pgrep -x coreaudiod` (bounded by `output_within`) and `kill(pid, 0)`, where `ESRCH` means gone.
  - The replacement counts once the old pid is gone and exactly one other listed `coreaudiod` runs. The runner then sends `ServerReplaced`.
  - The flow ignores `ServerReplaced` after the deadline.
- **Fresh lookups:**
  - On `ServerReplaced`, the flow emits `Effect::FreshPresence`.
  - `PresenceTracker::fresh_epoch` bumps the generation, so answers in flight are dropped. The presence becomes `Unknown` and a lookup is due at once.
- **Trigger:**
  - Fast presence lookups run during the whole window. They act as the trigger that makes launchd start `coreaudiod`.
  - The flow ignores every presence answer from before the epoch.
- **UID:** the implicit macOS target (no `virtual_device` in the config) matches only an output whose CoreAudio UID (cpal's `DeviceId::id()`) is exactly `SoundBaboundMic_Device_UID`.
  - This holds in presence, in the mic sink's builds and identity checks, and in `mic-check`.
  - A pattern set in the config keeps substring matching.

### Structure

- **Generalized (shared):**
  - The intent, config-tracking and note-once logic moves into `install/intent.rs`, which both flows use.
  - `InstallState` and `OfferNote` gain macOS-only variants that the VB-CABLE flow never constructs.
  - `Effect` gains `FreshPresence`.
  - `DeviceSetup` gains `Driver { hint }`.
  - `device_block` gets the driver's texts, lines, button and note.
  - `PostInstallNote` gains `capture_denied`.
  - `NoteStore`, the block and the headless view are reused.
- **Siblings (new):**
  - `DriverFlow`, the pure macOS state machine;
  - `DriverEvent` and `DriverStep`;
  - the `DriverBackend` trait, with a fake;
  - `driver_runner`.
- **Shell:** it owns both flows. The platform's `DeviceSetup` decides which one the button starts and the window shows. The idle flow does nothing.

### Documented limits

- The guarantee assumes that the invoking process and its authorization request are intact. A same-user process that can alter the running app or its executable is out of scope, as on Windows.
- An app that quits before the committed result arrives persists no note.
- Within one boot, a pid reused after a crashed holder can keep the shlock guard looking held while that unrelated process lives. A reboot ends it, because the lock name carries the boot session.
- The test profile exists in the root text, but it refuses an effective uid of 0.

## Development Approach

- **Testing approach**: Regular (code first, then tests in the same task).
- Complete each task fully before moving to the next. Every task leaves all gates clean.
- An item that only a later task wires carries `#[cfg_attr(not(test), allow(dead_code))]`, with a comment naming that task. The wiring task removes it.
- Commit boundaries from the ticket:
  1. Tasks 1–2: bundling and manifest.
  2. Tasks 3–5: the shared flow and block changes.
  3. Tasks 6–7: the macOS transaction and its backend.
  4. Tasks 8–10: confirmation and attribution.
  5. Task 12: docs.
- Shared code has no `cfg(target_os)`. macOS-only native code, and macOS-only tests that run real `sh`, `osascript`, `xattr` or `codesign`, live in `platform/macos.rs` and the new `platform/macos_driver.rs`, or in an integration test file gated with `#![cfg(target_os = "macos")]`.
- No test elevates, restarts `coreaudiod`, writes outside temp directories, plays audio or opens a window:
  - The transaction only ever runs with the `test` profile, unprivileged, in a `TempDir`, with stubs for `chown`, `killall`, `launchctl`, `pgrep`, `sw_vers` and `sysctl`.
  - The wrapper only ever runs with a non-privileged test `run` handler and a harmless receiver.
  - The privileged `run` handler and the native glue are type-checked and reviewed only.
- A plain `cargo test --workspace` runs no packaging build. The bundle check is a separate gate that runs only with `SOUND_BABOUND_BUNDLE_CHECK=1` (not `#[ignore]`, which `CLAUDE.md` reserves for real-device checks).
- No `unwrap`/`expect` outside tests. `anyhow` in the app.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**
- After each task, run every gate from `CLAUDE.md`:
  - fmt, clippy with zero warnings, `cargo test --workspace` and the Windows `cargo check`;
  - the loom and no-panic driver gates;
  - the stub-`PKG_CONFIG` Linux clippy;
  - `bash -n` on every Bash script, and `sh -n` on `crates/app/macos/driver-install.sh`.

## Implementation Steps

### Task 1: The driver manifest and its build-time binding

**Files:**
- Create:
  - `crates/app/src/install/manifest.rs`
  - `crates/app/src/install/driver_embed.rs`
  - `crates/app/testdata/driver-fixture/`: `Fixture.driver/Contents/{Info.plist,MacOS/Fixture}` with tiny contents, and `manifest.txt`
  - a `.gitattributes` entry marking the fixture `-text`
- Modify:
  - `scripts/driver-common.sh`
  - `crates/mic-driver/tests/scripts.rs`
  - `crates/app/build.rs`
  - `crates/app/Cargo.toml` (`sha2` as a regular dependency)
  - `crates/app/src/install/mod.rs`

- [x] `manifest.rs` (pure, every OS):
  - `Manifest { archs, entries: Vec<Entry::{Dir(path), File { path, len, sha256 }}> }` with `parse` and `format`, which round-trip.
  - Parsing enforces the v1 grammar, the order, the listed parents and the limits (`MAX_ENTRIES` 64, `MAX_FILE_BYTES` 32 MiB).
  - `verify_tree(root, &manifest) -> Result<(), Mismatch>`:
    - walks with `symlink_metadata` and never follows a link;
    - refuses a missing entry, an extra entry, a type change, a link, a special file, a length mismatch (checked before reading), an oversized file (reads are bounded to length + 1) and a digest mismatch;
    - names the entry in `Mismatch`.
  - `qualifies(&manifest, native: Arch) -> bool`.
- [x] `write_driver_manifest <bundle> <arch…>` in `driver-common.sh`:
  - uses `find`, `stat -f %HT`/`%z` and `shasum -a 256`, under `LC_ALL=C`;
  - refuses links, special files and names outside the grammar;
  - prints the v1 text.
- [x] `driver_embed.rs`, included by `build.rs` through `#[path]` and compiled in the app only under `cfg(test)`, like `embed.rs`:
  - `decide(target_os, manifest_path: Option<&Path>, out_dir)` gives `Ok(None)` without the variable.
  - With the variable on macOS, it parses the file (a malformed one fails the build), copies the checked bytes to `OUT_DIR` and generates `driver_manifest.rs` with `Some(include_str!(…))`.
  - With the variable on any other target, the build fails.
  - `build.rs` prints `rerun-if-env-changed=SOUND_BABOUND_DRIVER_MANIFEST`, plus `rerun-if-changed=<path>` when the variable is set, so switching back to no manifest rebuilds.
  - `install::driver_manifest()` gives `Option<&'static str>`.
- [x] Tests (every OS):
  - parse and format: the round trip, every grammar refusal, the order, a missing parent, the limits;
  - `verify_tree` on `TempDir` copies of the fixture: a changed byte, an extra file, a missing file, a symlink, a FIFO (`cfg(unix)`), an oversized file, a directory turned into a file;
  - the checked-in fixture tree verifies against `manifest.txt`;
  - `decide` with `TempDir` fixtures for each case.
- [x] Tests in `tests/scripts.rs` (macOS):
  - the generator's output on the fixture tree equals `manifest.txt` byte for byte;
  - it refuses a link, a FIFO and a bad name.
- [x] Run the gates, including `cargo test --workspace` from an empty target directory (no manifest, no driver build).

### Task 2: The app bundle carries the driver

**Files:**
- Modify:
  - `scripts/bundle-macos.sh`
  - `crates/app/src/install/mod.rs` (declares the new `driver.rs`)
  - `crates/app/src/platform/mod.rs`
  - `crates/app/src/platform/macos.rs`
  - `crates/app/src/app.rs`
- Create:
  - `crates/app/src/install/driver.rs`
  - `crates/app/tests/bundle_macos.rs`

- [x] `bundle-macos.sh`:
  1. Runs `scripts/build-driver-macos.sh` once. That is the one implementation: its slice choice, signing rule and checks are kept, and so is its standalone listing-tool output.
  2. Writes `$target_dir/release/driver-manifest.txt` with `write_driver_manifest` and `lipo -archs` of the driver executable.
  3. Builds the app with `SOUND_BABOUND_DRIVER_MANIFEST` set to that file.
  4. Copies the driver with `ditto --norsrc --noextattr --noacl --noqtn` to `Contents/PlugIns/SoundBaboundMic.driver`. The listing tool is not packaged.
  5. Regenerates the manifest from the copy and `cmp`s it with the bound one.
  6. Verifies the copy with `codesign --verify --strict`.
  7. Signs the app last, with the same identity rule as the driver (ad hoc unless `SOUND_BABOUND_SIGN_IDENTITY` is set), never with `--deep`.
  8. Verifies the app with `codesign --verify --strict --deep`.
- [x] `install/driver.rs` (pure):
  - `bundle_driver_path(exe) -> Option<PathBuf>`;
  - `DriverPayload { source, manifest: &'static str }`;
  - `payload(exe, manifest, native, verify) -> Result<DriverPayload, Unavailable>`, with a reason for each case: no manifest, not in a bundle, no native slice, missing, mismatching.
- [x] Platform:
  - `platform::driver_payload()`. On macOS it uses the canonicalized `current_exe`, the native architecture from `sysctlbyname("hw.optional.arm64")` and the full verify. The fallback elsewhere is `None`.
  - The shell computes it once at startup and logs the reason at info.
- [x] `tests/bundle_macos.rs`, the env-gated bundle gate:
  - Without `SOUND_BABOUND_BUNDLE_CHECK=1`, it prints a one-line skip note to stderr and returns at once, so a plain `cargo test --workspace` runs no packaging build.
  - With the variable set, it runs `bundle-macos.sh`:
    - with `CARGO_TARGET_DIR` under `CARGO_TARGET_TMPDIR`, kept between runs;
    - with `SOUND_BABOUND_SIGN_IDENTITY` and `SOUND_BABOUND_DRIVER_MANIFEST` removed, which forces ad hoc signing.
  - It checks that:
    - `Contents/PlugIns` holds only the driver;
    - `--strict --deep` verifies;
    - the copy's manifest equals the bound one;
    - the executable contains the manifest text (`grep -aF` of its digest lines);
    - the driver contains neither the checkout path nor the home path.
  - The command is `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`.
- [x] Pure tests:
  - `bundle_driver_path`, including a relocated bundle and a path with spaces, quotes and a newline;
  - `payload`, with each reason over the fixture.
- [x] Run the gates. Then run the bundle gate once with `SOUND_BABOUND_BUNDLE_CHECK=1`.

### Task 3: The shared intent logic and the pure driver flow

**Files:**
- Create:
  - `crates/app/src/install/intent.rs`
  - `crates/app/src/install/driver_flow.rs`
- Modify:
  - `crates/app/src/install/flow.rs` (moved onto `intent.rs`; behaviour and tests unchanged)
  - `crates/app/src/install/mod.rs`
  - `crates/app/src/presence.rs`

- [x] `intent.rs`: `IntentTracker` holds the intent (attempt and target), the committed config, the attempt's target while it is tracked, and the attempt the note was armed for. It has:
  - `started`;
  - `config_changed`, which returns whether tracking was lost and whether the committed target moved;
  - `take_enable(attempt)`, `arm_note_once(attempt)`, `untracked(attempt)` and `drop_intent`.

  `InstallFlow` uses it, and its existing tests pass unchanged.
- [x] Shared types:
  - `InstallState` gains `Authorizing`, `ConfirmingRestart { until }`, `DetectingDriver { until }` and `DriverNotConfirmed(Unconfirmed::{RestartFailed, ReplacementUnconfirmed, DeviceNotDetected})`.
  - `OfferNote` gains `Denied`, `Unknown(String)`, `NotCommitted(String)`, `NoPrivileges` and `NothingInPlace`.
  - `Effect` gains `FreshPresence`.
  - `DriverEvent { attempt, step }` with these steps:

    ```
    DriverStep::{Busy, Failed(String), Cancelled, Denied, Unknown(String),
        NotCommitted(String), NoPrivileges, NothingInPlace,
        Committed { pid: Option<u32>, restart: RestartRequest::{Requested, BothFailed},
                    cleanup: Cleanup::{Done, LeftOver} },
        ServerReplaced, Finished}
    ```

- [x] `DriverFlow` (pure, fake clock):
  - **`start`:** `start(target, enabled, presence, payload_available) -> Option<Effect::Run>`.
    - It refuses, with nothing changed, unless the target is not explicit, the presence is `Absent`, the payload is available and no attempt runs.
    - Otherwise the state becomes `Authorizing`.
  - **Results before a commit:**
    - `Busy` gives `AlreadyRunning`.
    - `Cancelled` gives the plain offer and arms no note.
    - `Denied`, `Unknown`, `NotCommitted`, `NoPrivileges` and `NothingInPlace` give their offer notes.
    - Each of these results drops the intent.
  - **`Committed`:** emits `ArmNote` (once per attempt, while tracked). Then:
    - with `restart=failed`, the state becomes `DriverNotConfirmed(RestartFailed)`;
    - with no pid, `DriverNotConfirmed(ReplacementUnconfirmed)`;
    - otherwise `ConfirmingRestart { until: now + DEVICE_WAIT }`.

    `cleanup` does not affect any of this: `LeftOver` gives exactly the states and effects of `Done`.
  - **`ServerReplaced`:** before the deadline, it gives `DetectingDriver` with the same deadline, plus `FreshPresence`.
  - **Presence:**
    - ignored while `Authorizing` or `ConfirmingRestart`;
    - a `Present` processed strictly before the deadline in `DetectingDriver` gives `Installed`, with `EnableMic` if the intent holds and the mic is off;
    - a `Present` in `DriverNotConfirmed` gives the plain offer, credits nothing and enables nothing.
  - **`tick` and `next_due`:** at the deadline, `ConfirmingRestart` gives `ReplacementUnconfirmed` and `DetectingDriver` gives `DeviceNotDetected`. `tick` returns whether the state changed.
  - **Pace and running:**
    - `fast_presence` holds while confirming and detecting.
    - `attempt_running` is true while the runner has not finished, and while confirming or detecting.
  - **Config changes:** Windows' withdrawal and tracking rules apply through `IntentTracker`. An untracked result goes to the plain offer.
  - **Commit-state guard:** a failure before the commit stays a failure, whatever the presence says.
- [x] `PresenceTracker::fresh_epoch()`: a new generation (answers in flight are dropped), the presence `Unknown`, and a lookup due at once. (It takes no `now`: nothing in it needs the clock.)
- [x] Tests:
  - every `DriverFlow` transition above;
  - a second click while one runs;
  - a presence answer from before the epoch, and one in flight across it, being discarded;
  - a `Present` at the deadline not being credited, whatever the order of tick and presence;
  - a late `ServerReplaced` being ignored;
  - the note armed once, and not at all when untracked;
  - the target-change and mic-off withdrawals;
  - a failure before the commit, with the device present, staying a failure;
  - `NoPrivileges` giving its note, with no note armed;
  - `Committed { cleanup: LeftOver }` arming the note and confirming the restart and the device exactly as `Done` does, through to `Installed` and `EnableMic`;
  - `fresh_epoch` dropping a late answer.
- [x] Run the gates.

### Task 4: The driver's block, texts, note and headless view

**Files:**
- Modify:
  - `crates/app/src/window/device_block.rs`
  - `crates/app/src/window/view.rs`
  - `crates/app/src/platform/mod.rs`
  - `crates/app/src/platform/macos.rs`

- [x] `DeviceSetup::Driver { hint: &'static str }`:
  - macOS's `virtual_device_setup()` returns it, re-exported from `macos.rs`.
  - The fallback moves to Linux and other OSes.
  - The dead-code allow covers the variant the platform does not construct.
- [x] `block()` for `Driver`:
  - With `Offer::Button`, the lines are `INTRO`, `DRIVER_TEXT`, `DRIVER_APPROVAL` and `DRIVER_ENABLES`, with the button. `DRIVER_APPROVAL` names the administrator password and says that all audio on the Mac stops for a moment.
  - With `Offer::Link` (no payload), the block shows today's hint lines and offers nothing.
- [x] Constants next to the existing ones:
  - `DRIVER_INSTALL_BUTTON` ("Install Sound-Babound Mic"), and `DRIVER_PROMPT` (the dialog's text, naming Sound-Babound and the driver);
  - `AUTHORIZING` (the combined "waiting for approval / installing" status), `CONFIRMING_RESTART` and `DETECTING_DRIVER`;
  - `RESTART_FAILED_TEXT`, `REPLACEMENT_UNCONFIRMED_TEXT` and `DEVICE_NOT_DETECTED_TEXT`. Each says "Driver files were copied", names the unconfirmed step and advises restarting the Mac. None says the driver works.
  - `DENIED_TEXT` and `NOTHING_IN_PLACE_TEXT`;
  - `DRIVER_NO_PRIVILEGES_TEXT`: the installer did not get administrator rights, and nothing was installed;
  - `driver_failed_text(step)`, which says an installed driver was left as it was;
  - `commit_unknown_text(diagnostic)`, which says it is unknown whether the files were copied;
  - `DRIVER_NOTE_TEXT` (choose "Sound-Babound Mic" as the microphone in the call app), and `MIC_ACCESS_DENIED_NOTE`.
- [x] `install_lines` and `activity` cover the new variants: confirming and detecting count as running, and not-confirmed counts as restart-needed. A committed attempt with a cleanup leftover adds no line.
- [x] `install_button_text(setup)` and `note_text(setup)` pick the VB-CABLE constant or the driver one.
- [x] `PostInstallNote` gains `capture_denied`. The one view test that builds it literally gains `..Default::default()`, with no assertion changed.
- [x] The view draws the button text, the note text and the `capture_denied` line according to the setup. Every new fixed text is in the font-coverage table.
- [x] Tests:
  - the `block`, `install_lines` and `activity` cases for `Driver`: the button, the link fallback, every new state and note (`NoPrivileges` included);
  - the headless view with a `Driver` platform:
    - the button, the statuses, the failure lines (the privileges line included);
    - the note with `capture_denied`;
    - no block while the device is present and nothing runs;
    - a disabled button while an attempt runs;
  - the existing Windows and hint tests, unchanged.
- [x] Run the gates.

### Task 5: Wire the driver flow and its runner into the shell

**Files:**
- Create: `crates/app/src/install/driver_runner.rs`
- Modify:
  - `crates/app/src/install/driver.rs`
  - `crates/app/src/app.rs`
  - `crates/app/src/window/view.rs` (the `ViewPlatform` offer for the driver)
  - `crates/app/src/platform/mod.rs`
  - `crates/app/src/platform/macos.rs`

- [x] `install/driver.rs`:
  - The `DriverBackend` trait:
    - `run_elevated(source, manifest) -> io::Result<RawOutcome { exit_code: Option<i32>, stdout: String }>`, with stdout bounded to 64 KiB;
    - `audio_server_pids()` and `process_gone(pid)`, for Task 8.
  - The protocol constants: `SBOSA1`, `SBTX1`, `SBUID1` and the field names.
  - `parse_outcome(raw) -> (Outcome::{Cancelled, Denied(i32), Transaction(TxResult), Unknown(String)}, Option<Uids>)`:
    - every step name, including `privileges` and `guard`;
    - `cleanup=<ok|failed>`;
    - the separate `SBUID1` line, which is parsed apart and never taken as the result;
    - bounded single-line diagnostics.
  - `TxResult -> DriverStep`: `not-committed privileges` maps to `NoPrivileges`, and `cleanup=failed` maps to `Cleanup::LeftOver`.
- [x] `driver_runner::run_attempt(backend, payload, verify, attempt, send)`, on a detached thread named `driver-install` that is never joined:
  - It re-verifies the payload (`Failed` if it no longer matches) and refuses a non-UTF-8 source path.
  - It calls the backend once, so there is one authorization request per click.
  - It parses the result, logs the `SBUID1` uids at info and logs a cleanup leftover at warn, sends the step and then `Finished`.
  - A spawn failure is `Failed`.
- [x] Shell:
  - It owns `DriverFlow` beside `InstallFlow` and handles `UserEvent::DriverInstall(DriverEvent)`.
  - `start_install` goes to the flow the platform's `DeviceSetup` names. For the driver:
    - it re-checks the committed target, the presence and the payload;
    - it then runs `run_attempt` with `platform::driver_backend()`. That is `None` everywhere until Task 7, which fails the attempt just as a missing `installer_os()` does.
  - Effects:
    - `FreshPresence` calls `presence.fresh_epoch()` and reports the change;
    - `EnableMic` reuses `enable_mic_after_install` and tells the flow that asked;
    - `ArmNote` arms the `NoteStore`.
  - `tick`, `next_due` and `fast_presence` combine both flows.
  - `post_install_note` sets `capture_denied` from the `CaptureGate`'s last decision while the mic is on.
  - There is no startup cleanup on macOS.
- [x] `ViewPlatform` gets the driver offer from the startup payload and the backend's availability.
- [x] Tests:
  - `parse_outcome` on canned outputs:
    - each wrapper header and each `SBTX1` result, `not-committed privileges` and `not-committed guard` included;
    - `committed … cleanup=failed`;
    - an `SBUID1` line before the result, and one alone (`Unknown`);
    - a missing, garbled or truncated result, and a non-zero exit;
    - an oversized diagnostic.
  - The runner with a fake backend:
    - a payload mismatch at the click (no backend call);
    - cancelled, denied, no privileges, committed (with and without a cleanup leftover), unknown;
    - a spawn error.
  - The pure shell helpers: `schedule_background` with both flows' deadlines, and the effect order.
- [x] Run the gates.

### Task 6: The privileged transaction

**Files:**
- Create:
  - `crates/app/macos/driver-install.sh`
  - `crates/app/src/platform/macos_driver.rs` (declared `cfg(target_os = "macos")` in `platform/mod.rs`; the transaction tests live here)
- Modify:
  - `scripts/driver-common.sh` (`PRIVATE_DIR`, `DRIVER_INSTALL_GUARD_PREFIX`, `DIR_MODE`, `FILE_MODE`, `EXEC_MODE`, `take_install_guard`)
  - `scripts/install-driver-macos.sh` (the guard and the mode constants)
  - `scripts/uninstall-driver-macos.sh` (the guard)
  - `crates/mic-driver/tests/scripts.rs`
  - `crates/app/src/install/driver.rs` (the shared-constants test)

- [x] `driver-install.sh` implements the transaction from the design decisions. It is POSIX `sh`, with `set -u`, explicit checks and no `set -e`. In order, it:
  - sets `PATH`, `IFS`, `umask 077` and `LC_ALL`;
  - reads the profile;
  - prints `SBUID1`, then runs the privilege check (effective uid, root-only probe). A failure gives `not-committed privileges`;
  - validates the manifest;
  - creates and checks `PRIVATE_DIR` and its ancestors;
  - reads the boot session and takes the per-boot shlock guard, with the EXIT trap;
  - removes other boots' lock files;
  - checks the HAL folder's and the staging parent's ancestors, and the volume;
  - recovers abandoned `stage-*` directories;
  - creates the staging directory;
  - copies, bounded in time and size, refusing links, special files and extra entries;
  - sets ownership and modes, and copies the quarantine attribute;
  - verifies against the manifest and the signature;
  - commits, with rollback;
  - cleans up;
  - samples the pid and requests the restart;
  - prints exactly one `SBTX1` result line.

  Every tool is called through its absolute-path variable. No shell is started inside the transaction.
- [x] Tests in `macos_driver.rs`:
  - They run the real text with the `test` profile in a `TempDir`, with stubs for `chown`, `killall`, `launchctl`, `pgrep`, `sw_vers` and `sysctl` (a fixed boot session).
  - Real `shlock`, `shasum`, `xattr`, `find`, `head`, `mv` and ad hoc `codesign` run on a fixture bundle signed in the test.
  - The results go through the shared `parse_outcome`.
  - **Privileges:**
    - a wrong `<expected-euid>`, and a failing root-only probe (stub `chown` exits 1), each give `not-committed privileges`, with nothing created (no private dir, no lock, no staging) and the old bundle byte-identical;
    - an expected effective uid of 0 is refused the same way;
    - `SBUID1` carries the caller's uids.
  - **Installs:**
    - a first install;
    - a reinstall (the old content replaced, nothing left in staging).
  - **Recovery:**
    - abandoned staging is removed;
    - an interrupted reinstall (old bundle in `stage-*/old`, no destination) is recovered into a clean install.
  - **Cleanup failure:**
    - a stub `rm` that fails only the final cleanup gives `committed … cleanup=failed`, with the new bundle in place;
    - a second run with the real `rm` removes the leftover under the guard, reinstalls, and leaves no staging.
  - **Private directory and guard:**
    - the directory is created at mode 700, owned by the caller;
    - an existing one that is group-writable, or a link, gives `not-committed ancestors` and is left as it was;
    - contention (a current-boot lock held by a live pid) gives `busy`, and nothing changes;
    - a current-boot lock with a dead pid is reclaimed;
    - a lock with another boot session and a live pid is ignored, then removed;
    - a malformed boot session gives `not-committed guard`.
  - **Refusals:** each of these leaves the old bundle byte-identical and no staging behind:
    - a changed byte, an extra source entry, a missing entry;
    - a symlink, a FIFO (bounded, no hang), an oversized file;
    - an unsafe manifest path;
    - an unsafe ancestor (group-writable);
    - a failed signature.
  - **Commit failure:**
    - a stub `mv` that fails the rename-in gives `not-committed commit`, with the old bundle restored;
    - a failing rollback gives `nothing-in-place`.
  - **Restart:**
    - each outcome: from 14.4, `killall` succeeding, or `killall` failing and then `launchctl`; both failing; before 14.4, the reverse order;
    - the pid sampled after the commit (checked through the order of the stub call log);
    - no pid.
  - **Metadata:**
    - quarantine carried with its value;
    - another xattr not carried;
    - no quarantine when the source has none;
    - modes 755, 644 and 755 (the executable).
  - **Path:** a source path with spaces, quotes, `$`, backticks, a newline and a leading dash.
- [x] Manual scripts:
  - Install and uninstall call `take_install_guard`. It creates and checks `PRIVATE_DIR` with the same rule, then takes shlock on the same per-boot path, released on exit.
  - Install uses the mode constants.
  - `tests/scripts.rs` covers the guard with a fake `shlock` and `sysctl` in a temp root: taken, busy, released, and the same lock path as the transaction's.
- [x] Shared-constants test (every OS, text only): the transaction's `NAME=value` lines and `driver-common.sh` agree on the HAL folder, the bundle, the executable, the service, the private directory, the guard's name prefix, the modes and the 14.4 rule.
- [x] Run the gates, including `sh -n crates/app/macos/driver-install.sh`.

### Task 7: The elevation wrapper and the macOS backend

**Files:**
- Create: `crates/app/macos/driver-install.applescript` (the shared handlers) and `crates/app/macos/driver-install-run.applescript` (the privileged `run` handler), as separate embedded constants
- Modify:
  - `crates/app/src/platform/macos_driver.rs`
  - `crates/app/src/platform/macos.rs`
  - `crates/app/src/platform/mod.rs`

- [x] The wrapper text, as designed:
  - `build_command(argv)` uses `quoted form of` for every value and the fixed `env -i … /bin/bash -p -c` prefix;
  - the error classification returns the header lines;
  - the privileged `run` handler passes `system`, `DRIVER_PROMPT` and `without altering line endings`.
- [x] `MacDriverBackend::run_elevated`:
  - spawns `/usr/bin/osascript -` with a cleared environment;
  - writes the script to stdin;
  - passes the transaction text, the source path and the manifest as arguments;
  - waits on the runner thread, reads stdout and stderr with bounds, and never kills the child.

  `platform::driver_backend()` returns it on macOS.
- [x] Serialization test (macOS):
  - It runs real `osascript` with the production handlers plus a test-only, non-privileged `run` handler.
  - The transaction text is replaced by a harmless receiver that prints `$#` and each argument in hex.
  - A source path with spaces, quotes, `$`, backticks, newlines and a leading dash must arrive as exactly one unchanged argument. Every other argument, and the fixed prefix with `-p`, must be unchanged.
  - A second test checks the classification lines with a receiver that exits non-zero.
- [x] A text test checks that the privileged handler names `system`, `with administrator privileges` and `DRIVER_PROMPT`, and that `build_command`'s prefix runs `/bin/bash -p -c` (see Elevation for why not `/bin/sh`). It is never run; it is only compiled with `osacompile`.
- [x] Run the gates.

### Task 8: Confirm the audio server's replacement

**Files:**
- Modify:
  - `crates/app/src/install/driver.rs`
  - `crates/app/src/install/driver_runner.rs`
  - `crates/app/src/platform/macos_driver.rs`
  - `crates/app/src/platform/mod.rs` (`output_within`'s cfg widened to macOS)

- [x] The pure `replaced(old, old_gone, pids) -> bool`: true when the old pid is gone, exactly one listed pid differs from it, and that pid is alive.
- [x] Runner polling:
  - It runs only after `Committed { pid: Some, restart: Requested }`, whatever the cleanup.
  - Every 250 ms it reads `audio_server_pids` and `process_gone`. On a replacement it sends `ServerReplaced`.
  - It stops at `DEVICE_WAIT` from the committed result, then sends `Finished`.
  - Probe failures count as not confirmed.
- [x] macOS backend:
  - `audio_server_pids` runs `/usr/bin/pgrep -x coreaudiod` through `output_within` (2 s) and parses the output purely;
  - `process_gone` reads `kill(pid, 0)`: `ESRCH` means gone, `EPERM` means alive.
- [x] Tests:
  - the `replaced` cases;
  - the runner with a fake backend's timelines:
    - replaced after a gap with no server;
    - the same pid back;
    - several pids;
    - failing probes until the deadline;
    - no polling without a pid, or after a failed restart;
    - `Finished` always last;
  - the parse of `pgrep` output.
- [x] Run the gates.

### Task 9: Attribute the implicit macOS device by its UID

**Files:**
- Modify:
  - `crates/engine/src/cpal_sink.rs`, `crates/engine/src/engine.rs`, `crates/engine/src/lib.rs`
  - `crates/app/src/config.rs`, `crates/app/src/actions.rs`
  - `crates/app/src/app.rs` (the presence query)
  - `crates/app/src/mic_report.rs` (if it builds settings itself)
  - `crates/app/src/platform/{mod.rs,macos.rs}`
  - `crates/mic-driver/src/ids.rs` (its cross-file test)

- [x] Engine:
  - `MicSettings.device_uid: Option<String>`, which counts in `same_streams`.
  - `OutputTarget::Named` gains `uid`.
  - The pure `best_match` gains a uid. When it is set, it takes the device whose backend id (`DeviceId::id()`) equals it exactly, and ignores the pattern and the preference.
  - `find_mic_sink(pattern, prefer, uid)`.
  - Builds, identity checks, `probe`, `find` and `probe_mic` all go through it.
- [x] App:
  - `platform::default_virtual_device_uid()` is `Some("SoundBaboundMic_Device_UID")` on macOS. The fallback elsewhere is `None`.
  - The pure `config::implicit_uid(explicit, platform_uid)` decides it.
  - `settings_for` and the presence worker's query pass it. `DeviceTarget` is unchanged.
  - The driver's cross-file test also checks the app's `platform/macos.rs` against `ids.rs`.
- [x] Tests:
  - `best_match` with a similarly named output with another UID enumerated first;
  - no UID match giving `None`, even though names match;
  - an explicit pattern keeping substring matching;
  - a UID change restarting the mic path (`same_streams`);
  - the `implicit_uid` cases;
  - the existing Windows and Linux matching tests, unchanged.
- [x] Run the gates.

### Task 10: Re-establish the macOS watcher after an audio server reset

**Files:**
- Modify:
  - `crates/engine/src/watcher/{mod.rs,macos.rs}`
  - `crates/engine/src/supervisor.rs`
  - `crates/engine/src/test_support.rs`

- [x] The review found that a dead stream is rebuilt today through the stall heartbeat, but the system-object listeners are registered once. CoreAudio requires listeners to be re-established after a service reset, so default-device and device-list changes would be lost after the install's restart. The fix:
  - `kAudioHardwarePropertyServiceRestarted` joins `SELECTORS` and maps to the new `DeviceEvent::ServiceRestarted`, with the policy `Always` for all three roles.
  - `WatcherGuard::reestablish(&mut self)`, with a no-op default.
  - On that event the supervisor calls it at once, then rebuilds.
  - The macOS guard removes its listeners (failures logged at debug) and adds them again.
- [x] Tests:
  - `event_for_selector` for the new selector;
  - the policy table and `DeviceEvent::ALL`;
  - with `FakeWatcher`'s guard counting `reestablish`: each role re-establishes once per event and rebuilds, and other events never re-establish;
  - the existing macOS watcher tests, unchanged.
- [x] Run the gates.

### Task 11: Verify acceptance criteria

- [x] Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets` (zero warnings), `cargo test --workspace` and `cargo check --workspace --target x86_64-pc-windows-msvc`.
- [x] Run `cargo test --workspace` once with an empty `CARGO_TARGET_DIR`. Confirm that it runs no packaging build: the bundle test prints its skip note. (the bundle test printed "bundle_macos: skipped; set SOUND_BABOUND_BUNDLE_CHECK=1 …")
- [x] Run the loom and no-panic driver gates, and the stub-`PKG_CONFIG` Linux clippy.
- [x] Run `bash -n` on every Bash script, and `sh -n` on the transaction.
- [x] Run the bundle gate: `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos` (ad hoc). It confirms the driver in `Contents/PlugIns`, `codesign --verify --strict --deep`, the manifest match and no build-machine path.
- [x] Review that no test elevates, restarts `coreaudiod`, writes outside temp directories or opens a window, and that the Windows tests are unchanged.
- [x] Verify that test coverage of the new modules (`manifest`, `driver`, `driver_flow`, `driver_runner`, `intent`) meets 80%+. (measured with `-C instrument-coverage` and Xcode's llvm-cov, line coverage: `intent` 100%, `driver_flow` 98.9%, `driver` 98.2%, `manifest` 97.5%, `driver_runner` 94.8%, `driver_embed` 99.0%, `platform/macos_driver.rs` 97.7%)

### Task 12: Update documentation

- [x] `CLAUDE.md`:
  - replace "the app never loads or installs it" with the in-app install;
  - document the new modules, the bundle layout (`Contents/PlugIns`, the bound manifest, `SOUND_BABOUND_DRIVER_MANIFEST`), `sha2` now in the app, and the UID matching;
  - update the macOS hint texts, the `DeviceSetup::Driver` block, `ServiceRestarted` and the rebuild table;
  - add `platform/macos_driver.rs` to the platform-code list;
  - add the agent rules: never click the driver's install button, never run the privileged handler or the transaction with the `system` profile, never run `osascript` with `with administrator privileges`;
  - document:
    - the privilege check and `-p`;
    - the private directory and the per-boot guard shared with the manual scripts;
    - the `cleanup=failed` handling;
    - the documented limits;
  - add the bundle gate (`SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`) to the Verification section, saying that agents run it explicitly and that a plain `cargo test --workspace` skips it.
- [x] `README.md`, macOS section:
  - the in-app install, described as untested on real systems until its own end-to-end human check passes (the manual-script baseline alone does not lift that);
  - the manual scripts route, kept;
  - the audio interruption;
  - the quarantine policy.

## Post-Completion

Manual checks by a human. Agents never run these.

**Baseline first:**
- On a named macOS version and architecture, install with `sudo scripts/install-driver-macos.sh`. Record separately whether the files were committed, whether the audio server was replaced, and whether the device UID was discovered. Do it with an ad hoc signed driver and, if available, a Developer ID signed one.
- If the supported build cannot load the driver, the in-app install stays unaccepted pending a signing or driver decision.

**The in-app install on a Mac without the driver**, each item recorded separately:
- the app launched from the bundle built by `scripts/bundle-macos.sh`;
- the button offered;
- the prompt and the identity it shows;
- cancel (record the AppleScript code), then a wrong password three times (record the code);
- the real and effective uid the transaction sees (the `SBUID1` line in the app's log), and whether the privilege check passed;
- commit, daemon replacement, device discovery;
- auto-enable and the note;
- hide and reopen during the install;
- reinstall over existing files;
- two sessions clicking at once (busy).

**The app's own audio after the restart:**
- monitor recovery;
- mic-path recovery;
- a later input and output device switch in the same process.

**Diagnostic scenarios:**
- a bundle path with spaces and quotes;
- a quarantined download of the app: record whether `coreaudiod` loads a driver that carries the quarantine attribute.
