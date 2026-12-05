//! The session's bucket in the terminal (D106): what its cards, `/artifacts`
//! and `/shared` say about each item, where a rebuilt transcript puts the
//! cards, the item viewer, and the start screen's daily list of sessions
//! whose unsaved items expire soon. The runner's side is in
//! [`super::artifacts_host`].

use super::app::Entry;
use super::theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::path::{Path, PathBuf};
use telchar_core::artifact::{Record, Source, Summary};

/// The one-time note under the session's first item's card.
pub const NOTE: &str = "Artifacts are kept until 30 days after you last use this session. Save one to keep it for good: /artifacts save.";

/// Most bytes of an item the viewer reads; the rest is left out, said so.
pub const VIEW_MAX: u64 = 4 * 1024 * 1024;

/// A day for people, in local time: `4 January`.
pub fn day_text(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|t| t.with_timezone(&chrono::Local).format("%-d %B").to_string())
        .unwrap_or_else(|| "?".into())
}

/// When an item goes, as every card and row says it: `kept until 4
/// January (30 days after this session was last used)`. A written file is
/// the user's and never goes; a gone item says what happened.
pub fn kept_text(r: &Record) -> String {
    match (r.gone, r.source()) {
        (true, Source::File) => "gone: the file was deleted or moved".into(),
        (true, _) => "gone: this session's artifacts expired".into(),
        (false, Source::File) => "a file in the project: never expires".into(),
        (false, _) => match r.expires_at {
            Some(e) => format!(
                "kept until {} (30 days after this session was last used)",
                day_text(e)
            ),
            None => "kept until 30 days after this session was last used".into(),
        },
    }
}

/// An item's type for people: `markdown`, `code (rust)`.
pub fn type_text(r: &Record) -> String {
    match (&r.language, r.kind.as_str()) {
        (Some(l), "code") => format!("code ({l})"),
        _ => r.kind.clone(),
    }
}

/// What a card or a row says after the title: type, version (a tool
/// artifact's), size and id: `markdown · v3 · 18.2 KB · a_q3x9abcd`.
pub fn facts(r: &Record) -> String {
    let mut out = vec![type_text(r)];
    if r.source() == Source::Tool {
        out.push(format!("v{}", r.version));
    }
    if !r.gone {
        out.push(super::shared_host::size_text(r.size));
    }
    out.push(r.id.clone());
    out.join(" · ")
}

/// The title a card shows: the artifact's, or a file's name.
pub fn title(r: &Record) -> String {
    let t = r.title.trim();
    let t = if t.is_empty() { r.name.as_str() } else { t };
    super::view::escape_controls(t).replace('\n', " ")
}

/// The items a session's transcript shows cards for: in session `shown`
/// (whose bucket is `owner`'s), those it made, and in the owner's own
/// session also its subagents'.
pub fn shown_in<'a>(
    records: &'a [Record],
    shown: &'a str,
    owner: &'a str,
) -> impl Iterator<Item = &'a Record> + 'a {
    records
        .iter()
        .filter(move |r| r.session == shown || shown == owner)
}

/// Put the cards of `records` into transcript `entries`, rebuilt from
/// messages whose store numbers are `seqs` and whose entries end at `ends`
/// (one per message): each after the call that made it (`call`), else
/// after the message it names (`seq`, a shared file), else at the end
/// (an item a subagent made, whose call is in its own history). Items made
/// at the same place keep their order (oldest first).
pub fn place(
    entries: &mut Vec<Entry>,
    ends: &[usize],
    seqs: &[Option<i64>],
    records: &[&Record],
    shown: &str,
) {
    let mut at: Vec<(usize, usize, Record)> = Vec::new();
    for (n, r) in records.iter().enumerate() {
        let own = r.session == shown;
        let by_call = r.call.as_deref().filter(|_| own).and_then(|c| {
            entries
                .iter()
                .rposition(|e| matches!(e, Entry::Tool(t) if t.id == c))
                .map(|i| i + 1)
        });
        let by_seq = || {
            let seq = r.seq.filter(|_| own)?;
            let i = seqs.iter().position(|s| *s == Some(seq))?;
            ends.get(i).copied()
        };
        let pos = by_call.or_else(by_seq).unwrap_or(entries.len());
        at.push((pos.min(entries.len()), n, (*r).clone()));
    }
    // From the end, so earlier places don't move; the same place in
    // reverse, so they read oldest first.
    at.sort_by_key(|x| std::cmp::Reverse((x.0, x.1)));
    for (pos, _, r) in at {
        entries.insert(pos, Entry::Artifact(Box::new(r)));
    }
}

