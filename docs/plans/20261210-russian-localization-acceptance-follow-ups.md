# Russian localization: acceptance follow-ups

## Overview

This plan fixes the defects the acceptance review of the Russian localization
found (plan
`docs/plans/completed/20261210-russian-localization-chosen-by-the-system-language.md`,
PR #16). The language choice, the catalogue's shape and what is and is not
translated stay as they are. There are six areas:

1. **The mic chip in the Russian header.** In Russian the header row is too
   narrow for the chip. A language-specific threshold in `layout::Widths`
   moves the chip onto a second header row when the first row cannot leave
   it that much room.
   - In English the threshold never triggers from `MIN_SIZE` up, so English
     stays drawn exactly as today.
   - In Russian the chip moves at `MIN_SIZE` and at `DEFAULT_SIZE`, and goes
     back to the first row in a wide enough window.
   - No chip label is shortened. The chip's look, tokens and sizes do not
     change.
   - The layout checks are made on what the chip actually paints.
2. **Russian wording.** "Reload" becomes «перечитать» in Russian.
   `BlockCustomNotFound` quotes the pattern with «». The glossary lists the
   terms actually used.
3. **Typed install failures.** The VB-CABLE installer's OS layer returns
   typed errors instead of `anyhow` chains. Every app-written layer of a
   failure is rendered in the UI language, the OS text and paths are shown
   as they are, and the English stays byte for byte.
4. **Logs.** The `Debug` output of `DeviceName` and `BackendDetail` goes back
   to the old quoted-string form. The driver install's English diagnostic
   goes back to its old text for three edge inputs.
5. **Test gaps.**
   - Two more layout cases: the macOS driver platform, and a broken config
     with a long path.
   - The catalogue check rejects a Russian rendering with no Cyrillic letter.
   - Value matching becomes overlap-proof, using probes.
   - Entries can declare several paintings.
   - Independent Russian literals for the name problems, the pack errors and
     the build errors.
   - A wider worded-literal scan.
6. **`CLAUDE.md`** follows every change.

## Context

- Files involved:
  - `crates/engine/src/sink.rs` (`DeviceName`), `crates/engine/src/error.rs`
    (`BackendDetail`, `BuildError`), the engine tests that hold `MicStatus`
  - `crates/app/src/install/driver.rs`: `Excerpt`, `UnknownCause`, `excerpt`,
    `compose_diagnostic`, `last_line`, and the test with `old_diagnostic`
  - `crates/app/src/text/mod.rs`: the `catalogue!` macro, `TextValue`,
    `Paint`, `Sample`, `SAME_IN_BOTH`, `check_pair` and its tests
  - `crates/app/src/text/entries.rs`: the glossary docs, `TrayReload`,
    `ConfigReload`, `EditTargetChanged`, `RefusalBroken`,
    `BlockCustomNotFound`, the `Install*` entries, the indicator entries
  - The Russian expectations in tests: `crates/app/src/tray.rs`,
    `crates/app/src/controller.rs`, `crates/app/src/config_edit.rs`,
    `crates/app/src/window/device_block.rs`
  - `crates/app/src/install/`: `mod.rs` (the `InstallerOs` trait,
    `RunningInstaller`, `LaunchError`), `fake.rs`, `archive.rs`, `runner.rs`,
    `fail.rs`
  - `crates/app/src/platform/windows_installer.rs` and
    `crates/app/src/platform/mod.rs` (`launch_error`)
  - `crates/app/src/app.rs` (`log_install_step`)
  - `crates/app/src/window/layout.rs` (`Widths`),
    `crates/app/src/window/view/mod.rs` (`header`),
    `crates/app/src/window/view/widgets.rs` (`chip`, `Record`,
    `record_drawn`), `crates/app/src/window/view/tests.rs`
    (`every_indicator`, `assert_fixed_controls`, `assert_layout_matrix`, the
    minimum-size tests, `fixed_ui_strings`, `CATALOGUED_FILES`,
    `WORDED_LITERALS_ALLOWED`)
  - The files the literal scan newly covers: `crates/app/src/mic_report.rs`,
    `crates/app/src/window/audition.rs`, `crates/app/src/actions.rs`,
    `crates/app/src/presence.rs`, `crates/app/src/controller.rs`
  - `CLAUDE.md`
- Related patterns:
  - `layout::Widths::of(Lang)` already holds language-specific widths,
    measured in the shipped fonts.
  - The headless view tests record each widget's look through
    `widgets::records()`.
  - Typed errors keep an English `Display` (the log) and a `text()` into the
    catalogue (the UI). The `FailReason` tests pin the English and an
    independent Russian expectation.
  - `test_support::capture_logs` captures log lines, once per language.
  - The driver diagnostic test already compares against a re-implementation
    of the old function (`old_diagnostic`).
- Dependencies: none new.
- How the chip rule works:
  - The header measures its first row as it does today: the room left after
    the title and the checkbox, minus the Settings switch and one item gap.
  - When that room is less than `Widths::of(lang).chip_room`, the chip is
    drawn alone on a second row, under the first and left-aligned, with the
    panel's full width as its room. Otherwise it stays on the first row,
    exactly as today.
  - English `chip_room` is the chip's fixed parts (the padding, the dot, the
    two gaps and the chevron: 47 pt) plus one character and the ellipsis,
    measured. That is at most the English room at `MIN_SIZE`, so English
    never stacks.
  - Russian `chip_room` is the fixed parts plus the widest Russian chip label
    whose English label is painted whole at `DEFAULT_SIZE` today, measured in
    the button font. That is every label except `IndicatorDenied` and
    `IndicatorUnavailable`.
  - So Russian stacks at `MIN_SIZE` and at `DEFAULT_SIZE` and is back on one
    row in a wide window. The rule depends only on the window's width and the
    language, never on the status, so the header does not jump when the
    status changes.
  - The report's cap already measures the drawn header (`ui.min_rect()`), and
    the central panel gets what the top panels leave, so the extra row is
    counted once, by measurement.

