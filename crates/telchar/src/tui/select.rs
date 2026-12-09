//! Selecting transcript text with the mouse (D95), with the mouse on: a
//! drag selects (and copies when it's let go), a double-click a word, a
//! triple-click a line, and dragging past the top or bottom scrolls,
//! extending the selection. Esc or a click clears it.
//!
//! A position is a transcript row counted from the bottom (`up`, `0` the
//! last row) and a display column, so it stays on the same text while the
//! transcript scrolls under it.
//!
//! The rows outside the transcript (the tab strip, the header, the status
//! line) select the same way, by screen cell, each within its own band
//! (`Band`): their text is read from the frame as drawn.
//!
//! A row that a long line soft-wrapped onto carries a [`soft`] mark, so a
//! copy joins it back to the row above (with the spaces the wrap dropped)
//! and leaves out its indent.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// A left-button event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Down,
    Drag,
    Up,
}

/// Clicks on the same cell closer together than this count as a double
/// or triple click.
pub const CLICK_GAP: std::time::Duration = std::time::Duration::from_millis(450);

/// What a click count selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Char,
    Word,
    Line,
}

impl Mode {
    /// The mode for the `n`th click in a row (1, 2, 3, then back to 1).
    pub fn of_clicks(n: u32) -> Mode {
        match (n.max(1) - 1) % 3 {
            0 => Mode::Char,
            1 => Mode::Word,
            _ => Mode::Line,
        }
    }
}

/// A place in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    /// Rows from the bottom: `0` is the last row.
    pub up: usize,
    /// The display column in the text (0 is the first).
    pub col: usize,
}

/// A selection: where it started, where it is now, and how it grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    pub anchor: Pos,
    pub head: Pos,
    pub mode: Mode,
    /// The button is still down.
    pub dragging: bool,
}

impl Sel {
    pub fn new(at: Pos, mode: Mode) -> Sel {
        Sel {
            anchor: at,
            head: at,
            mode,
            dragging: true,
        }
    }

    /// Its ends in reading order: the one higher up (or further left)
    /// first.
    pub fn ordered(&self) -> (Pos, Pos) {
        let (a, b) = (self.anchor, self.head);
        if a.up > b.up || (a.up == b.up && a.col <= b.col) {
            (a, b)
        } else {
            (b, a)
        }
    }

    /// The highest row it reaches (rows from the bottom).
    pub fn top(&self) -> usize {
        self.anchor.up.max(self.head.up)
    }
}

/// Where the transcript was drawn last: its text area, and which of its
/// laid-out rows (`len` of them, the last at the bottom) the top row of
/// the area showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Geom {
    pub area: Rect,
    pub start: usize,
    pub len: usize,
}

/// Where a screen cell falls, clamped to the transcript: above or below
/// it, the first or last row shown; past the end of the text, the last
/// row. `None` when nothing is drawn.
pub fn pos_at(g: &Geom, col: u16, row: u16) -> Option<Pos> {
    if g.len == 0 || g.area.height == 0 {
        return None;
    }
    let r = row.clamp(g.area.y, g.area.y + g.area.height - 1) - g.area.y;
    let idx = (g.start + r as usize).min(g.len - 1);
    let col = col.saturating_sub(g.area.x) as usize;
    Some(Pos {
        up: g.len - 1 - idx,
        col,
    })
}

/// A row's plain text.
pub fn line_text(l: &Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// How a soft-wrapped row joins the row above when copied: the columns
/// of indent at its start (furniture, left out) and the spaces the wrap
/// dropped at the break (put back).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Join {
    pub indent: usize,
    pub gap: u8,
}

/// The style of the empty span that marks a soft-wrapped row: hidden,
/// and empty, so it draws no cell; its colour index holds the gap.
fn mark_style(gap: u8) -> Style {
    Style::new()
        .fg(Color::Indexed(gap))
        .add_modifier(Modifier::HIDDEN | Modifier::CROSSED_OUT)
}

/// The mark for a row that continues the one above after a soft wrap
/// that dropped `gap` spaces. Put it after the row's indent.
pub fn soft(gap: usize) -> Span<'static> {
    Span::styled("", mark_style(gap.min(u8::MAX as usize) as u8))
}

/// Whether `l` continues the row above (a soft wrap), and how.
pub fn join_of(l: &Line) -> Option<Join> {
    let mut indent = 0;
    for s in &l.spans {
        if s.content.is_empty() {
            if let Some(Color::Indexed(gap)) = s.style.fg {
                if s.style == mark_style(gap) {
                    return Some(Join { indent, gap });
                }
            }
        }
        indent += width(&s.content);
    }
    None
}

/// The part of `s` between display columns `from` and `to` (exclusive):
/// a wide character is in when it starts inside.
pub fn cols(s: &str, from: usize, to: usize) -> String {
    let mut out = String::new();
    let mut c = 0;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if c >= from && c < to {
            out.push(ch);
        }
        c += w;
        if c >= to && w > 0 {
            break;
        }
    }
    out
}

/// Display width of `s`.
fn width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '~' | '@')
}