/// `/artifacts list` and the empty `/artifacts`: the bucket, newest first,
/// with when each goes.
pub fn listing(items: &[Record]) -> String {
    if items.is_empty() {
        return "This session has no artifacts yet. The agent makes them with its artifact tool; files it writes and files shared from the phone are listed here too.".into();
    }
    let mut out = format!("This session's artifacts ({}):", items.len());
    for r in items {
        out.push_str(&format!(
            "\n  {}  {}\n    {}",
            title(r),
            facts(r),
            kept_text(r)
        ));
    }
    out.push_str(
        "\n/artifacts opens one; /artifacts save ID [PATH] copies one into the project (into artifacts/ by default).",
    );
    out
}

/// `/artifacts save` arguments: the item's id and the rest, the path.
pub fn parse_save(args: &str) -> Option<(&str, &str)> {
    let args = args.trim();
    let (id, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    telchar_core::artifact::valid_id(id).then(|| (id, rest.trim()))
}

/// What `/artifacts save ID PATH` asks for, for
/// [`telchar_core::artifact::save_target`] in project `root`: `PATH` from
/// the session's folder `cwd` (`~/` from the home folder `home`), as an
/// absolute path with `.` and `..` worked out, its trailing `/` kept; or
/// `None` for the default, `artifacts/NAME` in the project.
pub fn requested(path: &str, cwd: &Path, home: Option<&Path>) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let expanded = match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => PathBuf::from(path),
    };
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    let mut out = telchar_ai::claude_agent::guard::normalize(&abs)
        .display()
        .to_string();
    if path.ends_with('/') && !out.ends_with('/') {
        out.push('/');
    }
    Some(out)
}

/// How the viewer shows an item, or that it opens in the system's viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Markdown,
    /// Highlighted as this language (a fence tag or an extension).
    Code(String),
    /// A table: comma- or tab-separated.
    Table(char),
    Text,
    /// Not text: it opens in the system's viewer, from a file.
    External,
}

/// How item `r` is shown. HTML, SVG and Mermaid are shown as source, and
/// [`offers_browser`] says the viewer offers to open them from a file.
pub fn shown_as(r: &Record) -> Shown {
    match r.kind.as_str() {
        "markdown" => Shown::Markdown,
        "csv" => Shown::Table(','),
        "tsv" => Shown::Table('\t'),
        "code" => Shown::Code(r.language.clone().unwrap_or_default()),
        "json" => Shown::Code("json".into()),
        "html" => Shown::Code("html".into()),
        "svg" => Shown::Code("xml".into()),
        "mermaid" => Shown::Text,
        "text" => Shown::Text,
        _ => Shown::External,
    }
}

/// Whether the viewer offers to open the item from a file (HTML, SVG and
/// Mermaid: the terminal shows their source).
pub fn offers_browser(r: &Record) -> bool {
    matches!(r.kind.as_str(), "html" | "svg" | "mermaid")
}

/// The file an item opens from in the system's viewer: a written or
/// shared file is opened where it is; a tool artifact's version is copied
/// to `dir/<id>-v<version>/<name>` (owner-only folders), so the viewer
/// knows its type from its name.
pub fn viewer_file(r: &Record, src: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    if r.source() != Source::Tool {
        return Ok(src.to_path_buf());
    }
    let name = telchar_core::artifact::clean_name(&r.name)
        .ok_or_else(|| std::io::Error::other("the artifact has no usable name"))?;
    let folder = dir.join(format!("{}-v{}", r.id, r.version));
    make_private(dir)?;
    make_private(&folder)?;
    let dest = folder.join(name);
    let _ = std::fs::remove_file(&dest);
    let mut from = telchar_core::session_bucket::open_regular(src)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut to = o.open(&dest)?;
    std::io::copy(&mut from, &mut to)?;
    Ok(dest)
}

