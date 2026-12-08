# Implement the "Quiet Console" design of the main window

## Overview

Restyle the egui main window to match the design in `design/exports/*.png`, in both the light and the dark theme. Everything ships in one change set:

- a pure token module holding the colours, the type scale and the radii;
- pure style decisions: for each state, which tokens a component uses and which icon it paints;
- egui visuals installed from the tokens for both themes;
- painted widgets: buttons, Play, the hotkey field, the checkbox, the chip, the slider, notice cards, the message bar, the tooltip and the icons;
- the new layout: one surface block for the header, the report and the volumes; a list toolbar; reordered rows; a settings card.

Behaviour stays as it is, except for the exceptions the ticket names:

- the focus order within a row;
- where "Add sound…" sits;
- the chip's tooltip while its text is elided;
- the report's adaptive height cap and its scrolling;
- the settings page's scroll area;
- the message bar's two-line limit.

The order in which a frame's intents are carried out does not change.

The overloaded 460x380 case was decided earlier, as follows.

- The report's height cap is `min(30 % of the window height, the height left after the header row, the Wayland notice, the volume panel, the toolbar, the message bar and the margins)`, and never less than one monospace line, so the report can always scroll.
- The list keeps its two-row-pitch minimum only in the existing test's setup: the block and the note shown, with no report, no Wayland notice and no message.
- In the overloaded case the list's viewport stays inside the window and scrolls, but it may be shorter than two row pitches.

## Context

- Files involved:
  - `crates/app/src/window/view.rs` (4114 lines; it becomes the `view/` directory);
  - `crates/app/src/window/layout.rs`, `device_block.rs`, `painter.rs`, `report.rs`, `mod.rs`;
  - new: `crates/app/src/window/tokens.rs` and `crates/app/src/window/style.rs`;
  - new under `view/`: `view/mod.rs`, `view/theme.rs`, `view/widgets.rs`, `view/tests.rs` (the tests may be split further into `view/tests/*.rs` by area);
  - `CLAUDE.md`, `README.md`.
- Related patterns:
  - Only the view and the painter know egui.
  - Pure decisions are tested without a context.
  - `#[cfg(test)]` `last_*` records on `WindowView` let headless tests assert what a frame drew.
  - Headless frames are driven by `frame`, `frame_sized`, `input_sized`, `FakeHost` and `FakeSpawner`.
  - The `Atom::paint` dot is the precedent for painting instead of using glyphs.
  - The font coverage table is `(text, family)`.
  - Edits go through `Intent`s, carried out after drawing, in order.
- egui facts the plan relies on (egui 0.37):
  - `Slider` paints its rail with `widgets.inactive.bg_fill`, the same fill as an inactive handle, so a surface handle on a track-coloured rail cannot come from visuals alone.
  - Its handle radius is `rect.height / 2.5`, and handle centres range over `rect.x_range().shrink(radius)`.
  - Tooltips use `Frame::popup` (`window_fill`, `window_stroke`, `popup_shadow`, `menu_corner_radius`).
  - `Response::lost_focus` also covers a focus transfer in the middle of a frame.
  - The painter currently clears with `Rgba::from(panel_fill)` (linear components). That is darker than the sRGB token, so the conversion gets corrected.
- Dependencies: none new. egui keeps its version and feature set.

## Development Approach

- **Testing approach**: Regular (code first, then tests, within each task).
- Complete each task fully before moving to the next.
- Follow `CLAUDE.md`, in particular "No real audio from agents":
  - never start the app, a window, `play` or `mic-check`, and never run `--ignored` tests;
  - the view runs only headlessly, with auditions going to the fake spawner.