/// The word around display column `col` in `s`, as columns `[from, to)`;
/// a non-word character on its own.
pub fn word_at(s: &str, col: usize) -> (usize, usize) {
    let chars: Vec<(usize, char, usize)> = {
        let mut c = 0;
        s.chars()
            .map(|ch| {
                let w = ch.width().unwrap_or(0);
                let start = c;
                c += w;
                (start, ch, w)
            })
            .collect()
    };
    let Some(i) = chars
        .iter()
        .position(|(start, _, w)| col >= *start && col < start + (*w).max(1))
    else {
        return (col, col);
    };
    if !is_word(chars[i].1) {
        return (chars[i].0, chars[i].0 + chars[i].2.max(1));
    }
    let mut a = i;
    while a > 0 && is_word(chars[a - 1].1) {
        a -= 1;
    }
    let mut b = i;
    while b + 1 < chars.len() && is_word(chars[b + 1].1) {
        b += 1;
    }
    (chars[a].0, chars[b].0 + chars[b].2)
}

/// Each selected row's column range, top first: `(idx, from, to)` where
/// `idx` indexes `rows` (the last at the bottom) and `to` may be
/// `usize::MAX` (to the end of the row).
pub fn spans(rows: &[String], sel: &Sel) -> Vec<(usize, usize, usize)> {
    let len = rows.len();
    if len == 0 {
        return vec![];
    }
    let (a, b) = sel.ordered();
    let idx = |p: Pos| len - 1 - p.up.min(len - 1);
    let (ia, ib) = (idx(a), idx(b));
    let (mut fa, mut tb) = (a.col, b.col + 1);
    match sel.mode {
        Mode::Char => {}
        Mode::Word => {
            fa = word_at(&rows[ia], a.col).0;
            tb = word_at(&rows[ib], b.col).1;
        }
        Mode::Line => {
            fa = 0;
            tb = usize::MAX;
        }
    }
    (ia..=ib)
        .map(|i| {
            let from = if i == ia { fa } else { 0 };
            let to = if i == ib { tb } else { usize::MAX };
            (i, from, to)
        })
        .collect()
}

/// The selected text: rows joined with line breaks, each row's trailing
/// spaces left off.
pub fn text(rows: &[String], sel: &Sel) -> String {
    joined(rows, &[], sel)
}

/// [`text`], with soft-wrapped rows (`joins[i]`, when there) joined back
/// to the row above instead of starting a line, their indent left out.
pub fn joined(rows: &[String], joins: &[Option<Join>], sel: &Sel) -> String {
    let mut out = String::new();
    for (n, (i, from, to)) in spans(rows, sel).into_iter().enumerate() {
        let s = &rows[i];
        let join = joins.get(i).copied().flatten();
        // A continuation row's indent is furniture, wherever the
        // selection starts.
        let from = join.map_or(from, |j| from.max(j.indent));
        let to = to.min(width(s));
        let piece = cols(s, from, to);
        let piece = piece.trim_end();
        if n > 0 {
            match join {
                // The dropped spaces only before text: a copy ending in
                // a continuation row's indent ends with no spaces.
                Some(j) if !piece.is_empty() => {
                    out.extend(std::iter::repeat_n(' ', j.gap as usize))
                }
                Some(_) => {}
                None => out.push('\n'),
            }
        }
        out.push_str(piece);
    }
    out
}

/// One of the bands of screen rows outside the transcript, selected by
/// cell: its rows as drawn in `buf`, each cell's symbol once (a wide
/// character's second cell is skipped).
pub fn band_rows(buf: &Buffer, band: Rect) -> Vec<String> {
    let band = band.intersection(buf.area);
    (band.y..band.y + band.height)
        .map(|y| {
            let mut row = String::new();
            let mut skip = 0;
            for x in band.x..band.x + band.width {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                let w = width(sym);
                skip = w.saturating_sub(1);
                row.push_str(if sym.is_empty() { " " } else { sym });
            }
            row
        })
        .collect()
}

/// A band's geometry, for [`pos_at`] and [`highlight`]: all its rows
/// shown, from the first.
pub fn band_geom(band: Rect) -> Geom {
    Geom {
        area: band,
        start: 0,
        len: band.height as usize,
    }
}

/// Show the selection on the rows in view: reversed cells.
pub fn highlight(buf: &mut Buffer, g: &Geom, rows: &[String], sel: &Sel) {
    for (i, from, to) in spans(rows, sel) {
        if i < g.start || i >= g.start + g.area.height as usize {
            continue;
        }
        let y = g.area.y + (i - g.start) as u16;
        let to = to.min(width(&rows[i]).max(from + 1));
        for c in from..to {
            let x = g.area.x as usize + c;
            if x >= (g.area.x + g.area.width) as usize {
                break;
            }
            if let Some(cell) = buf.cell_mut((x as u16, y)) {
                let style = cell.style().add_modifier(Modifier::REVERSED);
                cell.set_style(style);
            }
        }
    }
}

#[cfg(test)]
#[path = "select_tests.rs"]
mod tests;
