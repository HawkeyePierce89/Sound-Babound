# Acceptance follow-ups for the "Quiet Console" window

## Overview

Fix the five defects that the acceptance review of the redesigned main window found, on branch `task/window-redesign`. Nothing else changes.

1. Throttle the spinner's repaint. A visible arc asks for the next frame after a fixed interval of about 33 ms. An arc that is not visible asks for nothing.
2. Make a disabled hotkey field look disabled in every state.
3. Paint the accent focus outline on a focused link.
4. Replace egui's own elision tooltip on the row name label and the broken config's path with the view's tooltip, shown whenever the drawn text is not the full text.
5. Clamp the mic chip to the room it is given and paint nothing outside its rectangle.

## Context

- Files involved:
  - `crates/app/src/window/view/widgets.rs`: `spinner`, `marked_line` / `status_line`, `paint_spinner`, `spinner_angle`, `Link`, `chip`, `HotkeyField`, the test-only `record` / `records` / `clear_records`, and the widget tests
  - `crates/app/src/window/style.rs`: `hotkey_field_look`, `HotkeyFieldLook` and its tests
  - `crates/app/src/window/view/mod.rs`: `hotkey_field` (the text for each look), the row name `NameLook::Label` cell (around `Label::new(...).truncate()`), the banner's path label, and the chip call site with `chip_tooltip`
  - `crates/app/src/window/view/tests.rs`: the headless view tests (`frame`, `frame_sized`, `painted`, `painted_texts`, `flat_shapes`, and the tooltip-hover pattern from `the_minimize_box_keeps_its_tooltip`)
  - `CLAUDE.md`: the `window/` paragraphs on `style.rs` and `view/` (widgets, spinner, link, chip, hotkey field look)
- Related patterns:
  - Widgets record what they drew for tests through `#[cfg(test)] record(...)` and `widgets::records()`.
  - Focus is painted with `paint_focus(..., (enabled && response.has_focus()).then_some(FOCUS_OUTLINE))`.
  - Tooltips go through the `theme::Tips` trait (`tip`, `disabled_tip`).
  - Headless tests run `ctx.run_ui(RawInput, ...)` and inspect the shapes.
- egui 0.37 facts the plan relies on:
  - `Label::show_tooltip_when_elided(false)` exists.
  - `Galley::elided` says whether egui cut the text.
  - `WidgetText::into_galley(ui, Some(TextWrapMode::Truncate), width, font)` lays text out the way a truncating label does.
  - `Label::new(Arc<Galley>)` uses that galley as it is.
  - `Context::request_repaint_after(d)` lowers the pass's `repaint_delay` to `d`, which shows in `FullOutput.viewport_output[&ViewportId::ROOT].repaint_delay`.
  - A fresh context has an immediate repaint outstanding: a request with zero delay sets `outstanding = 1`. Tests must run frames until the output's `repaint_delay` is `Duration::MAX` before they observe anything.
  - A painted text shape carries its galley's full `job.text` even when the galley is elided. A tooltip test must therefore tell the tooltip's text shape from the label's own: by its colour (the `bg` token at `SMALL_SIZE`, the view's tooltip look) and by its position outside the label's rect.
- Dependencies: none new.

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next.
- Follow `CLAUDE.md`, in particular "No real audio from agents":
  - Never start the app, a window, `play` or `mic-check`.
  - Never run a test with `--ignored`.
  - Exercise the view only headlessly, with auditions going to the fake spawner.
- An app instance built from this branch may be running on this machine. Do not start, stop or signal it, and do not touch `target/release`.
- Inside `window/`, only `view/` and `painter.rs` know egui. Style decisions stay pure in `style.rs`.
- No `unwrap`/`expect` outside tests, and no `cfg(target_os)` in shared code.
- `app.rs` is not changed. Skipping frames of a minimized window is out of scope.
- No existing behavioural assertion is removed. Assertions are only changed where a requirement says so, or made stricter.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: Throttle the spinner's repaint

**Files:**
- Modify: `crates/app/src/window/view/widgets.rs`
- Modify: `crates/app/src/window/view/tests.rs`

- [x] add one named constant in `widgets.rs`, `SPINNER_FRAME: Duration = Duration::from_millis(33)`, documented as the delay before a visible spinner's next frame
- [x] add one private helper used by both spinner places:
  - it takes the ui, the painter, the arc's own rect and the colour
  - only when `ui.is_rect_visible(arc)` holds, it paints the arc with `paint_spinner` at `spinner_angle(input.time)` and calls `ctx.request_repaint_after(SPINNER_FRAME)`
  - otherwise it does nothing
  - neither spinner place calls `request_repaint()` any more
- [x] `spinner`: call the helper with its allocated rect
- [x] `marked_line`:
  - compute the marker rect from the line's rect first
  - paint the line's text and a dot marker while the line's rect is visible, as now
  - for a `LineMarker::Spinner`, call the helper with the marker rect, so the decision rests on the arc's own rect and not on the wrapped line