- Inside `window/`, only `view/` and `painter.rs` know egui. `tokens.rs`, `style.rs`, `layout.rs` and `device_block.rs` stay pure and are tested on every OS.
- State-to-style decisions are pure functions that return token names (a `Token` enum) and shapes. The view converts a token to a `Color32` in exactly one function, in `view/theme.rs`.
- Headless tests set the theme explicitly (`ctx.set_theme(Theme::Light/Dark)`). They assert the looks the view recorded in `last_*` fields, not pixels.
- No `unwrap`/`expect` outside tests, and no `cfg(target_os)` in shared code.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**
- Gates after every task: everything in `CLAUDE.md` "Verification", plus `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`.

## Implementation Steps

### Task 1: Split the view into a `view/` module (pure move)

**Files:**
- Delete: `crates/app/src/window/view.rs`
- Create: `crates/app/src/window/view/mod.rs`, `crates/app/src/window/view/tests.rs` (or `view/tests/*.rs` split by area: header, list, volumes, notices, capture, fonts)
- Modify: `crates/app/src/app.rs` (only if a path changes; keep `window::view::{…}` re-exports the same)

- [x] Move the view's code to `view/mod.rs` and its test module to `view/tests.rs`, with no change in behaviour. Public items keep their paths (`window::view::setup_context`, `WindowView`, `PickerResult`, …).
- [x] Update the module doc ("only this module and the painter know egui").
- [x] Tests: the existing view tests pass unchanged after the move.
- [x] Run the gates; they must pass before Task 2.

### Task 2: Pure design tokens

**Files:**
- Create: `crates/app/src/window/tokens.rs`
- Modify: `crates/app/src/window/mod.rs`

- [x] Define the colour types:
  - `Rgb { r, g, b }` (u8) and `Rgba` for the shadow (black at 18 %);
  - `Theme::{Light, Dark}`;
  - a `Token` enum with every row of the table (Bg, Surface, Surface2, Border, BorderStrong, Track, Text, TextMuted, TextFaint, Accent, AccentHover, AccentText, AccentSoft, OnAccent, Success, SuccessDot, SuccessSoft, Warn, WarnSoft, Danger, DangerSoft, Shadow);
  - `Token::ALL`;
  - `tokens::color(theme, token) -> Rgba`, a single match holding the ticket's table.
- [x] Define the type scale as constants:
  - title 20, body 14, block text 13, small 12, caption 11 with letter spacing 0.8, monospace 12.5;
  - `CAPTION_LETTER_SPACING`.
- [x] Define the radii as constants: checkbox 4, field 5, button 6, card 8, chip 12, tooltip 6.
- [x] Define the tooltip shadow: offset 0/2, blur 8.
- [x] Add `contrast_ratio(a, b)`, the WCAG relative luminance with sRGB linearisation.
- [x] Add `clear_color(Rgb) -> [f32; 4]`, gamma-normalised components (`c / 255`, alpha 1), which is what `egui_glow`'s `clear` needs to show the token exactly.
- [x] Tests:
  - the full table, light and dark, equals the ticket for every token;
  - every pair in the acceptance list reaches at least 4.5:1 in both themes;
  - `clear_color` of `bg` gives each theme's components / 255.
- [x] Run the gates; they must pass before Task 3.

### Task 3: Pure layout changes

**Files:**
- Modify: `crates/app/src/window/layout.rs`

- [x] Change the row sizes:
  - `ROW_HEIGHT` 28 becomes `ROW_PITCH` 30, including the hairline;
  - add `CONTROL_HEIGHT` (22–24) for Play, the hotkey field, the name field and the remove button;
  - `SCROLL_GUTTER` 10 (replacing `SCROLL_BAR_WIDTH`) and `SCROLL_THUMB` 4.