/// A folder only its owner can use, never a link.
fn make_private(d: &Path) -> std::io::Result<()> {
    match std::fs::create_dir(d) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(d)?;
    if !m.is_dir() {
        return Err(std::io::Error::other("not a folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// One row of a comma- or tab-separated table: quoted fields may hold the
/// separator and doubled quotes.
pub fn split_row(line: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            '"' if quoted => quoted = false,
            '"' if cur.is_empty() => quoted = true,
            c if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Most columns a table cell takes.
const CELL_MAX: usize = 30;

/// A table's rows, its columns padded to line up (each cell cut at
/// [`CELL_MAX`]), the separator shown as `│`.
pub fn table_rows(text: &str, sep: char) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    let rows: Vec<Vec<String>> = text
        .lines()
        .map(|l| {
            split_row(l.trim_end_matches('\r'), sep)
                .into_iter()
                .map(|c| {
                    let c = super::view::escape_controls(&c).replace('\n', " ");
                    if c.width() > CELL_MAX {
                        let mut s: String = String::new();
                        for ch in c.chars() {
                            if (s.clone() + &ch.to_string()).width() >= CELL_MAX {
                                break;
                            }
                            s.push(ch);
                        }
                        s + "…"
                    } else {
                        c
                    }
                })
                .collect()
        })
        .collect();
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .map(|c| c.width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|r| {
            let mut line = String::new();
            for (i, c) in r.iter().enumerate() {
                if i > 0 {
                    line.push_str(" │ ");
                }
                line.push_str(c);
                if i + 1 < r.len() {
                    line.push_str(&" ".repeat(widths[i].saturating_sub(c.width())));
                }
            }
            line
        })
        .collect()
}

/// The item viewer: one item's content in a scrollable view (Markdown,
/// tables, text, highlighted code), and for HTML, SVG and Mermaid an offer
/// to open it from a file.
#[derive(Debug, Clone)]
pub struct ArtifactView {
    pub record: Record,
    pub text: String,
    pub shown: Shown,
    /// The content was cut at [`VIEW_MAX`].
    pub cut: bool,
    /// The file the browser opens (HTML, SVG, Mermaid), when offered.
    pub file: Option<PathBuf>,
    /// The first row shown.
    pub top: usize,
    /// The rows and the rows shown, as last drawn.
    pub shape: std::cell::Cell<(usize, usize)>,
    /// What the last key did (`Opened in the browser`).
    pub status: Option<String>,
    /// The body as last laid out, by width: laying out a big item each
    /// frame would be slow.
    laid: std::cell::RefCell<Option<(usize, std::sync::Arc<Vec<Line<'static>>>)>>,
}

impl ArtifactView {
    pub fn new(record: Record, bytes: &[u8], cut: bool, file: Option<PathBuf>) -> ArtifactView {
        let shown = shown_as(&record);
        ArtifactView {
            text: String::from_utf8_lossy(bytes).into_owned(),
            shown,
            cut,
            file,
            record,
            top: 0,
            shape: Default::default(),
            status: None,
            laid: Default::default(),
        }
    }

    /// [`Self::body`], laid out once per width.
    fn body_cached(&self, width: usize) -> std::sync::Arc<Vec<Line<'static>>> {
        if let Some((w, lines)) = self.laid.borrow().as_ref() {
            if *w == width {
                return lines.clone();
            }
        }
        let lines = std::sync::Arc::new(self.body(width));
        *self.laid.borrow_mut() = Some((width, lines.clone()));
        lines
    }

    pub fn title(&self) -> String {
        let mut t = format!("{} · {}", title(&self.record), facts(&self.record));
        t.push_str(if self.file.is_some() {
            " · o open in browser · esc close"
        } else {
            " · esc close"
        });
        t
    }

    /// The content's rows at `width`.
    pub fn body(&self, width: usize) -> Vec<Line<'static>> {
        let p = theme::current();
        let width = width.max(10);
        let plain = |s: &str| -> Vec<Line<'static>> {
            super::view::escape_controls(s)
                .split('\n')
                .flat_map(|l| {
                    if l.is_empty() {
                        vec![Line::default()]
                    } else {
                        textwrap::wrap(l, width)
                            .into_iter()
                            .map(|c| Line::from(c.into_owned()))
                            .collect()
                    }
                })
                .collect()
        };
        match &self.shown {
            Shown::Markdown => super::markdown::render(&self.text, width),
            Shown::Code(lang) => {
                let safe = super::view::escape_controls(&self.text);
                super::markdown::highlight(&safe, lang)
                    .into_iter()
                    .map(Line::from)
                    .collect()
            }
            Shown::Table(sep) => table_rows(&self.text, *sep)
                .into_iter()
                .enumerate()
                .map(|(i, l)| {
                    let style = if i == 0 {
                        Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(p.text)
                    };
                    Line::from(Span::styled(l, style))
                })
                .collect(),
            Shown::Text | Shown::External => plain(&self.text),
        }
    }

    /// The rows shown in `rows` rows at `width`, from [`Self::top`], with
    /// the notes under them.
    pub fn lines(&self, width: usize, rows: usize) -> Vec<Line<'static>> {
        let p = theme::current();
        let muted = Style::default().fg(p.dialog_muted);
        let mut notes: Vec<Line<'static>> = Vec::new();
        notes.push(Line::from(Span::styled(kept_text(&self.record), muted)));
        if self.cut {
            notes.push(Line::from(Span::styled(
                format!(
                    "Only the first {} are shown.",
                    super::shared_host::size_text(VIEW_MAX)
                ),
                muted,
            )));
        }
        if let Some(s) = &self.status {
            notes.push(Line::from(Span::styled(s.clone(), muted)));
        }
        let body = self.body_cached(width);
        let fit = rows.saturating_sub(notes.len() + 1).max(1);
        let max = body.len().saturating_sub(fit);
        let top = self.top.min(max);
        self.shape.set((body.len(), fit));
        let mut out: Vec<Line<'static>> = body.iter().skip(top).take(fit).cloned().collect();
        out.push(Line::default());
        out.extend(notes);
        out
    }

    pub fn scroll(&mut self, by: isize) {
        let (total, shown) = self.shape.get();
        let max = total.saturating_sub(shown) as isize;
        self.top = (self.top as isize + by).clamp(0, max.max(0)) as usize;
    }

    pub fn end(&mut self) {
        let (total, shown) = self.shape.get();
        self.top = total.saturating_sub(shown);
    }
}

/// The start screen's daily list: the sessions whose unsaved items expire
/// within 7 days, each with its title, the flag and the command that
/// opens it. `None` when there are none.
pub fn daily_text(sessions: &[(String, Option<String>, Summary)]) -> Option<String> {
    if sessions.is_empty() {
        return None;
    }
    let mut out = String::from(
        "Artifacts expire soon in these sessions. Open one and save what you want to keep with /artifacts save:",
    );
    for (id, title, s) in sessions {
        let title = title
            .as_deref()
            .map(super::view::escape_controls)
            .map(|t| t.replace('\n', " "))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| super::tabs::NEW_SESSION_TITLE.to_string());
        out.push_str(&format!(
            "\n  {title} · {} · telchar -s {id}",
            s.flag_text().unwrap_or_default()
        ));
    }
    Some(out)
}

