# Volume controls in the main window

## Overview

Put three volume controls on the main window's first screen, in a strip that does not scroll, just under the header: Sounds (`master_gain`), Sounds in call (`[mic] sound_gain`) and My mic in call (`[mic] mic_gain`). Each control is saved through the one typed edit path and applied at once, without restarting anything. The row's Play button (the audition) and the headless `play` follow `master_gain`. A fresh install starts at `master_gain = 0.5`. The master slider leaves the Settings page.

Design decisions:

- Placement: a new top panel `Panel::top("volume")`, added right after the header panel and shown only on the list page. It sits above the central panel, so it never scrolls and never overlaps the header, the banner, the missing-device block, the post-install note or the list. It holds a `Frame::group` with three rows (label, slider, percent readout). A thin separator divides the Sounds row from the two call rows. The call rows sit under a small weak caption "Mic to call" (the existing `MIC_BOX_LABEL`), which ties them to the header's checkbox. While "Mic to call" is off, their labels and readouts are drawn weak, but the sliders stay enabled and keep their place.
- Labels: "Sounds", "Sounds in call", "My mic in call". Each has a one-sentence tooltip that says what it changes and what it does not.
- Ranges: the slider is bound to a position from 0 to 2 (`SLIDER_MAX`), with `step_by(0.01)` and `show_value(false)`. The readout is the view's own label, showing the committed config gain (0 to 4), or the draft while a drag is in progress, as a whole percentage ("350%"). The edits take any finite gain, clamp it to [`MIN_GAIN`, `MAX_GAIN`] and refuse a non-finite one.
- No-op rule (pure, in the model): a release or keyboard change is rounded to a whole percent and compared with the rounded displayed position, which is `min(committed, SLIDER_MAX)`. If they are equal, no edit is made. So a 350% value at the slider's right end, a value the file sets by hand such as 0.333, and a missing key that shows its default all survive focus, a press and release without movement, and edits of other controls.
- The edit layer treats an integer and a float that hold the same number as the same value, so `sound_gain = 1 # quiet` stays byte for byte if an edit to 1.0 ever reaches it.
- `[mic]` gain retry: the engine records that a gains-only `set_mic` was refused by a full queue (`Engine::mic_gains_pending`). The `AudioControl` trait gets `mic_gains_pending` (false by default), and `WithVirtualMic` forwards it. The controller re-applies the mic settings in `retry_gains` (the renamed `retry_gain`) until the engine takes them. The loop already wakes for a pending gain.
- Audition volume: the child gets explicit arguments, `play --output-only --master-gain <m> --gain <g> -- <target>`. `m` is the committed master gain and `g` is the row's own gain, so the engine computes `m × g` exactly as it does for tray and hotkey plays. The audition reads no extra config, and nothing changes for single-instance handling or config creation. The volume is fixed when the audition starts.
- Headless `play`: it reads `master_gain` together with `[mic]` from the config (the file is never created, and a missing or malformed file gives the defaults). It sets the master gain on the engine before it starts the mic path, so the monitor and the mic path both use it. `--master-gain` overrides the config's value and `--gain` sets the sound's own gain (default 1.0). Both flags must be finite and are clamped to 0..4.

## Context

- Files involved:
  - `crates/app/src/config.rs`: `DEFAULT_MASTER_GAIN`, `default_master_gain`, the template, `RawConfig::default`
  - `crates/app/src/config_edit.rs`: clamping, numeric `same_value`, `SetMicSoundGain`, `SetMicInputGain`, `set_mic_key`
  - `crates/engine/src/engine.rs`: `MicPath` refusal flag, `Engine::mic_gains_pending`
  - `crates/app/src/actions.rs`: `AudioControl::mic_gains_pending`, `CaptureGate`
  - `crates/app/src/virtual_mic.rs`: forwarding
  - `crates/app/src/controller.rs`: `list_change`, the mic gain retry, `retry_gains`, `settle_writes`
  - `crates/app/src/app.rs`: call sites of the retry
  - `crates/app/src/cli.rs`, `crates/app/src/main.rs` and `crates/app/src/mic_report.rs`: the play config read, the flags, the `PlayEngine` seam
  - `crates/app/src/window/audition.rs`: `AuditionVolume`, spawn arguments
  - `crates/app/src/window/model.rs`: `VolumeControl`, `VolumeView`, `set_volume`, percent mapping, `sound_gain(id)`
  - `crates/app/src/window/layout.rs`: volume columns
  - `crates/app/src/window/view.rs`: the volume panel, the Settings page without its slider, tooltips, the font table, tests
  - `README.md` and `CLAUDE.md`