## Development Approach

- **Testing approach**: regular (code first, then tests). The exception is
  Task 7: there the painted-content checks are written first, and they must
  be seen to fail for Russian at `MIN_SIZE` on the current header.
- Complete each task fully before moving on to the next.
- **"No real audio from agents" holds.**
  - Never launch Sound-Babound, `play`, `mic-check`, an installer or a
    privileged handler.
  - The window is tested headlessly.
  - The install is tested over `FakeOs`.
  - `windows_installer.rs` is only type-checked: `cargo check` and
    `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`.
- No `cfg(target_os)` in shared code, and no new dependency. No colour, size
  or radius literal moves out of the tokens.
- **Every English text, log line and English layout expectation stays byte
  for byte.** Each new rejection test is shown to fail on a deliberately
  wrong input.
- The bundle gate is not triggered: the bundle, the mic driver, the manifest
  and their scripts do not change.
- **CRITICAL: every task MUST include new or updated tests.**
- **CRITICAL: all tests must pass before the next task starts.**

## Implementation Steps

### Task 1: Restore the old `Debug` text of `DeviceName` and `BackendDetail`

**Files:**
- Modify: `crates/engine/src/sink.rs`, `crates/engine/src/error.rs`

- [x] Replace the derived `Debug` of `DeviceName` by a hand-written one:
  - `Named(name)` prints `name`'s `Debug` (`"BlackHole 2ch"`).
  - `Unknown` prints the `Debug` of `UNKNOWN_TEXT` (`"<unknown device>"`).
- [x] Do the same for `BackendDetail`:
  - `Message(m)` prints `m`'s `Debug`.
  - `NoHost` prints the `Debug` of `NO_HOST_TEXT`.
  - So `BuildError::Backend(..)` prints `Backend("…")` as it did before.
- [x] Add tests that pin the exact `Debug` strings against the old
  quoted-string forms:
  - a `MicStatus::Active` whose device is named and whose capture is
    `Running` on a named device;
  - the same with `DeviceName::Unknown`, giving `"<unknown device>"`;
  - separately, `BuildError::Backend` with a message that contains a quote
    and a newline. Its expected text is `format!("Backend({:?})", message)`
    and is also written out literally;
  - `BuildError::Backend(BackendDetail::NoHost)`, giving
    `Backend("no audio host could be opened")`.
- [x] Run `cargo test --workspace`. It must pass.

### Task 2: Restore the driver install's English diagnostic for the three edge inputs

**Files:**
- Modify: `crates/app/src/install/driver.rs`,
  `crates/app/src/text/entries.rs` (the `Unknown*` entries),
  `crates/app/src/text/mod.rs` (`TextValue for Excerpt`)