- [x] Keep `MARGIN` 12, the item spacing 8 x 6 and the column widths 56/140/24 and 112/44.
- [x] `columns()` keeps giving the name column the rest of the width. Add the drawing order Play, name, hotkey, remove as `Columns` fields read left to right, plus a pure x-offset helper.
- [x] Remove `GROUP_INSET`. `volume_width` follows the new panel insets (no group frame).
- [x] Add `notices_cap(available, toolbar_height) = max(available - (toolbar_height + 4 · ROW_PITCH), available / 2)`.
- [x] Add `report_cap(window_height, other_fixed, line_height) = max(min(0.3 · window_height, window_height - other_fixed), line_height)`, where `other_fixed` covers the header row, the Wayland notice, the volume panel, the toolbar, the message bar and the margins (the earlier answer).
- [x] Add `message_bar_height(line_height)` for at most two lines plus padding.
- [x] Add the slider geometry, `slider_handle_x(rect_left, rect_width, rect_height, position, max)`, mirroring egui's mapping: radius `height / 2.5`, range shrunk by the radius.
- [x] Tests:
  - the column sums at `DEFAULT_SIZE` and `MIN_SIZE`;
  - `notices_cap` and `report_cap` at their boundaries, including the one-line floor;
  - `slider_handle_x` at 0, the maximum and above it (clamped to the right end);
  - a budget test: at `MIN_SIZE`, the header row, the volume panel, the toolbar and the notices cap leave at least two row pitches for the list in the existing test's setup;
  - update the existing layout tests that asserted the old sizes.
- [x] Run the gates; they must pass before Task 4.

### Task 4: Pure style decisions and status line kinds

**Files:**
- Create: `crates/app/src/window/style.rs`
- Modify: `crates/app/src/window/device_block.rs`, `crates/app/src/window/mod.rs`

- [x] In `style.rs`, write the pure functions, each returning `Token`s and shape enums (no egui):
  - `ButtonLook::of(kind: Primary|Secondary|SettingsSwitch{active}|Play{playing}, state{enabled, hovered, pressed, focused})`: fill, stroke, text, and an accent outline on focus;
  - `CheckboxLook::of(on, enabled, focused)`;
  - `chip_look(IndicatorState, report_open) -> ChipLook { fill, text, dot: Solid(SuccessDot|Danger) | HalfRing | EmptyRing, chevron: Up|Down }`;
  - `chip_tooltip(full_text, elided)`: the existing hint, or the full status text, a newline, then the hint;
  - `hotkey_field_look(capture state for this target, has_problem, label_empty, enabled) -> HotkeyFieldLook::{Armed, Requested, Problem, Binding, Empty{faint}}`, in the ticket's precedence order, with each look's fill, stroke (width 1 or 1.5, dashed or solid), text token, font (monospace for a binding) and dot;
  - `name_field_look(editable, blank, focused) -> Label | Field { stroke, width, fill }`, where danger wins over the focus outline;
  - `row_background(playing)`;
  - `SliderLook::of(enabled, dimmed)`: Normal, Dimmed (border-strong fill and ring, muted label and readout) or Disabled (track colours, faint label and readout);
  - `problem_dot(Problem | Refused)`;
  - `CardTone::{Danger, Warn, Accent, Success}` to its bar token;
  - `status_line_look(LineKind)`: spinner, muted dot, warn dot or danger dot, and the text token.
- [x] In `device_block.rs`:
  - add `LineKind::{Progress, Info, Warning, Problem}` to `StatusLine`, decided beside the existing text and `problem` flag (`problem` ⇔ `Problem`; the texts do not change);
  - in `AwaitingApproval`, `AWAITING_APPROVAL` is Progress and `DEVICE_SOFTWARE_NOTE` is Info;
  - Preparing, Installing, Finishing, Authorizing, ConfirmingRestart and DetectingDriver are Progress;
  - SetupSlow, RestartNeeded, every `DriverNotConfirmed` and AlreadyRunning are Warning;
  - add `InstallLines::tone()`: Danger if any line is a Problem, else Warn if any is a Warning, else Accent.
- [x] Tests:
  - every function over every input combination, including the hotkey field's precedence (armed beats problem, requested beats problem, problem beats binding, a refused binding looks like a binding);
  - the line kind and the card tone for every VB-CABLE and every driver `InstallState`/`OfferNote`;
  - the existing `device_block` tests keep passing.
- [x] Run the gates; they must pass before Task 5.

