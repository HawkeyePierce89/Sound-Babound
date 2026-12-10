//! The main window's layout, in points. Pure.
//!
//! The sound list has fixed columns for the Play button, the hotkey field
//! and the remove button, and a flexible name column that takes the rest of
//! the width, so the list never scrolls horizontally. Text that does not
//! fit is elided ([`elide_end`] for names, [`elide_middle`] for paths)
//! through a `measure` closure the view backs with the UI's font metrics;
//! the full text then goes into the tooltip.
//!
//! The fixed columns' widths depend on the language ([`Widths::of`]): the
//! English ones are the design's, the Russian ones were measured from the
//! Russian texts in the shipped fonts, with room for the icons, the dots
//! and the padding.

use crate::lang::Lang;

/// A size in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// The window's size when it is created.
pub const DEFAULT_SIZE: Size = Size {
    width: 600.0,
    height: 620.0,
};

/// The smallest size the window can be resized to.
pub const MIN_SIZE: Size = Size {
    width: 460.0,
    height: 380.0,
};

/// The margin around the window's content, on each side.
pub const MARGIN: f32 = 12.0;
/// The gap between two columns (the item spacing's width).
pub const COLUMN_GAP: f32 = 8.0;
/// The vertical gap between two items (the item spacing's height).
pub const ITEM_GAP: f32 = 6.0;
/// A hairline: the border under a row, a panel or a bar.
pub const HAIRLINE: f32 = 1.0;
/// The remove button column.
pub const REMOVE_WIDTH: f32 = 24.0;
/// The distance from one row of the sound list to the next, its hairline
/// included.
pub const ROW_PITCH: f32 = 30.0;
/// The height of a row's controls (Play, the name field, the hotkey field
/// and the remove button) and of the window's other interactive controls.
pub const CONTROL_HEIGHT: f32 = 22.0;
/// The room kept free at the right of a scrolling list for its scroll bar.
pub const SCROLL_GUTTER: f32 = 10.0;
/// The width of a scroll bar's thumb, inside its gutter.
pub const SCROLL_THUMB: f32 = 4.0;

/// The inner margin of the header and volume panels, on each side.
pub const PANEL_PADDING: f32 = 12.0;
/// The vertical gap between two rows of the volume panel.
pub const VOLUME_ROW_GAP: f32 = 4.0;
/// The message bar's padding above and below its text.
pub const MESSAGE_BAR_PADDING: f32 = 8.0;
/// The most lines the message bar shows; longer text is elided.
pub const MESSAGE_BAR_LINES: usize = 2;

/// The widths of the fixed cells whose texts depend on the language.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Widths {
    /// The Play/Stop button column: the icon, its gap and the longer of
    /// the two words, with some padding.
    pub play: f32,
    /// The hotkey field column, also the Stop all field: "Press a key…"
    /// after the armed dot, inside the field's padding.
    pub hotkey: f32,
    /// The volume panel's label column ("Sounds", "Sounds in call", "My
    /// mic in call").
    pub volume_label: f32,
    /// The volume panel's percent readout column ("400%").
    pub percent: f32,
    /// The least room the header's first row must leave the mic chip
    /// (after the title, the checkbox and the Settings switch) for the
    /// chip to stay on that row; with less, it goes alone onto a second
    /// row (see [`header_rows`]). It depends only on the language, never
    /// on the status, so the header does not jump when the status changes.
    pub chip_room: f32,
}

/// The design's widths, for English. The chip's room is its fixed parts
/// (the 8 pt padding on each side, the 9 pt dot, the two 6 pt gaps and
/// the 10 pt chevron: 47 pt) plus one character and the ellipsis ("M…",
/// 26 pt in the button font), measured in the shipped fonts: less than
/// the first row leaves at the minimum size (110 pt), so English never
/// stacks.
const ENGLISH: Widths = Widths {
    play: 56.0,
    hotkey: 140.0,
    volume_label: 112.0,
    percent: 44.0,
    chip_room: 74.0,
};

