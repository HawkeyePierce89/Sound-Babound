# A real main window instead of the settings dialog

## Overview

Replace the tray-plus-dialog setup (a tao tray process that spawns an eframe `settings` process) with one application process. One winit event loop owns the tray, the global hotkeys, the engine and one egui main window. Starting the app shows the window. It lists the twelve built-in sounds (Rimshot first), then any other configured entries. Each row has an audition button and a hotkey field. Every edit is written through at once over one typed edit-and-apply path, so there are no Save or Cancel buttons. A single-instance election sends a second launch to the running owner. A "Minimize to tray" setting decides whether closing the window hides it or quits the app.

### Architecture decisions (requirement 8)

- **One process, one loop.** The process started with no arguments owns everything. tao and eframe are removed. A winit 0.30 `EventLoop<UserEvent>` runs on the main thread through an `ApplicationHandler` (`app.rs`). The window is a winit window rendered with egui through `egui-winit`, `egui_glow` and `glutin`/`glutin-winit`, following `egui_glow/examples/pure_glow.rs`. With eframe, `run_native` would own the loop and could neither keep running with no window nor destroy the root window and create it again. The `settings` subcommand and `settings_process.rs` are deleted. The only helper processes are the audition children (`play --output-only`), which take no part in the election.
- **Hiding destroys the window on every platform.** The window, its GL surface and its context are dropped. The `egui::Context`, the view state and the loop stay. Open creates a new window. So native Wayland needs no special hide path (`set_visible` does nothing there), and one code path serves every OS.
- **Linux tray.** The tray moves to a dedicated GTK thread (in `platform/linux.rs`), which runs `gtk::init`, builds the `TrayIcon` and runs `gtk::main`. It keeps dispatching tray events while the winit loop has no window. The main loop sends it a plain-data `TrayModel` through `glib::MainContext::default().invoke`, which the thread applies to its menu. Menu clicks reach the loop through `MenuEvent::set_event_handler` and the `EventLoopProxy`. On macOS and Windows the tray lives on the main thread, is created once the loop has started, and gets the same `TrayModel`.
- **macOS Dock and Cmd+Tab.** The one process owns the single Dock and Cmd+Tab entry. The bundle keeps `LSUIElement` (the plist test stays). For the bare executable, the winit loop is built with `ActivationPolicy::Accessory`, so both kinds of launch start as agents. While a window exists, the app switches to `Regular` and activates (`activate()` on macOS 14 and later, `activateIgnoringOtherApps` before). On hide it switches back to `Accessory`. Dock clicks and bundle relaunches arrive as the `kAEReopenApplication` Apple Event. LaunchServices does not start a second copy of a running bundle. winit 0.30 does not surface that event, so `platform/macos.rs` installs an `NSAppleEventManager` handler that posts `UserEvent::Open`. Cmd+Q from winit's default app menu ends in `ApplicationHandler::exiting`, which runs the same idempotent shutdown.
- **No inter-process window protocol.** The window and the tray share one process. The status, the config revision and the capture suspend/resume are in-process calls and loop events. The only IPC is the single-instance show request.

## Context

- Files involved:
  - `crates/app/src/{main.rs, cli.rs, config.rs, hotkeys.rs, actions.rs, paths.rs, mic_report.rs, virtual_mic.rs, icon.rs}`
  - `crates/app/src/tray_app.rs` (stays the shell through task 11, adapted by every task that changes an API it uses; replaced by `app.rs` in task 12)
  - `crates/app/src/settings_process.rs` (deleted in task 4)
  - `crates/app/src/settings/*` (`mod.rs`, `view.rs` and `save.rs` deleted in task 4; `keys.rs`, `audition.rs` and `form.rs` move to `window/` in task 4; `form.rs` is deleted in task 10)
  - `crates/app/src/platform/{mod,macos,linux,windows}.rs`
  - `crates/app/macos/Info.plist`
  - `crates/app/Cargo.toml`, `Cargo.toml`
  - `README.md`, `CLAUDE.md`
  - New files (app crate): `sound_list.rs`, `config_edit.rs`, `controller.rs`, `hotkey_capture.rs`, `instance.rs`, `lifecycle.rs`, `tray.rs`, `app.rs`, `platform/unix_endpoint.rs`, `window/{mod,model,layout,keys,audition,report,view,painter}.rs`.
