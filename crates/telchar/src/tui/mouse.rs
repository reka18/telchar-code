//! The mouse, phase 1 (docs/design/mouse.md): where the parts of the
//! screen were drawn, so a wheel notch scrolls whatever is under the
//! pointer, and the one-time note that the mouse is on. The modes the
//! terminal is put in are [`super::term::Modes`].

use ratatui::layout::{Position, Rect};

/// Rows a wheel notch scrolls.
pub const NOTCH: usize = 3;

/// Where the parts the wheel scrolls were drawn last, in screen cells.
/// Recorded while drawing (the frame is the only place that knows), read
/// by the next wheel event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Areas {
    /// The session tab strip (the wheel does nothing there).
    pub tabs: Option<Rect>,
    /// The transcript, and how far up it can scroll.
    pub transcript: Option<Rect>,
    pub transcript_max: usize,
    /// The prompt box, borders included.
    pub prompt: Option<Rect>,
    /// The completion list over the prompt.
    pub popup: Option<Rect>,
    /// The open dialog, and how far its text can scroll when the view
    /// is what knows (the help).
    pub dialog: Option<Rect>,
    pub dialog_max: Option<usize>,
    /// The open menu or worktrees dialog.
    pub browser: Option<Rect>,
    /// The diff viewer.
    pub diff: Option<Rect>,
    /// The header and the status line (their text can be selected).
    pub header: Option<Rect>,
    pub status: Option<Rect>,
}

impl Areas {
    /// The band of screen rows outside the transcript that holds
    /// `(col, row)` and whose text a drag selects by cell: the tab strip,
    /// the header or the status line. `None` over anything else.
    pub fn band(&self, col: u16, row: u16) -> Option<Rect> {
        [self.tabs, self.header, self.status]
            .into_iter()
            .flatten()
            .find(|r| r.contains(Position::new(col, row)))
    }

    /// Whether `r` is still one of the bands, where it was.
    pub fn is_band(&self, r: Rect) -> bool {
        [self.tabs, self.header, self.status].contains(&Some(r))
    }
}

/// What a wheel notch at a cell scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    Transcript,
    /// The prompt (it scrolls only when its text is taller than its box).
    Prompt,
    Dialog,
    Diff,
    /// The tab strip, a popup, the header, the status line, off the
    /// screen: nothing scrolls.
    Nothing,
}

fn inside(r: Option<Rect>, col: u16, row: u16) -> bool {
    r.is_some_and(|r| r.contains(Position::new(col, row)))
}

/// What is under `(col, row)`, topmost first: a dialog or menu over
/// everything, then the completion list, the diff viewer, the tab strip,
/// the prompt and the transcript.
pub fn over(a: &Areas, col: u16, row: u16) -> Over {
    if inside(a.dialog, col, row) {
        return Over::Dialog;
    }
    if inside(a.browser, col, row) || inside(a.popup, col, row) {
        return Over::Nothing;
    }
    if inside(a.diff, col, row) {
        return Over::Diff;
    }
    if inside(a.tabs, col, row) {
        return Over::Nothing;
    }
    if inside(a.prompt, col, row) {
        return Over::Prompt;
    }
    if inside(a.transcript, col, row) {
        return Over::Transcript;
    }
    Over::Nothing
}

