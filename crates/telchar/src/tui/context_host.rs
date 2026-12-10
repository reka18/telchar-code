//! `/context-import`: another session's conversation brought into this
//! one (see `docs/design/context-import.md`, decision D40). Pick a store,
//! then a session (this folder's first, searchable by title and folder),
//! see its preview, and choose a mode; or give it all at once as
//! `/context-import STORE:SESSION [--mode summary|last|full] [--turns N]`.
//!
//! Reading another tool's store asks first, through the session's own
//! permission gate (the ask is the usual permission dialog, and "always"
//! saves it for this project), before anything in the store is opened.
//! The reading runs on a blocking thread; the UI goes on drawing and
//! answers the ask. The import always goes into the current session.

use super::app::{App, Modal, Pick, PickItem, Picker};
use super::bridge::Ev;
use super::Runner;
use anyhow::{anyhow, Result};
use std::path::PathBuf;
use telchar_core::context::{self, normal, summary, Env, Limits, Mode, Place, SessionRef};
use telchar_core::permission::Gate;

/// The modes the picker offers, in order: summary first, selected (the
/// default, decision 3 of the design).
pub(super) const MODES: &[&str] = &["summary", "last", "full"];

/// What a background read sent back.
pub enum Loaded {
    /// A store's sessions, ordered for this project.
    Sessions {
        seq: u64,
        store: &'static str,
        result: std::result::Result<Vec<(Place, SessionRef)>, String>,
    },
    /// One session read, normalised and redacted, with its preview.
    Preview {
        seq: u64,
        result: std::result::Result<Box<Prepared>, String>,
        /// Import at once in this mode (the command named one); a
        /// summary is still confirmed first.
        then: Option<Mode>,
    },
    /// A summary was written and imported: the message added, and what to
    /// say.
    Imported {
        message: Box<telchar_ai::Message>,
        notice: String,
    },
}

/// A session read and ready to import.
#[derive(Debug)]
pub struct Prepared {
    pub n: normal::Normalised,
    pub preview: normal::Preview,
    pub budget: u64,
    pub turns: usize,
    /// How a summary would be written, and its estimated cost; or why it
    /// can't be (no model, a request that can't fit).
    pub summary: std::result::Result<Summary, String>,
}

/// A summary's plan: the model that writes it and what it will cost.
#[derive(Debug)]
pub struct Summary {
    pub spec: String,
    pub model: telchar_core::config::ModelRef,
    pub plan: summary::Plan,
    pub estimate: summary::Estimate,
}

/// What a read for the current session needs.
#[derive(Clone)]
struct Inputs {
    gate: Gate,
    budget: u64,
    secrets: Vec<String>,
    root: PathBuf,
    config: telchar_core::config::Config,
    /// The session's model, which writes a summary.
    spec: String,
}

/// The import in progress: which session it is for, and what was read.
#[derive(Default)]
pub(super) struct Flow {
    /// Bumped by every step started, so a late answer of an abandoned one
    /// is dropped.
    seq: u64,
    /// The session the import goes into.
    session: String,
    /// The store whose sessions the picker lists, and those sessions, as
    /// listed once its read was granted (picking one doesn't ask again).
    store: Option<&'static str>,
    sessions: Vec<SessionRef>,
    prepared: Option<Box<Prepared>>,
    turns: usize,
}

impl Flow {
    /// A new import into `session`: whatever an earlier one read is gone,
    /// and its late answers are dropped.
    fn start(&mut self, session: &str, turns: usize) {
        *self = Flow {
            seq: self.seq + 1,
            session: session.to_string(),
            turns,
            ..Flow::default()
        };
    }

    /// A step started: its number, which only its own answer carries.
    fn step(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Whether an answer numbered `seq` is for the latest step.
    fn current(&self, seq: u64) -> bool {
        seq == self.seq
    }

    /// What was read, to import into `session` now: nothing when nothing
    /// was read; an error when the session shown changed since, or when
    /// it isn't `idle` (a turn holds it). Either way it is read again.
    fn take_for(&mut self, session: &str, idle: bool) -> Result<Option<Box<Prepared>>> {
        let Some(p) = self.prepared.take() else {
            return Ok(None);
        };
        if self.session != session {
            return Err(anyhow!(
                "the session changed since the import started; run /context-import again"
            ));
        }
        if !idle {
            return Err(anyhow!(
                "wait for the current turn to finish, then run /context-import again"
            ));
        }
        Ok(Some(p))
    }
}

/// `/context-import`'s arguments: `STORE:SESSION`, `--mode`, `--turns`.
#[derive(Debug, PartialEq)]
pub(super) struct Args {
    pub spec: Option<String>,
    pub mode: Option<Mode>,
    pub turns: Option<usize>,
}

pub(super) fn parse_args(args: &str) -> Result<Args> {
    let mut spec = None;
    let mut mode = None;
    let mut turns = None;
    let mut words = args.split_whitespace();
    while let Some(w) = words.next() {
        let (flag, inline) = match w.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (w, None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| words.next().map(str::to_string))
                .ok_or_else(|| anyhow!("{name} needs a value"))
        };
        match flag {
            "--mode" => mode = Some(value("--mode")?),
            "--turns" => {
                let v = value("--turns")?;
                turns = Some(
                    v.parse::<usize>()
                        .map_err(|_| anyhow!("--turns takes a number, not {v}"))?,
                );
            }
            f if f.starts_with('-') => {
                return Err(anyhow!(
                    "/context-import takes STORE:SESSION, --mode summary|last|full and --turns N, not {f}"
                ))
            }
            _ if spec.is_some() => {
                return Err(anyhow!("/context-import takes one STORE:SESSION, not {w}"))
            }
            _ => spec = Some(w.to_string()),
        }
    }
    let mode = if mode.is_some() || turns.is_some() {
        Some(Mode::parse(mode.as_deref(), turns)?)
    } else {
        None
    };
    if spec.is_none() && mode.is_some() {
        return Err(anyhow!(
            "name the session too: /context-import STORE:SESSION --mode …"
        ));
    }
    Ok(Args { spec, mode, turns })
}

/// `s` on one line, redacted and without control or format characters
/// (escapes, bidi overrides, zero-width characters), at most `max`
/// characters.
fn one_line(s: &str, max: usize) -> String {
    one_line_of(s, max, &[])
}