### Task 5: Theme installation and the painter's clear colour

**Files:**
- Create: `crates/app/src/window/view/theme.rs`
- Modify: `crates/app/src/window/view/mod.rs` (`setup_context`), `crates/app/src/window/painter.rs`

- [x] `theme.rs` holds:
  - the one conversion `color(theme, Token) -> Color32`;
  - `theme_of(egui::Theme) -> tokens::Theme`;
  - `visuals_for(Theme) -> Visuals`, built from the tokens:
    - `panel_fill` bg;
    - `window_fill` text, for the inverted tooltip, with no window stroke;
    - `popup_shadow` from the shadow token, offset 0/2, blur 8;
    - `menu_corner_radius` 6;
    - `extreme_bg_color` surface, `faint_bg_color` and `code_bg_color` surface-2;
    - every `widgets.*` fill, weak fill, stroke and text colour;
    - selection: fill accent-soft, stroke accent;
    - hyperlink accent-text, warn, error;
    - `slider_trailing_fill` off.
- [x] `setup_context` keeps `ThemePreference::System`. It installs `visuals_for(Light)` and `visuals_for(Dark)` with `set_visuals_of`, the type scale from `tokens`, the spacing (item spacing 8 x 6, interact height, scroll bar width 4 in a gutter of 10), and a caption text style.
- [x] Add tooltip helpers `tip(response, text)` and `disabled_tip(response, text)`. They draw the text in the `bg` token on the inverted frame. Every `on_hover_text` and `on_disabled_hover_text` in the view goes through them.
- [x] The painter clears with `tokens::clear_color(bg of the context's active theme)`, instead of `Rgba::from(panel_fill)`.
- [x] Tests:
  - for Light and Dark, the installed visuals' fills, strokes and text colours equal the token conversions (read back from a context after `setup_context`);
  - the text-level test reads the source of `view/` and `painter.rs`:
    - no `Color32::from_rgb*`, `from_gray`, `from_rgba*`, `Rgba::from_*`, hex literal or named `Color32::` constant outside `theme::color`;
    - `Color32::TRANSPARENT`, and `Color32::PLACEHOLDER` in the measuring helper, are allowed;
  - the painter's clear goes through `clear_color` (pure part in Task 2).
- [x] Run the gates; they must pass before Task 6.

### Task 6: Painted widgets and icons

**Files:**
- Create: `crates/app/src/window/view/widgets.rs`
- Modify: `crates/app/src/window/view/mod.rs`

- [x] Icons, painted with egui's painter from lines, circles, triangles and rounded rectangles (no glyphs):
  - triangle, square, cross, plus, check, chevron up and down;
  - solid dot, half-filled ring, empty ring;
  - `!` in a circle;
  - the spinner arc. Its angle comes from the pure `spinner_angle(time)`, and it requests a repaint while shown.
- [x] Widgets, each through `allocate_response` with `Sense::click()`, so focus, Space/Enter activation and accesskit work (`widget_info` with its label). Each paints from the Task 4 look of its state, drawing the accent focus outline when `has_focus`:
  - `button(kind, icon, text)`: primary, secondary and the Settings switch;
  - `play_button(playing)`;
  - `remove_button`;
  - `checkbox(on, label)`;
  - `hotkey_field(look, label)`: the label elided with the monospace font it is drawn in;
  - `chip(look, text, max_width)`: the text elided at the end, returning whether it was elided;
  - `link`;
  - `caption(text)`: 11 pt, upper case, letter spacing 0.8, with an optional hairline after it.
- [x] The slider: egui's `Slider` stays the interaction widget, with the same range, `step_by(0.01)`, `SliderClamping::Edits`, `show_value(false)` and the same draft and commit handling. It is drawn in a scope whose visuals make its own rail, fill and handle transparent. The view then paints, all from `SliderLook`, at `layout::slider_handle_x`:
  - the 4-high track;
  - the fill up to the handle;
  - the round handle (surface fill, ring).

  A gain above 200 % puts the handle at the right end.