- [x] add test-only recording, cleared by `clear_records`: `#[cfg(test)]` the helper records each repaint request as `(arc rect, delay)` through a `spinner_requests()` accessor
- [x] update `the_spinner_asks_for_the_next_frame`:
  - keep its `has_requested_repaint` assertion
  - first settle the context: run frames without the spinner until `repaint_delay` is `Duration::MAX`, with a bounded loop
  - then assert that the spinner frame's output `repaint_delay == SPINNER_FRAME` (not zero) and that exactly one request with `SPINNER_FRAME` was recorded
- [x] add a test that does the same for a `status_line` with a `LineMarker::Spinner` look, on a settled context: delay `SPINNER_FRAME`, one recorded request whose rect is the marker's
- [x] add a test of a long, wrapped spinner status line inside a fixed-height vertical `ScrollArea`, scrolled with a set offset so that its first row (the arc) is out of view while later text rows are still visible:
  - check that the line's text is painted
  - check that no spinner request is recorded and that, on a settled context, the frame's `repaint_delay` stays `Duration::MAX`
- [x] add a test that a settled frame with only non-spinner widgets (a dot status line, a button) records no spinner request and leaves `repaint_delay` at `Duration::MAX`
- [x] keep `the_spinner_angle_turns_once_per_period` unchanged: the angle still comes from the pure function
- [x] in `view/tests.rs`, add view-level tests:
  - the open report showing "Checking…" records one spinner request with `SPINNER_FRAME`, and none once the report text is shown
  - an install block on a progress step (a fake host whose install state is, for example, preparing) records one request with `SPINNER_FRAME` from its status line
  - a default list-page frame records none
- [x] run `cargo test -p sound-babound` and make sure it passes before Task 2

### Task 2: Give a disabled hotkey field its disabled look in every state

**Files:**
- Modify: `crates/app/src/window/style.rs`
- Modify: `crates/app/src/window/view/mod.rs`
- Modify: `crates/app/src/window/view/widgets.rs` (tests)
- Modify: `crates/app/src/window/view/tests.rs`

- [x] change `HotkeyFieldLook::Binding` to `Binding { faint: bool }`, next to the existing `Empty { faint }`
  - `Binding { faint: true }` keeps the binding's fill (surface-2), no outline and the monospace font, and takes `text()` `TextFaint`
  - `Binding { faint: false }` is unchanged
- [x] in `hotkey_field_look`, decide on `enabled` first:
  - when disabled, the capture is ignored, since a disabled field can be neither requested nor armed; this keeps a defined result for those inputs
  - a disabled field whose label is not empty (a binding, or a problem) gives `Binding { faint: true }`, so it has no danger outline and no danger-soft tint
  - a disabled field with an empty label gives `Empty { faint: true }`, which keeps its dashed border
  - when enabled, the precedence is unchanged: armed, requested, problem, `Binding { faint: false }`, `Empty { faint: false }`
  - update the doc comments to match
- [x] in `view/mod.rs`, `hotkey_field`: map `Binding { .. }` (and `Problem`) to the label and `Empty { .. }` to "None"; no other change
- [x] style tests:
  - rewrite `the_hotkey_field_follows_the_first_matching_state` so it covers every combination of capture (`None`, `Requested`, `Armed`), `has_problem`, `label_empty` and `enabled`, with the new disabled results
  - the enabled expectations stay exactly as before, and the refused-binding assertion becomes `Binding { faint: false }`
  - extend `each_hotkey_field_look_has_its_tokens_font_and_dot` to cover `Binding { faint }` for both values: fill surface-2, no stroke, monospace, no dot, text `Text` or `TextFaint`
- [x] update the existing assertions that name `HotkeyFieldLook::Binding` in `widgets.rs` and `view/tests.rs` to `Binding { faint: false }` (they are enabled fields)
- [x] add a headless view test of a broken config (reload with an error) on a config with a bound row and a clashing row:
  - after the reload, the bound row's field and the clashing row's field (labels not empty) both record `Binding { faint: true }`, disabled
  - their painted text is `TextFaint`
  - no danger stroke and no danger-soft fill is painted in their rects
  - the empty field records `Empty { faint: true }`
  - note: while broken the model shows only the bindings the board claimed, so the clashing row's label is empty and its field records `Empty { faint: true }` ("None", faint, no danger outline or tint); the disabled problem with a label is covered by the style test
- [x] run `cargo test -p sound-babound` and make sure it passes before Task 3

### Task 3: Focus outline on a focused link

**Files:**
- Modify: `crates/app/src/window/view/widgets.rs`

- [x] in `Link::ui`, compute `focus = (enabled && response.has_focus()).then_some(FOCUS_OUTLINE)`, as the other painted controls do, and paint it with `paint_focus(&painter, theme, rect, 0, focus)` while the rect is visible. Keep the underline on hover and on focus as it is
- [x] add a widget test in both themes:
  - focus a link through `memory.request_focus(record.id)` and run a frame
  - check that the shapes hold the accent focus stroke around the link's rect, expanded by `FOCUS_GAP`
  - check that they hold the underline segment in accent-text along its bottom
  - an unfocused, unhovered link paints neither
