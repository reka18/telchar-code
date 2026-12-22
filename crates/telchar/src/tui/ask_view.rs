//! Drawing a permission ask inline (D112): the body at the bottom of the
//! transcript, scrolling with it, and the choice pinned just above the
//! input box. What the choice offers is [`super::ask`]'s.

use super::app::{App, Modal};
use super::ask::{Opt, Pick, Shape};
use super::theme;
use super::view::{cut, diff_lines, display_safe, fitted_rule, hard_wrap, wrap};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// The open dialog, when it is an ask drawn inline: a permission ask, a
/// plan approval, or the model's questions (D112).
pub fn open(app: &App) -> Option<&Modal> {
    app.modal()
        .filter(|m| matches!(m, Modal::Permission { .. } | Modal::Question { .. }))
}

/// Most rows of an edit's diff the body shows; the rest is counted.
const DIFF_ROWS: usize = 400;

/// The body of ask `m` at `width` columns: who asks when it isn't the turn
/// on screen, the kind of call, the call itself wrapped in full (control
/// and invisible characters shown as escapes, long runs counted, so
/// nothing hides in it), and an edit's diff. It follows the transcript's
/// last entry and scrolls with it.
pub fn body(m: &Modal, width: usize) -> Vec<Line<'static>> {
    if let Modal::Question { form, .. } = m {
        // The questions' title; the questions themselves are the choice.
        let p = theme::current();
        let mut out = vec![Line::default()];
        for row in hard_wrap(&display_safe(&form.title), width.max(8)) {
            out.push(Line::from(Span::styled(
                row,
                Style::default().fg(p.warning).add_modifier(Modifier::BOLD),
            )));
        }
        return out;
    }
    let Modal::Permission {
        req,
        diff,
        from,
        by,
        relayed,
        step_limit,
        as_written,
        ..
    } = m
    else {
        return Vec::new();
    };
    let p = theme::current();
    // The step limit ask (D120): the limit reached; "Keep going?" is the
    // choice's question.
    if *step_limit {
        let what = req.title.strip_suffix(" Keep going?").unwrap_or(&req.title);
        return vec![
            Line::default(),
            Line::from(Span::styled(
                cut(&display_safe(what), width.max(8)),
                Style::default().fg(p.warning).add_modifier(Modifier::BOLD),
            )),
        ];
    }
    let shape = Shape {
        req,
        relayed: *relayed,
        peer: by.is_some(),
        as_written: *as_written,
    };
    let w = width.max(8);
    let mut out = vec![Line::default()];
    if let Some(from) = from {
        for row in hard_wrap(&display_safe(from), w) {
            out.push(Line::from(Span::styled(row, Style::default().fg(p.accent))));
        }
    }
    // A plan approval: the plan as markdown, as Claude wrote it (D112).
    if let Some(plan) = shape.plan() {
        // Who asks, when it isn't the turn on screen.
        if let Some(h) = plan.heading {
            for row in hard_wrap(&display_safe(h.trim_end()), w) {
                out.push(Line::from(Span::styled(row, Style::default().fg(p.accent))));
            }
        }
        out.push(Line::from(Span::styled(
            cut("Ready to code? Here is Claude's plan:", w),
            Style::default().fg(p.warning).add_modifier(Modifier::BOLD),
        )));
        out.extend(plan_lines(plan.text, w));
        // Claude Code's reason, on a line of its own, never in the plan.
        if let Some(r) = plan.reason {
            for row in hard_wrap(&display_safe(r), w.saturating_sub(2)) {
                out.push(Line::from(Span::styled(
                    format!("  {row}"),
                    Style::default().fg(p.muted),
                )));
            }
        }
        return out;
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

/// A plan's markdown rendered at `width`, then each span made safe to
/// show: the markdown's character references (`&#x202E;`) are decoded by
/// then, so bidi controls and invisible characters come out escaped
/// wherever they came from (D112).
pub fn plan_lines(plan: &str, width: usize) -> Vec<Line<'static>> {
    super::markdown::render(plan, width)
        .into_iter()
        .map(|mut l| {
            l.spans = std::mem::take(&mut l.spans)
                .into_iter()
                .map(|s| Span::styled(display_safe(&s.content), s.style))
                .collect();
            l
        })
        .collect()
}