- [x] Tests (headless, both themes):
  - each widget records its look in a `#[cfg(test)]` record: a focused button shows the outline look; a disabled widget does not take a click;
  - Space on a focused painted button produces its intent;
  - `spinner_angle` is pure and tested.
- [x] Run the gates; they must pass before Task 7.

### Task 7: Header, report panel and volume panel

**Files:**
- Modify: `crates/app/src/window/view/mod.rs`, view tests

- [x] The header row, the Wayland notice (a muted line), the report and, on the list page, the volume panel share one `surface` block (the header and volume panels with a surface fill and inner margin 12), with a `border` hairline under the last of them. The rest of the window is `bg`.
- [x] The header row:
  - the title at 20;
  - the painted "Mic to call" checkbox, with the same enabled rule and refusal tooltip;
  - the chip, given the width left after Settings, so it never pushes Settings out (elided text, the `chip_tooltip`);
  - the Settings switch at the right edge.
- [x] The report panel: a surface-2 inset, radius 8, monospace wrapped text, in a vertical `ScrollArea` capped at `layout::report_cap`.
  - `other_fixed` is measured from this frame's Wayland galley, the volume panel's height, the toolbar's height, `message_bar_height` when a message shows, and the margins.
  - Checking shows the spinner and muted "Checking…".
  - The report text is unchanged and not coloured.
- [x] The volume panel:
  - the "Sounds" row;
  - the caption row (`MIC_BOX_LABEL` upper-cased for display, with the hairline as the separator, followed by "off" in muted text while the mic is off);
  - the two call rows;
  - no group frame;
  - right-aligned monospace readouts;
  - dimmed or disabled per `SliderLook`.
- [x] Tests:
  - the chip in its four states: look, dot shape and text in both themes; the chevron up and down with the report closed and open; the tooltip without elision, and with elision in a narrow window, where Settings stays inside the window;
  - the report open, checking, and longer than its cap (its viewport equals the cap and scrolls);
  - the dimmed and the disabled slider, and a gain above 200 % (handle at the right end, "350%" readout);
  - the existing slider drag, commit and no-op tests updated to derive pointer positions from `layout::slider_handle_x`, including that a press at the painted handle's centre makes no edit;
  - the existing header-extent and group-frame assertions updated to the new look, with no behavioural assertion removed.
- [x] Run the gates; they must pass before Task 8.

### Task 8: List toolbar and list rows

**Files:**
- Modify: `crates/app/src/window/view/mod.rs`, view tests

- [x] The toolbar, above the list's scroll area and outside it ("Add sound…" leaves the bottom of the list):
  - the caption "SOUNDS" and the row count (muted) at the left;
  - "Add sound…" (secondary button with a painted plus) at the right, enabled exactly when `model.editable() && !picker_open`.
- [x] Rows:
  - drawing order Play, name, hotkey, remove at `CONTROL_HEIGHT` in a `ROW_PITCH` with a `border` hairline under each;
  - the playing row gets an accent-soft background, painted behind it through a reserved shape index;
  - the name is a styled `TextEdit` per `name_field_look` (scoped visuals: surface fill, accent focus stroke, a 1.5 danger stroke on danger-soft for a blank name even while focused), or an elided label;
  - the hotkey field per `hotkey_field_look`;
  - the remove cross only where `row.removable`.
- [x] Problem lines and the "saved but unavailable" note go under the row, from the name column's left edge to the row's right edge, wrapped, each with a danger or warn dot.
- [x] Intent order, so that the order in which a frame's intents are carried out is what it is now:
  - each row buffers its intents and pushes them in the old order (name, Play, hotkey, remove);
  - the toolbar's `AddSound` is held and pushed after every row's intents.