- [x] Make `Excerpt` tell "no output line at all" apart from "a line that
  sanitizes to nothing".
  - Example shape: `enum Excerpt { NoOutput, Line(String) }`. `last_line`
    returns `None` when no line holds anything but whitespace.
  - In English, `Line("")` composes as the old text did, ending after the
    colon (`the installer exited with code 1:`).
  - `NoOutput` keeps "no output" in English.
  - In Russian, both render as today (the `NoOutput` text).
- [x] Keep the authorization error code untrimmed for English, with control
  characters turned into blanks, so `SBOSA1 error -42\x07 denied` gives
  `the authorization failed with error -42 : denied` as before. The Russian
  rendering keeps today's trimmed code.
- [x] Add these exact cases to the test that compares the English diagnostic
  byte for byte with `old_diagnostic`:
  - exit code 1 with the output `"\x07"`;
  - a signal with the output `"\x07"`;
  - exit code 0 with the header `SBOSA1 error -42\x07 denied`.
- [x] Keep the genuine no-output cases (empty and whitespace-only output) at
  "no output".
- [x] Pin the Russian rendering of the three edge inputs to today's text.
- [x] Run `cargo test --workspace`. It must pass.

### Task 3: Russian wording and the glossary

**Files:**
- Modify: `crates/app/src/text/entries.rs`
- Modify the tests that hold those Russian texts: `crates/app/src/tray.rs`,
  `crates/app/src/controller.rs`, `crates/app/src/config_edit.rs`, and any
  view test that holds them

- [x] Change the Russian renderings only:
  - `TrayReload` → «Перечитать конфигурацию»;
  - `ConfigReload` → «Перечитать»;
  - `EditTargetChanged` → «…; перечитайте конфигурацию и попробуйте снова»;
  - `RefusalBroken` → «…исправьте её и перечитайте конфигурацию, прежде чем
    что-то менять».
- [x] Leave every Mac and Windows restart entry unchanged: the three Mac
  restart instructions, the Windows one and the possible-restart notice.
- [x] Make `BlockCustomNotFound`'s Russian rendering quote the pattern as
  «{pattern}». The English keeps `"…"`. The report's and the build error's
  unmatched-pattern texts keep their debug quoting.
- [x] Rewrite the glossary at the top of `entries.rs` to list the terms
  actually used:
  - reload (re-read the file) «перечитать»;
  - restart (the Mac, Windows) «перезагрузить»;
  - Quit «Выход»;
  - Dismiss «Закрыть»;
  - «Открыть папку конфигурации»;
  - «Горячая клавиша «Остановить все»»;
  - and the existing terms.
- [x] Update the Russian expectations in the tests listed above.
- [x] Add a test that walks `Text::samples()` in Russian:
  - no rendering contains «перезагруз» together with «конфигурац»;
  - the restart entries still contain «Перезагрузите Mac», «перезагрузите
    Mac» and «Перезагрузите Windows», and the restart notice still contains
    «перезагрузка».
- [x] Add a test that pins `BlockCustomNotFound`'s exact Russian and English
  text.
- [x] Run `cargo test --workspace`. It must pass.

### Task 4: The catalogue check: probes, Cyrillic, several paintings

**Files:**
- Modify: `crates/app/src/text/mod.rs`, `crates/app/src/text/entries.rs`,
  `crates/app/src/window/view/tests.rs` (`fixed_ui_strings`)

- [x] Add a test-only `Probe` trait (`fn probe(&self) -> Self`, a different
  value whose rendering differs) for every field type:
  - `String`, the integers, `char`, `TxStep`, `Excerpt`, `Box<Text>`,
    `DeviceName`, `BackendDetail` and `BuildErrorKind`.
- [x] Have the macro generate the test-only `Text::probed(index)`: the same
  entry with field `index` replaced by its probe. It uses a running counter
  over the field initializers.
- [x] Replace `check_pair` by a pure `check_entry` over a render function
  `Fn(Lang, Option<usize>) -> String` and a field count:
  - A field is dropped in a language when probing it does not change that
    rendering.
  - A value's position is the first character where the rendering and the
    probed rendering differ, so a sample text that also occurs inside another
    value or inside the prose cannot hide a dropped value.
  - The order check compares those positions, unless the entry has
    `reorder`.
