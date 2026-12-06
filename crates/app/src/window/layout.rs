//! The main window's layout, in points. Pure.
//!
//! The sound list has fixed columns for the Play button, the hotkey field
//! and the remove button, and a flexible name column that takes the rest of
//! the width, so the list never scrolls horizontally. Text that does not
//! fit is elided ([`elide_end`] for names, [`elide_middle`] for paths)
//! through a `measure` closure the view backs with the UI's font metrics;
//! the full text then goes into the tooltip.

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
/// The gap between two columns.
pub const COLUMN_GAP: f32 = 8.0;
/// The Play/Stop button column.
pub const PLAY_WIDTH: f32 = 56.0;
/// The hotkey field column.
pub const HOTKEY_WIDTH: f32 = 140.0;
/// The remove button column.
pub const REMOVE_WIDTH: f32 = 24.0;
/// Every row of the sound list has this height.
pub const ROW_HEIGHT: f32 = 28.0;
/// The vertical scroll bar's width, kept free at the right of the list.
pub const SCROLL_BAR_WIDTH: f32 = 10.0;

/// The volume panel's label column ("Sounds", "Sounds in call", "My mic
/// in call").
pub const VOLUME_LABEL_WIDTH: f32 = 112.0;
/// The volume panel's percent readout column ("400%").
pub const PERCENT_WIDTH: f32 = 44.0;
/// The narrowest a volume slider may get at the window's minimum size.
#[cfg(test)]
pub const MIN_SLIDER_WIDTH: f32 = 150.0;
/// What a group frame takes on each side: its inner margin and stroke.
#[cfg(test)]
pub const GROUP_INSET: f32 = 7.0;

/// The ellipsis that replaces elided text.
pub const ELLIPSIS: char = '…';

/// The widths of the sound list's columns, left to right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Columns {
    pub name: f32,
    pub play: f32,
    pub hotkey: f32,
    pub remove: f32,
}

impl Columns {
    /// The width of every column plus the gaps between them.
    #[cfg(test)]
    pub fn total(&self) -> f32 {
        self.name + self.play + self.hotkey + self.remove + 3.0 * COLUMN_GAP
    }
}

/// The columns of a list `width` points wide (the window's inner width
/// minus the margins and the scroll bar): the fixed columns, and the rest
/// for the name, never less than zero.
pub fn columns(width: f32) -> Columns {
    let fixed = PLAY_WIDTH + HOTKEY_WIDTH + REMOVE_WIDTH + 3.0 * COLUMN_GAP;
    Columns {
        name: (width - fixed).max(0.0),
        play: PLAY_WIDTH,
        hotkey: HOTKEY_WIDTH,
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

/// The cells of a volume row `width` points wide: the fixed label and
/// readout, and the rest for the slider, never less than zero.
pub fn volume_columns(width: f32) -> VolumeColumns {
    let fixed = VOLUME_LABEL_WIDTH + PERCENT_WIDTH + 2.0 * COLUMN_GAP;
    VolumeColumns {
        label: VOLUME_LABEL_WIDTH,
        slider: (width - fixed).max(0.0),
        percent: PERCENT_WIDTH,
    }
}

/// The width a volume row gets in a window `window_width` points wide:
/// inside the margins and the panel's group frame.
#[cfg(test)]
pub fn volume_width(window_width: f32) -> f32 {
    (window_width - 2.0 * MARGIN - 2.0 * GROUP_INSET).max(0.0)
}

/// The width the sound list gets in a window `window_width` points wide.
#[cfg(test)]
pub fn list_width(window_width: f32) -> f32 {
    (window_width - 2.0 * MARGIN - SCROLL_BAR_WIDTH).max(0.0)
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
        const { assert!(MIN_SIZE.height > 6.0 * ROW_HEIGHT) };
    }

    #[test]
    fn the_columns_fill_the_width_without_horizontal_scrolling() {
        for window in [MIN_SIZE.width, DEFAULT_SIZE.width, 1200.0] {
            let width = list_width(window);
            let columns = columns(width);
            assert_eq!(columns.total(), width, "window {window}");
            assert_eq!(columns.play, PLAY_WIDTH);
            assert_eq!(columns.hotkey, HOTKEY_WIDTH);
            assert_eq!(columns.remove, REMOVE_WIDTH);
        }
        // Even at the minimum size, the name column keeps a usable width.
        assert!(columns(list_width(MIN_SIZE.width)).name >= 150.0);
        // Narrower than the fixed columns: the name gets nothing, never a
        // negative width.
        assert_eq!(columns(100.0).name, 0.0);
        assert_eq!(list_width(10.0), 0.0);
    }

    #[test]
    fn the_volume_rows_fit_the_minimum_width() {
        for window in [MIN_SIZE.width, DEFAULT_SIZE.width, 1200.0] {
            let width = volume_width(window);
            let columns = volume_columns(width);
            assert_eq!(columns.total(), width, "window {window}");
            assert_eq!(columns.label, VOLUME_LABEL_WIDTH);
            assert_eq!(columns.percent, PERCENT_WIDTH);
            assert!(columns.slider >= MIN_SLIDER_WIDTH, "window {window}");
        }
        // Narrower than the fixed cells: the slider gets nothing, never a
        // negative width.
        assert_eq!(volume_columns(100.0).slider, 0.0);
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