- Related patterns:
  - `GainRetry` and `gain_retry_deadline` for the retry
  - `set_mic_enabled` (table creation, implicit tables, inline tables) for the new `[mic]` edits
  - the existing `GainDraft`/`GainCommit` intents and the drag/keyboard commit rule of the Settings slider
  - `#[cfg(test)]` rect recording (`last_mic_box`, `last_chip`) for headless view tests
  - `layout::columns` and the default-size label-fit test
  - the recording `AudioControl` and the fake spawner in tests
- Dependencies: none new.

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next.
- Follow `CLAUDE.md`. Only `view.rs` and `painter.rs` know egui. The percentage mapping, the clamping and the no-op/above-range rule live in the pure model and are tested there.
- No real audio: no test starts the app, a window, `play`, an audition process or a real engine stream. The engine change is tested with `FakeBackends`, play with a fake engine, and the audition with the fake spawner.
- No new `cfg(target_os)` outside the per-OS files.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Master gain default of 0.5

**Files:**
- Modify: `crates/app/src/config.rs`
- Modify: `crates/app/src/window/model.rs`
- Modify: `crates/app/src/controller.rs` (tests)

- [x] add `pub const DEFAULT_MASTER_GAIN: f32 = 0.5` and `default_master_gain()`, and use them for `RawConfig::master_gain` (serde default) and `RawConfig::default()`. `default_gain()` (1.0) stays for the per-sound `gain`, `[mic] sound_gain`, `[mic] mic_gain` and `MicConfig::default`
- [x] change the template to `master_gain = 0.5` with the comment "Default: 0.5." (the fallback board and a start without a path follow automatically)
- [x] start the window model's initial `master_gain` at `DEFAULT_MASTER_GAIN`
- [x] update the existing tests that expect 1.0 (template parse, no-key parse, broken-start controller tests)
- [x] config tests: the template parses to 0.5; a file without the key resolves to 0.5 in `parse` and in `RawConfig::default()`; `master_gain = 1.0` keeps 1.0; the per-sound and `[mic]` gains still default to 1.0
- [x] controller tests, one per case: a broken file at startup sends 0.5 (the fallback board); a start with no config path sends 0.5; a reload that fails after a working file with `master_gain = 0.8` keeps 0.8 and sends no gain
- [x] run `cargo test --workspace`; it must pass before Task 2

### Task 2: Typed gain edits for master and `[mic]`

**Files:**
- Modify: `crates/app/src/config_edit.rs`
- Modify: `crates/app/src/controller.rs` (`list_change`)

- [x] `gain_value`: refuse a non-finite gain, clamp a finite one to [`MIN_GAIN`, `MAX_GAIN`], then write the shortest text as today. This applies to the master edit and to the new edits
- [x] `same_value`: an `Integer` and a `Float` holding the same number are the same value (e.g. `1` and `1.0`), so a no-op keeps `sound_gain = 1 # quiet` byte for byte
- [x] add `ConfigEdit::SetMicSoundGain(f32)` (`[mic] sound_gain`) and `ConfigEdit::SetMicInputGain(f32)` (`[mic] mic_gain`). Generalize `set_mic_enabled` into `set_mic_key(doc, key, value)`, which creates a missing table, makes an implicit one explicit and handles an inline table. `SetMicEnabled` uses it too
- [x] `list_change` maps both new edits to `ListChange::Metadata`
- [x] tests: master edit clamps 9.0 to 4.0 and -1.0 to 0.0 and refuses NaN and infinity
- [x] tests, for each `[mic]` edit:
  - the key changes in place, with comments and other keys kept
  - a missing key is added
  - a missing `[mic]` table is added
  - `enabled` and `virtual_device` are untouched
  - clamping and refusal work as for the master edit
  - `sound_gain = 1 # quiet` is unchanged byte for byte by a 1.0 edit, and keeps its comment after a 0.5 edit
  - `mic = { enabled = true }` inline is edited in place
  - a file with only `[mic.extra]` and one with `[mic]` plus `[mic.extra]` both parse back with the new value and the sub-table intact
- [x] run `cargo test --workspace`; it must pass before Task 3

### Task 3: Apply and retry `[mic]` gains without a restart

**Files:**
- Modify: `crates/engine/src/engine.rs`
- Modify: `crates/app/src/actions.rs`
- Modify: `crates/app/src/virtual_mic.rs`
- Modify: `crates/app/src/controller.rs`
- Modify: `crates/app/src/app.rs`