/// [`one_line`], `secrets` (the credentials Telchar holds) redacted too.
fn one_line_of(s: &str, max: usize, secrets: &[String]) -> String {
    let flat = context::shown_title(&s.replace(char::is_control, " "), secrets);
    if flat.chars().count() > max {
        let mut t: String = flat.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        flat
    }
}

/// A size in KiB or MiB.
fn size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB", bytes.div_ceil(1024))
    }
}

/// The session picker's rows: this folder's sessions, then the rest,
/// titles and folders redacted of `secrets` too. A session a `read` rule
/// asks about shows unopened: picking it asks.
pub(super) fn session_items(
    sessions: &[(Place, SessionRef)],
    current: &str,
    home: &std::path::Path,
    secrets: &[String],
) -> Vec<PickItem> {
    sessions
        .iter()
        // Importing a session into itself is never what's meant.
        .filter(|(_, s)| !(s.store == context::telchar::ID && s.id == current))
        .map(|(place, s)| {
            let folder = match &s.cwd {
                Some(c) => normal::tilde(c, home),
                None if s.unopened => "folder not known".into(),
                None => "(no folder)".into(),
            };
            let here = match place {
                Place::Root => "here",
                Place::Under => "below here",
                Place::Other => "elsewhere",
            };
            let label = if s.unopened {
                format!("{} {}", s.id, crate::contextctl::UNOPENED)
            } else {
                s.title.as_deref().unwrap_or("(untitled)").to_string()
            };
            PickItem {
                id: s.id.clone(),
                label: one_line_of(&label, 60, secrets),
                detail: format!(
                    "{} · {} · {} · {here}",
                    super::ago(s.updated),
                    size(s.bytes),
                    one_line_of(&folder, 50, secrets)
                ),
                current: false,
            }
        })
        .collect()
}

/// The preview under the mode picker: what the session holds, redacted.
pub(super) fn preview_note(p: &Prepared, store_name: &str) -> String {
    let pv = &p.preview;
    let mut out = Vec::new();
    let mut facts = vec![format!("{store_name} session {}", p.n.session.id)];
    if let Some(f) = &p.n.folder {
        facts.push(one_line(f, 50));
    }
    facts.push(format!("updated {}", super::ago(p.n.session.updated)));
    facts.push(size(p.n.session.bytes));
    out.push(facts.join(" · "));
    let before = if pv.has_summary {
        format!(
            ", after {store_name}'s own summary of {} earlier",
            pv.before_summary
        )
    } else {
        String::new()
    };
    out.push(format!(
        "{} turns{before} · redacted {}",
        pv.turns,
        pv.redactions.describe()
    ));
    if !pv.skipped.is_empty() {
        let s: Vec<String> = pv.skipped.iter().map(|(k, v)| format!("{v} {k}")).collect();
        out.push(format!("skipped {}", s.join(", ")));
    }
    if let Some(f) = &pv.first_prompt {
        out.push(format!("First prompt: {}", one_line(f, 90)));
    }
    if let Some(l) = &pv.last_reply {
        out.push(format!("Last reply: {}", one_line(l, 90)));
    }
    if let Err(e) = &p.summary {
        out.push(format!("No summary: {e}"));
    }
    out.push(format!(
        "An import may use {} tokens (half the model's context window). It is added to this session as data, not as your message.",
        pv.budget
    ));
    out.join("\n")
}

/// The mode picker's rows: the modes that fit.
pub(super) fn mode_items(p: &Prepared) -> Vec<PickItem> {
    let pv = &p.preview;
    MODES
        .iter()
        .filter_map(|m| match *m {
            // Offered when a summary can be planned (a model, a request
            // that fits); its cost is shown and confirmed after.
            "summary" => p.summary.as_ref().ok().map(|s| PickItem {
                id: "summary".into(),
                label: "Summary".into(),
                detail: format!(
                    "written now by {}: {} request{}, cost asked first",
                    s.spec,
                    s.estimate.requests,
                    if s.estimate.requests == 1 { "" } else { "s" }
                ),
                current: true,
            }),
            "last" => Some(PickItem {
                id: "last".into(),
                label: format!("Last {} turns", p.turns),
                detail: if pv.last.fits {
                    let kept = if pv.last.turns < p.turns.min(pv.turns) {
                        " (older ones left out to fit)".to_string()
                    } else {
                        String::new()
                    };
                    format!(
                        "{} turns{kept}, about {} tokens",
                        pv.last.turns, pv.last.tokens
                    )
                } else {
                    format!("about {} tokens: doesn't fit", pv.last.tokens)
                },
                current: p.summary.is_err(),
            }),
            // Full is offered only when it fits.
            "full" if pv.full.fits => Some(PickItem {
                id: "full".into(),
                label: "Full conversation".into(),
                detail: format!(
                    "all {} turns, about {} tokens",
                    pv.full.turns, pv.full.tokens
                ),
                current: false,
            }),
            _ => None,
        })
        .collect()
}

/// The confirmation's rows: don't send (selected), or send.
pub(super) fn confirm_items(s: &Summary) -> Vec<PickItem> {
    vec![
        PickItem {
            id: "cancel".into(),
            label: "Don't send".into(),
            detail: "nothing is sent or imported".into(),
            current: true,
        },
        PickItem {
            id: "send".into(),
            label: "Send it".into(),
            detail: match s.estimate.usd {
                Some(_) => format!(
                    "{} request{} to {}",
                    s.estimate.requests,
                    if s.estimate.requests == 1 { "" } else { "s" },
                    s.spec
                ),
                None => format!("to {}: no rate known, so no cost estimate", s.spec),
            },
            current: false,
        },
    ]
}

/// What the confirmation says: the estimate, what is sent, and where its
/// usage goes.
pub(super) fn confirm_note(p: &Prepared, s: &Summary) -> String {
    format!(
        "Summarise {} turns of {} session {}: {}.{}\nThe conversation goes to the model as data, redacted; no tools. Each request's usage is counted in this session.",
        s.plan.total - s.plan.dropped,
        p.n.store_name,
        p.n.session.id,
        s.estimate.describe(),
        crate::contextctl::plan_notes(&s.plan)
    )
}