/// The Russian widths, measured in the shipped fonts: «Играть» (44 pt at
/// 14 pt) after the 10 pt icon and its 6 pt gap, with 6 pt on each side;
/// «Нажмите клавишу…» (133 pt) after the 6 pt armed dot and its gap,
/// inside the field's 8 pt padding on each side; «Мой микрофон в звонке»
/// (160 pt); and the same monospace "400%". The chip's room is its 47 pt
/// of fixed parts plus «Ошибка виртуального микрофона, см. журнал» (303
/// pt in the button font), the widest Russian chip label whose English
/// label shows whole at the default size (every one but the denied and
/// the unavailable microphone), so those labels show whole wherever the
/// chip stays on the first row.
const RUSSIAN: Widths = Widths {
    play: 72.0,
    hotkey: 164.0,
    volume_label: 164.0,
    percent: 44.0,
    chip_room: 350.0,
};

impl Widths {
    /// The widths for `lang`.
    pub const fn of(lang: Lang) -> Widths {
        match lang {
            Lang::En => ENGLISH,
            Lang::Ru => RUSSIAN,
        }
    }
}

/// How the header lays out the mic chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderRows {
    /// On the first row, between the checkbox and the Settings switch.
    One,
    /// Alone on a second row, under the first, with the panel's width.
    Two,
}

/// Where the chip goes, given the `room` the first row leaves it and the
/// language's [`Widths::chip_room`]: on the first row when the room holds
/// `chip_room`, otherwise on a second row. A NaN room counts as none.
pub fn header_rows(room: f32, chip_room: f32) -> HeaderRows {
    if room >= chip_room {
        HeaderRows::One
    } else {
        HeaderRows::Two
    }
}

/// The narrowest a volume slider may get at the window's minimum size.
#[cfg(test)]
pub const MIN_SLIDER_WIDTH: f32 = 150.0;

/// The page under the notices keeps about this many row pitches, besides
/// the toolbar, when the notices do not fit (see [`notices_cap`]).
const NOTICES_RESERVE_ROWS: f32 = 4.0;
/// The share of the window's height the mic report may take at most (see
/// [`report_cap`]).
const REPORT_SHARE: f32 = 0.3;
/// The report leaves the page under the fixed parts (the notices and the
/// list, or the settings) about this many row pitches, so each of the
/// page's scroll areas keeps a viewport that scrolls (see
/// [`report_cap`]).
const PAGE_RESERVE_ROWS: f32 = 2.0;

/// The ellipsis that replaces elided text.
pub const ELLIPSIS: char = '…';

/// The widths of the sound list's columns, in drawing order, left to
/// right: Play, the name, the hotkey field and the remove button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns {
    pub play: f32,
    pub name: f32,
    pub hotkey: f32,
    pub remove: f32,
}

/// Where each column starts, in points from the row's left edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnOffsets {
    pub play: f32,
    pub name: f32,
    pub hotkey: f32,
    pub remove: f32,
}

impl Columns {
    /// The width of every column plus the gaps between them.
    #[cfg(test)]
    pub fn total(&self) -> f32 {
        self.play + self.name + self.hotkey + self.remove + 3.0 * COLUMN_GAP
    }

    /// The x offset of each column from the row's left edge: the columns
    /// in drawing order, [`COLUMN_GAP`] apart.
    pub fn offsets(&self) -> ColumnOffsets {
        let play = 0.0;
        let name = play + self.play + COLUMN_GAP;
        let hotkey = name + self.name + COLUMN_GAP;
        let remove = hotkey + self.hotkey + COLUMN_GAP;
        ColumnOffsets {
            play,
            name,
            hotkey,
            remove,
        }
    }
}

/// The columns of a list `width` points wide (the window's inner width
/// minus the margins and the scroll gutter) in `lang`: the fixed columns,
/// and the rest for the name, never less than zero.
pub fn columns(width: f32, lang: Lang) -> Columns {
    let widths = Widths::of(lang);
    let fixed = widths.play + widths.hotkey + REMOVE_WIDTH + 3.0 * COLUMN_GAP;
    Columns {
        play: widths.play,
        name: (width - fixed).max(0.0),
        hotkey: widths.hotkey,
        remove: REMOVE_WIDTH,
    }
}

/// The widths of a volume row's cells, left to right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeColumns {
    pub label: f32,
    pub slider: f32,
    pub percent: f32,
}

impl VolumeColumns {
    /// The width of every cell plus the gaps between them.
    #[cfg(test)]
    pub fn total(&self) -> f32 {
        self.label + self.slider + self.percent + 2.0 * COLUMN_GAP
    }
}

