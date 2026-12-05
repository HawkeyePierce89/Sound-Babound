# Virtual device presence, the missing-driver block, and one-click VB-CABLE install on Windows

## Overview

"Mic to call" needs a virtual audio cable. This change lets the app know whether the configured virtual device is present, absent or unknown. While the device is absent, the app refuses to turn "Mic to call" on and shows a block in the main window that explains what is missing. On Windows, that block installs VB-CABLE (a VB-Audio product, donationware) with one button. The pinned official driver pack is embedded at build time. At install time it is extracted to a private directory and checked through handles that stop other processes from writing or deleting the files: every file byte for byte against the pack, and the pinned setup program present. The setup program then runs elevated, and the app waits for it off the event loop. The change also fixes the indicator chip's missing "●" glyph by painting the dot as a shape, and adds a test that checks font coverage for every fixed UI string.

On macOS this ticket delivers only the shared part: presence, the checkbox rule, and the block with the existing `platform::virtual_mic_hint()` text. It does not touch `platform/macos.rs`, the macOS device name or the hints, because `task/macos-driver` changes them in parallel. Linux creates its own device, so presence is always "present" there and no new UI appears.

## Context

- Files involved:
  - Engine: `crates/engine/src/cpal_sink.rs` (`resolve`, `best_match`, `device_name`), `crates/engine/src/engine.rs` (`probe_mic`), `crates/engine/src/lib.rs`
  - App: `crates/app/src/config.rs` (`MicConfig`), `actions.rs` (`mic_toggle_label`, `mic_status_label`), `tray.rs` (`TrayModel::new`), `app.rs` (`Shell`, `UserEvent`, `about_to_wait`, `mic_poll`, `earliest`), `controller.rs`, `mic_report.rs` (the `ProbeWorker` pattern to copy), `window/view.rs` (`header`, the chip, `WindowHost`, `setup_context`), `window/model.rs`, `paths.rs`, `platform/mod.rs`, `platform/windows.rs`, `crates/app/Cargo.toml`, the workspace `Cargo.toml`, `.gitignore`
  - New: `crates/app/src/presence.rs`, `crates/app/src/window/device_block.rs`, `crates/app/src/install/{mod.rs,pin.rs,archive.rs,runner.rs,flow.rs,note.rs}`, `crates/app/src/platform/windows_installer.rs`, `crates/app/build.rs`, `crates/app/vbcable-release.toml` (the pin), `scripts/fetch-vbcable.sh`, `scripts/fetch-vbcable.ps1`, `scripts/build-windows.ps1`
- Related patterns:
  - `ReportRefresher` plus `ProbeWorker`: a pure tracker that decides when the next request is due, plus one worker thread that delivers through a `UserEvent`.
  - `best_match`/`name_matches`: the matching the mic sink uses.
  - The split into a pure module and a thin shell (`lifecycle`, `hotkey_capture`).
  - The per-OS re-exports and non-Windows fallbacks in `platform/mod.rs` (like `launch_activation_token`).
  - `config_edit::edit_config` for the auto-enable edit.
  - `TempDir` from `test_support.rs`.
  - The `UserEvent::ProbeResult` delivery.
- Dependencies:
  - `zip` (app): `default-features = false`, the smallest feature set that reads Deflate through the pure-Rust flate2 backend.
  - `sha2` (app): a build-dependency and a dev-dependency only, for the pin check.
  - More `windows` crate features (app, Windows target only): `Win32_UI_Shell` (`ShellExecuteExW`), plus whatever `IsWow64Process2` and `CreateMutexW` need beyond the existing `Win32_System_Threading`.
  - No other new crates. Everything must still pass the stub-pkg-config Linux cross-check.

## Development Approach

- **Testing approach**: Regular (code first, then tests in the same task)
- Complete each task fully before moving to the next.
- Commit boundaries from the ticket:
  1. Tasks 1–2: presence and the checkbox rule.
  2. Tasks 3–4: the blocks and the indicator mark.
  3. Tasks 5–8: the pin, the archive, the pure install flow and its wiring.
  4. Task 9: the Windows OS calls.
  5. Task 11: docs.
- Pure logic stays separate from egui and from OS calls. Every OS call of the install sits behind the one `InstallerOs` trait, with a fake in tests. The Windows implementation is only type-checked (`cargo check --target x86_64-pc-windows-msvc`): nobody on the project can run it.
- No automated run plays audio, opens a device stream, installs anything, asks for elevation, runs the vendor's setup program or runs the fetch script against the network. The fetch script is tested only with `bash -n` and against a local `file://` fixture.
- Shared code has no `cfg(target_os)`. Windows-only code lives in `platform/windows.rs` and the new `platform/windows_installer.rs`, which `platform/mod.rs` declares. Non-Windows fallbacks live in `platform/mod.rs`, so `platform/macos.rs` stays untouched.
- No `unwrap`/`expect` outside tests; `anyhow` in the app.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**
- After each task, run the four commands from `CLAUDE.md` (the fmt check, clippy with zero warnings, `cargo test --workspace` and the Windows `cargo check`) and the stub-pkg-config Linux clippy.

## Implementation Steps

### Task 1: Presence of the virtual device

