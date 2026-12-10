//! Drawing a permission ask inline (D112): the body at the bottom of the
//! transcript, scrolling with it, and the choice pinned just above the
//! input box. What the choice offers is [`super::ask`]'s.

use super::app::{App, Modal};
use super::ask::{Opt, Pick, Shape};
use super::theme;
use super::view::{cut, diff_lines, display_safe, fitted_rule, hard_wrap, wrap};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// The open dialog, when it is a permission ask drawn inline.
pub fn open(app: &App) -> Option<&Modal> {
    app.modal()
        .filter(|m| matches!(m, Modal::Permission { .. }))
}

/// Most rows of an edit's diff the body shows; the rest is counted.
const DIFF_ROWS: usize = 400;

/// The body of ask `m` at `width` columns: who asks when it isn't the turn
/// on screen, the kind of call, the call itself wrapped in full (control
/// and invisible characters shown as escapes, long runs counted, so
/// nothing hides in it), and an edit's diff. It follows the transcript's
/// last entry and scrolls with it.
pub fn body(m: &Modal, width: usize) -> Vec<Line<'static>> {
    let Modal::Permission {
        req,
        diff,
        from,
        by,
        relayed,
        ..
    } = m
    else {
        return Vec::new();
    };
    let p = theme::current();
    let shape = Shape {
        req,
        relayed: *relayed,
        peer: by.is_some(),
    };
    let w = width.max(8);
    let mut out = vec![Line::default()];
    if let Some(from) = from {
        for row in hard_wrap(&display_safe(from), w) {
            out.push(Line::from(Span::styled(row, Style::default().fg(p.accent))));
        }
    }
    out.push(Line::from(Span::styled(
        cut(&display_safe(&shape.kind()), w),
        Style::default().fg(p.warning).add_modifier(Modifier::BOLD),
    )));
    for row in hard_wrap(&display_safe(shape.what()), w.saturating_sub(2)) {
        out.push(Line::from(Span::styled(
            format!("  {row}"),
            Style::default().add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(d) = diff {
        out.push(Line::default());
        out.extend(diff_lines(d, DIFF_ROWS, w, ""));
    }
    out
}

/// The choice as drawn: its rows, and which option each row belongs to.
pub struct Choice {
    pub lines: Vec<Line<'static>>,
    /// For each row, the option it shows (a click there answers it).
    pub rows: Vec<Option<usize>>,
}

/// How a row of the choice may be left out when the window is short:
/// options never are; the rest go in this order, first first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Keep {
    Blank,
    Tip,
    Question,
    Footer,
    Reason,
    Marker,
    Always,
}

/// The choice of ask `m` at `width` columns, in at most `room` rows
/// (always its options): the question, the options with the highlight,
/// the comment field, and the footer. For a Claude Code prompt, option 2
/// shows every rule it saves (D108, never dropped for room); when they
/// can't all fit in the window less four rows of transcript (`avail` is
/// the transcript's rows without the ask), option 2 isn't offered and a
/// row says why (`fits`, which the keys read).
pub fn choice(app: &App, m: &Modal, width: usize, avail: usize, scrolled: bool) -> Choice {
    let Modal::Permission {
        req,
        cursor,
        comment,
        by,
        relayed,
        fits,
        ..
    } = m
    else {
        return Choice {
            lines: Vec::new(),
            rows: Vec::new(),
        };
    };
    let shape = Shape {
        req,
        relayed: *relayed,
        peer: by.is_some(),
    };
    let w = width.max(10);
    let held = app.ask_held();
    let waiting = app
        .held()
        .iter()
        .filter(|h| matches!(h, Modal::Permission { .. } | Modal::Question { .. }))
        .count();
    // D108: a Claude Code prompt's rules fit, or option 2 goes.
    let full = rows_for(
        app,
        &shape.options(true),
        *cursor,
        comment,
        w,
        held,
        waiting,
        false,
        false,
        false,
    );
    let room_for_rules = avail.saturating_sub(4);
    let fit = !*relayed
        || shape.remember().is_none()
        || full.iter().filter(|(_, k, _)| *k >= Keep::Question).count() <= room_for_rules;
    fits.set(fit);
    let opts = shape.options(fit);
    let reason = *relayed && !fit;
    let mut rows = rows_for(
        app,
        &opts,
        *cursor,
        comment,
        w,
        held,
        waiting,
        reason,
        scrolled,
        app.tip_showing,
    );
    // Short of room: the optional rows go, least needed first.
    let room = avail.saturating_sub(1).max(1);
    for shed in [
        Keep::Blank,
        Keep::Tip,
        Keep::Question,
        Keep::Footer,
        Keep::Reason,
        Keep::Marker,
    ] {
        if rows.len() <= room {
            break;
        }
        rows.retain(|(_, k, _)| *k != shed);
    }
    Choice {
        rows: rows.iter().map(|(_, _, o)| *o).collect(),
        lines: rows.into_iter().map(|(l, _, _)| l).collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn rows_for(
    app: &App,
    opts: &[Opt],
    cursor: usize,
    comment: &Option<String>,
    w: usize,
    held: bool,
    waiting: usize,
    reason: bool,
    scrolled: bool,
    tip: bool,
) -> Vec<(Line<'static>, Keep, Option<usize>)> {
    let p = theme::current();
    let dim = Style::default().fg(p.muted);
    let mut out: Vec<(Line<'static>, Keep, Option<usize>)> = Vec::new();
    if scrolled {
        let key = match app.keymap.hint("session.last") {
            h if h.is_empty() => "End".to_string(),
            h => h,
        };
        out.push((
            Line::from(Span::styled(
                cut(&format!("↓ the ask's command is below ({key})"), w),
                Style::default().fg(p.warning),
            )),
            Keep::Marker,
            None,
        ));
    }
    out.push((
        if held {
            Line::from(Span::styled(
                cut("finish typing: it takes keys when you pause", w),
                dim,
            ))
        } else {
            Line::from(Span::styled(
                "Do you want to proceed?",
                Style::default().add_modifier(Modifier::BOLD),
            ))
        },
        Keep::Question,
        None,
    ));
    let cursor = cursor.min(opts.len().saturating_sub(1));
    for (i, o) in opts.iter().enumerate() {
        let on = i == cursor && !held;
        let style = if held {
            dim
        } else if on {
            Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let lead = if on { "❯ " } else { "  " };
        let label = display_safe(&o.label).replace('\n', " ");
        let first = format!("{}. ", i + 1);
        let pad = 2 + first.chars().count();
        for (j, row) in wrap(&label, w.saturating_sub(pad)).into_iter().enumerate() {
            let text = if j == 0 {
                format!("{lead}{first}{row}")
            } else {
                format!("{}{row}", " ".repeat(pad))
            };
            out.push((Line::from(Span::styled(text, style)), Keep::Always, Some(i)));
        }
        // What a Claude Code prompt's option 2 saves, each rule where it
        // applies first, none left out (D108).
        for rule in &o.rows {
            for row in fitted_rule(&display_safe(rule), w.saturating_sub(pad)) {
                out.push((
                    Line::from(Span::styled(
                        format!("{}{row}", " ".repeat(pad)),
                        if held {
                            dim
                        } else {
                            Style::default().fg(p.muted)
                        },
                    )),
                    Keep::Always,
                    Some(i),
                ));
            }
        }
        if on && matches!(o.pick, Pick::Once | Pick::No) {
            if let Some(c) = comment {
                let text = display_safe(&format!("> {c}"));
                for row in hard_wrap(&text, w.saturating_sub(pad)) {
                    out.push((
                        Line::from(Span::styled(
                            format!("{}{row}", " ".repeat(pad)),
                            Style::default().fg(p.warning),
                        )),
                        Keep::Always,
                        Some(i),
                    ));
                }
            }
        }
    }
    if reason {
        out.push((
            Line::from(Span::styled(
                cut(
                    "\"don't ask again\" isn't offered: the window is too small to show what it saves",
                    w,
                ),
                dim,
            )),
            Keep::Reason,
            None,
        ));
    }
    if tip {
        out.push((
            Line::from(Span::styled(cut(super::ask::TIP, w), dim)),
            Keep::Tip,
            None,
        ));
    }
    out.push((Line::default(), Keep::Blank, None));
    let mut footer = if comment.is_some() {
        "Enter to send · Tab to close".to_string()
    } else {
        "Tab to amend · Esc to cancel".to_string()
    };
    if waiting > 0 {
        footer.push_str(&format!(" · {waiting} more waiting"));
    }
    out.push((
        Line::from(Span::styled(cut(&footer, w), dim)),
        Keep::Footer,
        None,
    ));
    out
}

/// Ask `m` drawn over a menu that covers the session (the open menu, the
/// worktrees dialog): the end of its body and its choice, across the
/// bottom of `area`, so the ask that has the keys is always in view.
pub fn draw_over(f: &mut ratatui::Frame, area: ratatui::layout::Rect, app: &App, m: &Modal) {
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};
    let p = theme::current();
    let w = area.width.saturating_sub(2) as usize;
    let c = choice(app, m, w, area.height as usize, false);
    let body = body(m, w);
    let room = (area.height as usize).saturating_sub(1);
    let body_rows = body
        .len()
        .min((area.height as usize / 3).max(2))
        .min(room.saturating_sub(c.lines.len()));
    let h = (c.lines.len() + body_rows + 1).min(area.height as usize) as u16;
    let r = ratatui::layout::Rect {
        y: area.bottom().saturating_sub(h),
        height: h,
        ..area
    };
    let mut lines: Vec<Line<'static>> = body[body.len() - body_rows..].to_vec();
    lines.extend(c.lines);
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().fg(p.text).bg(p.bg))
            .block(
                Block::default()
                    .borders(Borders::TOP)
                    .border_style(Style::default().fg(p.warning)),
            ),
        r,
    );
    app.ask_hits.borrow_mut().clear();
}