/// The choice as drawn: its rows, and which option each row belongs to.
pub struct Choice {
    pub lines: Vec<Line<'static>>,
    /// For each row, the option it shows (a click there answers it).
    pub rows: Vec<Option<Pick>>,
    /// Its lines wrap when drawn (a question form's): `rows` is then
    /// empty and the height is [`Choice::height`].
    pub wrap: Option<usize>,
}

impl Choice {
    /// The rows it takes.
    pub fn height(&self) -> usize {
        self.wrap.unwrap_or(self.lines.len())
    }
}

/// How a row of the choice may be left out when the window is short:
/// the rest go in this order, first first; an option's first row never
/// does, nor No's.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Keep {
    Blank,
    Tip,
    Question,
    Reason,
    Marker,
    /// An option label's later rows, and the comment's earlier rows.
    More,
    Footer,
    Always,
}

/// Most rows an option's label takes: a longer one loses its middle, so
/// its start and its end (where it says "(this project)") both show.
const LABEL_ROWS: usize = 2;

/// Most rows of the comment shown: its end, where you type.
const COMMENT_ROWS: usize = 3;

/// The choice of ask `m` at `width` columns, in at most `avail - 1` rows
/// (so at least one row of the body shows): the question, the options
/// with the highlight, the comment field, and the footer. For a Claude
/// Code prompt, option 2 shows every rule it saves (D108, never dropped
/// for room); when they can't all fit in the window less four rows of
/// transcript (`avail` is the transcript's rows without the ask), option 2
/// isn't offered and a row says why (`fits`, which the keys read).
pub fn choice(app: &App, m: &Modal, width: usize, avail: usize, scrolled: bool) -> Choice {
    if let Modal::Question { form, .. } = m {
        // The form as it is drawn in a dialog, its rows wrapping, in at
        // most `avail - 1` rows (at least one of the body stays in view).
        let w = width.max(10);
        let room = avail.saturating_sub(1).max(1);
        let lines = form.lines(w, (width as u16, (room + 14) as u16), &app.keymap);
        let rows = super::form::wrapped(&lines, w).min(room);
        return Choice {
            lines,
            rows: Vec::new(),
            wrap: Some(rows),
        };
    }
    let Modal::Permission {
        req,
        cursor,
        comment,
        comments,
        by,
        relayed,
        fits,
        countdown,
        step_limit,
        as_written,
        ..
    } = m
    else {
        return Choice {
            lines: Vec::new(),
            rows: Vec::new(),
            wrap: None,
        };
    };
    let shape = Shape {
        req,
        relayed: *relayed,
        peer: by.is_some(),
        as_written: *as_written,
    };
    let w = width.max(10);
    let held = app.ask_held();
    let waiting = app
        .held()
        .iter()
        .filter(|h| matches!(h, Modal::Permission { .. } | Modal::Question { .. }))
        .count();
    let comment = comment.as_ref().filter(|_| comments.on(*cursor));
    let amend = comments.on(*cursor) && !held;
    let show = |opts: &[Opt], reason: bool, scrolled: bool, tip: bool| {
        let flags = Flags {
            question: if *step_limit {
                "Keep going?"
            } else if shape.plan().is_some() {
                "Would you like to proceed?"
            } else {
                "Do you want to proceed?"
            },
            held,
            amend,
            reason,
            scrolled,
            tip,
        };
        rows_for(app, opts, *cursor, comment, w, waiting, flags)
    };
    // D108: a Claude Code prompt's rules fit, or option 2 goes.
    let offer = app.modes.offer();
    let (opts, fit) = if *step_limit {
        (super::ask::step_limit_opts(req), true)
    } else {
        let full = show(&shape.options_in(true, offer), false, false, false);
        let room_for_rules = avail.saturating_sub(4);
        let fit = !*relayed
            || shape.remember().is_none()
            || full.iter().filter(|(_, k, _)| *k >= Keep::Question).count() <= room_for_rules;
        fits.set(fit);
        (shape.options_in(fit, offer), fit)
    };
    let reason = *relayed && !fit;
    let mut rows = show(&opts, reason, scrolled, app.tip_showing);
    // A paused auto mode's countdown (D113), above the footer: `blocked
    // in 1:42 unless you answer · ↑/↓ to wait`.
    if let Some(label) = countdown.as_ref().and_then(|c| c.label()) {
        let p = theme::current();
        let at = rows
            .iter()
            .position(|(_, k, _)| *k == Keep::Footer)
            .unwrap_or(rows.len());
        rows.insert(
            at,
            (
                Line::from(Span::styled(
                    cut(&format!("{label} · ↑/↓ to wait"), w),
                    Style::default().fg(p.warning),
                )),
                Keep::Always,
                None,
            ),
        );
    }
    // Short of room: the optional rows go, least needed first.
    let room = avail.saturating_sub(1).max(1);
    for shed in [
        Keep::Blank,
        Keep::Tip,
        Keep::Question,
        Keep::Reason,
        Keep::Marker,
        Keep::More,
        Keep::Footer,
    ] {
        if rows.len() <= room {
            break;
        }
        rows.retain(|(_, k, _)| *k != shed);
    }
    // Still too tall (a tiny window): the top goes, so No stays in view.
    if rows.len() > room {
        rows.drain(..rows.len() - room);
    }
    Choice {
        rows: rows.iter().map(|(_, _, o)| *o).collect(),
        lines: rows.into_iter().map(|(l, _, _)| l).collect(),
        wrap: None,
    }
}