**Files:**
- Modify: `crates/engine/src/cpal_sink.rs`, `crates/engine/src/engine.rs`, `crates/engine/src/lib.rs`
- Modify: `crates/app/src/config.rs`, `crates/app/src/app.rs`, `crates/app/src/platform/mod.rs`, `crates/app/src/platform/linux.rs` (one function), and the module list in `crates/app/src/main.rs` (or `lib.rs`)
- Create: `crates/app/src/presence.rs`

- [x] Engine: add `find_mic_sink(pattern, prefer) -> Result<Option<String>, BuildError>` and re-export it from `lib.rs`.
  - It runs the mic sink factory's `resolve()` (the same output-only `best_match` with the same preference) and returns the device's `device_name`. It reads no config and opens no stream.
  - The pure mapping `found(result)` turns `DeviceNotFound` into `Ok(None)` and keeps other errors. It is unit-tested.
  - It does not touch the capture.
- [x] Config: `MicConfig` gains `device_explicit: bool`. It is true when the file sets a non-blank `virtual_device`, even one that spells the platform default.
  - The new `DeviceTarget { pattern, prefer, explicit }` (`MicConfig::target()`) is what presence, the block choice and the install intent compare.
- [x] Platform: add `platform::detects_virtual_device() -> bool`. It is false on Linux, where the app creates its own device, and true on macOS and Windows.
  - The `true` default for non-Linux targets lives in `platform/mod.rs`, so `macos.rs` is not touched.