/// The cells of a volume row `width` points wide in `lang`: the fixed
/// label and readout, and the rest for the slider, never less than zero.
pub fn volume_columns(width: f32, lang: Lang) -> VolumeColumns {
    let widths = Widths::of(lang);
    let fixed = widths.volume_label + widths.percent + 2.0 * COLUMN_GAP;
    VolumeColumns {
        label: widths.volume_label,
        slider: (width - fixed).max(0.0),
        percent: widths.percent,
    }
}

/// The width a volume row gets in a window `window_width` points wide:
/// inside the volume panel's padding (the panel spans the whole width and
/// has no group frame).
#[cfg(test)]
pub fn volume_width(window_width: f32) -> f32 {
    (window_width - 2.0 * PANEL_PADDING).max(0.0)
}

/// The width the sound list gets in a window `window_width` points wide.
#[cfg(test)]
pub fn list_width(window_width: f32) -> f32 {
    (window_width - 2.0 * MARGIN - SCROLL_GUTTER).max(0.0)
}

/// The most height the notices (the broken-config banner, the
/// missing-device block and the post-install note) may take of the
/// `available` height of the page, when `below` points of it go to what
/// sits between the notices and the page's scroll area (the gaps and, on
/// the list page, the toolbar): what is left after `below` and
/// [`NOTICES_RESERVE_ROWS`] row pitches, but never less than half of what
/// is left after `below`, so in a short window the notices and the page
/// under them both stay reachable.
pub fn notices_cap(available: f32, below: f32) -> f32 {
    let page = (available - below).max(0.0);
    (page - NOTICES_RESERVE_ROWS * ROW_PITCH).max(page / 2.0)
}

/// The most height the mic report may take in a window `window_height`
/// points high, where `other_fixed` is what the other fixed parts take
/// (the header row, the Wayland notice, the volume panel, the toolbar, the
/// message bar and the margins): [`REPORT_SHARE`] of the window, or what
/// the other parts and the page's [`PAGE_RESERVE_ROWS`] row pitches leave
/// if that is less, but never less than one `line_height`, so the report
/// can always scroll.
pub fn report_cap(window_height: f32, other_fixed: f32, line_height: f32) -> f32 {
    let reserve = PAGE_RESERVE_ROWS * ROW_PITCH;
    (REPORT_SHARE * window_height)
        .min(window_height - other_fixed - reserve)
        .max(line_height)
}

/// The message bar's height for text whose lines are `line_height` points
/// high: at most [`MESSAGE_BAR_LINES`] lines, its padding and the hairline
/// along its top.
pub fn message_bar_height(line_height: f32) -> f32 {
    MESSAGE_BAR_LINES as f32 * line_height + 2.0 * MESSAGE_BAR_PADDING + HAIRLINE
}

/// The x of a slider handle's centre for `position` on a slider over
/// `0..=max`, whose rect starts at `rect_left` and is `rect_width` by
/// `rect_height` points: egui's linear mapping, with a handle radius of
/// `rect_height / 2.5` and the centres ranging over the rect's width
/// shrunk by that radius on each side. A position outside the range (or
/// NaN, read as 0) is clamped to its end; a rect narrower than the handle
/// puts it at the middle.
pub fn slider_handle_x(
    rect_left: f32,
    rect_width: f32,
    rect_height: f32,
    position: f32,
    max: f32,
) -> f32 {
    let radius = rect_height / 2.5;
    let left = rect_left + radius;
    let right = rect_left + rect_width - radius;
    if right <= left {
        return rect_left + rect_width / 2.0;
    }
    let fraction = if max > 0.0 && position > 0.0 {
        (position / max).min(1.0)
    } else {
        0.0
    };
    left + fraction * (right - left)
}

/// Text fitted into a width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elided {
    /// The text to draw.
    pub text: String,
    /// The full text, when [`text`](Self::text) is elided.
    pub tooltip: Option<String>,
}

impl Elided {
    fn whole(text: &str) -> Elided {
        Elided {
            text: text.to_owned(),
            tooltip: None,
        }
    }

    fn cut(text: String, full: &str) -> Elided {
        Elided {
            text,
            tooltip: Some(full.to_owned()),
        }
    }
}