/// `n` moved `NOTCH` rows up or down, within `0..=max`.
pub fn step(n: usize, up: bool, max: usize) -> usize {
    if up {
        n.saturating_sub(NOTCH)
    } else {
        n.saturating_add(NOTCH).min(max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: u16, y: u16, w: u16, h: u16) -> Option<Rect> {
        Some(Rect::new(x, y, w, h))
    }

    /// A 100×30 screen: tabs on row 0, header on 1, transcript 2..24,
    /// prompt 24..29, status 29.
    fn screen() -> Areas {
        Areas {
            tabs: r(0, 0, 100, 1),
            transcript: r(0, 2, 100, 22),
            transcript_max: 50,
            prompt: r(0, 24, 100, 5),
            ..Default::default()
        }
    }

    #[test]
    fn the_wheel_goes_to_what_is_under_the_pointer() {
        let a = screen();
        assert_eq!(over(&a, 10, 5), Over::Transcript);
        assert_eq!(over(&a, 10, 25), Over::Prompt);
        // The tab strip, the header and the status line scroll nothing.
        assert_eq!(over(&a, 10, 0), Over::Nothing);
        assert_eq!(over(&a, 10, 1), Over::Nothing);
        assert_eq!(over(&a, 10, 29), Over::Nothing);
    }

    #[test]
    fn a_dialog_takes_the_wheel_only_inside_it() {
        let a = Areas {
            dialog: r(20, 8, 60, 10),
            ..screen()
        };
        assert_eq!(over(&a, 20, 8), Over::Dialog);
        assert_eq!(over(&a, 79, 17), Over::Dialog);
        // Just outside its edges: the transcript behind it.
        assert_eq!(over(&a, 19, 8), Over::Transcript);
        assert_eq!(over(&a, 80, 17), Over::Transcript);
        assert_eq!(over(&a, 50, 18), Over::Transcript);
        // A dialog over the prompt wins there too.
        let low = Areas {
            dialog: r(0, 20, 100, 8),
            ..screen()
        };
        assert_eq!(over(&low, 5, 25), Over::Dialog);
    }

    #[test]
    fn popups_menus_and_the_diff_viewer() {
        let a = Areas {
            popup: r(0, 18, 80, 6),
            ..screen()
        };
        assert_eq!(over(&a, 5, 20), Over::Nothing);
        assert_eq!(over(&a, 90, 20), Over::Transcript);
        let a = Areas {
            browser: r(10, 5, 80, 15),
            ..screen()
        };
        assert_eq!(over(&a, 50, 10), Over::Nothing);
        // The docked viewer on the right half; the session on the left.
        let a = Areas {
            transcript: r(0, 2, 50, 22),
            prompt: r(0, 24, 50, 5),
            tabs: r(0, 0, 50, 1),
            diff: r(50, 0, 50, 30),
            ..Default::default()
        };
        assert_eq!(over(&a, 49, 5), Over::Transcript);
        assert_eq!(over(&a, 50, 5), Over::Diff);
        assert_eq!(over(&a, 99, 29), Over::Diff);
    }

    #[test]
    fn nothing_drawn_or_off_the_screen_scrolls_nothing() {
        let none = Areas::default();
        for (c, rw) in [(0, 0), (5, 5), (u16::MAX, u16::MAX)] {
            assert_eq!(over(&none, c, rw), Over::Nothing);
        }
        let a = screen();
        assert_eq!(over(&a, u16::MAX, 5), Over::Nothing);
        assert_eq!(over(&a, 5, u16::MAX), Over::Nothing);
        assert_eq!(over(&a, 100, 5), Over::Nothing);
    }

    #[test]
    fn the_tab_strip_header_and_status_line_are_bands() {
        let a = Areas {
            header: r(0, 1, 100, 1),
            status: r(0, 29, 100, 1),
            ..screen()
        };
        assert_eq!(a.band(10, 0), r(0, 0, 100, 1));
        assert_eq!(a.band(10, 1), r(0, 1, 100, 1));
        assert_eq!(a.band(99, 29), r(0, 29, 100, 1));
        // The transcript and the prompt are not bands; off the screen
        // there's none.
        assert_eq!(a.band(10, 5), None);
        assert_eq!(a.band(10, 25), None);
        assert_eq!(a.band(100, 1), None);
        assert_eq!(Areas::default().band(0, 0), None);
    }

    #[test]
    fn a_notch_is_three_rows_within_bounds() {
        assert_eq!(step(0, false, 50), 3);
        assert_eq!(step(10, true, 50), 7);
        assert_eq!(step(2, true, 50), 0);
        assert_eq!(step(49, false, 50), 50);
        assert_eq!(step(50, false, 50), 50);
        assert_eq!(step(0, true, 0), 0);
        assert_eq!(step(usize::MAX, false, usize::MAX), usize::MAX);
    }

    // Bounded property: every cell of random layouts resolves to exactly
    // what the topmost area containing it says, and never panics.
    #[test]
    fn every_cell_resolves_to_its_topmost_area() {
        let mut seed: u64 = 0x5eed_1234;
        let mut next = move |n: u16| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as u16
        };
        for _ in 0..300 {
            let (w, h) = (1 + next(200), 1 + next(80));
            let mut rect = || Some(Rect::new(next(w), next(h), next(w) + 1, next(h) + 1));
            let a = Areas {
                tabs: rect(),
                transcript: rect(),
                transcript_max: 0,
                prompt: rect(),
                popup: rect(),
                dialog: rect(),
                dialog_max: None,
                browser: rect(),
                diff: rect(),
                header: rect(),
                status: rect(),
            };
            // Some of the overlays shown, some not.
            let a = Areas {
                popup: a.popup.filter(|_| next(2) == 0),
                dialog: a.dialog.filter(|_| next(3) == 0),
                browser: a.browser.filter(|_| next(5) == 0),
                diff: a.diff.filter(|_| next(7) == 0),
                ..a
            };
            for _ in 0..50 {
                let (c, rw) = (next(w + 10), next(h + 10));
                let want = if inside(a.dialog, c, rw) {
                    Over::Dialog
                } else if inside(a.browser, c, rw) || inside(a.popup, c, rw) {
                    Over::Nothing
                } else if inside(a.diff, c, rw) {
                    Over::Diff
                } else if inside(a.tabs, c, rw) {
                    Over::Nothing
                } else if inside(a.prompt, c, rw) {
                    Over::Prompt
                } else if inside(a.transcript, c, rw) {
                    Over::Transcript
                } else {
                    Over::Nothing
                };
                assert_eq!(over(&a, c, rw), want, "{a:?} at {c},{rw}");
            }
        }
    }
}
