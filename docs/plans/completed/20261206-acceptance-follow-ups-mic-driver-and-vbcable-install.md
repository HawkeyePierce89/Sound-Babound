# Acceptance follow-ups for the macOS mic driver and the VB-CABLE install

## Overview

The acceptance reviews of the macOS driver "Sound-Babound Mic" (#7) and of the missing-device block with the one-click VB-CABLE install (#8) found no blockers, but they left a list of small defects. This plan fixes all of them without changing either design:

- **Driver**
  - The shipped binaries no longer contain paths from the build machine.
  - `QueryInterface` returns COM failure codes.
  - `cargo test --workspace` passes from an empty target directory.
  - A read longer than the ring is rejected.
  - The install and uninstall scripts prove that the audio server really restarted.
- **Windows install**
  - The app never says "installed" for a device it has not seen.
  - A device that appears after a non-zero exit is credited to that attempt only inside its window.
  - The post-install note is armed early enough to survive a restart of Windows.
  - A setup that runs unusually long gets a truthful warning.
  - The UAC prompt is owned by the live main window.
  - The release script always embeds the pack.
  - The busy message is corrected.
- **Tests and docs**
  - `build.rs` is tested through the decision it really uses.
  - The five-second presence test drives the production scheduling step.
  - `CLAUDE.md`, the completed driver plan and `README.md` are corrected.

## Context

- Files involved:
  - Driver: `crates/mic-driver/Cargo.toml`, `crates/mic-driver/src/{abi.rs,driver.rs}`, `crates/mic-driver/src/driver/tests.rs`, `crates/mic-driver/tests/{bundle.rs,scripts.rs}`
  - Driver scripts: `scripts/{build-driver-macos.sh,driver-common.sh,install-driver-macos.sh,uninstall-driver-macos.sh}`
  - Install: `crates/app/src/install/{mod.rs,flow.rs,note.rs,runner.rs,fake.rs}`, new `crates/app/src/install/embed.rs`
  - Window and shell: `crates/app/src/window/{device_block.rs,view.rs}`, `crates/app/src/app.rs`
  - Platform: `crates/app/src/platform/{mod.rs,windows.rs,windows_installer.rs}`
  - Windows build: `crates/app/build.rs`, `scripts/build-windows.ps1`
  - Docs: `CLAUDE.md`, `README.md`, `docs/plans/completed/20261205-our-own-macos-virtual-microphone-driver.md`
- Related patterns:
  - **Pure logic first.** The install flow is a pure state machine with the clock passed in, and the shell only carries out its effects.
  - **Shared helper files.** `build.rs` already includes `src/install/pin.rs` through `#[path]`, and the new `embed.rs` uses the same mechanism.
  - **Fake OS.** The `InstallerOs` trait has `FakeOs`, which offers `Launch::WaitsFor`, for tests on every OS.
  - **Script tests.** The bash helpers are tested by sourcing `driver-common.sh` with fake tools and a stubbed `sleep` (`tests/scripts.rs`).
  - **SDK comparison.** The C ABI is checked against the SDK through `abi::tests`.
  - **Headless view.** The view is tested headlessly through a fake `WindowHost` and an `egui::Context`.
- Dependencies: none new. The window handle comes from winit's existing `rwh_06` feature, and the Windows calls use the existing `windows` features.

## Development Approach

- **Testing approach**: regular (code first, then tests). Every changed behaviour gets a regression test that runs on the development machine (macOS).
- Native Windows calls and PowerShell behaviour are only type-checked or reviewed. They are listed under Post-Completion.
- The `CLAUDE.md` agent rules apply unchanged:
  - no real audio, no installs and no elevation;
  - no network fetch;
  - no restart of `coreaudiod`;
  - no install, uninstall or notarize script.

  `scripts/build-driver-macos.sh` may be run.
- Follow `CLAUDE.md`: platform code only in the per-OS files, no `unwrap`/`expect` outside tests, and the realtime rules in the driver's IO paths.
- Tasks follow the ticket's commit boundaries:
  - Task 1: the driver fixes.
  - Tasks 2–3: the driver build and install scripts.
  - Tasks 4–6: the Windows flow and texts.
  - Tasks 7–8: the Windows OS calls and the release script.
  - Tasks 9–11: tests and docs.
- Complete each task fully before moving to the next.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Driver fixes: QueryInterface codes, crate types, oversized read

**Files:**
- Modify: `crates/mic-driver/Cargo.toml`
- Modify: `crates/mic-driver/src/abi.rs`
- Modify: `crates/mic-driver/src/driver.rs`
- Modify: `crates/mic-driver/src/driver/tests.rs`

- [x] `abi.rs`: add `E_UNEXPECTED` (`0x8000FFFF`) next to `E_POINTER` and `E_NOINTERFACE`, and add it to the `_Static_assert` comparison against the SDK headers.
- [x] `driver.rs` `query_interface`: stop using the `status` helper. `status` keeps returning `OSStatus` for every HAL callback.
  - Run the body in `guarded(E_UNEXPECTED, …)`.
  - Return `E_POINTER` for a null or rejected driver reference and for a null output pointer.
  - Keep `E_NOINTERFACE` for an unsupported UUID.
  - Clear a supplied output pointer on every failure: once on entry and again after any result other than `S_OK`.
- [x] `do_io_inner`: before building the slice, reject a `ReadInput` on the input stream whose `frames` is above `MAX_IO_FRAMES` with `kAudioHardwareIllegalOperationError`.
  - Exactly `MAX_IO_FRAMES` is accepted.
  - `WriteMix` keeps its clamping.
  - Unsupported operations stay a successful no-op.
  - The no-panic rules still hold: no indexing and no panic paths.
- [x] `Cargo.toml`: `crate-type = ["cdylib", "rlib"]`, with a comment explaining why. The integration tests then get the cdylib built, and the bundle still contains only the cdylib.
- [x] Tests:
  - Update `null_and_foreign_driver_pointers_are_bad_objects`. A null or readable foreign object gives `E_POINTER` from `QueryInterface`, and `out` is cleared.
  - Add a case: a null `out` gives `E_POINTER`.
  - Update the forced-panic test: `QueryInterface` gives `E_UNEXPECTED`, a pre-filled `out` is cleared, and every other entry point keeps its failure value.
  - Replace the oversized-read assertion. `MAX_IO_FRAMES + 1` frames give `kAudioHardwareIllegalOperationError`, and the sentinel-filled buffer is untouched. Exactly `MAX_IO_FRAMES` succeeds and reads the written frames.
  - Keep the coverage of the oversized write.
- [x] Run `cargo test -p sound-babound-mic`, then both driver gates:
  - the loom gate (`RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom`);
  - the no-panic gate (`RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`).

  All must pass before Task 2.

### Task 2: Driver build: neutral install name, remapped paths, binary scan

**Files:**
- Modify: `scripts/build-driver-macos.sh`

- [x] Build both outputs, dependencies included, with `CARGO_ENCODED_RUSTFLAGS` remaps:
  - `--remap-path-prefix=$HOME=~`, plus `$CARGO_HOME` and `$RUSTUP_HOME` when they are set outside `$HOME`;
  - then `--remap-path-prefix=<repo>=.` last, so the checkout, which lies under home, wins.

  The encoded form keeps paths with spaces intact.
- [x] Before signing, give the staged driver a neutral install name: `install_name_tool -id "@rpath/$DRIVER_EXECUTABLE"`, which covers every slice of a universal file. Then check every slice with `otool -arch all -D`.
- [x] After signing, scan the bytes of both final artifacts (the bundle executable and the tool) for:
  - the absolute checkout path;
  - `$HOME`;
  - `$CARGO_HOME` and `$RUSTUP_HOME` when set.

  Use `LC_ALL=C grep -aFq`. A hit fails the build and names the file and the prefix.
- [x] Keep these checks unchanged:
  - the `nm -gU` check of the single exported symbol;
  - the signature steps;
  - `codesign --verify --strict` of both artifacts.
- [x] Verify (evidence):
  - Run `CARGO_TARGET_DIR=$(mktemp -d) scripts/build-driver-macos.sh` (ad hoc).
  - Confirm `otool -D` shows `@rpath/SoundBaboundMic`.
  - Confirm independently, with `grep -aF`, that both artifacts are free of the repo path and the home prefix.
  - Confirm both signatures verify.
  - Run `bash -n` on the script.
- [x] Run `cargo test -p sound-babound-mic`. It must pass before Task 3.

### Task 3: Install and uninstall scripts prove the restart

**Files:**
- Modify: `scripts/driver-common.sh`
- Modify: `scripts/install-driver-macos.sh`
- Modify: `scripts/uninstall-driver-macos.sh`
- Modify: `crates/mic-driver/tests/scripts.rs`

- [x] `driver-common.sh`: add helpers that tests can override.
  - `now_seconds`: the clock.
  - `audio_server_pid`: prints the one `coreaudiod` pid, or fails.
  - `process_alive <pid>`.
- [x] `restart_audio_server` returns non-zero when both restart commands fail.
- [x] Add `listing_within <deadline> <tool>`.
  - It runs the tool in the background and polls it with `kill -0` and `sleep` until the deadline.
  - It kills a listing that is still running at the deadline.
  - It returns 0 for "listed", 1 for "not listed" and 2 for "unavailable" (failed or timed out). An unavailable listing never counts as present or absent.
- [x] Add `restart_and_confirm <present|absent> <tool>`.
  - Read the old pid before the restart. An unreadable pid leaves the replacement unconfirmed, but the restart is still requested.
  - Restart. If both commands fail, the result is "restart failed".
  - The deadline is one `DEVICE_WAIT_SECONDS` window from the request. It covers replacement detection and the UID check, including the time spent inside a listing.
  - Wait for a live pid that differs from the old one while the old process is gone. A missing pid during shutdown is not evidence.
  - launchd starts `coreaudiod` on demand (Mach services, no `KeepAlive` or `RunAtLoad`), so while the old process is gone and no server runs, run a listing bounded by `TRIGGER_SECONDS` (5 s) and the window as a trigger. Without the listing tool, the trigger is `system_profiler SPAudioDataType` (also a HAL client), killed at the same bound. Its result is ignored.
  - Only then list, with every listing bounded by the remaining window, until a successful listing shows the expected result for the UID.
  - Return a distinct code for each outcome: confirmed, replacement unconfirmed, UID result unconfirmed, restart failed.
- [x] `install-driver-macos.sh` and `uninstall-driver-macos.sh`: call `restart_and_confirm`. On anything but confirmed, exit non-zero and say:
  - which of the two stayed unconfirmed (the replacement server or the UID result), or that both restart commands failed;
  - that the files were already copied (install) or removed (uninstall);
  - the advice to restart the Mac, worded as advice and not as a promise.
- [x] Keep the uninstall special cases:
  - the bundle is already absent: exit 0 and do nothing;
  - the listing tool is missing: the replacement is still confirmed, then the script reports that the removal is unconfirmed, exits 1 and gives the same advice.
- [x] Tests in `tests/scripts.rs`. Each test sources the helpers with:
  - a fake clock advanced by a stubbed `sleep`;
  - fake `audio_server_pid` and `process_alive` sequences;
  - fake restart commands (`killall` and `launchctl` as functions, `macos_at_least` stubbed);
  - fake listing tools.
- [x] Test cases:
  - the old pid, then none, then a new pid, then a listing with the UID: confirmed;
  - an unchanged pid until the deadline: replacement unconfirmed, and no listing ran;
  - an unreadable old pid: replacement unconfirmed;
  - both restart commands fail: restart failed;
  - failed listings until the deadline: UID result unconfirmed;
  - a stalled listing (a tool that blocks) is killed at the deadline, the whole call ends within the window and the result is unconfirmed;
  - `absent` is confirmed only by a successful listing without the UID.
- [x] Run `bash -n` on every Bash script, then `cargo test -p sound-babound-mic`. Both must pass before Task 4.

### Task 4: Install flow: exit outcomes and note arming

**Files:**
- Modify: `crates/app/src/install/flow.rs`
- Modify: `crates/app/src/install/note.rs`

- [x] **`Exited(0)` arms the note at once.** A tracked `Exited(0)` yields `Effect::ArmNote` immediately, before the device wait starts. The wait's expiry (`RestartNeeded`) no longer arms the note.
- [x] **Arm once per attempt.** The flow records the attempt it armed the note for. `found()` adds `ArmNote` only for a qualifying attempt that has not armed it yet, so a later event cannot undo a dismissal. The pending auto-enable intent stays in memory only.
- [x] **Non-zero exit: an observation window.** Add `InstallState::Exited { code, until }` and `OfferNote::Exited(code)`.
  - If the device is `Present` at exit, go straight to `found()`: `EnableMic` if the intent holds, then `ArmNote`. The code stays only in the log.
  - Otherwise move to `Exited { code, until: now + DEVICE_WAIT }`. It keeps the attempt's target and its revocable intent, polls fast and blocks retry.
  - Retry is enabled again once both the window and the runner's cleanup (`Finished`) are over.
- [x] **Attribution rule.** It does not depend on event order. `presence(p, now)` now takes the clock.
  - Only a `Present` known at exit, or processed strictly before `until`, counts. That gives `found()`: install effects and `ArmNote`.
  - At or after `until`, the window expires first (the intent is discarded and the state becomes `Offer { note: Exited(code) }`), even if `tick` has not fired yet. Only then is the presence handled.
  - A later `Present` clears the note with no effects.
- [x] **Clearing the exit-code note.** After expiry, presence, a retry or a target change clears `Exited(code)`. A target change during the window drops the tracking for good, as today, and goes to the plain offer.
- [x] Unchanged:
  - the late same-process auto-enable after exit code 0 while its intent holds;
  - stale-attempt rejection;
  - the permanent loss of tracking after a target change.
- [x] **Tick and fast polling.**
  - `tick(now)` returns `bool`: whether the state changed. Expiries carry no effects any more.
  - `next_due` includes the exit window.
  - `fast_presence` is on during the exit window.
- [x] `note.rs`: update the docs for when the note is armed.
- [x] Flow tests, with a fake clock:
  - a non-zero exit with the device `Present` at exit;
  - `Absent` and `Unknown` at exit;
  - `Present` at `until − 1ns`: attributed, with `EnableMic` and `ArmNote`;
  - at `until`, in both delivery orders (`tick` then presence, and presence then `tick`): no install effects, the same final state, and the failure cleared by the presence;
  - after expiry, the failure stays visible until presence, a retry or a target change clears it;
  - retry is disabled until both the window and `Finished` are over;
  - `Exited(0)` yields `ArmNote` once, and a dismissal followed by a found device does not re-arm;
  - a `Present` reached while the target is untracked arms nothing.
- [x] Note test:
  - apply `Exited(0)`'s `ArmNote` to a `NoteStore` on a TempDir file;
  - reload `NoteStore::load` from the same file before the deadline: it is `Pending`;
  - it shows for a present platform-default target, and not for an explicit target or an absent device.
- [x] Run `cargo test -p sound-babound`. It must pass before Task 5.

### Task 5: Long-setup warning and timer-driven redraws

**Files:**
- Modify: `crates/app/src/install/flow.rs`
- Modify: `crates/app/src/app.rs`
- Modify: `crates/app/src/install/runner.rs` (tests)

- [x] **The warning.** Add `pub const SETUP_SLOW_AFTER: Duration = Duration::from_secs(5 * 60)`, measured from the processing of `Step::Installing`.
  - `Installing` carries its warning instant.
  - `tick` moves it to a new `InstallState::SetupSlow` at that instant: "still running", retry disabled, fast presence kept.
  - The real worker result (`Exited`, `Failed`) replaces it.
  - `next_due` includes the warning instant.
- [x] **No kill.** The runner is unchanged: it waits with no timeout and keeps the guard, the verified files and the process handle. The app never kills the elevated process, and the flow sends nothing to the runner.
- [x] **Redraws on timer changes.** `app.rs` `tick_install` uses `tick`'s `bool` to request a redraw and refresh the tray, independently of effects. This covers the warning and the exit-0 and non-zero expiries. `presence_changed` passes `Instant::now()` to `InstallFlow::presence`.
- [x] Tests:
  - `tick` just before the warning changes nothing, and at it the state becomes `SetupSlow` with the button disabled;
  - a later `Exited(0)` or `Exited(n)` clears the warning;
  - a runner test with `Launch::WaitsFor`: while the setup is held, no `Failed` or `Finished` is sent, the machine lock and the directory lock are held, and nothing is removed; after release, `Exited` then `Finished` arrive and the directory is cleaned.
- [x] Run `cargo test -p sound-babound`. It must pass before Task 6.

### Task 6: Block texts and view

**Files:**
- Modify: `crates/app/src/window/device_block.rs`
- Modify: `crates/app/src/window/view.rs`

- [x] `RESTART_NEEDED` becomes "Setup finished, but Sound-Babound hasn't detected VB-CABLE. Restart Windows. If the device is still missing, use the VB-Audio download page."
  - The block's existing clickable vendor link line stays.
  - The retry button behaves as today.
  - "Installed" appears only in the note, which shows for the matching device observed as `Present`.
- [x] Add `SETUP_SLOW`: "Setup is taking unusually long. It is still running; wait for it to finish." `SetupSlow` renders it.
- [x] `Exited { code }` and `OfferNote::Exited(code)` render the numeric failure as a problem line: `failed_text("VB-CABLE setup exited with code N")`.
- [x] `activity()` maps `Exited` and `SetupSlow` to `Running`.
- [x] `ALREADY_RUNNING` becomes "An installation is already running, or another user may hold the installation guard. Wait for it to finish, then try again." The classification of access-denied and already-exists as busy is unchanged.
- [x] Add the new fixed texts to the view's font-coverage table.
- [x] `device_block` tests: the lines for `Exited`, `SetupSlow`, the new restart text and the new busy text.
- [x] Headless view tests with the fake host:
  - **Restart text and link.** The restart text and the vendor link show in the same frame. Clicking the link calls `open_url(VB_CABLE_URL)`, and the button is enabled.
  - **Busy text.** The busy message renders.
  - **Warning.** Driven by a fake-clock `InstallFlow` behind the fake host: just before the warning the frame shows `INSTALLING`, and at the warning `SETUP_SLOW` with the button disabled. The warning survives the hide steps and a reopen, and clears on the exit.
  - **Preparation.** Hiding and reopening during `Preparing` keeps the attempt and its line.
- [x] Run `cargo test -p sound-babound`. It must pass before Task 7.

### Task 7: The UAC prompt belongs to the live window

**Files:**
- Modify: `crates/app/src/install/mod.rs`
- Modify: `crates/app/src/install/runner.rs`
- Modify: `crates/app/src/install/fake.rs`
- Modify: `crates/app/src/platform/{mod.rs,windows.rs,windows_installer.rs}`
- Modify: `crates/app/src/app.rs`

- [x] `install/mod.rs`: add `ElevationOwner`, a cloneable shared slot `Arc<Mutex<Option<isize>>>`.
  - It has `set(Option<isize>)` and `current()`.
  - A poisoned lock is recovered.
  - `launch_elevated` gains an `owner: Option<isize>` parameter.
- [x] `runner::attempt` and `run_attempt` take the `ElevationOwner`. They read it after reporting `AwaitingApproval`, right before `launch_elevated`, so it is never cached at the click.
- [x] `platform`: add `window_owner(&winit::window::Window) -> Option<isize>`.
  - On Windows it reads the `Win32` handle through `rwh_06`, and that code lives in `windows.rs`.
  - Elsewhere it returns `None`, as a fallback in `mod.rs`.
- [x] `windows_installer.rs`: put the owner into `SHELLEXECUTEINFOW.hwnd`, or null with no owner. This is type-checked only.
- [x] `app.rs`: set the slot when a painter's window is created, and clear it before the window is destroyed (hide, shutdown). Pass the slot to `run_attempt`.
- [x] Document the residual race in `install/mod.rs`: a window destroyed between the read and the call leaves a stale owner. Also note that an owner does not guarantee foreground placement under every UAC policy.
- [x] `FakeOs` records the owner of each launch.
- [x] Runner tests:
  - the owner set by the `AwaitingApproval` callback is the one the launch sees (read at elevation, not at the start);
  - a cleared slot gives `None`;
  - a dismissed prompt still gives `Cancelled`, the directory is removed, and the flow returns to the plain offer.
- [x] Run `cargo test -p sound-babound` and `cargo check --workspace --target x86_64-pc-windows-msvc`. Both must pass before Task 8.

### Task 8: The embed decision and the release script

**Files:**
- Create: `crates/app/src/install/embed.rs`
- Modify: `crates/app/build.rs`
- Modify: `crates/app/src/install/mod.rs`
- Modify: `scripts/build-windows.ps1`

- [x] `embed.rs` holds the production decision. It is included by `build.rs` through `#[path]`, as `pin.rs` is, and is `#[cfg(test)]` in the app, so it uses the test-only `pin::check`.
  - `Target { arch, os, env }` and the one `embeds(&Target)` predicate.
  - `decide(target, require, source, out_dir, pin) -> Result<Decision { generated, warning }, String>`.
  - When `require` is set and the target does not embed, it fails before reading the pack.
- [x] `build.rs` keeps only the env reading, the `rerun-if` lines, the watch, and the printing of the decision's warning and file.
- [x] Tests in `embed.rs`, with TempDir fixtures and the pin of fixture bytes:
  - a valid pack on `x86_64`/`windows`/`msvc` copies exactly the verified bytes, and the generated text includes that file;
  - a corrupt pack fails even when optional;
  - a missing pack warns and gives `None` when optional, and fails when required;
  - an optional unsupported target ignores even a corrupt pack;
  - a required unsupported target fails without reading;
  - the predicate's OS, architecture and toolchain parts are each varied alone.

  The hash tests stay only in `pin.rs`.
- [x] `build-windows.ps1`:
  - save the previous value of `SOUND_BABOUND_REQUIRE_VBCABLE`, or its absence;
  - set it to `1` only around `cargo build --release -p sound-babound --target x86_64-pc-windows-msvc`;
  - restore it in `finally`, on success and on failure;
  - exit with cargo's code after the `finally`.

  Name the output `target/x86_64-pc-windows-msvc/release/sound-babound.exe`.
- [x] Run `cargo test -p sound-babound` and `cargo check --workspace --target x86_64-pc-windows-msvc`. The "no VB-CABLE pack" warning is expected. Both must pass before Task 9.

### Task 9: The presence test drives the production scheduling step

**Files:**
- Modify: `crates/app/src/app.rs`

- [x] Extract the pure step `schedule_background(tracker: &mut PresenceTracker, mic: Option<Instant>, install: Option<Instant>, now) -> (Option<PresenceRequest>, Option<Instant>)`.
  - It polls the tracker, obtains its deadline and selects the next wake.
  - `Shell::poll_presence` and `about_to_wait` use it as the only path to the background wake.
- [x] `run_loop` in the five-second test calls `schedule_background` instead of passing `tracker.next_due` to `background_deadline` itself. Dropping the presence input inside the production step now fails the test.
- [x] Keep the cases with a responding fake worker: the device appearing and disappearing are noticed within 5 s for mic on and off and window shown and hidden. The test stays headless.
- [x] Run `cargo test -p sound-babound`. It must pass before Task 10.

### Task 10: Verify acceptance criteria

- [x] **Clean-start run.** On macOS, `CARGO_TARGET_DIR=$(mktemp -d) cargo test --workspace` must be the first Cargo operation in that directory. It must load the freshly built cdylib through `tests/bundle.rs`, including the `nm` export check and the SDK loader, with no skip.
- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets` (zero warnings)
- [x] `cargo test --workspace`
- [x] `cargo check --workspace --target x86_64-pc-windows-msvc` (only the documented pack warning)
- [x] The driver gates: `RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom` and `RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`
- [x] The Linux cross-check: `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu` with the stub `PKG_CONFIG` and `PKG_CONFIG_ALLOW_CROSS=1`
- [x] The ad hoc driver build in an isolated target directory: `otool -D`, the binary scan of both artifacts, and both signature verifications. Run `bash -n` on every Bash script.
- [x] Check that every changed behaviour has a host-run regression test. The driver build script had none, so `tests/scripts.rs` now runs `scripts/build-driver-macos.sh` (ad hoc, in a target dir under `CARGO_TARGET_TMPDIR`) and checks the install name, both artifacts for the checkout and home paths, and both signatures on its own. The Windows OS calls and `build-windows.ps1` stay type-checked or reviewed only (Post-Completion).

### Task 11: Update documentation

- [x] **`CLAUDE.md`, descriptions to update:**
  - the `QueryInterface` failure codes (`E_POINTER`, `E_UNEXPECTED`, `out` cleared) and `E_UNEXPECTED` in the ABI check;
  - the crate types (`cdylib` + `rlib`, and why);
  - the read rejection above `MAX_IO_FRAMES`;
  - the build script's install name, remaps and scan;
  - `restart_and_confirm` and its outcomes;
  - the flow's non-zero-exit window and attribution rule;
  - the note armed on `Exited(0)` and once per attempt;
  - `SETUP_SLOW_AFTER` and `SetupSlow`;
  - `tick` returning a change;
  - `ElevationOwner` and `window_owner`;
  - `embed.rs` and the require rule on unsupported targets;
  - `build-windows.ps1`'s target and variable restore;
  - `schedule_background`;
  - the new texts.
- [x] **`CLAUDE.md`, corrections:**
  - The realtime description of `ring.rs`: checked splits and zipped slices there; `as_chunks` only in its tests and in the property code.
  - Add `tests/scripts.rs` to the files gated with `#![cfg(target_os = "macos")]`.
- [x] `docs/plans/completed/20261205-our-own-macos-virtual-microphone-driver.md`: correct the loom count to three protocol models plus two litmus tests. Both original manual checklists stay open.
- [x] `README.md`: only the user-visible and release changes:
  - the Windows release output path and the scoped variable;
  - what the driver install and uninstall scripts report when the restart cannot be confirmed;
  - the install block's restart and long-setup texts, if the README describes them.

## Post-Completion

These are manual checks by a human, not agent tasks.

- **Windows without VB-CABLE.** Check the states of requirements 6–10:
  - the restart text with the vendor link after a zero exit with no device;
  - a non-zero exit followed by the device;
  - the note after a restart of Windows that happens after setup exits and before the 30-second deadline;
  - the long-setup warning;
  - where the UAC prompt opens, with the window shown and hidden during preparation.

  A real vendor setup cannot produce every exit code or a hang on demand, so those branches rest on the fake-runner tests.
- **Windows build host.** Run `scripts/build-windows.ps1` and `scripts/fetch-vbcable.ps1`:
  - the output at `target/x86_64-pc-windows-msvc/release/sound-babound.exe` embeds the pack;
  - `SOUND_BABOUND_REQUIRE_VBCABLE` is restored to a prior value and to unset, after a successful and after a failed build.
- **Mac.** Run `scripts/install-driver-macos.sh` and `scripts/uninstall-driver-macos.sh`:
  - the confirmed restart path;
  - the unconfirmed messages and the exit code.
- The original manual checklists of the driver plan and the install plan stay open.