/// Fits `text` into `width` by cutting its end: the longest start of it
/// that, followed by [`ELLIPSIS`], `measure`s at most `width`. Text that
/// fits is kept whole; when not even the ellipsis fits, it alone is shown.
pub fn elide_end(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Elided {
    if measure(text) <= width {
        return Elided::whole(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let shown = |keep: usize| -> String {
        let mut shown: String = chars[..keep].iter().collect();
        shown.truncate(shown.trim_end().len());
        shown.push(ELLIPSIS);
        shown
    };
    let keep = longest(chars.len(), |keep| measure(&shown(keep)) <= width);
    Elided::cut(shown(keep), text)
}

/// Fits `text` into `width` by cutting its middle, keeping its start and
/// its end (for paths: the root and the file name): the most characters
/// that, around [`ELLIPSIS`], `measure` at most `width`, one more at the
/// end than at the start when odd. Text that fits is kept whole.
pub fn elide_middle(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Elided {
    if measure(text) <= width {
        return Elided::whole(text);
    }
    let chars: Vec<char> = text.chars().collect();
    let shown = |keep: usize| -> String {
        let head = keep / 2;
        let tail = keep - head;
        let mut shown: String = chars[..head].iter().collect();
        shown.push(ELLIPSIS);
        shown.extend(&chars[chars.len() - tail..]);
        shown
    };
    let keep = longest(chars.len(), |keep| measure(&shown(keep)) <= width);
    Elided::cut(shown(keep), text)
}

/// The largest `keep` below `len` for which `fits` holds, assuming it holds
/// for every smaller one; 0 if it holds for none.
fn longest(len: usize, fits: impl Fn(usize) -> bool) -> usize {
    // Invariant: `fits(low)` or `low == 0`; `!fits(high)` (`high == len`
    // does not fit, or the text would have been kept whole).
    let (mut low, mut high) = (0, len);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if fits(mid) {
            low = mid;
        } else {
            high = mid;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is 7 points wide.
    fn fixed(text: &str) -> f32 {
        text.chars().count() as f32 * 7.0
    }

    #[test]
    fn the_sizes_are_the_planned_ones() {
        assert_eq!(
            DEFAULT_SIZE,
            Size {
                width: 600.0,
                height: 620.0
            }
        );
        assert_eq!(
            MIN_SIZE,
            Size {
                width: 460.0,
                height: 380.0
            }
        );
        // The minimum height still shows a few rows.
        const { assert!(MIN_SIZE.height > 6.0 * ROW_PITCH) };
        assert_eq!(ROW_PITCH, 30.0);
        // A row's controls fit its pitch with its hairline and some air.
        const { assert!(CONTROL_HEIGHT >= 22.0 && CONTROL_HEIGHT <= 24.0) };
        const { assert!(CONTROL_HEIGHT + HAIRLINE < ROW_PITCH) };
        assert_eq!(SCROLL_GUTTER, 10.0);
        assert_eq!(SCROLL_THUMB, 4.0);
        const { assert!(SCROLL_THUMB < SCROLL_GUTTER) };
        assert_eq!((MARGIN, COLUMN_GAP, ITEM_GAP), (12.0, 8.0, 6.0));
        let english = Widths::of(Lang::En);
        assert_eq!(
            (english.play, english.hotkey, REMOVE_WIDTH),
            (56.0, 140.0, 24.0)
        );
        assert_eq!((english.volume_label, english.percent), (112.0, 44.0));
    }

    /// The Russian cells are never narrower than the English ones, and
    /// keep the measured room.
    #[test]
    fn the_russian_widths_are_the_measured_ones() {
        let (english, russian) = (Widths::of(Lang::En), Widths::of(Lang::Ru));
        assert_eq!(
            russian,
            Widths {
                play: 72.0,
                hotkey: 164.0,
                volume_label: 164.0,
                percent: 44.0,
                chip_room: 350.0,
            }
        );
        assert!(russian.play >= english.play);
        assert!(russian.chip_room >= english.chip_room);
        assert!(russian.hotkey >= english.hotkey);
        assert!(russian.volume_label >= english.volume_label);
        assert!(russian.percent >= english.percent);
    }

    /// The chip stays on the first row exactly when the room holds the
    /// language's chip room; a NaN room stacks it.
    #[test]
    fn the_chip_stacks_only_without_its_room() {
        assert_eq!(Widths::of(Lang::En).chip_room, 74.0);
        for lang in [Lang::En, Lang::Ru] {
            let need = Widths::of(lang).chip_room;
            assert_eq!(header_rows(need, need), HeaderRows::One, "{lang:?}");
            assert_eq!(header_rows(need + 0.5, need), HeaderRows::One);
            assert_eq!(header_rows(1e6, need), HeaderRows::One);
            assert_eq!(header_rows(need - 0.01, need), HeaderRows::Two);
            assert_eq!(header_rows(0.0, need), HeaderRows::Two);
            assert_eq!(header_rows(-20.0, need), HeaderRows::Two);
            assert_eq!(header_rows(f32::NAN, need), HeaderRows::Two);
        }
    }

    #[test]
    fn the_columns_fill_the_width_without_horizontal_scrolling() {
        for lang in [Lang::En, Lang::Ru] {
            let widths = Widths::of(lang);
            for window in [MIN_SIZE.width, DEFAULT_SIZE.width, 1200.0] {
                let width = list_width(window);
                let columns = columns(width, lang);
                assert_eq!(columns.total(), width, "{lang:?} window {window}");
                assert_eq!(columns.play, widths.play);
                assert_eq!(columns.hotkey, widths.hotkey);
                assert_eq!(columns.remove, REMOVE_WIDTH);
            }
            // Narrower than the fixed columns: the name gets nothing,
            // never a negative width.
            assert_eq!(columns(100.0, lang).name, 0.0);
        }
        // Even at the minimum size, the name column keeps a usable width.
        assert!(columns(list_width(MIN_SIZE.width), Lang::En).name >= 150.0);
        assert!(columns(list_width(MIN_SIZE.width), Lang::Ru).name >= 140.0);
        assert_eq!(list_width(10.0), 0.0);
    }

    #[test]
    fn the_column_sums_at_the_default_and_the_minimum_size() {
        // 600 - 2 · 12 - 10 = 566; the fixed columns and three gaps take
        // 56 + 140 + 24 + 24 = 244, the name the remaining 322.
        let default = columns(list_width(DEFAULT_SIZE.width), Lang::En);
        assert_eq!(list_width(DEFAULT_SIZE.width), 566.0);
        assert_eq!(default.name, 322.0);
        assert_eq!(default.total(), 566.0);
        // 460 - 24 - 10 = 426, the name 182.
        let min = columns(list_width(MIN_SIZE.width), Lang::En);
        assert_eq!(list_width(MIN_SIZE.width), 426.0);
        assert_eq!(min.name, 182.0);
        assert_eq!(min.total(), 426.0);
        // Russian: 72 + 164 + 24 + 24 = 284, the name 282 and 142.
        assert_eq!(columns(566.0, Lang::Ru).name, 282.0);
        assert_eq!(columns(426.0, Lang::Ru).name, 142.0);
    }

    #[test]
    fn the_columns_are_drawn_play_name_hotkey_remove() {
        let columns = columns(566.0, Lang::En);
        let offsets = columns.offsets();
        assert_eq!(
            offsets,
            ColumnOffsets {
                play: 0.0,
                name: 64.0,
                hotkey: 394.0,
                remove: 542.0,
            }
        );
        // Each column starts one gap after the one before it ends, and the
        // last one ends at the list's right edge.
        assert_eq!(offsets.name, offsets.play + columns.play + COLUMN_GAP);
        assert_eq!(offsets.hotkey, offsets.name + columns.name + COLUMN_GAP);
        assert_eq!(offsets.remove, offsets.hotkey + columns.hotkey + COLUMN_GAP);
        assert_eq!(offsets.remove + columns.remove, columns.total());
        // With no room for the name, the hotkey follows Play directly.
        let narrow = super::columns(100.0, Lang::En).offsets();
        assert_eq!(narrow.hotkey, Widths::of(Lang::En).play + 2.0 * COLUMN_GAP);
        // In Russian, Play is wider and the rest moves along.
        let russian = super::columns(566.0, Lang::Ru).offsets();
        assert_eq!(
            russian,
            ColumnOffsets {
                play: 0.0,
                name: 80.0,
                hotkey: 370.0,
                remove: 542.0,
            }
        );
    }

    #[test]
    fn the_notices_keep_four_rows_and_the_toolbar_or_half_the_page() {
        // Tall: everything but the toolbar and four row pitches.
        assert_eq!(notices_cap(600.0, 0.0), 480.0);
        assert_eq!(notices_cap(600.0, 30.0), 450.0);
        // At the boundary both rules give the same height.
        assert_eq!(notices_cap(270.0, 30.0), 120.0);
        assert_eq!(notices_cap(240.0, 0.0), 120.0);
        // Short: half of what the toolbar leaves.
        assert_eq!(notices_cap(200.0, 30.0), 85.0);
        assert_eq!(notices_cap(100.0, 0.0), 50.0);
        assert_eq!(notices_cap(60.0, 30.0), 15.0);
        // Less than the toolbar: nothing, never a negative height.
        assert_eq!(notices_cap(20.0, 30.0), 0.0);
        assert_eq!(notices_cap(0.0, 30.0), 0.0);
    }

    #[test]
    fn the_report_takes_a_share_of_the_window_or_what_is_left_but_one_line() {
        // A tall window: 30 % of it.
        assert_eq!(report_cap(1000.0, 300.0, 15.0), 300.0);
        // What the other parts and the page's two row pitches leave is
        // less than 30 %.
        assert_eq!(report_cap(1000.0, 800.0, 15.0), 140.0);
        // At the boundary both give the same.
        assert_eq!(report_cap(1000.0, 640.0, 15.0), 300.0);
        // Nothing left (or less than nothing): one line, so it can scroll.
        assert_eq!(report_cap(380.0, 320.0, 15.0), 15.0);
        assert_eq!(report_cap(380.0, 500.0, 15.0), 15.0);
        assert_eq!(report_cap(380.0, 310.0, 15.0), 15.0);
        assert_eq!(report_cap(380.0, 300.0, 15.0), 20.0);
        // The page's reserve is two row pitches.
        assert_eq!(report_cap(380.0, 360.0 - 2.0 * ROW_PITCH, 15.0), 20.0);
        // The floor also holds for a tiny window.
        assert_eq!(report_cap(10.0, 0.0, 15.0), 15.0);
    }

    #[test]
    fn the_message_bar_holds_two_lines_and_its_padding() {
        assert_eq!(message_bar_height(17.0), 2.0 * 17.0 + 16.0 + HAIRLINE);
        assert_eq!(message_bar_height(0.0), 16.0 + HAIRLINE);
        assert!(message_bar_height(17.0) < 3.0 * 17.0 + 16.0);
    }

    #[test]
    fn the_slider_handle_follows_egui_mapping() {
        // A rect from x 100, 200 wide, 20 high: radius 8, so the centres
        // range over 108..=292.
        let x = |position: f32| slider_handle_x(100.0, 200.0, 20.0, position, 2.0);
        assert_eq!(x(0.0), 108.0);
        assert_eq!(x(2.0), 292.0);
        assert_eq!(x(1.0), 200.0);
        assert_eq!(x(0.5), 154.0);
        // Above the maximum: clamped to the right end.
        assert_eq!(x(3.5), 292.0);
        assert_eq!(x(f32::INFINITY), 292.0);
        // Below zero or NaN: the left end.
        assert_eq!(x(-1.0), 108.0);
        assert_eq!(x(f32::NAN), 108.0);
        // A degenerate range puts every position at the left end.
        assert_eq!(slider_handle_x(100.0, 200.0, 20.0, 1.0, 0.0), 108.0);
        // A rect narrower than the handle: its middle.
        assert_eq!(slider_handle_x(100.0, 10.0, 20.0, 1.0, 2.0), 105.0);
    }

    /// At the minimum size, with the missing-device block and the
    /// post-install note shown (and no report, no Wayland notice and no
    /// message), the header row, the volume panel, the toolbar and the
    /// notices' cap leave the list at least two row pitches.
    #[test]
    fn the_list_keeps_two_rows_at_the_minimum_size() {
        // A caption line (11 points) is at most this high.
        const CAPTION_LINE: f32 = 14.0;
        let header_row = 2.0 * PANEL_PADDING + CONTROL_HEIGHT;
        // Sounds, the "Mic to call" caption, and the two call rows.
        let volume_panel =
            2.0 * PANEL_PADDING + 3.0 * CONTROL_HEIGHT + CAPTION_LINE + 3.0 * VOLUME_ROW_GAP;
        let surface_block = header_row + volume_panel + HAIRLINE;
        let toolbar = CONTROL_HEIGHT;
        // The central panel's margins.
        let available = MIN_SIZE.height - surface_block - 2.0 * MARGIN;
        // The notices, the toolbar and the list are one gap apart.
        let below = toolbar + 2.0 * ITEM_GAP;
        let notices = notices_cap(available, below);
        let list = available - notices - below;
        assert!(list >= 2.0 * ROW_PITCH, "list {list} of {available}");
    }

    #[test]
    fn the_volume_rows_fit_the_minimum_width() {
        for lang in [Lang::En, Lang::Ru] {
            let widths = Widths::of(lang);
            for window in [MIN_SIZE.width, DEFAULT_SIZE.width, 1200.0] {
                let width = volume_width(window);
                let columns = volume_columns(width, lang);
                assert_eq!(columns.total(), width, "{lang:?} window {window}");
                assert_eq!(columns.label, widths.volume_label);
                assert_eq!(columns.percent, widths.percent);
                assert!(
                    columns.slider >= MIN_SLIDER_WIDTH,
                    "{lang:?} window {window}"
                );
            }
            // Narrower than the fixed cells: the slider gets nothing,
            // never a negative width.
            assert_eq!(volume_columns(100.0, lang).slider, 0.0);
        }
        // 436 - 112 - 44 - 16 = 264 in English, 436 - 164 - 44 - 16 = 212
        // in Russian.
        assert_eq!(volume_columns(436.0, Lang::En).slider, 264.0);
        assert_eq!(volume_columns(436.0, Lang::Ru).slider, 212.0);
        assert_eq!(volume_width(10.0), 0.0);
    }

    #[test]
    fn text_that_fits_is_kept_whole() {
        assert_eq!(elide_end("Rimshot", 49.0, fixed), Elided::whole("Rimshot"));
        assert_eq!(
            elide_middle("/a/b.wav", 56.0, fixed),
            Elided::whole("/a/b.wav")
        );
        assert_eq!(elide_end("", 0.0, fixed), Elided::whole(""));
    }

    #[test]
    fn a_long_name_is_cut_at_the_end_with_the_full_text_as_tooltip() {
        let name = "A very long sound name that keeps on going and going forever";
        assert_eq!(name.chars().count(), 60);
        let elided = elide_end(name, 140.0, fixed);
        // 20 characters fit in 140 points: 19 of the name and the ellipsis
        // (the cut lands after a space, which is trimmed).
        assert!(fixed(&elided.text) <= 140.0);
        assert_eq!(elided.text, "A very long sound n…");
        assert_eq!(elided.tooltip.as_deref(), Some(name));
        // One point narrower loses a character; the trailing space goes.
        let narrower = elide_end(name, 139.0, fixed);
        assert_eq!(narrower.text, "A very long sound…");
    }

    #[test]
    fn a_long_path_is_cut_in_the_middle() {
        let path = "/Users/someone/Library/Sounds/collection/airhorns/really-loud-airhorn.wav";
        let elided = elide_middle(path, 210.0, fixed);
        assert!(fixed(&elided.text) <= 210.0);
        assert_eq!(elided.text.chars().count(), 30);
        assert_eq!(elided.text, "/Users/someone…oud-airhorn.wav");
        assert!(elided.text.ends_with(".wav"));
        assert_eq!(elided.tooltip.as_deref(), Some(path));
    }

    #[test]
    fn multibyte_text_is_cut_on_character_boundaries() {
        let name = "Ж".repeat(30);
        let elided = elide_end(&name, 70.0, fixed);
        assert_eq!(elided.text, format!("{}…", "Ж".repeat(9)));
        let elided = elide_middle(&name, 70.0, fixed);
        assert_eq!(elided.text, format!("{}…{}", "Ж".repeat(4), "Ж".repeat(5)));
    }

    #[test]
    fn when_nothing_fits_only_the_ellipsis_is_shown() {
        let elided = elide_end("Rimshot", 3.0, fixed);
        assert_eq!(elided.text, "…");
        assert_eq!(elided.tooltip.as_deref(), Some("Rimshot"));
        assert_eq!(elide_middle("Rimshot", 0.0, fixed).text, "…");
    }
}