- [x] run `cargo test -p sound-babound` and make sure it passes before Task 4

### Task 4: The view's tooltip instead of egui's on the name label and the path

**Files:**
- Modify: `crates/app/src/window/view/mod.rs`
- Modify: `crates/app/src/window/view/tests.rs`

- [x] add one private helper in `view/mod.rs` for the shortened labels:
  - it lays out the shortened `RichText` with `WidgetText::into_galley(ui, Some(TextWrapMode::Truncate), ui.available_width(), font)`, which is the width the truncating label used before, so the layout does not change
  - it adds `Label::new(galley.clone()).show_tooltip_when_elided(false)`, which turns egui's own tooltip off
  - it shows the full text through `Tips::tip` when the view shortened the text (`Elided::tooltip`) or when `galley.elided` says egui cut it
- [x] use the helper for the row name in `NameLook::Label` (full text: the row's name) and for the banner's path (full text: the path), replacing the two `Label::new(...).truncate()` calls and their conditional `tip`
- [x] add a test helper that hovers a rect past the tooltip delay and returns the frame's flattened shapes (the stepped-time pattern of `the_minimize_box_keeps_its_tooltip`). Tooltip text shapes are counted as text shapes painted in the tooltip look (the `bg` token, `SMALL_SIZE`) outside the hovered label's rect, because the label's own elided galley also carries the full `job.text`
- [x] add headless tests in both themes, each asserting that exactly one tooltip text is painted, that it equals the full text, and that it is drawn in the tooltip look (the view's, not egui's in the label's colours):
  - a row name the view shortens (a long name on a canonical-like label row of a broken config)
  - a row name only egui cuts (a short name with a line break, such as "Line one\nLine two")
  - a broken config's long path the view shortens
  - a path with a line break that only egui cuts
- [x] run `cargo test -p sound-babound` and make sure it passes before Task 5

### Task 5: Clamp the mic chip to its room

**Files:**
- Modify: `crates/app/src/window/view/widgets.rs`
- Modify: `crates/app/src/window/view/tests.rs` (if a view-level check is needed)

- [x] in `chip`:
  - allocate `min(fixed + text width, max_width.max(0.0))`
  - when the room after the fixed parts (padding, dot, the two gaps, chevron) cannot hold the elided text, which happens when `elide_end` returns a lone ellipsis wider than the room, leave the text out and report the chip as elided, so `chip_tooltip` carries the full status text
  - paint the fill, dot, text and chevron with a painter clipped to the allocated rect intersected with the current clip rect, so fixed parts that do not fit are clipped
  - the focus outline keeps its `FOCUS_GAP` outside the rect, as on every painted control
- [x] add widget tests in both themes, for a room between the fixed width and the fixed width plus the ellipsis, and for a room smaller than the fixed width (including 0):
  - the response's rect width is at most the room
  - every painted shape's visual bounds, intersected with its clip rect, lie inside the response's rect (within 0.01)
  - no text is painted
  - the record says `elided: true`
- [x] keep `the_chip_elides_its_text_to_its_width` and the view's chip tests unchanged, and add a view-level assertion that the chip tooltip is `chip_tooltip(full, true)` when the chip is given too little room, if the existing view tests do not already cover that path
- [x] run `cargo test -p sound-babound` and make sure it passes before Task 6

### Task 6: Verify acceptance criteria

- [x] `cargo fmt --all -- --check`
- [x] `cargo clippy --workspace --all-targets`, with zero warnings
- [x] `cargo test --workspace`
- [x] `cargo check --workspace --target x86_64-pc-windows-msvc`
- [x] `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
- [x] `RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom`
- [x] `RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic`
- [x] check each acceptance criterion against the tests added in Tasks 1–5, and confirm with `git diff` that no existing behavioural assertion was removed

### Task 7: Update documentation

- [ ] `CLAUDE.md`, `style.rs` paragraph:
  - `hotkey_field_look` takes `enabled` first: a disabled field ignores the capture, and gives `Binding { faint: true }` for a non-empty label (a problem included) or `Empty { faint: true }`
  - the look list becomes `Binding { faint }`
- [ ] `CLAUDE.md`, `view/` paragraph:
  - the spinner arc requests the next frame after `SPINNER_FRAME` (33 ms) only while its own arc is visible, in `spinner` and in the status line marker alike; this replaces "requesting a repaint while shown"
  - `link` paints the accent focus outline while focused and keeps its underline on hover and focus
  - the chip's allocation is clamped to the room given, its parts are clipped to its rect, and its text is left out when even the ellipsis does not fit (an elided chip)
  - the row name label and the banner's path are drawn through the view's truncating-label helper, with egui's elision tooltip turned off and the view's tooltip shown whenever the drawn text is not the full text
- [ ] no `README.md` change: nothing here is visible to users