- [x] engine: `MicPath` records that a gains-only `set_mic` found the queue full. The flag is cleared by a successful push, by a new start or by a stop. Add `pub fn mic_gains_pending(&self) -> bool`. Extend `a_gain_change_dropped_by_a_full_queue_is_retried` to assert the flag before and after the retry
- [x] `AudioControl::mic_gains_pending(&self) -> bool` (default false): `Engine` implements it and `WithVirtualMic` forwards it
- [x] controller: after every `apply_mic`, remember whether gains are pending. `retry_gain` becomes `retry_gains`: it resends a pending master gain and, while mic gains are pending, re-applies the board's mic settings. It returns whether either is still pending. `settle_writes` clears both. Update `app.rs`'s call (`gain_retry_deadline` is unchanged)
- [x] controller tests, with a recording `AudioControl` (stable device settings and permission):
  - a `SetMicSoundGain` edit reaches `set_mic` with settings that differ from the previous ones only in `sound_gain`, and likewise `SetMicInputGain` in `mic_gain`
  - a refused gains change (the fake reports pending) is sent again by `retry_gains` until accepted, and `retry_gains` reports pending meanwhile
  - a gain edit while the mic is off sends `set_mic(None)`, and the next `SetMicEnabled(true)` carries the new gain
  - a master edit arrives as `set_master_gain` only
- [x] `WithVirtualMic` test: `mic_gains_pending` is forwarded
- [x] run `cargo test --workspace`; it must pass before Task 4

### Task 4: Headless `play` applies `master_gain`

**Files:**
- Modify: `crates/app/src/cli.rs`
- Modify: `crates/app/src/main.rs`
- Modify: `crates/app/src/mic_report.rs`

- [x] read the play config, `PlayConfig { master_gain, mic }` with notes, through the same no-create read as `mic_config_at` (share the file read and parse). A missing or malformed file, or no path, gives `DEFAULT_MASTER_GAIN` and the default mic
- [x] `Command::Play` gains `--master-gain <G>` (overrides the config's master gain) and `--gain <G>` (the sound's own gain, default 1.0). Both are parsed by one value parser that refuses a non-finite value and clamps to 0..4. Drop `Eq` from the `Cli`/`Command` derives (f32), and update `main.rs`
- [x] `play_to_end` goes through a small `PlayEngine` trait (the `Engine` methods it uses, plus `set_master_gain`), implemented for `Engine`. It sets the master gain before `set_mic`, so both paths use it, and plays at the sound gain. The mic path still never captures and still honours `sound_gain`
- [x] tests with a fake `PlayEngine`:
  - the config's master gain is set before the play, on the monitor-only path and on the mic path
  - the mic path's settings have `capture: false` and the config's `sound_gain`
  - `--master-gain` and `--gain` override and reach the engine
  - the config read without a file and with a malformed file gives 0.5 and creates no file
  - CLI parse tests for the new flags (clamped value, refused NaN)
- [x] run `cargo test --workspace`; it must pass before Task 5

### Task 5: Window model: volume mapping and the audition gain

**Files:**
- Modify: `crates/app/src/window/model.rs`

- [x] add `VolumeControl::{Sounds, CallSounds, CallMic}`, `SLIDER_MAX = 2.0`, `percent(gain)`, `percent_text(gain)` ("350%") and `slider_position(gain)` (0 to `SLIDER_MAX`)
- [x] `volume(control) -> VolumeView { gain, position, text, above_range }`, read from the committed `master_gain` and the map's resolved `mic().sound_gain`/`mic_gain`
- [x] `set_volume(control, position) -> Option<ConfigEdit>`: nothing while not editable, for a NaN position, or for a position that rounds to the same whole percent as the displayed position. Otherwise the matching edit (`SetMasterGain`, `SetMicSoundGain`, `SetMicInputGain`) with the rounded value. This replaces `set_master_gain`
- [x] `sound_gain(id) -> Option<f32>`: a row's own gain, for the audition
- note: Task 2 put `#[cfg_attr(not(test), allow(dead_code))]` on `ConfigEdit::SetMicSoundGain` and `SetMicInputGain`; remove both once `set_volume` constructs them
- [x] tests:
  - percent mapping (0, 1.0 → 100%, 3.5 → 350%, 4.0)
  - position clamping
  - 350% gives position 2.0 and `above_range`, and `set_volume(…, 2.0)` makes no edit
  - a hand-written 0.333 survives a release at its own position
  - a missing key (default shown) makes no edit at its position
  - each control's edit at a new position
  - no edit while broken
  - `sound_gain` of a row with `gain = 0.7` and of a built-in without an entry (1.0)
- [x] run `cargo test --workspace`; it must pass before Task 6

### Task 6: The audition plays at the Sounds volume

**Files:**
- Modify: `crates/app/src/window/audition.rs`
- Modify: `crates/app/src/window/view.rs` (the audition intent only)

- [x] add `AuditionVolume { master: f32, gain: f32 }`. `AuditionSpawner::spawn`, `Auditions::play` and `Auditions::toggle` take it. `ProcessAudition`'s command becomes `play --output-only --master-gain <m> --gain <g> -- <target>`, with the floats in their shortest round-trip text
- [x] the view's `Intent::Audition` builds the volume from `model.volume(Sounds).gain` and `model.sound_gain(id)`
- note: Task 5 put `#[cfg_attr(not(test), allow(dead_code))]` on `WindowModel::sound_gain`; remove it once the audition intent calls it
- [x] tests (fake spawner, no process): toggle spawns with the master and the row gain; the command function's argument list holds both flags before `--`. Update the existing tests to the new signature
- [x] update the Play tooltip so it no longer claims full volume
- [x] run `cargo test --workspace`; it must pass before Task 7