/// `text` in at most `rows` rows of `w` columns: a longer one keeps its
/// start and its end, with "…" in place of its middle.
fn squeezed(text: &str, w: usize, rows: usize) -> Vec<String> {
    let all = wrap(text, w);
    if all.len() <= rows {
        return all;
    }
    let chars: Vec<char> = text.chars().collect();
    let keep = (w * rows).saturating_sub(rows + 1).max(2);
    let head: String = chars[..keep / 2].iter().collect();
    let tail: String = chars[chars.len() - (keep - keep / 2)..].iter().collect();
    let mut out = hard_wrap(&format!("{head}…{tail}"), w);
    out.truncate(rows);
    out
}

/// What the choice's rows show besides the options.
#[derive(Clone, Copy)]
struct Flags {
    /// The question above the options: "Would you like to proceed?" for
    /// a plan approval, "Keep going?" at the step limit (D120).
    question: &'static str,
    /// Held back while you type.
    held: bool,
    /// Tab opens a comment on the highlighted option.
    amend: bool,
    /// Option 2 left out for room: say why.
    reason: bool,
    /// The transcript is scrolled: mark where the command is.
    scrolled: bool,
    /// The one-time tip.
    tip: bool,
}

fn rows_for(
    app: &App,
    opts: &[Opt],
    cursor: Pick,
    comment: Option<&String>,
    w: usize,
    waiting: usize,
    f: Flags,
) -> Vec<(Line<'static>, Keep, Option<Pick>)> {
    let Flags {
        question,
        held,
        amend,
        reason,
        scrolled,
        tip,
    } = f;
    let p = theme::current();
    let dim = Style::default().fg(p.muted);
    let mut out: Vec<(Line<'static>, Keep, Option<Pick>)> = Vec::new();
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
                question,
                Style::default().add_modifier(Modifier::BOLD),
            ))
        },
        Keep::Question,
        None,
    ));
    // Option 2 gone since (a resize): the highlight is on Yes.
    let cursor = if opts.iter().any(|o| o.pick == cursor) {
        cursor
    } else {
        Pick::Once
    };
    for (i, o) in opts.iter().enumerate() {
        let on = o.pick == cursor && !held;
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
        for (j, row) in squeezed(&label, w.saturating_sub(pad), LABEL_ROWS)
            .into_iter()
            .enumerate()
        {
            let (text, keep) = if j == 0 {
                (format!("{lead}{first}{row}"), Keep::Always)
            } else {
                (format!("{}{row}", " ".repeat(pad)), Keep::More)
            };
            out.push((Line::from(Span::styled(text, style)), keep, Some(o.pick)));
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
                    Some(o.pick),
                ));
            }
        }
        if on {
            if let Some(c) = comment {
                let text = display_safe(&format!("> {c}"));
                let all = hard_wrap(&text, w.saturating_sub(pad));
                // Its end, where you type; earlier rows scroll away.
                let from = all.len().saturating_sub(COMMENT_ROWS);
                let n = all.len();
                for (j, row) in all.into_iter().enumerate().skip(from) {
                    out.push((
                        Line::from(Span::styled(
                            format!("{}{row}", " ".repeat(pad)),
                            Style::default().fg(p.warning),
                        )),
                        if j + 1 == n { Keep::Always } else { Keep::More },
                        Some(o.pick),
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
    } else if amend {
        "Tab to amend · Esc to cancel".to_string()
    } else {
        "Esc to cancel".to_string()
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
        .min(room.saturating_sub(c.height()));
    let h = (c.height() + body_rows + 1).min(area.height as usize) as u16;
    let r = ratatui::layout::Rect {
        y: area.bottom().saturating_sub(h),
        height: h,
        ..area
    };
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(p.warning));
    let inner = block.inner(r);
    f.render_widget(Clear, r);
    f.render_widget(block.style(Style::default().fg(p.text).bg(p.bg)), r);
    let head: Vec<Line<'static>> = body[body.len() - body_rows..].to_vec();
    let rows = (body_rows as u16).min(inner.height);
    f.render_widget(
        Paragraph::new(head),
        ratatui::layout::Rect {
            height: rows,
            ..inner
        },
    );
    let rest = ratatui::layout::Rect {
        y: inner.y + rows,
        height: inner.height - rows,
        ..inner
    };
    if c.wrap.is_some() {
        // A question form: its keys and highlighted choice kept in view.
        draw_form(f, rest, c.lines);
    } else {
        f.render_widget(Paragraph::new(c.lines), rest);
    }
    app.ask_hits.borrow_mut().clear();
}

/// Draw a question form's `lines` in `r`, its rows wrapping. Too tall,
/// its keys stay at the bottom and the rest scrolls to keep the
/// highlighted choice (`❯`) in view.
pub fn draw_form(f: &mut ratatui::Frame, r: ratatui::layout::Rect, lines: Vec<Line<'static>>) {
    use ratatui::widgets::{Paragraph, Wrap};
    let w = r.width as usize;
    let all = super::form::wrapped(&lines, w);
    if all <= r.height as usize {
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), r);
        return;
    }
    // The keys: what follows the last blank row.
    let split = lines
        .iter()
        .rposition(|l| l.spans.iter().all(|s| s.content.is_empty()))
        .map(|i| i + 1)
        .unwrap_or(lines.len());
    let (head, foot) = lines.split_at(split);
    let foot_rows = super::form::wrapped(foot, w).min(r.height as usize / 2);
    let room = r.height as usize - foot_rows;
    let at = head
        .iter()
        .position(|l| l.spans.first().is_some_and(|s| s.content == "❯ "))
        .unwrap_or(0);
    let before = super::form::wrapped(&head[..at], w);
    let total = super::form::wrapped(head, w);
    // The highlighted choice a third of the way down.
    let skip = before
        .saturating_sub(room / 3)
        .min(total.saturating_sub(room));
    let top = ratatui::layout::Rect {
        height: room as u16,
        ..r
    };
    let bottom = ratatui::layout::Rect {
        y: r.y + room as u16,
        height: foot_rows as u16,
        ..r
    };
    f.render_widget(
        Paragraph::new(head.to_vec())
            .wrap(Wrap { trim: false })
            .scroll((skip as u16, 0)),
        top,
    );
    f.render_widget(
        Paragraph::new(foot.to_vec()).wrap(Wrap { trim: false }),
        bottom,
    );
}