- [x] Keep the empty and same-as-English checks.
- [x] Add a check that the Russian rendering contains a Cyrillic letter.
  There are two separate exceptions:
  - the entries on `SAME_IN_BOTH`;
  - the entries whose Russian, with every value's rendering removed, holds no
    letter at all (value-only formatting such as `OwnerSound`, which is not
    put on `SAME_IN_BOTH`).
- [x] Let an entry declare several paintings: `=> Proportional + Caption { … }`,
  with `Sample.paints` a list.
  - Declare `ListCaption`, `Settings` and `MicBox` as
    `Proportional + Caption`.
  - Declare the config load failures (`ConfigReadFailed`,
    `ConfigParseFailed`, and any other banner error entry the view draws in
    both families) as `Proportional + Monospace`.
  - Declare any other entry found painted in more than one way the same way.
- [x] Rework `fixed_ui_strings`: drop its hand-written caption loop and take
  every painting from `Sample.paints`. Keep its coverage of composed and
  run-time values: the formatted reports, paths, percentages, the errors in
  both families and the hotkey labels.
- [x] Add tests:
  - `OwnerSound { name: "Kick" }` renders exactly «Kick» in Russian.
  - A prose entry whose "Russian" is Latin only and different from the
    English is rejected.
  - A dropped value whose sample occurs inside another value is rejected, in
    either language.
  - A dropped value whose sample occurs in the fixed prose is rejected, in
    either language.
  - A valid entry with such an overlap passes.
  - Swapped values are rejected.
  - The real catalogue walk passes.
- [x] Run `cargo test --workspace`. It must pass.

### Task 5: Independent Russian literals and the wider literal scan

**Files:**
- Modify: `crates/app/src/install/archive.rs` (tests),
  `crates/app/src/text/mod.rs` (the build-error test),
  `crates/app/src/window/view/tests.rs` (`CATALOGUED_FILES`,
  `WORDED_LITERALS_ALLOWED`)
- Modify, if a worded UI literal turns up: `crates/app/src/mic_report.rs`,
  `crates/app/src/window/audition.rs`, `crates/app/src/actions.rs`,
  `crates/app/src/presence.rs`, `crates/app/src/controller.rs`

- [x] Give an exact, independently written Russian expectation for at least
  one case of every variant of:
  - `NameProblem`;
  - `PackError`;
  - `BuildError`, in `every_build_error_renders_in_both_languages`, with
    `BackendDetail::NoHost` included.
- [x] Add the five files to `CATALOGUED_FILES`.
- [x] Add a narrow per-file `WORDED_LITERALS_ALLOWED` entry for each existing
  non-UI literal: the `play` CLI arguments, a thread name, the child's
  `Error:` marker, log and `anyhow` context texts. Move any worded literal
  the UI really shows into the catalogue.
- [x] Keep the check that every allowlisted literal is still used.
- [x] Run `cargo test --workspace`. It must pass.

### Task 6: Typed failures of the VB-CABLE installer's OS layer

**Files:**
- Modify: `crates/app/src/install/mod.rs`, `crates/app/src/install/fake.rs`,
  `crates/app/src/install/archive.rs`, `crates/app/src/install/runner.rs`,
  `crates/app/src/install/fail.rs`,
  `crates/app/src/platform/windows_installer.rs`,
  `crates/app/src/platform/mod.rs`, `crates/app/src/text/entries.rs`,
  `crates/app/src/text/mod.rs`,
  `crates/app/src/window/device_block.rs` (tests),
  `crates/app/src/app.rs` (tests)

- [x] Add the typed `OsError { what: OsStep, os: Option<String> }` (`Clone`,
  `Eq`) in `install/`. Each `OsStep` is one app-written context, with its
  path where it has one:
  - `CreateMutex`: "cannot create the install mutex";
  - `MutexNameNul`;
  - `NoLocalAppData`: "found no local app data directory";
  - `Create(path)`, `Write(path)`, `Open(path)`, `Read(path)`;
  - `NotPlainDir(path)`;
  - `PathHasNul(path)`;
  - `ArgsHaveNul`;
  - `NoProcess`: "the VB-CABLE setup started no process";
  - `Wait`: "waiting for the VB-CABLE setup failed";
  - `ExitCode`: "cannot read the VB-CABLE setup's exit code";
  - `Os`: a bare OS error with no app layer.