/// The file that says on which day the daily list was last shown.
pub fn daily_file() -> PathBuf {
    telchar_core::paths::data_dir().join("artifacts-warned")
}

/// Whether the daily list is due on `today` (`2026-12-05`): it wasn't
/// shown on that day yet, as file `file` says.
pub fn daily_due(file: &Path, today: &str) -> bool {
    std::fs::read_to_string(file).map_or(true, |s| s.trim() != today)
}

/// Note in `file` that the daily list was shown on `today`.
pub fn daily_shown(file: &Path, today: &str) {
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(file, today);
}

/// The daily list for the sessions in `db` with buckets in `buckets` at
/// `now`, when it's due on `today` by `file`: its text, the day then
/// noted as shown. `None` when it isn't due or names no session (the day
/// isn't noted then, so a bucket that becomes due later that day is still
/// listed at the next start).
pub fn daily(
    db: &telchar_core::store::Store,
    buckets: &telchar_core::session_bucket::Buckets,
    now: i64,
    file: &Path,
    today: &str,
) -> Option<String> {
    if !daily_due(file, today) {
        return None;
    }
    let sessions: Vec<(String, Option<String>, Summary)> =
        telchar_core::artifact::expiring(db, buckets, now)
            .into_iter()
            .filter_map(|(id, s)| {
                let info = db.get(&id).ok().flatten()?;
                if db.archived(&id).ok().flatten().is_some() {
                    return None;
                }
                Some((id, info.title, s))
            })
            .collect();
    let text = daily_text(&sessions)?;
    daily_shown(file, today);
    Some(text)
}

/// The flag a session list adds for session `id`'s bucket in `db` at
/// `now`: `3 artifacts expire on 4 January`, when its unsaved items go
/// within 7 days.
pub fn flag_for(
    db: &telchar_core::store::Store,
    buckets: &telchar_core::session_bucket::Buckets,
    id: &str,
    now: i64,
) -> Option<String> {
    let owner = telchar_core::session_bucket::owner_of(Some(db), id);
    // Only a bucket whose clock is that close is opened: a list of many
    // sessions stays quick.
    buckets
        .expires_at(&owner)
        .filter(|e| e - now <= telchar_core::artifact::WARN_MS)?;
    let s = telchar_core::artifact::summary(db, buckets, &owner)?;
    if !s.flagged(now) {
        return None;
    }
    s.flag_text()
}

#[cfg(test)]
#[path = "artifacts_tests.rs"]
mod tests;