- [x] `presence.rs`, the pure part:
  - `Presence { Present, Absent, Unknown }`.
  - `PresenceTracker`:
    - `new(applies)`: when `applies` is false, `state()` is always `Present` and the tracker never requests.
    - `set_target(target)`: bumps a generation and sets the state to `Unknown`.
    - `poll(now) -> Option<PresenceRequest { id, generation, target }>`: at most one request in flight. A request is due every `PRESENCE_INTERVAL` (2 s), or every 1 s while `set_fast(true)` holds (during an install's device wait).
    - `finished(id, generation, result, now)`: drops a result for an older generation or id. `Ok(Some)` means `Present`, `Ok(None)` `Absent`, and `Err` `Unknown`.
    - A request in flight for longer than `PRESENCE_STALE` (5 s) turns the state to `Unknown`, so a hung query never keeps a stale `Absent` that refuses the toggle.
    - `next_due(now)` gives the loop's deadline.
- [x] `presence.rs`, the worker: `PresenceWorker::spawn(query, deliver)` is one long-lived thread, modelled on `ProbeWorker`. It answers requests in order, is never joined, and stops when it is dropped. `query` is injected; production passes `babound_engine::find_mic_sink`.
- [x] Shell wiring (`app.rs`):
  - Add `UserEvent::Presence(PresenceResult)`.
  - The `Shell` owns the tracker and the worker. It starts the tracker with `platform::detects_virtual_device()` and sets the tracker's target from the committed config at start, after every edit and after every reload.
  - `about_to_wait` polls the tracker every time, whether the mic is on or off and the window shown or hidden, and adds `next_due` to the `earliest` deadline.
  - A change of the presence state repaints the window and refreshes the tray.
- [x] Tests:
  - The three states and the `found` mapping.
  - On Linux (`applies` false) the state is always `Present` and the tracker never requests.
  - After a target change, a result for the old generation is discarded.
  - An explicit pattern equal to the default gives `explicit = true`.
  - A request in flight past `PRESENCE_STALE` gives `Unknown`.
  - Both transitions (the device appears, the device disappears) show within 5 s with a fake clock and a fake answering worker, in all four combinations of mic on or off and window shown or hidden. These tests drive the same pure deadline functions the loop uses (`mic_poll`, the tracker's `next_due`, the report's due time while shown, `earliest`) and assert that the computed wake-up is never later than the presence due time.
- [x] Run the project test suite; it must pass before Task 2.

### Task 2: The "Mic to call" rule

**Files:**
- Modify: `crates/app/src/presence.rs`, `crates/app/src/actions.rs`, `crates/app/src/tray.rs`, `crates/app/src/app.rs`, `crates/app/src/window/view.rs`, `crates/app/src/window/model.rs`

- [x] Add the pure `mic_toggle(enabled, presence) -> MicToggle { allowed, refusal: Option<&'static str> }`.
  - Turning off is always allowed.
  - Turning on is refused only while `Absent`, with a short reason ("No virtual mic device: install it first").
  - `Unknown` allows it.
- [x] Tray:
  - `TrayModel::new` takes the `MicToggle`.
  - While turning on is refused, the item reads `"Mic to call: off (no virtual device)"` and is disabled.
  - The entry shape does not change, so `same_shape` still updates the item in place.
- [x] Shell:
  - `Shell::toggle_mic` checks the rule before `Controller::toggle_mic`, so a stale tray click is refused and logged.
  - `Host::edit` refuses `SetMicEnabled(true)` while `Absent` with an error, which the view's message line shows.
- [x] View:
  - `WindowHost` gains `presence()`.
  - The checkbox stays enabled while it is ticked, so it can always be unticked.
  - While it is unticked and the state is `Absent`, it is disabled, with the reason as `on_disabled_hover_text`.
  - It becomes available in the first frame after the state turns `Present`.
  - A config with `enabled = true` and no device shows the box ticked, and the mic path keeps waiting as today.
- [x] Tests:
  - The `mic_toggle` table.
  - The tray model's item text and enabled state for each case.
  - Headless view tests with the fake host:
    - off→on is refused only while absent;
    - on→off works while absent;
    - with `enabled = true` and no device, the box is ticked and can be unticked;
    - the box is available at once after the state changes.
- [x] Run the project test suite; it must pass before Task 3.

### Task 3: The indicator dot as a shape, and the font coverage test

**Files:**
- Modify: `crates/app/src/window/view.rs`

- [x] Paint the chip's status dot as a filled circle in the indicator color, drawn through the painter in space reserved at the left of the chip.
  - The chip keeps one clickable response that behaves like `selectable_label`: the same selected look, the same hover text, and `Intent::ToggleReport` on click.
  - The chip text comes from a pure `chip_text(&Indicator)` and contains no "●".
- [x] Add a headless test that checks glyph coverage with the fonts `setup_context` leaves installed (the fonts the app ships).
  - It checks every fixed UI string against the font family it is rendered with: the title, "Mic to call", the gear, `WAYLAND_NOTICE`, `REFUSED_TEXT`, the settings labels, `chip_text` for every `IndicatorState`, the hotkey labels in both `HotkeyStyle`s (the symbols `⌃⌥⇧⌘` and the text style), and the new block and install texts added in Tasks 4 and 8.
  - The strings are listed in one test-only table of `(text, family)`.
  - This task fixes any string the test finds uncovered, by rendering it with a family that has the glyph or by a text fallback.
  - The test fails if "●" returns to the chip's text.
- [x] Run the project test suite; it must pass before Task 4.

### Task 4: The missing-device block (every OS) and the Windows texts

**Files:**
- Create: `crates/app/src/window/device_block.rs`
- Modify: `crates/app/src/window/view.rs`, `crates/app/src/window/mod.rs`, `crates/app/src/platform/mod.rs`, `crates/app/src/platform/windows.rs`

- [x] Platform: add `platform::virtual_device_setup() -> DeviceSetup`.
  - `DeviceSetup` is `Hint(&'static str)` or `VbCable`.
  - Windows returns `VbCable`. The non-Windows fallback in `platform/mod.rs` returns `Hint(virtual_mic_hint())`, so macOS shows whatever its hint says at merge time.
  - Add `platform::one_click_install_supported() -> bool`. On Windows it is true when the native machine is x64 (through `IsWow64Process2`); elsewhere it is false.
  - Done here already: the `IsWow64Process2` call and the `Win32_System_SystemInformation` feature it needs.
- [x] `device_block.rs`, the pure block model:
  - `block(target, presence, setup, offer, install) -> Option<BlockView>`.
  - The block is shown while `Absent`, or while an install from Task 7 is in progress or needs a restart. It is never shown while `Unknown` unless an install is running.
  - An explicit target gives the custom block: it names the pattern, says that no output device with that name was found, and has no button.
  - Otherwise it gives the platform block. Every variant starts with plain words on what is missing and why: "Mic to call needs a virtual audio cable: the app plays into it, and the call app records from it as its microphone."
  - The Windows variant:
    - names VB-CABLE by VB-Audio, says it is donationware and links to `www.vb-cable.com`;
    - says that Windows will ask for administrator approval and that a restart of Windows may be needed;
    - says that installing turns "Mic to call" on when it is done (with the button; with the link it says "Mic to call" can be turned on once VB-CABLE is installed, since a manual install enables nothing).
  - The offer is `Offer::Button` ("Install VB-CABLE") when a pack is embedded and `one_click_install_supported()` is true, otherwise `Offer::Link` to the vendor page. The pack check comes from Task 5; until then it reads "none".
- [x] View:
  - Draw the block in the central panel, above both the list and the settings page (not in the report panel), in a visible frame with the warning color.
  - The link opens through `opener`. `WindowHost` gains `open_url`.
- [x] Windows texts (requirement 19), in `platform/windows.rs` only:
  - `virtual_mic_hint`, `virtual_mic_not_found` and `virtual_device_missing_hint` now say that VB-CABLE can be installed from the Sound-Babound window (or from www.vb-cable.com).
  - `mic-check` stays a pure report and never installs.
  - The macOS and Linux texts do not change.
- [x] Tests:
  - `block` for each variant: hidden while present, hidden while unknown, the custom block for an explicit pattern equal to the default, the macOS-style hint, Windows with the button, and Windows with the link (no pack, or not x64).
  - Headless view tests: each variant is drawn, and the link button calls `open_url`.
  - The block texts join the coverage table.
  - The Windows text tests in `platform/windows.rs` are updated. They run only on Windows and are only type-checked here.
- [x] Run the project test suite; it must pass before Task 5.

### Task 5: The pinned VB-CABLE release, the build-time embed, and the scripts

**Files:**
- Create: `crates/app/vbcable-release.toml`, `crates/app/src/install/mod.rs`, `crates/app/src/install/pin.rs`, `crates/app/build.rs`, `scripts/fetch-vbcable.sh`, `scripts/fetch-vbcable.ps1`, `scripts/build-windows.ps1`
- Modify: `crates/app/Cargo.toml`, `Cargo.toml`, `.gitignore`

- [x] The pin file `crates/app/vbcable-release.toml` (flat `key = "value"` lines), with the values the owner confirmed against a real download:
  - `url = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip"`
  - `file = "VBCABLE_Driver_Pack46.zip"`
  - `version = "46"`
  - `length = "1324680"`
  - `sha256 = "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90"`
  - `setup_x64 = "VBCABLE_Setup_x64.exe"`
  - `install_args = "-i -h"`, with a comment in the file marking it unconfirmed until a human checks it on Windows.
- [x] `install/pin.rs`, a pure module that both the crate and `build.rs` include through `#[path]`:
  - It parses the pin file. Every key is required, `length` must be a decimal number and `sha256` 64 hex digits; a malformed pin is a parse error, which fails the build.
  - `check(bytes: Option<&[u8]>, pin) -> PackCheck { Embedded, Missing, Mismatch(reason) }` verifies the exact length and the SHA-256 (`sha2`).
  - Done as: since `sha2` is only a build- and dev-dependency, `check` and `PackCheck` are compiled under `cfg(any(test, not(babound_app)))`; `build.rs` sets `babound_app` for the app crate (declared in the app's `[lints.rust]` check-cfg), so they exist in `build.rs` and in the app's tests, never in the shipped binary. `install::release_pin()` parses the checked-in pin for the runner (Task 7).
- [x] `build.rs`:
  - Only for the target `x86_64-pc-windows-msvc` (read from `CARGO_CFG_TARGET_*`) does it look for `crates/app/vendor/vbcable/<file>`.
  - A verified file is copied to `OUT_DIR`, and a generated `pack.rs` holds `Some(include_bytes!(...))`. A missing file generates `None` and prints one `cargo:warning` note. A file that does not match fails the build.
  - It never touches the network.
  - `SOUND_BABOUND_REQUIRE_VBCABLE=1` turns a missing file into a build failure.
  - `rerun-if-changed` covers the pin file and the vendor file, and `rerun-if-env-changed` covers the variable.
  - Every other target gets `None`.
  - `install::embedded_pack() -> Option<&'static [u8]>` reads the generated file, and the block's offer uses it.
- [x] `.gitignore` adds `crates/app/vendor/`.
- [x] `scripts/fetch-vbcable.sh`:
  - It reads the pin and downloads the pinned URL over HTTPS with `curl` into `crates/app/vendor/vbcable/`. It writes to a temp file and renames it only after the check passes.
  - It verifies the length and the SHA-256 (`shasum -a 256` or `sha256sum`).
  - It exits 0 without downloading when a verified copy is already there, and fails loudly on a mismatch.
  - Done as: an existing copy that does not match is not replaced; the script fails and asks for it to be deleted. The pin's URL must be HTTPS; `VBCABLE_URL` may be HTTPS or `file://`.
  - Tests can override the pin path, the destination and the URL through the environment (`file://` URLs only in tests).
- [x] `scripts/fetch-vbcable.ps1` does the same on a Windows build host, with `Invoke-WebRequest` and `Get-FileHash`.
- [x] `scripts/build-windows.ps1` runs the fetch, then `cargo build --release -p sound-babound` with `SOUND_BABOUND_REQUIRE_VBCABLE=1`, so a shipped Windows build always has the pack.
- [x] Tests:
  - `pin.rs` with fixture bytes:
    - a matching file embeds;
    - a wrong length and a wrong hash are refused;
    - a missing file gives `Missing`;
    - the checked-in pin file parses to the values above (url, file, version 46, length 1324680, the SHA-256, `VBCABLE_Setup_x64.exe`, `-i -h`).
  - A `#[cfg(unix)]` test runs `bash -n` on the fetch script, then runs it against a local fixture (with a test pin for the fixture's length and hash) through `file://` overrides:
    - a matching fixture is installed;
    - a second run downloads nothing;
    - a mismatching fixture fails and leaves no file.

    It never contacts the vendor.
- [x] Run the project test suite; it must pass before Task 6.

### Task 6: Archive extraction and verification over the OS interface

**Files:**
- Create: `crates/app/src/install/archive.rs`
- Modify: `crates/app/src/install/mod.rs`

- [x] `install/mod.rs` defines the one small OS interface, `InstallerOs: Send`:
  - `lock_machine() -> Result<Option<Box<dyn Send>>>`: `None` when another install holds the lock.
  - `work_root() -> Result<PathBuf>`.
  - `create_private_dir(path)`: fails if the directory exists.
  - `write_new(path, bytes)`.
  - `open_locked(path) -> Result<Box<dyn LockedFile>>`: a read handle that denies writing and deleting to others.
  - `lock_dir(path) -> Result<Box<dyn Send>>`: denies deleting or renaming the directory.
  - `launch_elevated(exe, args, dir) -> Result<Box<dyn RunningInstaller>, LaunchError { Cancelled, Other(String) }>`.
  - `remove_dir(path) -> RemoveOutcome { Removed, InUse, Failed(String) }`.
  - `LockedFile: Read + Seek + Send`.
  - `RunningInstaller::wait(self) -> Result<u32>`.
  - Tests get a fake backed by a `TempDir`. It has an injectable launch outcome, exit code and in-use directories, plus a hook that changes a file between extraction and locking.
- [x] The module docs of `install/mod.rs` explain why there is no Authenticode check: the pack is embedded at build time and pinned by exact length and SHA-256, and at install time every extracted file is compared byte for byte with the embedded pack through the locked handles, so what runs elevated is exactly the pinned vendor file and a signer check would add nothing.
- [x] The module docs of `install/mod.rs` state two known limits of the locking:
  - Nobody has verified that the vendor's setup can open its companion files while we hold them. Our handles share read only, so a file the setup opens without `FILE_SHARE_READ`, or with write access, fails with a sharing violation. The Windows manual checklist confirms this on the real pack.
  - When the user quits the app during `Installing`, our handles close with the process while the elevated setup may still read those files. For the rest of that install the files are no longer protected against a swap.
  - The locking itself is not weakened for either limit.
- [x] `archive.rs`, extraction: `extract(os, pack, dir, limits) -> Result<Vec<Entry>>` extracts the whole pack.
  - Limits: at most `MAX_ENTRIES` = 128 entries (pack 46 has 31 files), and at most `MAX_EXPANDED` = 16 MiB (16 777 216 bytes) expanded in total (pack 46 expands to 3 475 230 bytes, so about 4.8× headroom). The size limit counts the bytes actually read, through a bounded reader, not the declared sizes.
  - It rejects: absolute names, drive or UNC prefixes, `..` components, `:` (alternate data streams), trailing dots or spaces, non-UTF-8 names, link entries (a symlink mode in the external attributes), and names that collide case-insensitively after the separators are normalized.
  - Directory entries are created inside `dir`.
  - Done as: it also rejects `.` and empty components, characters Windows forbids (`<>"|?*` and control characters), DOS device names (`CON`, `NUL`, `COM1`…) and the DOS reparse-point attribute; implied parent directories are created and listed too. `zip` uses `deflate-flate2`, and a direct `flate2` dependency with `rust_backend` picks the pure-Rust backend (flate2 and miniz_oxide were already in the tree through tray-icon).
- [x] `archive.rs`, verification: `lock_and_verify(os, pack, dir, entries, setup_name)`.
  - It locks the directory and opens every extracted file with `open_locked`, keeping all the handles in the returned `Verified` value.
  - Through those same handles it checks that:
    - each file is byte-identical to its pack entry (seek to 0, compare in full);
    - the setup program `setup_x64` exists.
  - So a swapped file is either refused here or cannot be changed afterwards.
- [x] Tests with small fixture zips built in the test with the `zip` crate:
  - A path escaping the directory, an absolute path, a link entry, colliding names (`a.inf` / `A.INF`), an over-size entry and an archive with too many entries are each rejected.
  - A companion file changed between extraction and locking is detected.
  - A missing setup program is refused.
  - A clean pack extracts and verifies.
- [x] Run the project test suite; it must pass before Task 7.

### Task 7: The pure install flow and its runner

**Files:**
- Create: `crates/app/src/install/flow.rs`, `crates/app/src/install/runner.rs`
- Modify: `crates/app/src/install/mod.rs`

- [x] `runner.rs`: `run_attempt(os, pack, pin, attempt, send)` runs one attempt on its own thread and reports `InstallEvent { attempt, step }`:
  1. Take the machine lock. `None` sends `Busy`.
  2. Remove leftover attempt directories under `work_root`. An `InUse` one sends `Busy`.
  3. Create a fresh private directory with a random name, then extract, lock and verify. Any failure removes the directory, sends `Failed(reason)` and launches nothing.
  4. Send `AwaitingApproval`, then call `launch_elevated(setup_x64, install_args, dir)`. `Cancelled` sends `Cancelled`; any other error sends `Failed`. Both clean up.
  5. Once the setup is launched, send `Installing`, wait for it, and send `Exited(code)`.
  6. Drop the handles, remove the directory, release the lock, and send `Finished`.

  `AwaitingApproval` is sent before the blocking elevation call, which returns once the UAC prompt is answered. `cleanup_leftovers(os)` runs once at startup on its own thread and reports `Busy` for a directory that is still in use (an installer left running when the app quit).

  Done as: `Step { Busy, Failed, AwaitingApproval, Cancelled, Installing, Exited, Finished }`; every attempt ends with exactly one of `Busy`, `Failed`, `Cancelled` or `Finished` (`Step::ends_attempt`). `run_attempt` spawns a detached thread over the inline `attempt` (which the tests call) and returns the spawn's `io::Result`, so the shell reports a failed spawn as `Failed`. Attempt directories are named `attempt-<64 random bits>` (std's randomly keyed hasher); only those are leftovers, and one that fails to be removed for another reason than `InUse` is logged and skipped. `cleanup_leftovers` also takes the machine lock (a busy lock reports `Busy`), reports as attempt `CLEANUP_ATTEMPT` (0) and sends nothing when all is clean. A failed `wait` sends `Failed` after the cleanup.
- [x] `flow.rs`, the pure `InstallFlow` (no threads, a fake clock):
  - States:
    - `Offer { note: None | Failed(reason) | AlreadyRunning }`.
    - `Preparing`, `AwaitingApproval`, `Installing`.
    - `WaitingForDevice { until }`: `DEVICE_WAIT`, 30 s after a zero exit code.
    - `Installed { enable: Option<Result<(), String>> }`.
    - `RestartNeeded` (the pack's own readme says a reboot finalizes the install).
  - `start(now, target, mic_enabled) -> Option<Effect::Run(attempt)>`. While an attempt runs it is refused with `AlreadyRunning`, so a second click does nothing. It records the auto-enable intent `{ attempt, target }`.
  - `event(InstallEvent, now)` ignores events from older attempts:
    - `Cancelled` returns to the plain offer.
    - A non-zero exit gives `Offer { Failed("VB-CABLE setup exited with code N") }` and drops the intent.
    - A zero exit moves to `WaitingForDevice`.
  - The vendor's exit codes are unknown, so presence stays the source of truth after the setup exits:
    - If the device turns `Present` after a non-zero exit, the failure note is cleared (back to `Offer { None }`) and the block goes away as usual, because it is shown only while `Absent`.
    - That case returns no `EnableMic` and no `ArmNote`: it is treated like a device that appeared on its own.
    - If the device later turns `Absent` again, the plain offer shows without the old failure.
  - `presence(Presence, now)`: `Present` while waiting moves to `Installed`. It returns `Effect::EnableMic` when the intent still matches and the mic is off, plus `Effect::ArmNote`.
  - `tick(now)`: once `until` has passed, the flow moves to `RestartNeeded`.
  - `config_changed(target, enabled)` withdraws the intent on a target change or an on→off change. The intent never outlives the process.
  - `enable_result(Result)` records a failed save separately from the install result.
  - `fast_presence()` says when the tracker should poll every 1 s.
  - `next_due(now)` gives the loop's deadline.
  - Done as: `start(target, mic_enabled)`, `presence(Presence)` and `next_due()` take no clock (they need none); `event` and `presence` return `Vec<Effect>`. `attempt_running()` (the runner has not ended, or the device wait runs) is what refuses `start` and disables the button. A zero exit while the device is already `Present` counts as found at once; a `Present` in `RestartNeeded` still counts as installed; `Absent` after `Installed` goes back to the plain offer. `fast_presence()` holds while `Installing` and `WaitingForDevice`.
- [x] Tests (a fake OS, a fake clock, the runner run inline):
  - The happy path to `Installed` with `EnableMic`.
  - Every pre-launch failure (lock busy, leftover in use, extraction, verification, missing setup program) asserts zero launch calls and a removed directory.
  - A dismissed UAC prompt returns to the plain offer.
  - Exit codes zero and non-zero.
  - A non-zero exit followed by `Present`: no block, no failure note, no `EnableMic`, no `ArmNote`. A later `Absent` shows the plain offer without the old failure.
  - The device is found, and the device is not found within `DEVICE_WAIT` (→ `RestartNeeded`).
  - A second `start` while an attempt runs.
  - Quitting during an install: the runner thread is left waiting, and the lock drops with the fake process. On the next start, `cleanup_leftovers` reports `AlreadyRunning` for a directory in use, and removes the directory once it is free.
  - The intent:
    - kept;
    - withdrawn by an off action;
    - withdrawn by a target change;
    - no `EnableMic` when the mic is already on;
    - a failed enable is recorded while the install still reads installed.
- [x] Run the project test suite; it must pass before Task 8.

### Task 8: Wire the install flow and the post-install note into the shell and the window

**Files:**
- Create: `crates/app/src/install/note.rs`
- Modify: `crates/app/src/app.rs`, `crates/app/src/paths.rs`, `crates/app/src/window/view.rs`, `crates/app/src/window/device_block.rs`, `crates/app/src/platform/mod.rs`

- [x] `note.rs`: the persisted note state `NoteState { None, Pending, Dismissed }`. It is kept in a small `ui-state` file next to the config (`paths::ui_state_file()`), read at start and written atomically (a temp file, then a rename).
  - `ArmNote` writes `Pending`; dismissal writes `Dismissed`.
  - The note shows while the state is `Pending` and the device is `Present`. A device that was already present at startup with no `Pending` state shows nothing.
- [x] Platform: `platform::installer_os() -> Option<Box<dyn InstallerOs>>`. Windows returns the Task 9 implementation (a stub until then); the non-Windows fallback in `mod.rs` returns `None`.
  - Done as: the Windows stub returns `None` until Task 9; an attempt then fails before extracting anything ("the one-click install is not available on this system").
- [x] Shell:
  - Add `UserEvent::Install(InstallEvent)`.
  - The `Shell` owns the `InstallFlow`, so hiding the window cancels nothing and reopening it shows the install's state. It runs `cleanup_leftovers` at start and starts the runner on `start`.
  - It forwards presence changes and committed config changes (edits, tray toggles, reloads) to the flow.
  - It carries out `EnableMic` through `Controller::edit(SetMicEnabled(true))` and reports the result back with `enable_result`.
  - It sets the tracker's fast mode and adds the flow's deadline to `about_to_wait`.
  - The shutdown does not wait for the installer: the runner thread is detached.
  - Done as: `sync_presence_target` became `sync_committed_mic`, which also calls `InstallFlow::config_changed`. Presence changes reach the flow in `presence_changed`; `about_to_wait` runs `tick_install` and adds `next_due`. After `EnableMic` the shell marks the view stale and `App::sync_view` refreshes the model. The pure texts (`install_lines`, `activity`, `PostInstallNote`, `NOTE_TEXT`, `enable_failed_text`) live in `device_block.rs`; `InstallFlow::view()` gives the `InstallView` (state plus whether an attempt runs).
- [x] View: `WindowHost` gains `install_state()`, `start_install()`, `note()` and `dismiss_note()`.
  - The block shows the install states:
    - preparing;
    - "waiting for Windows approval", with a note that Windows may also ask whether to install the device software;
    - installing;
    - finishing;
    - restart needed;
    - the failure reason above the offer;
    - "an installation is already running".
  - The button is disabled while an attempt runs.
  - Once the device is present, the note says "VB-CABLE is installed. In your call app, choose \"CABLE Output\" as the microphone." and has a Dismiss button. A failed auto-enable shows as its own line under it.
- [x] Tests:
  - `note.rs`: the state persists across a reload, dismissal is remembered, and no note shows without `Pending`.
  - Headless view tests with the fake host:
    - every install state is drawn;
    - the button calls `start_install` and is disabled while an attempt runs;
    - Dismiss calls `dismiss_note`, and the note is gone in the next frame;
    - a failed enable is shown separately.
  - The new texts join the coverage table.
- [x] Run the project test suite; it must pass before Task 9.

### Task 9: The Windows OS calls (type-checked only)

**Files:**
- Create: `crates/app/src/platform/windows_installer.rs`
- Modify: `crates/app/src/platform/mod.rs`, `crates/app/src/platform/windows.rs`, `crates/app/Cargo.toml`

- [x] Implement `InstallerOs` for Windows:
  - `lock_machine`: a named mutex `Global\SoundBabound-VBCable-Install` (`CreateMutexW`). `ERROR_ALREADY_EXISTS`, or `ERROR_ACCESS_DENIED` (the mutex belongs to another user's session), means busy. The handle lives in the guard.
  - `work_root`: `%LOCALAPPDATA%\sound-babound\vbcable-install`.
  - `create_private_dir`: `CreateDirectoryW`, which fails if the directory exists. The directory inherits the per-user ACL of the local app data folder.
  - `write_new`: `CREATE_NEW`.
  - `open_locked`: `CreateFileW(GENERIC_READ, FILE_SHARE_READ)`, so others cannot write or delete the file.
  - `lock_dir`: `FILE_FLAG_BACKUP_SEMANTICS` without `FILE_SHARE_DELETE`.
  - `launch_elevated`: `ShellExecuteExW` with the `runas` verb, `SEE_MASK_NOCLOSEPROCESS`, the extraction directory as the working directory, and the pinned arguments. `ERROR_CANCELLED` (1223) means `Cancelled`.
  - `wait`: `WaitForSingleObject`, then `GetExitCodeProcess`.
  - `remove_dir`: a sharing violation or access denied on the setup program means `InUse`.
  - Done as: the file calls go through `std::fs` with `OpenOptionsExt` (`share_mode`, `custom_flags`), which are the same `CreateDirectoryW`/`CreateFileW` calls. `open_locked` and `lock_dir` add `FILE_FLAG_OPEN_REPARSE_POINT` (a link reads as no data, and `lock_dir` refuses anything but a plain directory). `work_root` creates nothing (the startup cleanup stays side-effect free); `create_private_dir` creates the missing work root first. `launch_elevated` enters a COM apartment for `ShellExecuteExW` (`SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC`). `remove_dir` first opens every top-level `.exe` with no sharing: a sharing violation or access denied there means `InUse` and nothing is deleted, so a setup still running never loses its companion files; the same codes from the removal itself also mean `InUse`.
- [x] `one_click_install_supported` through `IsWow64Process2`: the native machine must be `IMAGE_FILE_MACHINE_AMD64`. (Already in `platform/windows.rs` since Task 4.)
- [x] Add the `windows` features listed in Context. (`Win32_UI_Shell`, plus `Win32_System_Registry`, which `SHELLEXECUTEINFOW` needs, and `Win32_System_Com`.)
- [x] `platform/mod.rs` declares the module under `cfg(target_os = "windows")`. This code is type-checked only, because no Windows machine is available. The human checklist below covers its runtime behavior.
- [x] Tests: only pure helpers, for example building wide strings and arguments. Everything else is covered by the fakes in Tasks 6–7. (Done as: the decisions on Win32 codes live in `platform/mod.rs` under `cfg(any(target_os = "windows", test))`, tested on every OS: `win32_code_of`, `install_lock_busy`, `launch_error`, `file_in_use`, `is_program`, `nul_terminated`, `install_work_root`, `INSTALL_MUTEX`; a Windows-only test checks the plain codes against the `windows` crate's.)
- [x] Run `cargo check --workspace --target x86_64-pc-windows-msvc` and the project test suite; they must pass before Task 10.

### Task 10: Verify acceptance criteria

- [x] Run `cargo fmt --all -- --check`.
- [x] Run `cargo clippy --workspace --all-targets` with zero warnings.
- [x] Run `cargo test --workspace`.
- [x] Run `cargo check --workspace --target x86_64-pc-windows-msvc`.
- [x] Run the stub-pkg-config `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`.
- [x] Check that every requirement (1–21) maps to a test or to an item in the human checklist. (1: `presence.rs` tests, the engine's `found` test, `hotkeys.rs` explicit-pattern tests; 2: `app.rs` `presence_changes_show_within_five_seconds_whatever_the_mic_and_window`; 3: `where_it_does_not_apply_the_device_is_present_and_never_asked`; 4–6: the `mic_toggle` table, `tray.rs` `the_mic_toggle_item_follows_the_rule`, the view's checkbox tests; 7–9: `device_block.rs` and the view's block tests; 10: `note.rs` and the view's note tests; 11, 13: `the_windows_block_with_the_button`/`_link`, `the_offer_needs_a_pack_and_an_x64_machine`; 12: `pin.rs`, the fetch script tests, `only_a_windows_x64_build_can_embed_the_pack`; 14–16: `archive.rs` and `runner.rs` tests (the signer check is replaced by the byte-for-byte check, as the plan records), `every_install_state_is_drawn_in_the_block`; 17: the flow's second-click and busy tests, `quitting_during_an_install_leaves_the_runner_waiting`, the new view test, the other-session case in the Windows checklist; 18: the flow's intent tests; 19: the Windows-only text tests (type-checked) and the Windows checklist; 20–21: `the_chip_paints_its_dot_as_a_circle_in_the_indicator_color`, `every_indicator_state_has_a_chip_text_without_a_glyph_dot`, `the_shipped_fonts_cover_every_fixed_ui_string`.)
- [x] Review the tests added in Tasks 1–9 against the ticket's Testing section, item by item, and add any test that is missing. (Added: `window::view` `hiding_and_reopening_during_an_install_shows_its_state`, for hide and reopen; every other item already had its tests.) The items are:
  - the install flow cases (happy path; pre-launch failures with zero launches and a cleaned directory; UAC dismissed; exit codes; device found and not found; a second start; hide and reopen; quit and the cleanup on the next start; the intent kept, withdrawn by an off action, withdrawn by a target change; a failed save);
  - the pin check with fixture bytes;
  - the fetch script under `bash -n` and against a local fixture;
  - the archive fixtures;
  - presence (the three states, both transitions in the four combinations, an obsolete result discarded, an explicit pattern equal to the default);
  - the view (the checkbox, the tray item, each block variant, every install state, the note and its persistence);
  - the font coverage test.

### Task 11: Update documentation

- [x] `CLAUDE.md` (keep edits to the macOS text minimal):
  - Describe the new modules (`presence.rs`, `window/device_block.rs`, `install/*`, `platform/windows_installer.rs`, `build.rs`).
  - Say why there is no signature check: the pack is pinned by length and SHA-256 at build time, and every extracted file is compared byte for byte with it through the locked handles.
  - State the two locking limits from the `install/mod.rs` docs: the setup's sharing compatibility with our read-only-sharing handles is unverified, and when the app quits during an install the handles close while the elevated setup may still read the files.
  - Add `windows_installer.rs` to the platform code list.
  - List the new dependencies (`zip`, `sha2` as a build and dev dependency, the `windows` features).
  - Describe the pin file, the fetch and Windows build scripts, and `SOUND_BABOUND_REQUIRE_VBCABLE`.
  - Extend "No real audio from agents": no installs, no elevation, no vendor setup, and no fetch against the network.
- [x] `README.md`:
  - The Windows flow: install VB-CABLE from the window, then choose "CABLE Output" in the call app.
  - The license notice: VB-CABLE is a VB-Audio product, donationware, from www.vb-cable.com; only the base VB-CABLE is bundled; distribution in a professional environment needs purchased licenses. Record both vendor statements: the licensing web page (https://vb-audio.com/Services/licensing.htm) allows embedding the pack in another application's installer and deploying it silently under the donationware conditions, while the `readme.txt` inside the pack says that integrating it into another installation procedure needs the author's agreement.
  - Building for Windows: run `scripts/fetch-vbcable.ps1` (or `.sh`), then `scripts/build-windows.ps1`.
  - Updating VB-CABLE: change the pin and rebuild.

## Post-Completion

These steps need a human and real hardware; they are not agent tasks.

### Human preparation

- On a Windows machine, confirm that `VBCABLE_Setup_x64.exe -i -h` installs without the vendor's own window, and record the setup program's exit codes for success and failure. Update `install_args` in the pin file (and remove its "unconfirmed" comment) once checked.
- Before a public release, keep a dated copy of https://vb-audio.com/Services/licensing.htm, or get the author's written confirmation, because the pack's `readme.txt` asks for the author's agreement for integration into another installation procedure.

### Manual checklist on Windows 10 or 11 x64 without VB-CABLE

Build with `scripts/build-windows.ps1` first.

- The block and the disabled checkbox (with its tooltip) appear, and the tray item is disabled with its reason.
- One click and one UAC approval install the driver (Windows may show its own device-software prompt).
- Whether `-i -h` suppresses the setup's final "finished" dialog that the pack's `readme.txt` describes; if it does not, record what the dialog says and whether the setup waits for it before exiting.
- The install succeeds while the app holds the extracted files with read-only sharing. If it fails with a sharing violation, record the vendor's error text and exit code, the relevant `C:\Windows\INF\setupapi.dev.log` lines, and which file the setup could not open (Process Monitor, filtered on the extraction directory, shows the failed `CreateFile` and its requested access and share mode). Report it so the next step can be decided; do not change the locking locally.
- The device is found and the note appears, or the restart message appears; after a reboot the checkbox is available.
- "CABLE Output" works as the microphone in a call.
- Dismissing UAC returns to the offer.
- A second click during an install does nothing (the button is greyed out), and an install from a second instance in another session reports "an installation is already running".
- Hiding and reopening the window during an install shows its state.
- Quitting during an install leaves the installer to finish, and the next start cleans up.
- The note's dismissal survives a restart.
- With VB-CABLE already installed, nothing new is shown.

### Manual checklist on macOS

- With no virtual device, the block (the platform hint text) and the checkbox rule appear.
- The indicator shows a proper dot.
- An explicit `virtual_device` gives the custom block.