- [x] Make its `Display` exactly today's `{:#}` text (`<context>: <os text>`,
  the context alone, or the OS text alone), and give it a `text()` and a
  `TextValue` and `Probe` impl. Each step is a new catalogue entry, with the
  path and the OS text as they are.
- [x] Switch the `InstallerOs` methods, `RunningInstaller::wait` and
  `LaunchError::Other` from `anyhow`/`String` to `OsError`.
  - `platform::launch_error` wraps the shell's error text as a bare `Os`
    error.
  - `windows_installer.rs` builds every error it returns today as the
    matching `OsError`.
- [x] Have `archive::extract` and `lock_and_verify` return a typed
  `enum ExtractError { Pack(PackError), Os(OsError) }` in place of `anyhow`
  and `downcast_ref`.
- [x] Have `runner.rs`'s `remove_leftovers` and `attempt_dirs` give
  `OsError`. `read_dir` and the entry errors are bare `Os`.
- [x] Change `FailReason::{Lock, Cleanup, NoFolder, CreateFolder, Extract,
  Launch, LostTrack}` to hold `OsError`. Their entries render the detail in
  the UI language.
  - `Extract`'s English keeps showing the detail with no outer prefix; its
    Russian keeps its prefix.
  - The cleanup's warnings keep their English through `Display`.
- [x] Make `FakeOs` return the same `OsError` types as production. Add
  injection: a failure for a given call (each `InstallerOs` method and
  `wait`) with a given `OsError`, and a fake OS text.
- [x] Add runner tests over `FakeOs`. For each distinct app-written context,
  at least:
  - a bare OS error;
  - a path with an OS error (create, write, open, read);
  - not a plain directory;
  - a path with a NUL;
  - the mutex;
  - no local app data;
  - the arguments with a NUL;
  - no process (app-written only);
  - the wait;
  - the exit code;
  - an extraction OS failure.

  Each test gives:
  - the exact English `FailReason` text;
  - the exact English log line, through `log_install_step` with
    `capture_logs`;
  - the exact English block line, through `device_block::install_lines`;
  - an independently written Russian block line that holds no app-written
    English, only the fake OS text and paths.
- [x] Update the `fail.rs` cases to the typed details, with the same English.
- [x] Run `cargo test --workspace`, and
  `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`.
  Both must be clean.

### Task 7: The chip on a second header row in Russian, checked on what it paints

**Files:**
- Modify: `crates/app/src/window/layout.rs`,
  `crates/app/src/window/view/mod.rs`,
  `crates/app/src/window/view/widgets.rs`,
  `crates/app/src/window/view/tests.rs`

- [x] Make `widgets::chip` record what it actually paints: the painted text
  (or none), the dot or ring rect and the chevron rect, as new `Record`
  fields. Keep `label` as the full accessible text and keep `Look::Chip`
  unchanged.
- [x] Make `assert_fixed_controls` check the chip on what it paints, with no
  skip for an elided chip:
  - the dot or ring and the chevron lie whole inside the chip;
  - the painted text lies inside the chip, holds at least one character of
    the status, and when cut is a prefix of the full text followed by `…`.
- [x] Add a chip test over every input of `every_indicator()`, in both
  languages and both themes, at `MIN_SIZE`, `DEFAULT_SIZE` and a sweep of
  widths from `MIN_SIZE` up. It checks:
  - those painted-content checks;
  - a click on the chip opens the report and a second click closes it;
  - the Settings switch and the checkbox lie inside the window and are not
    elided.
- [x] Run the new test and see it fail for Russian at `MIN_SIZE` on the
  current header.
- [x] Add `Widths::chip_room` to `layout.rs`:
  - English is the fixed parts plus one character and the ellipsis;
  - Russian is the fixed parts plus the widest Russian chip label except
    `IndicatorDenied` and `IndicatorUnavailable`;
  - both are measured in the shipped fonts and documented like the other
    widths.
- [x] Add a pure `header_rows(room, chip_room) -> HeaderRows::{One, Two}`.
- [x] Make `header` compute the first row's room as today and, on `Two`,
  draw the chip on its own row under the first (left-aligned, the panel's
  width as its room). Record the choice for the tests.