### Task 7: The volume panel in the view

**Files:**
- Modify: `crates/app/src/window/layout.rs`
- Modify: `crates/app/src/window/view.rs`

- [x] layout: `VOLUME_LABEL_WIDTH`, `PERCENT_WIDTH` and `volume_columns(width) -> VolumeColumns { label, slider, percent }`, where the slider gets the rest. Test that at `MIN_SIZE` minus margins the three fit and the slider keeps a usable minimum width
- [x] view: `Panel::top("volume")` after the header on `Page::List`:
  - the Sounds row, a separator, the weak "Mic to call" caption, then the two call rows
  - labels and readouts weak while the mic is off
  - every slider disabled while the model is not editable
  - fixed-width cells from `volume_columns`
- [x] intents and draft:
  - `Intent::VolumeDraft(control, position)` sets the draft, `Intent::VolumeCommit(control, position)` calls `model.set_volume`; the commit rule is unchanged (drag stopped, or changed without a drag)
  - `volume_draft: Option<(VolumeControl, f32)>` replaces `gain_draft` and is dropped on hide, reload and commit
- note: Task 5 put `#[cfg_attr(not(test), allow(dead_code))]` on `VolumeControl::CallSounds` and `CallMic`; remove both once the panel shows them. Until then the Settings page's interim master slider runs over 0..=`SLIDER_MAX` through `set_volume(Sounds, …)`
- [x] remove the Settings page's master slider, `MASTER_VOLUME_LABEL` and the old `GAIN_TOOLTIP`; add the three labels and tooltips as constants and add every new fixed text (labels, tooltips, a "350%" sample) to the font-coverage table
- [x] under `#[cfg(test)]`, record the sliders' rects and enabled states, the header, block and note rects, and the readout texts
- [x] headless tests driving the rendered sliders with pointer and keyboard events (file values master 0.8, `sound_gain` 0.7, `mic_gain` 1.3):
  - each slider makes exactly its edit on release and none during the drag frames
  - ArrowLeft on a focused slider makes one edit to 79%
  - a press and release on the handle without movement makes no edit
  - all three sliders are disabled while the config is broken
  - with `master_gain = 3.5` the readout shows "350%", and focus, a press and release at the handle and an edit of `sound_gain` all leave the master untouched (no `SetMasterGain` edit)
  - the call sliders save with the mic off, and with the device absent while the checkbox is disabled
  - the volume labels fit `VOLUME_LABEL_WIDTH` and "400%" fits `PERCENT_WIDTH` with the default fonts
- [x] layout tests at `MIN_SIZE`, once without and once with the missing-device block and the post-install note:
  - all three sliders lie inside the window, with no horizontal overflow
  - they do not intersect the header, block or note rects
  - their rects are unchanged after a mouse-wheel scroll over the list
- [x] keep the `DEFAULT_SIZE` built-in label test passing
- [x] run `cargo test --workspace`; it must pass before Task 8

### Task 8: Verify acceptance criteria

- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets` with zero warnings
- [x] `cargo test --workspace`
- [x] `cargo check --workspace --target x86_64-pc-windows-msvc`
- [x] `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
- [x] the mic driver's loom and no-panic checks from `CLAUDE.md` (unchanged crate; they must stay clean)
- [x] check that every requirement has a test (edits, controller retry and carry-over, audition, play, defaults, view, layout)

### Task 9: Update documentation

- [ ] README.md:
  - the main window section describes the three controls, where they are and their tooltips' meaning, and Play following Sounds
  - remove "at full volume (the master volume does not apply)" and the Settings-page master volume note
  - the `play` section documents that it applies `master_gain` and the `--master-gain`/`--gain` flags
  - the configuration example and defaults become `master_gain = 0.5`
- [ ] CLAUDE.md:
  - `config.rs`: `DEFAULT_MASTER_GAIN`, the template
  - `config_edit.rs`: the new variants, clamping, numeric equality
  - `window/model.rs`: `VolumeControl`, `set_volume`, the no-op rule, `sound_gain`
  - `window/view.rs`: the volume panel, the Settings page without its slider, the audition volume
  - `window/layout.rs`: `volume_columns`
  - also `cli.rs` (play flags, `PlayEngine`), `audition.rs` (`AuditionVolume`, arguments), `actions.rs` and `controller.rs` (`mic_gains_pending`, `retry_gains`) and the engine's `mic_gains_pending`