/// Write the summary of `p` with the session's model and import it into
/// `s`, counting each request's usage in `s` as it ends: the message
/// added and what to say.
async fn summarise_into(
    s: &mut telchar_core::session::Session,
    p: &Prepared,
    secrets: &[String],
) -> Result<(telchar_ai::Message, String)> {
    let sum = p.summary.as_ref().map_err(|e| anyhow!("{e}"))?;
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()?;
    let mut unrecorded: Option<anyhow::Error> = None;
    let (text, _) = summary::summarise(
        &client,
        &sum.model,
        &p.n,
        &sum.plan,
        &mut |_, _| {},
        &mut |u| {
            if let Err(e) = s.count_import_call(&sum.spec, *u) {
                unrecorded.get_or_insert(e);
            }
        },
    )
    .await;
    let text = match text {
        Ok(t) => t,
        Err(e) => {
            return Err(match unrecorded {
                Some(u) => anyhow!("{e:#} (its usage wasn't all stored: {u:#})"),
                None => e,
            })
        }
    };
    let built = summary::built(&p.n, &sum.plan, &text, secrets);
    let record = summary::record(&p.n, &built, &sum.spec);
    let telchar_core::store::Record::Import {
        text: wrapped,
        media,
        ..
    } = &record
    else {
        return Err(anyhow!("not an import record"));
    };
    let message = telchar_core::store::import_message(wrapped, media);
    s.import_context(record.clone())?;
    let dropped = if built.dropped > 0 {
        format!(
            " ({} older turns left out, over the 8 MiB a summary reads)",
            built.dropped
        )
    } else {
        String::new()
    };
    let mut notice = format!(
        "Imported a summary of {} turns of {} session {}, written by {}{dropped}. It goes to the model with your next prompt.",
        built.used, p.n.store_name, p.n.session.id, sum.spec
    );
    if let Some(e) = unrecorded {
        notice.push_str(&format!(" (Its usage wasn't all stored: {e:#}.)"));
    }
    Ok((message, notice))
}

/// The mode a picked row stands for.
fn mode_of(id: &str, turns: usize) -> Option<Mode> {
    match id {
        "summary" => Some(Mode::Summary),
        "last" => Some(Mode::Last(turns)),
        "full" => Some(Mode::Full),
        _ => None,
    }
}

/// The session `store` holds, read through the gate (asking first, and
/// reading nothing when refused), normalised, previewed, and its summary
/// planned and costed (nothing is sent).
fn prepare(
    store: &dyn context::ContextStore,
    s: &SessionRef,
    inp: &Inputs,
    env: &Env,
    limits: &Limits,
    turns: usize,
) -> Result<Box<Prepared>> {
    let t = context::read_granted(store, s, limits, &inp.gate)?;
    let n = normal::normalise(&t, store.name(), &inp.secrets, &env.home);
    let preview = normal::preview(&n, turns, inp.budget);
    let summary = plan_summary(&n, inp, limits).map_err(|e| format!("{e:#}"));
    Ok(Box::new(Prepared {
        n,
        preview,
        budget: inp.budget,
        turns,
        summary,
    }))
}

/// How the session's model would summarise `n`, and the estimate.
fn plan_summary(n: &normal::Normalised, inp: &Inputs, limits: &Limits) -> Result<Summary> {
    let model = inp.config.resolve_model(&inp.spec)?;
    let plan = summary::plan(n, limits, summary::Room::of(&model))?;
    let estimate = summary::estimate(&inp.config, &inp.spec, &model, n, &plan);
    Ok(Summary {
        spec: inp.spec.clone(),
        model,
        plan,
        estimate,
    })
}

impl Runner {
    /// `/context-import [STORE:SESSION] [--mode M] [--turns N]`.
    pub(super) fn context_import(&mut self, args: &str) -> Result<()> {
        let args = parse_args(args)?;
        let Some(s) = &self.session else {
            return Ok(());
        };
        self.context_flow
            .start(&s.id, args.turns.unwrap_or(normal::DEFAULT_TURNS));
        if let Some(spec) = args.spec {
            return self.context_read_named(&spec, args.mode);
        }
        let env = Env::from_process();
        let items: Vec<PickItem> = context::stores()
            .iter()
            .filter_map(|st| {
                let roots = context::found_roots(st.as_ref(), &env);
                let first = roots.first()?;
                let root = telchar_core::config::project_root(&s.cwd);
                let asks = roots
                    .iter()
                    .any(|r| context::asks(st.as_ref(), r, &root, &env.home));
                Some(PickItem {
                    id: st.id().to_string(),
                    label: st.name().to_string(),
                    detail: if asks {
                        format!("{} · asks before reading", normal::tilde(first, &env.home))
                    } else {
                        "this Telchar's sessions".into()
                    },
                    current: false,
                })
            })
            .collect();
        if items.is_empty() {
            self.app.notice(
                "No context stores found on this machine (`telchar context stores` says where it looked).",
            );
            return Ok(());
        }
        let mut p = Picker::new(Pick::ContextStore, "Import context from", items);
        p.footer = Some(
            "Brings another session's conversation into this one, as data for the model.".into(),
        );
        self.app.open(Modal::Picker(p));
        Ok(())
    }

    /// The gate, budget and secrets a read for the current session uses.
    fn context_inputs(&self) -> Option<Inputs> {
        let s = self.session.as_ref()?;
        Some(Inputs {
            gate: s.gate_for_bus(),
            budget: context::budget(s.model.context, &Limits::default()),
            secrets: telchar_core::export::known_secrets(&self.loaded.config),
            root: telchar_core::config::project_root(&s.cwd),
            config: self.loaded.config.clone(),
            spec: s.model_spec.clone(),
        })
    }