- [x] The list's `ScrollArea` uses the 10 gutter and the 4-wide thumb and never scrolls horizontally.
- [x] Tests:
  - the toolbar's count, and "Add sound…" disabled with a broken config and while a picker is open;
  - the Play and Stop looks and the playing row's background;
  - the five hotkey field states and their precedence in a row;
  - the name field for an editable row, a blank name (focused and not), a canonical row and a broken config;
  - a view-driven test, with pointer and keyboard input only, the view producing the intents and auditions going to the fake spawner: typing into a row's name, then clicking that row's Play, its remove, or "Add sound…" saves the rename first (the host's edit log order, the audition's name, the picker request after the edit);
  - at `DEFAULT_SIZE` every built-in label fits its name column without elision;
  - update the old "Add sound… under the list" position assertions.
- [x] Run the gates; they must pass before Task 9.

### Task 9: Notices: cards, banner, missing-device block, note, message bar

**Files:**
- Modify: `crates/app/src/window/view/mod.rs`, view tests

- [x] A notice card is a `Frame`: surface fill, radius 8, border stroke, and a 3-wide bar down its left edge in the card's tone.
- [x] The banner (danger card):
  - `BROKEN_TEXT`;
  - the error text in monospace on a danger-soft inset;
  - the path in muted monospace, `elide_middle` measured with the monospace font;
  - Reload (secondary) at the bottom right.
- [x] The missing-device block, toned by `InstallLines::tone()`:
  - its lines at 13, the links in accent-text;
  - the status lines with their kind's icon and colour;
  - the install button (primary) at the bottom left.
- [x] The post-install note (success card), with Dismiss (secondary, outlined) at the bottom right and its warn and danger lines as now.
- [x] The notices scroll area uses `layout::notices_cap` with the toolbar's height on the list page.
- [x] The message bar: a bottom panel, full width, danger-soft with a danger top border, the painted `!` circle, the text limited to two rows and elided at the end (`TextWrapping { max_rows: 2, overflow_character: '…' }`, with the full text as its tooltip when elided), and the painted cross to dismiss (tooltip "Dismiss").
- [x] Tests:
  - every card tone, and every status line kind and its icon, for the VB-CABLE states and the driver states (recorded looks);
  - the banner's monospace error and its elided path;
  - the note's Dismiss button;
  - the message bar: a short message, and a several-kilobyte message (two rows, elided, the tooltip recorded);
  - the existing block, note and link tests updated only where they asserted the old frame or colours.
- [x] Run the gates; they must pass before Task 10.

### Task 10: Settings page

**Files:**
- Modify: `crates/app/src/window/view/mod.rs`, view tests