- [x] Leave the chip's tooltip rule, look and sizes unchanged.
- [x] Add tests:
  - English stays on one row at `MIN_SIZE`, at `DEFAULT_SIZE` and across the
    sweep, with its chip rect and its labels unchanged.
  - Russian uses two rows at `MIN_SIZE` and `DEFAULT_SIZE`, and one row just
    past the threshold width; both sides of the threshold are exercised.
  - At `DEFAULT_SIZE`, every input whose English label is painted whole is
    painted whole in Russian too.
  - `chip_room` holds each of its labels whole, in each language.
- [x] Re-run the two minimum-size outcomes in Russian, each in its own
  fixture:
  - with the block and the note (no report, no Wayland notice, no message),
    the list keeps two row pitches;
  - in the overloaded fixture, every scroll area keeps a positive viewport
    and its last item can be reached.

  If the list's room falls short, fix it without changing any English height
  or any English test expectation.
  (Done: the block-and-note list keeps two row pitches in Russian. In the
  overloaded Russian fixture the chip row leaves the notices and the list
  about 2 pt each, both positive; the matrix now scrolls the notices by at
  most half their viewport (still 5 pt in English), so the install button
  and Dismiss are reached.)
- [x] Run the layout matrix in both languages at both sizes with the
  painted-content checks.
- [x] Run `cargo test --workspace`. It must pass.

### Task 8: Two more layout cases

**Files:**
- Modify: `crates/app/src/window/view/tests.rs`

- [x] Make the matrix's fixed-control check take the platform's hotkey style
  in place of the hard-coded `PLATFORM.style`.
- [x] Add the case of an editable window on the `DRIVER_PLATFORM` fixture, in
  both languages, both themes, at `MIN_SIZE` and `DEFAULT_SIZE`:
  - its own hotkey label style, the driver block shown with its install
    button, and the long binding;
  - the matrix's fixed-control checks pass;
  - the block's install button can be scrolled wholly into view.
- [x] Add the case of a broken config with a deliberately long path, in both
  languages, both themes and both sizes:
  - the banner's path is elided in the middle and its tooltip is the full
    path;
  - the path's rect does not overlap the Reload button's;
  - Reload can be scrolled wholly into view.
- [x] Run `cargo test --workspace`. It must pass.

### Task 9: Verify the acceptance criteria

- [x] Run `cargo fmt --all -- --check`.
- [x] Run `cargo clippy --workspace --all-targets`. It must give zero
  warnings.
- [x] Run `cargo test --workspace`.
- [x] Run `cargo check --workspace --target x86_64-pc-windows-msvc`.
- [x] Run `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`.
- [x] Run the driver's two checks:
  `RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom`
  and
  `RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`.
- [x] Confirm that every existing English layout test kept its expectations:
  no English assertion edited. (Only messages gained a language prefix;
  `a_chip_without_room_for_its_text_keeps_the_full_text_in_its_tooltip`
  keeps its assertions, but its fixture width moved from 405 pt, below
  `MIN_SIZE`, where English now takes the second row, and the matrix's
  notices scroll step stays 5 pt in English.)
- [x] Confirm that no Russian text tells the user to «перезагрузить» the
  config.
- [x] Confirm that each new rejection was shown to fail on a deliberately
  wrong input.
- [x] Confirm that test coverage of the changed modules meets 80%+.
  (Measured with `-C instrument-coverage` and Xcode's `llvm-profdata` and
  `llvm-cov`: every changed module is at 94–100 % of lines, except
  `app.rs` at 46 %, the winit shell, whose changes on this branch are all
  in its test module; the `Failed` arm of `log_install_step` they drive is
  covered.)

### Task 10: Update the documentation

- [ ] Update `CLAUDE.md`:
  - the header's behaviour: `Widths::chip_room`, `header_rows`, the Russian
    second row, English unchanged;
  - the chip's painted-content record and the matrix checks;
  - the two new layout cases;
  - the glossary note (reload «перечитать», restart «перезагрузить», the
    listed terms);
  - `BlockCustomNotFound`'s «» quoting;
  - the catalogue check: probes, the Cyrillic rule and its two exceptions,
    several paintings per entry, `fixed_ui_strings` taking the paintings from
    the catalogue;
  - the wider literal scan and its allowlist;
  - the typed `OsError`/`OsStep`/`ExtractError` of the installer's OS layer,
    the `FailReason` details and the `FakeOs` injection;
  - the `Debug` of `DeviceName` and `BackendDetail`;
  - `Excerpt`'s no-output distinction.
- [ ] Leave `README.md` unchanged: there is no user-facing change beyond the
  texts.