    /// A store was picked: ask to read it, then list its sessions, on a
    /// blocking thread.
    pub(super) fn context_store_picked(&mut self, id: &str) -> Result<()> {
        let Some(store) = context::store(id) else {
            return Err(anyhow!("no context store {id}"));
        };
        let Some(Inputs {
            gate,
            root,
            secrets,
            ..
        }) = self.context_inputs()
        else {
            return Ok(());
        };
        let seq = self.context_flow.step();
        self.context_flow.store = Some(store.id());
        let mut p = Picker::new(
            Pick::ContextSession,
            &format!("{} sessions", store.name()),
            vec![],
        );
        p.empty = Some(format!("Reading {}'s sessions…", store.name()));
        self.app.open(Modal::Picker(p));
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let env = Env::from_process();
            let limits = Limits::default();
            let result = context::grant(store.as_ref(), &env, &root, &gate)
                .and_then(|roots| {
                    context::list_granted(store.as_ref(), &roots, &limits, &gate, &secrets)
                })
                .map(|list| context::ordered(list, &root, &env.home))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Context(Box::new(Loaded::Sessions {
                seq,
                store: store.id(),
                result,
            })));
        });
        Ok(())
    }

    /// `/context-import STORE:SESSION …`: read it, then import in `mode`
    /// or show the mode picker.
    fn context_read_named(&mut self, spec: &str, mode: Option<Mode>) -> Result<()> {
        let (store, session) = context::parse_spec(spec)?;
        let Some(inp) = self.context_inputs() else {
            return Ok(());
        };
        let seq = self.context_flow.seq;
        let turns = self.context_flow.turns;
        let current = self.session_id.clone();
        self.app.notice(format!("Reading {}…", store.name()));
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let env = Env::from_process();
            let limits = Limits::default();
            let result = (|| {
                if context::found_roots(store.as_ref(), &env).is_empty() {
                    return Err(anyhow!(
                        "{} isn't on this machine (see `telchar context stores`)",
                        store.name()
                    ));
                }
                let roots = context::grant(store.as_ref(), &env, &inp.root, &inp.gate)?;
                // A session a `read` rule asks about is listed unopened:
                // named (or `latest`), reading it asks.
                let list = context::list_granted(
                    store.as_ref(),
                    &roots,
                    &limits,
                    &inp.gate,
                    &inp.secrets,
                )?;
                let mut sessions = context::ordered(list, &inp.root, &env.home);
                // `latest` never means the session importing.
                sessions.retain(|(_, s)| !(s.store == context::telchar::ID && s.id == current));
                let s = context::pick(&sessions, &session)?;
                prepare(store.as_ref(), &s, &inp, &env, &limits, turns)
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Context(Box::new(Loaded::Preview {
                seq,
                result,
                then: mode,
            })));
        });
        Ok(())
    }

    /// A session was picked: read it on a blocking thread. Its store's
    /// read was granted when it was listed; only a `read` rule on the file
    /// itself is checked (and may ask) now.
    pub(super) fn context_session_picked(&mut self, id: &str) -> Result<()> {
        let Some(store) = self.context_flow.store.and_then(context::store) else {
            return Ok(());
        };
        let Some(s) = self
            .context_flow
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return Err(anyhow!("no session {id} in that store"));
        };
        let Some(inp) = self.context_inputs() else {
            return Ok(());
        };
        let seq = self.context_flow.step();
        let turns = self.context_flow.turns;
        let mut p = Picker::new(
            Pick::ContextMode,
            &format!("Reading {}", store.name()),
            vec![],
        );
        p.empty = Some(format!("Reading the {} session…", store.name()));
        p.filterable = false;
        self.app.open(Modal::Picker(p));
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let env = Env::from_process();
            let limits = Limits::default();
            let result = prepare(store.as_ref(), &s, &inp, &env, &limits, turns)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Context(Box::new(Loaded::Preview {
                seq,
                result,
                then: None,
            })));
        });
        Ok(())
    }

    /// A background read finished.
    pub(super) fn on_context(&mut self, l: Loaded) {
        let secrets = telchar_core::export::known_secrets(&self.loaded.config);
        let home = Env::from_process().home;
        let now = take_loaded(
            &mut self.context_flow,
            &mut self.app,
            &self.session_id,
            &home,
            &secrets,
            l,
        );
        if let Some(mode) = now {
            if let Err(e) = self.context_mode(mode) {
                self.app.error(format!("Couldn't import: {e:#}"));
            }
        }
    }

    /// A mode was picked.
    pub(super) fn context_mode_picked(&mut self, id: &str) -> Result<()> {
        let mode = mode_of(id, self.context_flow.turns).ok_or_else(|| anyhow!("no mode {id}"))?;
        self.context_mode(mode)
    }

    /// Import in `mode`: at once for last N and full; for a summary, its
    /// estimated cost shown and confirmed first, every time (D40).
    fn context_mode(&mut self, mode: Mode) -> Result<()> {
        if mode != Mode::Summary {
            return self.context_finish(mode);
        }
        let Some(p) = &self.context_flow.prepared else {
            return Ok(());
        };
        let s = p.summary.as_ref().map_err(|e| anyhow!("no summary: {e}"))?;
        let mut picker = Picker::new(
            Pick::ContextConfirm,
            "Send the summary request?",
            confirm_items(s),
        );
        picker.filterable = false;
        picker.footer = Some(confirm_note(p, s));
        self.app.open(Modal::Picker(picker));
        Ok(())
    }

    /// The summary's cost was confirmed (`send`) or not.
    pub(super) fn context_confirmed(&mut self, id: &str) -> Result<()> {
        if id != "send" {
            self.context_flow.prepared = None;
            self.app.notice("Nothing sent; nothing imported.");
            return Ok(());
        }
        let idle = self.session.is_some() && !self.app.busy;
        let Some(p) = self.context_flow.take_for(&self.session_id, idle)? else {
            return Ok(());
        };
        let Ok(sum) = &p.summary else {
            return Ok(());
        };
        let Some(mut s) = self.session.take() else {
            return Ok(());
        };
        let secrets = telchar_core::export::known_secrets(&self.loaded.config);
        self.app.notice(format!(
            "Summarising {} turns of {} session {}: {}.",
            sum.plan.total - sum.plan.dropped,
            p.n.store_name,
            p.n.session.id,
            sum.estimate.describe()
        ));
        self.app.busy = true;
        let tx = self.tx.clone();
        self.task = Some(tokio::spawn(async move {
            let result = summarise_into(&mut s, &p, &secrets).await;
            let result = match result {
                Ok((message, notice)) => {
                    let _ = tx.send(Ev::Context(Box::new(Loaded::Imported {
                        message: Box::new(message),
                        notice,
                    })));
                    Ok(())
                }
                Err(e) => Err(format!("The summary wasn't imported: {e:#}")),
            };
            let _ = tx.send(Ev::Done {
                result,
                session: Box::new(s),
            });
        }));
        Ok(())
    }

    /// Add the prepared session to the current one, in `mode`.
    fn context_finish(&mut self, mode: Mode) -> Result<()> {
        let idle = self.session.is_some() && !self.app.busy;
        let Some(p) = self.context_flow.take_for(&self.session_id, idle)? else {
            return Ok(());
        };
        let Some(s) = self.session.as_mut() else {
            return Ok(());
        };
        let built = normal::build(&p.n, mode, p.budget)?;
        let record = normal::record(&p.n, &built);
        let telchar_core::store::Record::Import { text, media, .. } = &record else {
            return Err(anyhow!("not an import record"));
        };
        let message = telchar_core::store::import_message(text, media);
        s.import_context(record.clone())?;
        self.app
            .entries
            .extend(super::app::replay(std::slice::from_ref(&message)));
        let what = match built.mode {
            Mode::Full => format!("all {} turns", built.total),
            _ => format!("the last {} of {} turns", built.used, built.total),
        };
        let dropped = if built.dropped > 0 {
            format!(" ({} older turns left out to fit)", built.dropped)
        } else {
            String::new()
        };
        self.app.notice(format!(
            "Imported {what} of {} session {}, about {} tokens{dropped}. It goes to the model with your next prompt.",
            p.n.store_name, p.n.session.id, built.tokens
        ));
        Ok(())
    }
}