- [x] The settings page sits in its own vertical `ScrollArea`:
  - the "SETTINGS" caption;
  - one card with two rows split by a hairline:
    - "Minimize to tray": the painted checkbox, with the existing explanation (`MINIMIZE_TOOLTIP`'s text) as a muted line, and the existing tooltip kept;
    - "Stop all hotkey": the new muted line "Stops every sound that is playing. Click the field, then press the hotkey; Escape clears it.", with the hotkey field at the right;
  - the Stop all problem line and the refused note sit under its row with the list's dots.
- [x] Tests:
  - the five hotkey field states and their precedence for Stop all;
  - a fixture with a Stop all problem (danger look plus problem line);
  - a separate fixture with a refused Stop all (binding look plus warn note);
  - the existing settings tests (capture, view switch, minimize edit) keep passing.
- [x] Run the gates; they must pass before Task 11.

### Task 11: Minimum size, fonts and the full headless passes

**Files:**
- Modify: view tests

- [x] At 460x380, in each theme, run headless passes on the list page and on the settings page, with a report longer than its cap, the Wayland notice, the device block, the post-install note and a message of several kilobytes. Assert that:
  - the header row, the volume panel (list page), the toolbar and the message bar lie wholly inside the window;
  - every scroll area's viewport lies inside the window;
  - nothing overflows horizontally;
  - the list never scrolls horizontally;
  - the slider is at least `MIN_SLIDER_WIDTH` wide;
  - every scrolled item is reachable by scrolling.
- [x] The existing test with the block and the note keeps the list viewport at least two row pitches high. In the overloaded case the list viewport stays inside the window (the earlier answer).
- [x] "400%" fits `PERCENT_WIDTH` in the monospace font.
- [x] The font coverage table:
  - lists every new fixed text ("SOUNDS", "SETTINGS", "off", the Stop all help line, the upper-cased "MIC TO CALL");
  - checks hotkey labels, percent readouts, a mic report and a path in the monospace family.
- [x] Run the gates; they must pass before Task 12.
- Found by the pass and fixed: the report's cap left the notices and the list no room, and egui's 64-point default minimum for scroll areas then pushed the toolbar and the list past the window. Now `report_cap` also leaves the page `PAGE_RESERVE_ROWS` (2) row pitches; `notices_cap` halves what is left after the parts below the notices (the gap and the toolbar); the notices, the list and the settings scroll areas have no minimum height; the report's accounting counts the inset's stroke; the toolbar is one item gap above the list (the extra `add_space` is gone). In the overloaded case the notices and the list keep about 16 points each and scroll; an item taller than that shows its top and then its bottom edge.

### Task 12: Verify acceptance criteria

- [x] Walk through the ticket's acceptance list and confirm that each item has its test: the token table; the contrast pairs; the visuals per theme; the clear colour; the colour-literal scan; the headless state coverage; the view-driven intent order; the slider tests; the fonts; the 460x380 passes. (token table and contrast: `tokens::tests::the_table_holds_every_token_in_both_themes`, `the_design_pairs_reach_wcag_aa_in_both_themes`; visuals: `theme::tests::the_installed_visuals_are_the_tokens`; clear colour: `the_clear_colour_of_bg_is_its_components_over_255`, `the_painter_clears_with_the_bg_token`; literal scan: `no_colour_literal_outside_the_conversion`; states: the chip, report, slider, toolbar, row, hotkey field, name field, card, banner, note, message bar and settings view tests; intent order: `a_click_after_typing_a_name_saves_the_rename_first`; sliders: the slider drag, commit, no-op and above-range tests; fonts: `the_shipped_fonts_cover_every_fixed_ui_string` and the "400%" check; 460x380: `everything_fits_and_scrolls_at_the_overloaded_minimum_size`)
- [x] Run the full test suite: `cargo test --workspace`.
- [x] Run the linters:
  - `cargo fmt --all -- --check`;
  - `cargo clippy --workspace --all-targets`;
  - `cargo check --workspace --target x86_64-pc-windows-msvc`;
  - `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`;
  - the driver's loom and no-panic checks from "Verification".
- [x] Confirm that every new pure module (`tokens.rs`, `style.rs`, the new `layout.rs` and `device_block.rs` functions) has 80 %+ test coverage. (measured with `-C instrument-coverage` and Xcode's llvm-cov over the window tests, non-test lines only: `tokens.rs` 100 %, `style.rs` 100 %, `layout.rs` 100 %, `device_block.rs` 100 %)

### Task 13: Update documentation

- [ ] `CLAUDE.md`:
  - describe `window/tokens.rs` and `window/style.rs`;
  - describe `view/` (`mod.rs`, `theme.rs`, `widgets.rs`, the tests) in place of `view.rs`, and say that only `view/` and `painter.rs` know egui;
  - list the changed layout constants (`ROW_PITCH`, `CONTROL_HEIGHT`, `SCROLL_GUTTER`, `SCROLL_THUMB`, `notices_cap`, `report_cap`, `message_bar_height`, `slider_handle_x`; `GROUP_INSET` removed);
  - describe the list toolbar, the status line kinds and the card tone, and the restyled components (painted widgets, the slider painted over egui's interaction, the inverted tooltip, the painter's clear from `bg`);
  - write all of it in the file's existing style.
- [ ] `README.md`: "Add sound…" is in the toolbar above the list, no longer under it.