- Related patterns: a pure core with injected traits and fakes (`SupervisorCore`, `DeviceHost`, `Auditions<S>`, `HotkeyBackend`); `config::update_config` (lock, read, edit, atomic write); `lock_device` (`File::try_lock` in a user-private directory); `output_within`-style bounded waits; per-OS code only in `platform/{os}.rs`.
- Dependencies:
  - Add `winit 0.30` (`default-features = false`, `rwh_06`, plus `x11` and `wayland` through egui-winit).
  - Add `egui 0.37` (`default_fonts`) and `egui-winit 0.37` (`default-features = false`, `wayland`, `x11`).
  - Add `egui_glow 0.37` (`winit`, `wayland`, `x11`), `glutin 0.32` and `glutin-winit 0.5` (`egl`, `wgl`, `glx`, `x11`, `wayland`), and `glow`.
  - Copy eframe 0.37's feature sets for these crates, so the dependency tree stays what eframe pulls today.
  - Linux: add `gtk 0.18`, the version tray-icon uses. The stub pkg-config already satisfies it, since tao pulled it before.
  - macOS: add `objc2-app-kit` (`NSApplication`, `NSRunningApplication`) and `objc2-foundation` (`NSAppleEventManager`, `NSAppleEventDescriptor`).
  - Windows: add `windows` features `Win32_System_Pipes`, `Win32_Storage_FileSystem`, `Win32_Security`, `Win32_System_Threading`, `Win32_System_RemoteDesktop` and `Win32_UI_WindowsAndMessaging`.
  - Remove `eframe` (task 4, with the old dialog) and `tao` (task 12, with `tray_app.rs`). `rfd` stays; it has no user between tasks 4 and 11, which no gate flags.
  - The engine crate is not touched.

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next. Every task leaves the four `CLAUDE.md` gates clean (fmt, clippy with zero warnings, `cargo test --workspace`, the Windows check), plus the Linux stub cross-check from task 11 on.
- Pure logic first (tasks 1–10), then the egui view (task 11), then the winit shell that wires everything (task 12). Only `window/view.rs` and `window/painter.rs` know egui or glutin. `app.rs` and the platform files know winit.
- **Transition (decision: the old dialog goes early, the old tray stays until task 12).**
  - Task 4 is the first task that would break the old dialog (it replaces `settings/save.rs` and `set_mic_enabled`). So task 4 deletes the old dialog: `settings/mod.rs`, `settings/view.rs`, `settings/save.rs`, `settings_process.rs`, the `settings` subcommand, the tray's "Settings…" item and its launcher plumbing, and the `eframe` dependency. Their tests go with them. `settings/keys.rs`, `settings/audition.rs` and `settings/form.rs` move unchanged to `window/` with their tests.
  - **The app has no window from task 4 until task 12.** The tray, the hotkeys, the engine and the virtual mic keep working throughout.
  - `tray_app.rs` (tao) stays the running shell until task 12 replaces it with `app.rs`. Every task from 3 to 11 that changes an API `tray_app.rs`, `actions.rs`, `cli.rs` or `main.rs` uses lists that file under **Files** and adapts it in the same task, so the old tray keeps compiling and its existing tests (adapted where an API changed) keep passing. Where a new module can already serve the old tray (sound list, controller, instance election, shutdown, tray model), the task wires it into `tray_app.rs` instead of leaving it dead.
- **Dead-code allows.** The app is a binary crate, so an item that nothing reachable from `main` uses is dead code in the non-test build. No task adds `allow(dead_code)` or `allow(unused)` except the ones listed under **Not yet wired** in each task. Each is written as `#[allow(dead_code)] // wired in task 12` on the named item. If an implementer meets another item that is dead only until task 12, they add it to that task's **Not yet wired** list in this plan file with the same comment, and nothing else. Task 12 removes every one of them, and `grep -rn "wired in task 12" crates/` must return nothing.
- **No real audio from agents:** no test or run starts the app, the tray, the engine on a real device or a window, or plays a sound. Instance tests use real sockets and lock files in temp dirs, but never the app binary. Audition tests keep the fake spawner and the test binary with `--list`.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Fix the flaky device lock test

**Files:**
- Modify: `crates/app/src/platform/mod.rs`

- [x] In `the_device_lock_admits_one_owner_at_a_time`, keep the first rejection immediate.
- [x] After `drop(first)`, retry only the re-acquisition, and only while the error is `lock_device`'s contention error (the "another Sound-Babound instance" text). Sleep 10 ms between tries, give up after a 2 s deadline, and report the last error on timeout. Any other error fails at once. Change test code only.
- [x] Run the project test suite. It must pass before task 2.

### Task 2: Rimshot as the default sound, the new template and `minimize_to_tray`

**Files:**
- Modify: `crates/app/src/config.rs`, `crates/app/src/cli.rs`, `crates/app/src/hotkeys.rs`

- [x] Reorder `BUILTIN_SOUNDS`: `demo` first, then `rimshot`, then the rest in their current order. Add `DEFAULT_SOUND` (Rimshot), and make `play` with no argument resolve to it (`play_source`, the clap help, the module docs). `DEMO` stays for existing configs.
- [x] Rewrite `DEFAULT_CONFIG`:
  - the twelve non-demo built-ins in display order, Rimshot with `hotkey = "CmdOrCtrl+Shift+1"`, the others without a hotkey;
  - `stop_all_hotkey` unchanged;
  - a commented `minimize_to_tray = true`;
  - comments that describe the main window instead of "Settings…" and "Add built-in…".
- [x] Add `minimize_to_tray: bool` to `RawConfig` (serde default `true`) and to `ResolvedConfig`.
- [x] Change the credits test to compare `SOURCES.md` and `assets/sounds/*.ogg` with the registry by membership, not by order.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): the field `ResolvedConfig::minimize_to_tray` (read only by the close decision in the shell).
- [x] Tests:
  - the new template resolves without warnings, and only Rimshot has a sound hotkey (`CmdOrCtrl+Shift+1`);
  - Stop all is `CmdOrCtrl+Shift+0`;
  - a missing `minimize_to_tray` means true, and both explicit values parse;
  - `play` with no argument resolves to Rimshot;
  - update the registry tests (demo first, total size, durations).
- [x] Run the project test suite. It must pass before task 3.

### Task 3: The sound list and a board keyed by sound, not by index

**Files:**
- Create: `crates/app/src/sound_list.rs`
- Modify: `crates/app/src/hotkeys.rs`, `crates/app/src/actions.rs`, `crates/app/src/config.rs`, `crates/app/src/main.rs` (declare the module)
- Adapt (old tray): `crates/app/src/tray_app.rs`: build the sound menu from the sound list in display order with `sound-<id>` ids, map hotkey events to `SoundId`, show unplayable entries disabled, keep its existing tests passing on the new types. The old dialog does not use any API this task changes and is left as is.

- [x] Change `hotkeys::resolve` to keep every entry in file order. An entry whose path does not resolve becomes an unplayable entry with its reason and never claims a hotkey. The other entries keep today's precedence: Stop all claims first, then the rest in file order, and an entry that resolves but fails to decode keeps its claim. Each entry records its hotkey outcome: claimed, invalid, or a duplicate of an owner.
- [x] Pure `SoundList::compose(raw, resolved)` (display order):
  - one canonical row per non-demo built-in, in registry order. The first configured entry that resolves to it supplies the hotkey and gain and its file index; a built-in with no entry has none.
  - then every other entry in file order: `builtin:demo` entries, later duplicates of a built-in, user files and unresolvable entries.
  - Canonical rows show the built-in's label and cannot be removed. Other rows keep their stored names.