/// Close a context picker still open (a read failed).
fn close_context_picker(app: &mut App) {
    if matches!(
        app.modal(),
        Some(Modal::Picker(p)) if matches!(p.kind, Pick::ContextSession | Pick::ContextMode)
    ) {
        app.close_dialog();
    }
}

/// What a background read's answer does to the import in progress and
/// to the screen: the session or mode picker shown, what was read kept
/// in `flow`, an error said. An answer of an abandoned step (one `flow`
/// has moved on from) is dropped and changes nothing. Returns the mode to
/// import in at once, when the command named one.
pub(super) fn take_loaded(
    flow: &mut Flow,
    app: &mut App,
    current: &str,
    home: &std::path::Path,
    secrets: &[String],
    l: Loaded,
) -> Option<Mode> {
    match l {
        Loaded::Sessions { seq, store, result } => {
            if !flow.current(seq) {
                return None;
            }
            let name = context::store_name(store);
            match result {
                Err(e) => {
                    close_context_picker(app);
                    app.error(format!("Couldn't read {name}: {e}"));
                }
                Ok(list) => {
                    let items = session_items(&list, current, home, secrets);
                    flow.sessions = list.into_iter().map(|(_, s)| s).collect();
                    let mut p =
                        Picker::new(Pick::ContextSession, &format!("{name} sessions"), items);
                    p.empty = Some(format!("No {name} sessions found."));
                    p.footer = Some(
                        "This folder's sessions first; type to search titles and folders.".into(),
                    );
                    // Behind a prompt that came while it was read (#204).
                    app.open_after_prompts(Modal::Picker(p));
                }
            }
            None
        }
        Loaded::Imported { message, notice } => {
            app.entries
                .extend(super::app::replay(std::slice::from_ref(&*message)));
            app.notice(notice);
            None
        }
        Loaded::Preview { seq, result, then } => {
            if !flow.current(seq) {
                return None;
            }
            let p = match result {
                Err(e) => {
                    close_context_picker(app);
                    app.error(format!("Couldn't import: {e}"));
                    return None;
                }
                Ok(p) => p,
            };
            if let Some(mode) = then {
                flow.prepared = Some(p);
                return Some(mode);
            }
            let name = p.n.store_name.clone();
            let items = mode_items(&p);
            let title = format!(
                "Import “{}”",
                one_line_of(p.n.title.as_deref().unwrap_or("(untitled)"), 50, secrets)
            );
            let mut picker = Picker::new(Pick::ContextMode, &title, items);
            picker.filterable = false;
            picker.empty = Some("Nothing to import: the session holds no turns.".into());
            picker.footer = Some(preview_note(&p, &name));
            flow.prepared = Some(p);
            app.open_after_prompts(Modal::Picker(picker));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use telchar_core::context::{Block, Entry, Transcript, Who};

    fn sref(store: &'static str, id: &str, cwd: Option<&str>) -> SessionRef {
        SessionRef {
            store,
            id: id.into(),
            path: PathBuf::from("/x"),
            cwd: cwd.map(PathBuf::from),
            title: Some(format!("title {id}")),
            created: None,
            updated: 0,
            bytes: 2048,
            parent: None,
            unopened: false,
        }
    }

    fn prepared(turns: usize, budget: u64) -> Prepared {
        let mut entries = Vec::new();
        for i in 0..turns {
            entries.push(Entry {
                who: Who::User,
                time: None,
                blocks: vec![Block::Text(format!("prompt {i} {}", "word ".repeat(50)))],
            });
            entries.push(Entry {
                who: Who::Assistant,
                time: None,
                blocks: vec![Block::Text(format!("reply {i}"))],
            });
        }
        let t = Transcript {
            session: sref("claude-code", "s1", Some("/w")),
            tool_version: None,
            turns: entries,
            skipped: Default::default(),
        };
        let n = normal::normalise(&t, "Claude Code", &[], Path::new("/home/u"));
        let preview = normal::preview(&n, normal::DEFAULT_TURNS, budget);
        Prepared {
            n,
            preview,
            budget,
            turns: normal::DEFAULT_TURNS,
            summary: Err("no model to write it".into()),
        }
    }

    /// `p` with a summary planned by a priced test model.
    fn with_summary(mut p: Prepared) -> Prepared {
        let config: telchar_core::config::Config = serde_json::from_value(serde_json::json!({
            "providers": {"fake": {
                "protocol": "openai-chat",
                "settings": {"baseURL": "http://127.0.0.1:9", "apiKey": "k"},
                "models": {"m": {"limit": {"context": 100000}, "cost": {"input": 1.0, "output": 2.0}}}
            }}
        }))
        .unwrap();
        let inp = Inputs {
            gate: Gate::new(
                vec![],
                std::sync::Arc::new(telchar_core::permission::Fixed(
                    telchar_core::permission::Reply::Once(None),
                )),
            ),
            budget: p.budget,
            secrets: vec![],
            root: PathBuf::from("/w"),
            config,
            spec: "fake/m".into(),
        };
        p.summary = Ok(plan_summary(&p.n, &inp, &Limits::default()).unwrap());
        p
    }

    #[test]
    fn arguments_parse_as_the_cli_takes_them() {
        assert_eq!(
            parse_args("").unwrap(),
            Args {
                spec: None,
                mode: None,
                turns: None
            }
        );
        assert_eq!(
            parse_args("claude-code:latest").unwrap(),
            Args {
                spec: Some("claude-code:latest".into()),
                mode: None,
                turns: None
            }
        );
        let a = parse_args("  claude-code:abc   --turns=3 ").unwrap();
        assert_eq!(a.mode, Some(Mode::Last(3)));
        assert_eq!(a.turns, Some(3));
        let a = parse_args("telchar:latest --mode full").unwrap();
        assert_eq!(a.mode, Some(Mode::Full));
        let a = parse_args("claude-code:latest --mode summary").unwrap();
        assert_eq!(a.mode, Some(Mode::Summary));
        for (bad, says) in [
            ("x:y --mode nope", "no mode"),
            ("x:y --turns", "needs a value"),
            ("x:y --turns lots", "takes a number"),
            ("x:y --turns 0", "at least 1"),
            ("x:y --mode full --turns 2", "--turns is for --mode last"),
            ("x:y z:w", "one STORE:SESSION"),
            ("x:y --images", "not --images"),
            ("--mode full", "name the session too"),
        ] {
            let e = parse_args(bad).unwrap_err().to_string();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    #[test]
    fn the_modes_offered_are_the_built_ones_that_fit() {
        // Summary first and selected, when one can be planned.
        assert_eq!(MODES[0], "summary");
        let p = with_summary(prepared(3, 1_000_000));
        let items = mode_items(&p);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["summary", "last", "full"]);
        assert!(items[0].current && !items[1].current);
        assert!(items[0].detail.contains("fake/m") && items[0].detail.contains("cost asked first"));
        // Without one (no model), last N is selected and the preview says why.
        let p = prepared(3, 1_000_000);
        let items = mode_items(&p);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["last", "full"]);
        assert!(items[0].current);
        assert!(preview_note(&p, "Claude Code").contains("No summary: no model to write it"));
        assert_eq!(mode_of("last", 4), Some(Mode::Last(4)));
        assert_eq!(mode_of("full", 4), Some(Mode::Full));
        assert_eq!(mode_of("summary", 4), Some(Mode::Summary));
        assert_eq!(mode_of("nope", 4), None);
        // Over the budget, full isn't offered and last N says it keeps fewer.
        let p = prepared(30, 400);
        let items = mode_items(&p);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["last"]);
        assert!(
            items[0].detail.contains("left out to fit"),
            "{:?}",
            items[0]
        );
        let note = preview_note(&p, "Claude Code");
        assert!(note.contains("Claude Code session s1"), "{note}");
        assert!(note.contains("First prompt: prompt 0"), "{note}");
        assert!(note.contains("Last reply: reply 29"), "{note}");
        assert!(note.contains("not as your message"));
    }

    #[test]
    fn a_summary_is_confirmed_with_its_estimate_and_defaults_to_not_sending() {
        let p = with_summary(prepared(3, 1_000_000));
        let s = p.summary.as_ref().unwrap();
        let items = confirm_items(s);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["cancel", "send"]);
        assert!(items[0].current, "Enter alone sends nothing");
        let note = confirm_note(&p, s);
        assert!(note.contains(&s.estimate.describe()), "{note}");
        assert!(note.contains("an estimate"), "{note}");
        assert!(note.contains("counted in this session"), "{note}");
        // The picker shows the estimate before anything is sent: the
        // summary waits for `send`.
        let picker = Picker::new(Pick::ContextConfirm, "t", items);
        assert_eq!(picker.items[picker.shown[picker.sel]].id, "cancel");
    }

    #[test]
    fn the_session_rows_leave_out_the_session_importing() {
        let list = vec![
            (Place::Root, sref("telchar", "ses_me", Some("/w"))),
            (Place::Root, sref("telchar", "ses_other", Some("/w"))),
            (Place::Under, sref("claude-code", "ses_me", Some("/w/sub"))),
            (Place::Other, sref("claude-code", "x", None)),
        ];
        let rows = session_items(&list, "ses_me", Path::new("/home/u"), &[]);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        // Another store's session may share an id: only Telchar's own is left out.
        assert_eq!(ids, ["ses_other", "ses_me", "x"]);
        assert!(rows[0].detail.ends_with("· here"), "{}", rows[0].detail);
        assert!(rows[1].detail.ends_with("· below here"));
        assert!(rows[2].detail.contains("(no folder)"));
        assert!(rows[2].detail.ends_with("· elsewhere"));
        assert!(rows[0].detail.contains("2 KiB"));
    }

    /// Regression (review): titles and folders in the picker were
    /// redacted of secret shapes only, not of the credentials Telchar
    /// holds; an unopened session (a `read` rule asks) shows as such.
    #[test]
    fn session_rows_redact_known_secrets_and_mark_unopened_ones() {
        let mut held = sref("claude-code", "a", Some("/w/MYCUSTOMTOKEN12345"));
        held.title = Some("MYCUSTOMTOKEN12345 newest".into());
        let mut closed = sref("claude-code", "b", None);
        closed.title = None;
        closed.unopened = true;
        let list = vec![(Place::Root, held), (Place::Root, closed)];
        let secrets = vec!["MYCUSTOMTOKEN12345".to_string()];
        let rows = session_items(&list, "x", Path::new("/home/u"), &secrets);
        for r in &rows {
            assert!(
                !r.label.contains("MYCUSTOM") && !r.detail.contains("MYCUSTOM"),
                "{r:?}"
            );
        }
        assert_eq!(rows[0].label, "[redacted:credential] newest");
        assert!(rows[1].label.contains("not opened"), "{:?}", rows[1]);
        assert!(rows[1].detail.contains("folder not known"), "{:?}", rows[1]);
    }

    /// What a test answer carries: a session read, as `prepared` makes it.
    fn preview(seq: u64, then: Option<Mode>) -> Loaded {
        Loaded::Preview {
            seq,
            result: Ok(Box::new(prepared(2, 1_000_000))),
            then,
        }
    }

    fn modal_title(app: &App) -> Option<String> {
        match app.modal() {
            Some(Modal::Picker(p)) => Some(p.title.clone()),
            _ => None,
        }
    }

    fn ask(app: &mut App) -> tokio::sync::oneshot::Receiver<telchar_core::permission::Reply> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.on_event(Ev::Permission(
            telchar_core::permission::Request {
                action: "WebFetch".into(),
                resources: vec!["WebFetch: https://a".into()],
                save: vec![],
                title: "Claude Code asks: WebFetch: https://a".into(),
                access: None,
            },
            tx,
        ));
        rx
    }

    fn enter(c: char) -> ratatui::crossterm::event::KeyEvent {
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c))
    }

    /// Regression (#204): a permission request that came while a store's
    /// sessions (or a session) were read is not dropped when the read
    /// finishes: the picker waits behind it, and shows once it's answered.
    #[test]
    fn a_read_finishing_under_a_prompt_keeps_it() {
        use telchar_core::permission::Reply;
        let home = Path::new("/home/u");
        let mut f = Flow::default();
        f.start("ses", 10);
        let seq = f.step();
        let mut app = App::new();
        app.open(Modal::Picker(Picker::new(
            Pick::ContextSession,
            "Reading…",
            vec![],
        )));
        let mut rx = ask(&mut app);
        let listed = Loaded::Sessions {
            seq,
            store: "claude-code",
            result: Ok(vec![(Place::Root, sref("claude-code", "s1", None))]),
        };
        assert_eq!(
            take_loaded(&mut f, &mut app, "ses", home, &[], listed),
            None
        );
        assert!(rx.try_recv().is_err(), "not refused");
        assert!(matches!(app.modal(), Some(Modal::Permission { .. })));
        app.on_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Enter,
        ));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        assert_eq!(modal_title(&app).as_deref(), Some("Claude Code sessions"));

        // The session read, the same: the mode picker waits its turn.
        let reading = f.step();
        let mut rx = ask(&mut app);
        assert!(matches!(app.modal(), Some(Modal::Permission { .. })));
        assert_eq!(
            take_loaded(&mut f, &mut app, "ses", home, &[], preview(reading, None)),
            None
        );
        assert!(rx.try_recv().is_err(), "not refused");
        app.on_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Enter,
        ));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        assert!(modal_title(&app).unwrap().starts_with("Import"));
    }

    /// Regression (review of #204): the loading picker is swapped for the
    /// finished one in place while a question waits behind it, for the
    /// sessions read and the session read alike; queued, the empty
    /// "Reading…" picker stayed up until Esc. The question stays held.
    #[test]
    fn a_read_finishing_over_a_held_question_replaces_the_loading_picker() {
        let home = Path::new("/home/u");
        for sessions in [true, false] {
            let mut f = Flow::default();
            f.start("ses", 10);
            let seq = f.step();
            let mut app = App::new();
            let kind = if sessions {
                Pick::ContextSession
            } else {
                Pick::ContextMode
            };
            app.open(Modal::Picker(Picker::new(kind, "Reading…", vec![])));
            let (qtx, mut qrx) = tokio::sync::oneshot::channel();
            app.on_event(Ev::Question(
                vec![telchar_core::question::Prompt {
                    question: "Q?".into(),
                    header: String::new(),
                    options: vec![telchar_core::question::Choice {
                        label: "Yes".into(),
                        description: String::new(),
                    }],
                    multiple: false,
                }],
                qtx,
            ));
            assert_eq!(
                modal_title(&app).as_deref(),
                Some("Reading…"),
                "held behind it"
            );
            let l = if sessions {
                Loaded::Sessions {
                    seq,
                    store: "claude-code",
                    result: Ok(vec![(Place::Root, sref("claude-code", "s1", None))]),
                }
            } else {
                preview(seq, None)
            };
            take_loaded(&mut f, &mut app, "ses", home, &[], l);
            let title = modal_title(&app).unwrap();
            assert!(
                if sessions {
                    title == "Claude Code sessions"
                } else {
                    title.starts_with("Import")
                },
                "the loaded picker shows: {title}"
            );
            assert_eq!(app.held().len(), 1, "the question stays held");
            assert!(qrx.try_recv().is_err(), "not dismissed");
            app.on_key(ratatui::crossterm::event::KeyEvent::from(
                ratatui::crossterm::event::KeyCode::Esc,
            ));
            assert!(matches!(app.modal(), Some(Modal::Question { .. })));
            app.on_key(enter('1'));
            assert_eq!(qrx.try_recv().unwrap(), Some(vec![vec!["Yes".to_string()]]));
        }
    }

    /// Negative (#204): a read that fails under a prompt closes no prompt.
    #[test]
    fn a_read_failing_under_a_prompt_keeps_it() {
        use telchar_core::permission::Reply;
        let home = Path::new("/home/u");
        for failed in [true, false] {
            let mut f = Flow::default();
            f.start("ses", 10);
            let seq = f.step();
            let mut app = App::new();
            app.open(Modal::Picker(Picker::new(
                Pick::ContextMode,
                "Reading",
                vec![],
            )));
            let mut rx = ask(&mut app);
            let l = if failed {
                Loaded::Preview {
                    seq,
                    result: Err("boom".into()),
                    then: None,
                }
            } else {
                Loaded::Sessions {
                    seq,
                    store: "claude-code",
                    result: Err("boom".into()),
                }
            };
            take_loaded(&mut f, &mut app, "ses", home, &[], l);
            assert!(rx.try_recv().is_err(), "not refused");
            assert!(matches!(app.modal(), Some(Modal::Permission { .. })));
            app.on_key(ratatui::crossterm::event::KeyEvent::from(
                ratatui::crossterm::event::KeyCode::Enter,
            ));
            assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
            assert!(app.modal().is_none(), "nothing left open");
        }
    }

    /// Regression (review): the UI's drop of a late answer was untested
    /// where it happens. An abandoned step's answer, whatever it says,
    /// changes neither the screen nor what the import holds; the latest
    /// step's is taken.
    #[test]
    fn a_late_answer_changes_nothing_on_screen_or_in_the_flow() {
        let home = Path::new("/home/u");
        let mut f = Flow::default();
        f.start("ses", 10);
        let old = f.step();
        let new = f.step();
        let mut app = App::new();
        app.set_modal(Some(Modal::Picker(Picker::new(
            Pick::ContextSession,
            "Claude Code sessions",
            vec![],
        ))));
        let before = app.entries.len();
        let late: Vec<Loaded> = vec![
            Loaded::Sessions {
                seq: old,
                store: "claude-code",
                result: Ok(vec![(Place::Root, sref("claude-code", "late", None))]),
            },
            Loaded::Sessions {
                seq: old,
                store: "claude-code",
                result: Err("late failure".into()),
            },
            preview(old, None),
            preview(old, Some(Mode::Full)),
            Loaded::Preview {
                seq: old,
                result: Err("late failure".into()),
                then: None,
            },
        ];
        for l in late {
            assert_eq!(take_loaded(&mut f, &mut app, "ses", home, &[], l), None);
            assert_eq!(modal_title(&app).as_deref(), Some("Claude Code sessions"));
            assert!(f.sessions.is_empty() && f.prepared.is_none());
            assert_eq!(app.entries.len(), before, "a late answer said something");
        }
        // The latest step's answer is taken: listed, then read.
        let listed = Loaded::Sessions {
            seq: new,
            store: "claude-code",
            result: Ok(vec![(Place::Root, sref("claude-code", "now", None))]),
        };
        assert_eq!(
            take_loaded(&mut f, &mut app, "ses", home, &[], listed),
            None
        );
        assert_eq!(f.sessions.len(), 1);
        let reading = f.step();
        assert_eq!(
            take_loaded(&mut f, &mut app, "ses", home, &[], preview(reading, None)),
            None
        );
        assert!(f.prepared.is_some());
        assert!(modal_title(&app).unwrap().starts_with("Import"));
        // A named mode comes back to be imported at once.
        f.prepared = None;
        let named = f.step();
        assert_eq!(
            take_loaded(
                &mut f,
                &mut app,
                "ses",
                home,
                &[],
                preview(named, Some(Mode::Full))
            ),
            Some(Mode::Full)
        );
        assert!(f.prepared.is_some());
    }

    #[test]
    fn a_late_answer_of_an_earlier_step_is_dropped() {
        let mut f = Flow::default();
        f.start("ses_a", 10);
        let listing = f.step();
        assert!(f.current(listing));
        // The user picks again, or starts over, before the answer lands.
        let reading = f.step();
        assert!(!f.current(listing) && f.current(reading));
        f.start("ses_a", 3);
        assert!(!f.current(reading));
        assert_eq!(f.turns, 3);
        assert!(f.sessions.is_empty() && f.prepared.is_none() && f.store.is_none());
    }

    #[test]
    fn importing_waits_for_the_turn_and_refuses_another_session() {
        let mut f = Flow::default();
        f.start("ses_a", 10);
        // Nothing read: nothing to do.
        assert!(f.take_for("ses_a", true).unwrap().is_none());
        f.prepared = Some(Box::new(prepared(2, 1_000_000)));
        let e = f.take_for("ses_a", false).unwrap_err().to_string();
        assert!(e.contains("wait for the current turn"), "{e}");
        assert!(f.prepared.is_none(), "a refused import is read again");
        f.prepared = Some(Box::new(prepared(2, 1_000_000)));
        let e = f.take_for("ses_b", true).unwrap_err().to_string();
        assert!(e.contains("the session changed"), "{e}");
        f.prepared = Some(Box::new(prepared(2, 1_000_000)));
        let p = f.take_for("ses_a", true).unwrap().unwrap();
        assert_eq!(p.n.turns.len(), 2);
        assert!(
            f.take_for("ses_a", true).unwrap().is_none(),
            "imported once"
        );
    }

    /// Bounded stress: answers of many interleaved steps and restarts land
    /// in any order through [`take_loaded`]; only the latest step's is
    /// ever taken, and a late one never touches what was read.
    #[test]
    fn stress_only_the_latest_steps_answer_is_taken() {
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let home = Path::new("/home/u");
        let mut app = App::new();
        let mut f = Flow::default();
        f.start("ses", 10);
        let mut pending: Vec<u64> = Vec::new();
        let mut taken = 0;
        for _ in 0..5_000 {
            match next() % 4 {
                0 => f.start("ses", 10),
                1 => pending.push(f.step()),
                _ if !pending.is_empty() => {
                    let at = (next() % pending.len() as u64) as usize;
                    let seq = pending.swap_remove(at);
                    let latest = f.seq;
                    f.prepared = None;
                    let then = (next() % 2 == 0).then_some(Mode::Full);
                    let got = take_loaded(&mut f, &mut app, "ses", home, &[], preview(seq, then));
                    if seq == latest {
                        assert!(f.prepared.is_some());
                        assert_eq!(got, then);
                        taken += 1;
                    } else {
                        assert!(seq < latest);
                        assert!(f.prepared.is_none() && got.is_none());
                    }
                }
                _ => {}
            }
        }
        assert!(taken > 0);
    }

    #[test]
    fn rows_are_one_line_and_clipped() {
        // Bidi overrides and zero-width characters are dropped too.
        assert_eq!(one_line("ab\u{202e}cd\u{200b}e\u{2066}f", 80), "abcdef");
        assert_eq!(one_line("a\nb\t\u{1b}[31mc", 80), "a b [31mc");
        let long = one_line(&"x".repeat(200), 10);
        assert_eq!(long.chars().count(), 10);
        assert!(long.ends_with('…'));
        assert_eq!(one_line("", 5), "");
        assert_eq!(size(10), "1 KiB");
        assert_eq!(size(3 * 1024 * 1024 + 1), "3.0 MiB");
    }
}