- [x] Add `SoundId(u64)` from a counter in the board.
  - An edit that adds or removes no entry keeps every id.
  - A removal keeps the ids of the remaining rows and retires the removed one.
  - An added entry gets a new id.
  - A reload allocates fresh ids.
- [x] Rework `ActionMap` and `Soundboard`:
  - `Action::Play(SoundId)`; menu ids `sound-<id>`; the hotkey map to `SoundId`.
  - Unplayable rows are listed with their reason (unknown built-in, missing or undecodable file) and are never dropped.
  - Decoded sounds come from a `DecodeCache` keyed by the resolved source. A rebuild for a metadata edit decodes only new sources; a reload clears the cache.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): the row fields only the window reads (`removable`, the hotkey outcome's duplicate owner) and the id-preserving rebuild entry points for an add and a removal. In the code: `SoundRow::removable`, the `owner` field of `HotkeyOutcome::Duplicate`, `ListChange`, `SoundList::recompose` and `Soundboard::rebuild` (one entry point for a metadata edit, an add and a removal; the controller of task 5 calls it). `SoundList::compose` takes `(resolved, ids)`: every `ResolvedSound` carries its file index, so the raw config is not needed.
- [x] Tests:
  - list composition for: no file; the new template; a file with only the old demo entry (thirteen rows, bytes unchanged); a renamed demo entry; two differently named and differently gained entries for one built-in, matched case-insensitively; an unknown `builtin:` name; a missing file;
  - hotkey precedence: an unknown `builtin:` entry and an undecodable file, each sharing a hotkey with a later playable row;
  - id stability across a metadata edit, a removal and a reload;
  - the decode cache is not re-run for a metadata rebuild;
  - the adapted `tray_app.rs` tests (menu ids and order from the list).
- [x] Run the project test suite. It must pass before task 4.

### Task 4: One typed edit path, and removal of the old dialog

**Files:**
- Create: `crates/app/src/config_edit.rs`, `crates/app/src/window/mod.rs`
- Modify: `crates/app/src/config.rs`
- Move: `settings/keys.rs` → `window/keys.rs`, `settings/audition.rs` → `window/audition.rs`, `settings/form.rs` → `window/form.rs` (unchanged, with their tests)
- Delete (old dialog): `crates/app/src/settings/mod.rs`, `crates/app/src/settings/view.rs`, `crates/app/src/settings/save.rs` (its decor-keeping helpers move to `config_edit.rs`), `crates/app/src/settings_process.rs`
- Adapt (old tray and CLI):
  - `crates/app/src/actions.rs`: `toggle_mic` saves through `edit_config(ConfigEdit::SetMicEnabled)` and takes the new `[mic]` from `Committed` (today's apply-even-on-failure behavior stays until task 5).
  - `crates/app/src/tray_app.rs`: remove the "Settings…" item, the `SettingsLauncher`, `UserEvent::SettingsClosed`, the reload-on-close and `Hotkeys::pause`/`resume` (task 6 brings suspension back through the capture).
  - `crates/app/src/cli.rs`, `crates/app/src/main.rs`: remove the `settings` subcommand and its dispatch; declare `config_edit` and `window`.
  - `crates/app/Cargo.toml`: remove `eframe`.

- [x] Delete the old dialog as listed above. From this task until task 12 the app has no window.
- [x] Pure `ConfigEdit` enum: `SetName`, `SetHotkey(Option<String>)`, `SetStopAllHotkey`, `SetMasterGain`, `SetMinimizeToTray`, `SetMicEnabled`, `AddSound { name, path }` and `RemoveSound`.
- [x] `EntryTarget` names the entry an edit applies to:
  - `Canonical { builtin, expected: Option<(index, RawSound)> }`;
  - `Entry { index, expected: RawSound }`.
  - An edit refuses a target whose current entry differs from `expected`, or whose first matching built-in entry moved (`EditError::TargetChanged`).
- [x] Pure `apply_edit(doc, raw, edit)`. It changes only the intended key of the intended table and keeps `gain`, unknown keys, comments and decor.
  - The first edit of a built-in with no entry appends a table with `name` (the label) and `path` (`builtin:<name>`).
  - Clearing a hotkey removes only the `hotkey` key.
  - Stored names and path spelling are never rewritten.
- [x] `edit_config(path, edit) -> Result<Committed>`: under the existing edit lock, read the file, parse it as a typed `RawConfig` and refuse an invalid file, then parse it as a `DocumentMut`, apply the edit and write atomically. `Committed` carries the new text and the new `RawConfig`. `set_mic_enabled` becomes `ConfigEdit::SetMicEnabled` on this path.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`):
  - the `mod window;` declaration in `main.rs` (moved `keys`, `audition` and `form`, and everything tasks 10 and 11 add there);
  - `ConfigEdit` and `EntryTarget` (only the window constructs the variants other than `SetMicEnabled`);
  - `platform::hotkey_keys` and `HotkeyKeys` (only the view reads them);
  - `mic_report::status_check` (only the report refresher calls it);
  - `hotkeys::hotkey_spec`, if the moved form is then its only user. (It is not: `hotkeys::resolve` still uses it, so it needs no allow.)
  - `Committed::text` (only the controller and the window read it; `toggle_mic` takes only the new `RawConfig`).
  - the per-OS `pub use {linux,macos,windows}::hotkey_keys` re-exports in `platform/mod.rs`: an unused re-export is `unused_imports`, not `dead_code`, so each carries `#[allow(unused_imports)] // wired in task 12`, next to the `#[allow(dead_code)] // wired in task 12` on each `hotkey_keys` and on `HotkeyKeys`.
- [x] Tests (temp config files):
  - the first edit of a built-in without an entry;
  - clearing a hotkey;
  - preservation of comments, `gain` and unknown keys;
  - an edit after a concurrent mic toggle keeps the toggle;
  - a changed target is refused;
  - a file with a wrong field type (e.g. `master_gain = "loud"`) is refused by both the mic toggle and a window edit, bytes unchanged;
  - a failed write leaves the file unchanged;
  - the clap tests: no `settings` subcommand; the moved `window/{keys,audition,form}.rs` tests still pass.
- [x] Run the project test suite. It must pass before task 5.

### Task 5: The controller: committed revisions and applying them

**Files:**
- Create: `crates/app/src/controller.rs`
- Modify: `crates/app/src/actions.rs`, `crates/app/src/main.rs` (declare the module)
- Adapt (old tray): `crates/app/src/tray_app.rs`: `Hotkeys` and the `HotkeyBackend` trait (with its fake) move from `tray_app.rs` into `controller.rs`. The tray holds the `Controller`; its reload and mic toggle go through it, and its `ControlFlow::WaitUntil` also wakes for a pending `GainRetry`. Its existing tests move with `Hotkeys` or are adapted.

- [x] `Controller<A: AudioControl, H: HotkeyBackend>` owns:
  - the config path;
  - `ConfigState::{Ok(revision), Broken { error, path }}`;
  - the board, the decode cache and the `minimize_to_tray` value;
  - a `refused` hotkey set (ids the OS rejected);
  - a `shutting_down` flag.
- [x] Every edit from the window or the tray goes through `Controller::edit`, in order on the loop thread:
  - refused while broken, without a path, or shutting down;
  - on success, bump the revision and apply the diff;
  - on failure, change nothing and return the error for the window.
  - The tray's mic toggle no longer applies a value it failed to save.
- [x] Apply a diff without re-decoding or touching voices:
  - re-register only changed hotkeys, or defer them while suspended (task 6);
  - set the master gain through `GainRetry`, which keeps the latest committed value pending until `set_master_gain` accepts it, is retried on every loop tick, and is superseded by a newer revision;
  - apply mic settings only when `[mic]` changed;
  - rebuild the `TrayModel` (task 9). (Until task 9 the old tray rebuilds its menu after a reload and updates the mic toggle text after a toggle.)
- [x] Reload and broken configs:
  - At start, a file that does not parse gives the fallback board with `Broken`.
  - A failed reload keeps the current board and sets `Broken`.
  - A successful reload restores `Ok`, re-decodes, allocates fresh ids, and reports that drafts, auditions and captures are invalidated.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): `Controller::revision` and `Controller::config_state` (the window's readers), and the invalidation report a reload returns, if the tray does not read it. In the code: `Controller::revision`, `Controller::config_state` and `Controller::minimize_to_tray` (the close decision's reader). The invalidation report (`Invalidated`, a unit struct) needs no allow: the tray's reload receives it. Task 3's allows on `ListChange`, `SoundList::recompose` and `Soundboard::rebuild` are gone, since `Controller::edit` now calls the rebuild.
- [x] Tests (a fake `AudioControl` and the fake `HotkeyBackend`):
  - a failed write leaves the runtime unchanged;
  - a mic toggle that fails to save applies nothing;
  - a rejected master gain is retried and superseded by a newer value;
  - a name edit does not re-decode;
  - a broken file at start and after a reload, then a successful reload restoring editing;
  - edits refused during shutdown;
  - the moved `Hotkeys` tests.
- [x] Run the project test suite. It must pass before task 6.

### Task 6: Hotkey capture, suspension and display

**Files:**
- Create: `crates/app/src/hotkey_capture.rs`
- Modify: `crates/app/src/controller.rs` (suspension, refusals), `crates/app/src/window/keys.rs`, `crates/app/src/platform/{mod,macos,linux,windows}.rs`, `crates/app/src/main.rs` (declare the module)
- Adapt (old tray): `crates/app/src/tray_app.rs`: its global-hotkey forwarding handler stamps each event with the suspension generation, and the loop drops stale events; registration refusals come back from the controller and are logged.

- [x] Pure `HotkeyCapture` state machine: `Idle` → `Requested { id, target }` → `Armed` → end.
  - The owner side unregisters every hotkey and posts `Ack(id)` through the loop. That event is FIFO behind any hotkey event already queued, so a press queued before the ack is dropped.
  - Hotkey events also carry a suspension generation stamped by the forwarding handler. An event older than the latest suspension is dropped.
  - The field arms only on the matching `Ack`.
- [x] A capture ends on set, clear (Escape), cancel (clicking the field again or clicking elsewhere), focus loss, view switch, hide, reload or removal of the target. Each end yields exactly one `Resume` with the latest committed bindings, unless shutting down. Shutdown cancels a pending or armed capture with zero resumes and discards a late ack.
- [x] Track OS refusals: `Hotkeys::register` returns the refused ids. The controller publishes them so a field shows the binding as saved but unavailable.
- [x] Pure `hotkey_label(spec, HotkeyStyle)` in `hotkey_capture.rs`:
  - `Symbols` (macOS): `⌃⌥⇧⌘` order plus the key, e.g. `⌘⇧1`; (as implemented: the stated `⌃⌥⇧⌘` order wins over the example, so Cmd+Shift+1 is `⇧⌘1`, the macOS menu order)
  - `Text` (elsewhere): `Ctrl+Shift+1`; `Cmd` shows as `Win` on Windows and `Super` on Linux, through a platform name.
  - Add `platform::hotkey_style()`.
- [x] Pure joint validation of a draft against Stop all and every other committed binding by parsed hotkey id, in `hotkey_capture.rs`. An invalid committed Stop all is a problem on its own field.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): the `mod hotkey_capture;` declaration in `main.rs` (the state machine, `hotkey_label` and the joint validation; only the window drives them); `platform::hotkey_style` and `HotkeyStyle`; `Controller::suspend`, `Controller::resume` and `Controller::refused` (the window's entry points). As implemented: `Controller::refused` needs no allow, since the old tray logs the refused count at startup and reload. `window/keys.rs` needed no change: the capture consumes its `KeyCapture` as is.
- [x] Tests:
  - arming only after the ack; a stale press suppressed;
  - exactly one resume on every way out while running; zero resumes during shutdown; a late ack discarded;
  - labels in both styles; duplicate detection, including Stop all;
  - the tray's stale-generation filter as a pure helper.
- [x] Run the project test suite. It must pass before task 7.

### Task 7: Single instance

**Files:**
- Create: `crates/app/src/instance.rs`, `crates/app/src/platform/unix_endpoint.rs`
- Modify: `crates/app/src/platform/{mod,macos,linux,windows}.rs`
- Adapt (old tray and entry): `crates/app/src/main.rs` and `crates/app/src/tray_app.rs`: the no-argument path runs `instance::elect` before `ensure_default_config`, the engine and the tray; a second launch sends `Show` and exits. The owner starts the listener with the tao proxy. `UserEvent::Show { token }` is logged at info in the old tray (it has no window until task 12). Quit releases the endpoint and the lock last.

- [x] Pure election `elect(lock, transport, clock, deadline)`, looping until a 20 s deadline. The deadline covers an owner's bounded shutdown (3 s engine plus 10 s device worker).
  - If `try_lock` gets the lock, this process is the owner: remove any stale endpoint, then bind.
  - If the lock is contended, connect and send `Show`. `Ok` means delivered and the launch exits 0. `Quitting`, no endpoint, refused or a timeout mean sleep 50 ms and retry. The owner may still be starting, or quitting and about to release the lock, so the retry can win the election.
  - At the deadline, fail with an error naming the lock.
- [x] Line protocol, pure codec, version-tagged:
  - the owner sends `HELLO 1 <pid>`;
  - the client sends `SHOW <token|->`;
  - the owner replies `OK` or `QUITTING`.
  - Every read and write has a 1 s timeout.
- [x] Owner listener thread:
  - forwards `UserEvent::Show { token }` through the proxy and replies `OK`;
  - replies `QUITTING` once shutdown has started;
  - shutdown removes the endpoint, then releases the lock last.
- [x] Endpoints, user-private and per desktop session:
  - Linux: `$XDG_RUNTIME_DIR/sound-babound/` (or the user's cache dir, never the shared temp dir) with `instance-<display>.lock` and `.sock`, the display from `WAYLAND_DISPLAY` or `DISPLAY`, sanitized.
  - macOS: the cache dir.
  - Unix: the directory is created with mode 0700, and an existing one not owned by the user is refused. `unix_endpoint.rs` (std `UnixListener`/`UnixStream`) is declared under `cfg(unix)` in `platform/mod.rs`.
  - Windows: a lock file in `%LOCALAPPDATA%\sound-babound\` and a named pipe `sound-babound-<user>-<session id>`, created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS` and the default DACL. The client checks that the server process is in its own session, and calls `AllowSetForegroundWindow(owner pid)` before `SHOW`.
- [x] Activation token: `platform::launch_activation_token()` reads `XDG_ACTIVATION_TOKEN` or `DESKTOP_STARTUP_ID` on Linux and is `None` elsewhere. The second launch forwards it.
- [x] **Not yet wired**: nothing; the election, the listener and the token are all reached from `main` through the old tray.
- [x] Tests:
  - fakes: two simultaneous first launches give exactly one owner; an owner that is still starting (endpoint bound after 200 ms) is delivered; a stale socket without a lock is taken over; a quitting owner (`QUITTING`, then the lock released) makes the second launch the owner; the deadline error; the codec;
  - Unix: the real `UnixListener` round trip and the stale-file takeover in a temp dir; two threads racing on a real lock file.
- [x] Run the project test suite. It must pass before task 8.

### Task 8: Window lifecycle and the shutdown sequence

**Files:**
- Create: `crates/app/src/lifecycle.rs`
- Modify: `crates/app/src/main.rs` (declare the module)
- Adapt (old tray): `crates/app/src/tray_app.rs`: Quit runs `Shutdown` over a `ShutdownSteps` implementation for the old tray (the capture, audition and window steps have nothing to do there until task 12).

- [x] Pure `close_decision(minimize_to_tray) -> {Hide, Quit}`, fed the committed value (true for a missing key and for the fallback board).
- [x] Pure `open_ops(window: {None, Visible, Minimized}, platform: {MacOs, Windows, X11, Wayland}, token) -> Vec<WindowOp>`:
  - no window: create one, passing the token if there is one;
  - an existing window: unminimize, then focus;
  - macOS: `SetRegular` and `Activate` first;
  - Windows and X11: request attention when focus is not gained;
  - native Wayland: recreate the existing window with the token when there is one, otherwise request attention, and leave focus to the compositor.
  - Open never yields an empty list.
- [x] Pure `HideOps`: stop and reap the audition, end the capture (resume once), drop drafts and the window's async tags, destroy the window, and switch macOS back to `Accessory`. Tray playback keeps running.
- [x] Idempotent `Shutdown` over a `ShutdownSteps` trait, in this order:
  1. stop accepting edits and show requests (the listener answers `QUITTING`);
  2. settle accepted writes (they are synchronous; pending gain retries are dropped);
  3. cancel the capture without a resume and unregister the hotkeys;
  4. stop and reap the audition;
  5. destroy the window and stop the tray (the Linux GTK thread quits);
  6. `WithVirtualMic::shutdown` (bounded; the Linux stale-device rule unchanged);
  7. release the instance endpoint and lock last;
  8. exit the loop.
  - A second call does nothing.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): `close_decision`, `open_ops`, `WindowOp`, `WindowState`, `OpenPlatform` and `HideOps`; added by the implementer: `CloseDecision`, `HideOp`, `HideSteps` and `Shutdown::has_run`. (The controller's `begin_shutdown` was split into `begin_shutdown`, `settle_writes` and `unregister_hotkeys`, steps 1–3; all three are wired through the old tray's `TrayShutdown`.)
- [x] Tests:
  - the close decision for true, false and a missing key;
  - the open ops for each platform and window state, including an already-open window behind others;
  - the hide ops stopping an audition and a capture;
  - the shutdown order with a recording fake, and idempotence.
- [x] Run the project test suite. It must pass before task 9.

### Task 9: Tray model and mic indicator

**Files:**
- Create: `crates/app/src/tray.rs`
- Modify: `crates/app/src/actions.rs`, `crates/app/src/mic_report.rs`, `crates/app/src/main.rs` (declare the module)
- Adapt (old tray): `crates/app/src/tray_app.rs`: the tao tray implements `TrayHost` and builds its menu from `TrayModel` (replacing the menu code adapted in task 3). Its "Open Sound-Babound" click posts `UserEvent::Open`, which the old tray logs at info until task 12.

- [x] Pure `TrayModel`:
  - the disabled mic status line;
  - "Mic to call: on/off", disabled while the config is broken;
  - "Open Sound-Babound" (replacing "Settings…");
  - every sound in display order, unplayable ones disabled;
  - Stop all, Reload config, Open config folder and Quit.
  - `TrayHost` trait with `set_model`.
- [x] Pure `mic_indicator(enabled, &MicStatus) -> Indicator { state: Off | Starting | On | Problem, text }`:
  - `MicStatus` comes from the existing `tray_mic_status`, fed by the live state;
  - Starting: a pending device, sink or capture;
  - On: sink and capture running;
  - Problem: sink missing or failed, capture denied or unavailable;
  - a running sink without capture says that sounds still reach the call.
- [x] Pure `ReportRefresher` for the on-demand full report:
  - requests a probe only while the report is shown, nothing is in flight and the 1 s interval has passed;
  - tags results with a generation;
  - at most one probe is ever in flight, also across hide and reopen.
  - A single long-lived probe worker thread runs `mic_report::status_check` off the UI thread.
- [x] **Not yet wired** (`#[allow(dead_code)] // wired in task 12`): `mic_indicator`, `Indicator`, `IndicatorState`, `ReportRefresher` and the probe worker (only the window shows them). In the code: the probe worker is `mic_report::ProbeWorker`; added by the implementer: `mic_report::ProbeResult` and `mic_report::REPORT_INTERVAL`. The allow on `Controller::config_state` is gone, since the tray model reads it (the broken-config toggle).
- [x] Tests:
  - the indicator mapping from every live state;
  - the tray model order and disabled entries, and the broken-config toggle;
  - the refresher never starts a second probe while one is blocked, and stops while hidden.
- [x] Run the project test suite. It must pass before task 10.

### Task 10: Window model and layout logic

**Files:**
- Create: `crates/app/src/window/{model,layout}.rs`
- Modify: `crates/app/src/window/mod.rs`, `crates/app/src/window/audition.rs`
- Delete: `crates/app/src/window/form.rs` (moved there in task 4; its validation moves into `window/model.rs`)
- Adapt (old tray): none. Everything here lives under the `window` module, which stays under the task 4 allow until task 12.

- [x] Pure `WindowModel` built from the controller's revision:
  - row view models: name, a label for its hotkey via `hotkey_label`, playability and reason, removable, refused, problem;
  - name drafts, committed on Enter or focus loss;
  - an invalid draft (blank name, duplicate hotkey) stays local to its row and is marked;
  - drafts are dropped on hide and on reload;
  - edits are produced as `ConfigEdit` with their `EntryTarget`;
  - the error banner for a broken config (error, path, Reload).
  - Opening the window only reads, so a test asserts the file bytes are unchanged.
- [x] Auditions keyed by `SoundId`: `toggle(id, …)`, `sound_removed(id)`, and invalidation on reload. Stop all (tray or hotkey) also stops the audition, and the row returns to Play.
- [x] Pure layout in points:
  - `DEFAULT_SIZE` 600×620 and `MIN_SIZE` 460×380;
  - fixed column widths for play, hotkey and remove, and a flexible name column; one row height;
  - `elide_end` for names and `elide_middle` for paths through an injected `measure` closure, with the full text as a tooltip;
  - no horizontal scrolling.
- [x] **Not yet wired**: covered by the `mod window;` allow from task 4; no new allow. (As implemented: the new `Soundboard::list`, `Controller::sound_list` and `hotkey_capture::hotkey_label_of` need none either, since only `window/model.rs`, under that allow, calls them.)
- [x] Tests:
  - draft validity and commit moments;
  - stale audition and capture targets after a removal and a reload;
  - Stop all stopping an audition;
  - elision with a 60-character name and a long path (fixed-width fake measure);
  - opening a model leaves the file's bytes unchanged;
  - the former `form.rs` validation cases, ported to the model.
- [x] Run the project test suite. It must pass before task 11.

### Task 11: The egui view

**Files:**
- Create: `crates/app/src/window/view.rs`, `crates/app/src/window/report.rs`
- Modify: `crates/app/src/window/mod.rs`, `crates/app/Cargo.toml`, `Cargo.toml` (add `egui`)
- Adapt (old tray): none. The view lives under the `mod window;` allow from task 4 until task 12.

- [x] Header:
  - the title;
  - the "Mic to call" toggle, driven by the committed `[mic] enabled`;
  - the indicator chip, which opens the full report in a collapsible panel through `ReportRefresher`;
  - a gear button for the settings view.
  - A Wayland notice when `!global_hotkeys_supported()`.
- [x] Main list: rows with the name (editable for non-canonical rows), Play/Stop (disabled with the reason as a tooltip for unplayable rows), the hotkey field and remove (non-canonical rows only), with problems inline in the row. Below the list, "Add sound…" opens `rfd::AsyncFileDialog`:
  - the future is created on the loop thread with the window as parent and blocked on by a helper thread (a small std `Wake` block_on, no new dependency);
  - the result is sent through the proxy, tagged with the window generation, and dropped when stale.
- [x] Settings view: the "Minimize to tray" checkbox; the Stop all hotkey field (same capture rules); the master volume slider over `MIN_GAIN..=MAX_GAIN`, committed on release, with a tooltip saying that auditions play at 1.0.
- [x] Hotkey field:
  - a click requests capture and the field shows "Waiting…" until the ack, then "Press a key…";
  - keys go through `keys::capture_text` per `platform::hotkey_keys()`;
  - Escape clears; clicking the field again or elsewhere cancels;
  - focus loss and switching view end the capture.
- [x] Look: `ThemePreference::System`, consistent spacing and type sizes, and a vertical-only `ScrollArea`.
- [x] **Not yet wired**: covered by the `mod window;` allow from task 4; no new allow. (As implemented: the view talks to the shell through a `WindowHost` trait, which task 12's shell implements over the controller, the loop proxy, the probe worker and the picker.)
- [x] Tests:
  - restore the `egui::Key::ALL` coverage test against `UNSUPPORTED_UI_KEYS` (deleted with `settings/view.rs` in task 4);
  - a headless `egui::Context` test that, at `DEFAULT_SIZE` with the default fonts, all twelve built-in labels fit their column without elision.
- [x] Run the project test suite. It must pass before task 12.

### Task 12: The winit shell, tray hosts and platform glue

**Files:**
- Create: `crates/app/src/app.rs`, `crates/app/src/window/painter.rs`
- Modify: `main.rs`, `platform/{mod,macos,linux,windows}.rs`, `icon.rs`, `Cargo.toml` (workspace and app: add winit, egui-winit, egui_glow, glutin, glutin-winit, glow, gtk on Linux, the objc2 and windows features; remove `tao`)
- Remove the allows: every `#[allow(dead_code)] // wired in task 12` added in tasks 2–9 (`ResolvedConfig::minimize_to_tray`; the `sound_list` window-only fields and entry points; `mod window;`, `ConfigEdit`, `EntryTarget`, `platform::hotkey_keys`, `HotkeyKeys`, `mic_report::status_check`, `hotkeys::hotkey_spec`; `Controller::revision`, `Controller::config_state`, the reload invalidation report; `mod hotkey_capture;`, `platform::hotkey_style`, `HotkeyStyle`, `Controller::suspend`, `Controller::resume`, `Controller::refused`; `close_decision`, `open_ops`, `WindowOp`, `WindowState`, `OpenPlatform`, `HideOps`; `mic_indicator`, `Indicator`, `IndicatorState`, `ReportRefresher`, the probe worker; and any item an implementer added to a **Not yet wired** list)
- Delete: `crates/app/src/tray_app.rs` (the old tao shell; its remaining tests move to `app.rs` or `tray.rs`)

- [x] Startup order:
  1. `instance::elect` (a second launch sends `Show` and exits);
  2. the event loop;
  3. the endpoint listener;
  4. `ensure_default_config`;
  5. the board;
  6. the engine;
  7. the device worker.
  - In `resumed`: the tray (a failure only warns; the app keeps running with no tray host), the hotkeys, the reopen handler, and the window created and shown with the launch token.
- [x] `ApplicationHandler`:
  - `UserEvent::{Menu, HotKey { id, generation }, Device, Show { token }, Open, CaptureAck, PickerResult, ProbeResult, AuditionExited, Repaint}`;
  - `CloseRequested` → `close_decision`;
  - `exiting` → the idempotent shutdown;
  - `ControlFlow::WaitUntil`: the earliest of the mic poll, a pending `GainRetry`, the report refresh and egui's repaint delay.
- [x] `window/painter.rs`: glutin config, context and surface creation through `glutin-winit` and `egui_glow::EguiGlow`. Create and destroy them with the window, keep the `egui::Context`, set the window icon from `icon.rs`, and keep the egui repaint callback waking the loop through the proxy.
- [x] Platform glue:
  - macOS: Accessory at build; `set_regular`/`set_accessory`/`activate`; the `kAEReopenApplication` handler.
  - Linux: the GTK tray thread applying `TrayModel` through `MainContext::invoke`; the startup-notify token on window creation.
  - Windows: the main-thread tray.
  - Each OS has a `TrayHost` implementation.
- [x] Remove every allow listed above; `grep -rn "wired in task 12" crates/` returns nothing, and clippy stays clean without them.
- [x] Tests:
  - the event routing helpers (hotkey generation filtering, the menu id to `SoundId` mapping, the control flow deadline choice), as pure functions;
  - the plist test still asserts `LSUIElement`;
  - the tests moved from `tray_app.rs`.
- [x] Run the project test suite and the Linux stub cross-check. Both must pass before task 13.
- As implemented:
  - The startup order keeps the engine and the device worker before the board: `Controller::start` loads the board and applies its gain and mic settings at once, so it needs the audio. Election, loop and listener come first as listed.
  - `window/painter.rs` builds on `egui_glow::Painter` and `egui_winit::State` directly instead of `EguiGlow`, whose constructor makes a fresh `egui::Context` and panics on a painter error; the shell's context is kept, and each new painter rebuilds its fonts (`set_font_providers(Vec::new())`) so the atlas is uploaded to the new GL context.
  - The tray-icon host shared by every OS is `IconTray` in the new `tray_menu.rs`; `platform::start_tray` returns it (macOS, Windows) or the Linux `GtkTray` handle.
  - A new window's `RequestAttentionIfUnfocused` is decided after its first frame shows it, so a launch does not flash the taskbar for a window that is still hidden.
  - Items that only tests used once the allows were gone became `#[cfg(test)]` (`Controller::revision`, `HideOps::ops`, `ReportRefresher::in_flight`, `SoundRow::removable`, `Columns::total`, `layout::list_width`); `audition_target` moved into the audition tests and `Auditions::close` (the same as `stop`) was removed; `elide_middle` now elides the broken-config banner's path. Each `OpenPlatform` variant carries a per-OS dead-code allow, since each OS constructs only its own.

### Task 13: Verify acceptance criteria

- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets` with zero warnings
- [x] `cargo test --workspace`
- [x] `cargo check --workspace --target x86_64-pc-windows-msvc`
- [x] The Linux cross-check: `PKG_CONFIG=<stub> PKG_CONFIG_ALLOW_CROSS=1 cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu` with zero warnings.
- [x] `grep -rn "wired in task 12" crates/` returns nothing.
- [x] Walk the automated acceptance list and confirm each item has a test: list composition, precedence, the template, write-through edits, the close decision, the shutdown order, hide, the election cases, capture, Stop all with auditions, the gain retry, the indicator, labels, elision and the lock test.
- [x] Check that every new pure module (`sound_list.rs`, `config_edit.rs`, `controller.rs`, `hotkey_capture.rs`, `instance.rs`, `lifecycle.rs`, `tray.rs`, `window/model.rs`, `window/layout.rs`, `window/keys.rs`, `window/audition.rs`, `window/report.rs`) has a `#[cfg(test)] mod tests` with tests for its public functions. No coverage tool is installed.
- As implemented:
  - Every acceptance item has a test: list composition (`sound_list`), precedence (`hotkeys::an_unresolvable_path_is_kept_unplayable_without_claiming_its_hotkey`, `an_entry_that_resolves_keeps_its_claim_even_if_it_cannot_decode`), the template (`config::default_template_lists_the_builtin_set_with_rimshot_on_a_hotkey`), write-through edits (`config_edit`, `controller`), the close decision, the shutdown order and hide (`lifecycle`), the election cases (`instance`), capture (`hotkey_capture`, `window::view`), Stop all with auditions (`window::audition`, `window::view`), the gain retry (`controller`, `app`), the indicator and labels (`tray`, `hotkey_capture`), elision (`window::layout`) and the lock test (`platform::tests::the_device_lock_admits_one_owner_at_a_time`).
  - The public-function walk found a few without a direct test and added them: `config_edit::apply_edit` on an in-memory document, `ReportPanel::close`, `keys::Mods::any`, `hotkey_capture::hotkey_label_of`, and `Controller::config_path`/`sound_list` assertions. `instance::elect_here` is the glue over the real endpoint (`elect` is tested with fakes and temp-dir sockets), and the controller's `audio_mut` is exercised by the `virtual_mic` tests.

### Task 14: Update documentation

- [x] `README.md`:
  - the main window, "Minimize to tray", the single instance and the second launch;
  - Rimshot as the default sound and `play` without an argument;
  - the Wayland limits (no global hotkeys; hide destroys the window; activation left to the compositor);
  - remove the dialog, Save/Cancel and "Add built-in…" text.
- [x] `CLAUDE.md`:
  - replace the `tray_app.rs`, `settings/` and `settings_process.rs` sections with the new modules;
  - describe the one-process architecture (winit loop, egui_glow painter, Linux GTK tray thread, macOS activation policy and reopen handler);
  - add the `cfg(unix)` `unix_endpoint.rs` exception to the platform code rules;
  - update the dependency conventions (no tao or eframe; the winit, egui and glutin feature sets; gtk on Linux);
  - update the "no real audio" rules (no window, no app start, instance tests in temp dirs).
- As implemented:
  - `README.md`: "The app" replaces "Tray mode", with the main window (rows, audition, hotkey capture, Add sound…, the header and settings view, write-through edits, the broken-config banner), "Minimize to tray", the second launch and the tray menu in its real order (status, Mic to call, Open Sound-Babound, sounds, Stop all, Reload, Open config folder, Quit); the configuration text covers the window's edits, `minimize_to_tray` and the canonical built-in rows; "Wayland limitations" lists the hotkeys, hide-destroys and activation limits. The dialog text is gone.
  - `CLAUDE.md`: most module sections were already written by tasks 4–12; this task adds the one-process architecture paragraph, fixes the stale `keys.rs` and `audition.rs` notes (the view now tests every `egui::Key::ALL`; `audition_target` is test-only and `close` is gone), and the "no real audio" rules (no app start, the headless view tests). The CLI's help text no longer says "tray soundboard".
## Post-Completion

Manual checklist (human only; no agent performs these), on macOS, Windows, X11 and Wayland within the stated limits:

- Dock icon and Cmd+Tab entry while the window is shown and none while it is hidden (macOS, bundle and bare executable); a taskbar entry on Windows and Linux.
- The window comes to the front from the tray's "Open Sound-Babound", a Dock click, and a second launch, including when it is behind other windows or minimized.
- A real global hotkey fires while the window is focused (macOS, Windows, X11). On Wayland the notice shows and the tray menu plays sounds.
- Closing hides the window with "Minimize to tray" on and quits with it off. Quit from the tray and Cmd+Q shut down cleanly.
- Audition is audible on the default output and stops with Stop all.
- Light and dark system themes, the default and minimum sizes, and long-name elision.
