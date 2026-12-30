//! `telchar context`: the context stores on this machine, their
//! sessions, a session's preview, and importing one into a Telchar
//! session (see `docs/sessions.md#importing-context` and
//! `docs/design/context-import.md`).
//!
//! Reading another tool's store asks first, as any read outside the
//! project does: on the terminal, or, with none, only a configured allow
//! rule lets it, and otherwise it is refused naming the rule to add.

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telchar_core::context::{self, normal, summary, ContextStore, Env, Limits, Mode, Place};
use telchar_core::permission::{Asker, Gate, Reply, Request};
use telchar_core::store::{self, Info, Record};

#[derive(clap::Subcommand)]
pub enum ContextCmd {
    /// Each context store: whether it is on this machine, where it looked,
    /// and how many sessions it holds.
    Stores {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// List a store's sessions: this folder's first, newest first.
    List {
        /// Only this store (see `context stores`).
        #[arg(long)]
        store: Option<String>,
        /// Sessions of every folder, not only this project's.
        #[arg(long)]
        all: bool,
        /// Only sessions whose title or folder contains this.
        #[arg(long)]
        search: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview a session, redacted: what it holds and what each mode
    /// would import.
    Show {
        /// STORE:SESSION (a session id, a unique prefix, or `latest`).
        spec: Option<String>,
        /// A `telchar session export` file instead.
        #[arg(long, conflicts_with = "spec")]
        file: Option<PathBuf>,
        /// The turns last-N mode would take.
        #[arg(long)]
        turns: Option<usize>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Import a session's conversation into a new session in this folder,
    /// or into `--session`.
    Import {
        /// STORE:SESSION (a session id, a unique prefix, or `latest`).
        spec: Option<String>,
        /// A `telchar session export` file instead.
        #[arg(long, conflicts_with = "spec")]
        file: Option<PathBuf>,
        /// `summary` (the default: a summary the model writes now, its
        /// estimated cost confirmed first), `last` (the last N turns) or
        /// `full` (every turn, when it fits).
        #[arg(long)]
        mode: Option<String>,
        /// The turns `--mode last` takes (default 10); alone, it means
        /// `--mode last`.
        #[arg(long)]
        turns: Option<usize>,
        /// The model that writes a summary (`provider/model`), for this
        /// import only; otherwise the session's.
        #[arg(long)]
        model: Option<String>,
        /// Add it to this session instead of a new one.
        #[arg(long)]
        session: Option<String>,
        /// Send the summary request without asking to confirm its cost.
        /// Without a terminal, the only way to send it.
        #[arg(long)]
        yes: bool,
        /// Print exactly what would be imported (in summary mode, what
        /// would be sent); send and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Answers when there is no terminal to ask on: refuses, naming the rule
/// that would allow the request.
struct NoTerminal;

impl Asker for NoTerminal {
    fn ask(&self, req: &Request) -> Reply {
        Reply::Reject(Some(no_terminal(req)))
    }
}

/// What a refused request without a terminal says: the rules answering
/// "always" would save ([`telchar_core::permission::always_saves`]), never
/// a wider one (#503). When it would save none (a folder that is the home
/// folder or above, a name a pattern can't name alone), no rule allows only
/// this, so it says to run the command where it can be asked.
pub(crate) fn no_terminal(req: &Request) -> String {
    let quoted = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let rules: Vec<String> = telchar_core::permission::always_saves(req)
        .iter()
        .map(|r| {
            format!(
                "{{\"action\": {}, \"resource\": {}, \"effect\": \"allow\"}}",
                quoted(&req.action),
                quoted(r)
            )
        })
        .collect();
    if rules.is_empty() {
        return "there is no terminal to ask on, and no rule could allow only this; run the command in a terminal to be asked".into();
    }
    format!(
        "there is no terminal to ask on; to allow it, add {} to \"permissions\" in your config",
        rules.join(" and ")
    )
}

/// The permission gate the commands read stores through: the default
/// agent's rules (built-in, configured, secret guards) and the project's
/// saved approvals, asking on the terminal when there is one. The saved
/// approvals live in the session database, which is only read here: a
/// missing one has none, and isn't created (D73).
fn gate(loaded: Option<&telchar_core::config::Loaded>, cwd: &Path) -> Gate {
    let rules = loaded
        .and_then(|l| {
            let agent = l
                .config
                .default_agent
                .clone()
                .unwrap_or_else(|| "build".into());
            telchar_core::agent::resolve(&l.config, &agent)
                .or_else(|| telchar_core::agent::resolve(&l.config, "build"))
        })
        .map(|a| a.permissions)
        .unwrap_or_else(telchar_core::permission::base_rules);
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .is_ok();
    let asker: Arc<dyn Asker> = if tty {
        Arc::new(crate::cli::Terminal)
    } else {
        Arc::new(NoTerminal)
    };
    let mut g = Gate::new(rules, asker);
    if let Some(book) = crate::sessionctl::open_existing(&telchar_core::store::location())
        .ok()
        .flatten()
        .and_then(|s| s.path())
        .and_then(|p| telchar_core::approvals::Book::open(&p).ok())
    {
        let root = loaded
            .map(|l| l.root.clone())
            .unwrap_or_else(|| telchar_core::config::project_root(cwd));
        g.set_durable(Arc::new(book), telchar_core::approvals::project_key(&root));
    }
    g
}

pub async fn run(cwd: PathBuf, what: ContextCmd) -> Result<()> {
    let env = Env::from_process();
    let limits = Limits::default();
    match what {
        ContextCmd::Stores { json } => stores(&cwd, &env, &limits, json),
        ContextCmd::List {
            store,
            all,
            search,
            json,
        } => list(&cwd, &env, &limits, store, all, search, json),
        ContextCmd::Show {
            spec,
            file,
            turns,
            json,
        } => show(&cwd, &env, &limits, spec, file, turns, json),
        ContextCmd::Import {
            spec,
            file,
            mode,
            turns,
            model,
            session,
            yes,
            dry_run,
        } => {
            let mode = Mode::parse(mode.as_deref(), turns)?;
            if model.is_some() && mode != Mode::Summary {
                return Err(anyhow!(
                    "--model picks the model that writes a summary: it is for --mode summary"
                ));
            }
            let how = How {
                mode,
                model,
                session,
                yes,
                dry_run,
            };
            import(&cwd, &env, &limits, spec, file, how).await
        }
    }
}

fn stores(cwd: &Path, env: &Env, limits: &Limits, json: bool) -> Result<()> {
    let root = telchar_core::config::project_root(cwd);
    let loaded = Some(telchar_core::config::load(cwd)?);
    let gate = gate(loaded.as_ref(), cwd);
    let secrets = secrets(loaded.as_ref());
    let mut rows = Vec::new();
    for s in context::stores() {
        let looked = s.roots(env);
        let found = context::found_roots(s.as_ref(), env);
        // Counting reads the store: only where no ask is needed.
        let asks = found.iter().any(|r| {
            context::asks(s.as_ref(), r, &root, &env.home)
                && !gate.allows(
                    "external_directory",
                    &context::read_request(s.as_ref(), r, &env.home).resources,
                )
        });
        let (sessions, here, unopened, error) = if found.is_empty() || asks {
            (0, 0, 0, None)
        } else {
            match context::list_granted(s.as_ref(), &found, limits, &gate, &secrets) {
                Ok(list) => {
                    // Sessions a `read` rule asks about aren't opened, so
                    // only counted apart.
                    let (closed, open): (Vec<_>, Vec<_>) =
                        list.into_iter().partition(|x| x.unopened);
                    let here = open
                        .iter()
                        .filter(|x| {
                            context::place(x.cwd.as_deref(), &root, &env.home) != Place::Other
                        })
                        .count();
                    (open.len(), here, closed.len(), None)
                }
                Err(e) => (0, 0, 0, Some(format!("{e:#}"))),
            }
        };
        rows.push(serde_json::json!({
            "id": s.id(),
            "name": s.name(),
            "found": !found.is_empty(),
            "asks": asks,
            "looked": looked,
            "sessions": sessions,
            "here": here,
            "unopened": unopened,
            "error": error,
        }));
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    for r in rows {
        let looked: Vec<String> = r["looked"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str())
            .map(|p| normal::tilde(Path::new(p), &env.home))
            .collect();
        let state = if let Some(e) = r["error"].as_str() {
            format!("unreadable: {e}")
        } else if r["asks"] == true {
            "found; not counted, since reading it asks first (`context list` asks)".into()
        } else if r["found"] == true {
            let unopened = match r["unopened"].as_u64().unwrap_or(0) {
                0 => String::new(),
                n => format!(
                    "; {n} more not opened, since a `read` rule asks first (`context list` shows them)"
                ),
            };
            format!(
                "{} sessions, {} for this folder{unopened}",
                r["sessions"], r["here"]
            )
        } else {
            "not found".into()
        };
        println!(
            "{:<12} {:<12} {state}\n             looked in {}",
            r["id"].as_str().unwrap_or(""),
            r["name"].as_str().unwrap_or(""),
            looked.join(", ")
        );
    }
    Ok(())
}

fn chosen_stores(store: Option<&str>) -> Result<Vec<Box<dyn ContextStore>>> {
    match store {
        Some(id) => Ok(vec![context::store(id).ok_or_else(|| {
            anyhow!("no context store {id:?} (see `telchar context stores`)")
        })?]),
        None => Ok(context::stores()),
    }
}

#[allow(clippy::too_many_arguments)]
fn list(
    cwd: &Path,
    env: &Env,
    limits: &Limits,
    store: Option<String>,
    all: bool,
    search: Option<String>,
    json: bool,
) -> Result<()> {
    let root = telchar_core::config::project_root(cwd);
    let loaded = Some(telchar_core::config::load(cwd)?);
    let gate = gate(loaded.as_ref(), cwd);
    let secrets = secrets(loaded.as_ref());
    let mut rows = Vec::new();
    for s in chosen_stores(store.as_deref())? {
        if context::found_roots(s.as_ref(), env).is_empty() {
            continue;
        }
        let roots = context::grant(s.as_ref(), env, &root, &gate)?;
        let sessions = context::list_granted(s.as_ref(), &roots, limits, &gate, &secrets)?;
        for (place, r) in context::ordered(sessions, &root, &env.home) {
            if !all && place == Place::Other {
                continue;
            }
            if search.as_deref().is_some_and(|q| !context::matches(&r, q)) {
                continue;
            }
            rows.push((place, r));
        }
    }
    if json {
        let v: Vec<serde_json::Value> = rows
            .iter()
            .map(|(p, r)| {
                let mut v = json_ref(r, &secrets);
                v["place"] = serde_json::to_value(p).unwrap_or_default();
                v
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!(
            "No sessions{}.",
            if all {
                ""
            } else {
                " for this folder (use --all for every folder)"
            }
        );
    }
    for (_, r) in rows {
        let title = if r.unopened {
            UNOPENED.to_string()
        } else {
            r.title
                .as_deref()
                .map(|t| context::shown_title(t, &secrets))
                .unwrap_or("(untitled)".into())
        };
        let folder = r
            .cwd
            .as_deref()
            .map(|c| context::shown_folder(c, &env.home, &secrets))
            .unwrap_or_default();
        println!(
            "{}:{}  {}  {title}  \x1b[2m{folder}\x1b[0m",
            r.store,
            r.id,
            when(r.updated)
        );
    }
    Ok(())
}

/// The session `spec` or `file` names, read.
fn read(
    cwd: &Path,
    env: &Env,
    limits: &Limits,
    spec: Option<String>,
    file: Option<PathBuf>,
) -> Result<(Box<dyn ContextStore>, context::Transcript)> {
    if let Some(file) = file {
        // A file you name on the command line is yours to read.
        let file = cwd.join(file);
        let store = context::store(context::telchar::ID).expect("built in");
        let s = store
            .list(&file, limits)?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("{} holds no session", file.display()))?;
        let t = store.read(&s, limits)?;
        return Ok((store, t));
    }
    let spec = spec.ok_or_else(|| {
        anyhow!("name a session as STORE:SESSION (see `telchar context list`), or give --file")
    })?;
    let (store, session) = context::parse_spec(&spec)?;
    if context::found_roots(store.as_ref(), env).is_empty() {
        return Err(anyhow!(
            "{} isn't on this machine (see `telchar context stores`)",
            store.name()
        ));
    }
    let root = telchar_core::config::project_root(cwd);
    // A config that doesn't load is an error, never the built-in rules
    // alone: they'd drop every `read` deny you configured.
    let loaded = telchar_core::config::load(cwd)?;
    let gate = gate(Some(&loaded), cwd);
    let roots = context::grant(store.as_ref(), env, &root, &gate)?;
    // A session a `read` rule asks about is listed unopened: named (or
    // `latest`), reading it asks.
    let sessions = context::ordered(
        context::list_granted(
            store.as_ref(),
            &roots,
            limits,
            &gate,
            &secrets(Some(&loaded)),
        )?,
        &root,
        &env.home,
    );
    let s = context::pick(&sessions, &session)?;
    let t = context::read_granted(store.as_ref(), &s, limits, &gate)?;
    Ok((store, t))
}

/// The tokens an import may use: the configured share of `model`'s
/// context window (or of the unknown-window default).
fn budget(
    loaded: Option<&telchar_core::config::Loaded>,
    model: Option<&str>,
    limits: &Limits,
) -> u64 {
    let window = loaded
        .zip(model)
        .and_then(|(l, m)| l.config.resolve_model(m).ok())
        .and_then(|m| m.context);
    context::budget(window, limits)
}

fn secrets(loaded: Option<&telchar_core::config::Loaded>) -> Vec<String> {
    loaded
        .map(|l| telchar_core::export::known_secrets(&l.config))
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn show(
    cwd: &Path,
    env: &Env,
    limits: &Limits,
    spec: Option<String>,
    file: Option<PathBuf>,
    turns: Option<usize>,
    json: bool,
) -> Result<()> {
    let loaded = Some(telchar_core::config::load(cwd)?);
    let (store, t) = read(cwd, env, limits, spec, file)?;
    let n = normal::normalise(&t, store.name(), &secrets(loaded.as_ref()), &env.home);
    let model = loaded.as_ref().and_then(|l| l.config.default_model());
    let budget = budget(loaded.as_ref(), model.as_deref(), limits);
    let last = turns.unwrap_or(normal::DEFAULT_TURNS);
    let p = normal::preview(&n, last, budget);
    if json {
        let v = serde_json::json!({"session": json_ref(&n.session, &secrets(loaded.as_ref())), "title": n.title, "folder": n.folder, "preview": p});
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    let s = &n.session;
    println!("{} session {}", store.name(), s.id);
    println!("  title     {}", n.title.as_deref().unwrap_or("(untitled)"));
    if let Some(f) = &n.folder {
        println!("  folder    {f}");
    }
    if let Some(c) = s.created {
        println!("  created   {}", when(c));
    }
    println!("  updated   {}", when(s.updated));
    let before = if p.has_summary {
        format!(", after its own summary of {} earlier", p.before_summary)
    } else {
        String::new()
    };
    println!("  turns     {}{before}", p.turns);
    println!("  size      {} KiB", s.bytes.div_ceil(1024));
    println!("  redacted  {}", p.redactions.describe());
    if !p.skipped.is_empty() {
        let skipped: Vec<String> = p.skipped.iter().map(|(k, v)| format!("{v} {k}")).collect();
        println!("  skipped   {}", skipped.join(", "));
    }
    if let Some(f) = &p.first_prompt {
        println!("\nFirst prompt:\n{}", indent(f));
    }
    if let Some(l) = &p.last_reply {
        println!("\nLast reply:\n{}", indent(l));
    }
    println!(
        "\nModes (an import may use {} tokens, half the model's context window):",
        p.budget
    );
    let fit = |f: &normal::Fit| {
        if f.fits {
            format!("{} turns, about {} tokens", f.turns, f.tokens)
        } else {
            format!("about {} tokens: doesn't fit", f.tokens)
        }
    };
    println!(
        "  --mode summary          {}",
        summary_fit(loaded.as_ref(), model.as_deref(), &n, limits)
    );
    println!("  --mode last --turns {last:<4} {}", fit(&p.last));
    println!("  --mode full             {}", fit(&p.full));
    Ok(())
}

/// What summary mode would take with `model`, for the preview.
fn summary_fit(
    loaded: Option<&telchar_core::config::Loaded>,
    model: Option<&str>,
    n: &normal::Normalised,
    limits: &Limits,
) -> String {
    let (Some(loaded), Some(spec)) = (loaded, model) else {
        return "no model to write it (set one, or pass --model to import)".into();
    };
    let m = match loaded.config.resolve_model(spec) {
        Ok(m) => m,
        Err(e) => return format!("{spec} can't write it: {e:#}"),
    };
    match summary::plan(n, limits, summary::Room::of(&m)) {
        Ok(plan) => summary::estimate(&loaded.config, spec, &m, n, &plan).describe(),
        Err(e) => format!("{e:#}"),
    }
}

/// How to import: the mode and the import's flags.
struct How {
    mode: Mode,
    /// `--model`: the model that writes a summary.
    model: Option<String>,
    session: Option<String>,
    yes: bool,
    dry_run: bool,
}

async fn import(
    cwd: &Path,
    env: &Env,
    limits: &Limits,
    spec: Option<String>,
    file: Option<PathBuf>,
    how: How,
) -> Result<()> {
    let loaded = Some(telchar_core::config::load(cwd)?);
    let db = crate::cli::open_store()?;
    let target = match &how.session {
        Some(id) => Some(db.get(id)?.ok_or_else(|| anyhow!("no session {id}"))?),
        None => None,
    };
    let model = match &target {
        Some(info) => Some(info.model.clone()).filter(|m| !m.is_empty()),
        None => loaded.as_ref().and_then(|l| l.config.default_model()),
    };
    let budget = budget(loaded.as_ref(), model.as_deref(), limits);
    let (store, t) = read(cwd, env, limits, spec, file)?;
    let secrets = secrets(loaded.as_ref());
    let n = normal::normalise(&t, store.name(), &secrets, &env.home);
    let (built, record, usages) = if how.mode == Mode::Summary {
        let spec = how.model.clone().or(model.clone()).ok_or_else(|| {
            anyhow!("no model to write the summary: pass --model provider/model, or set a default model")
        })?;
        let loaded = telchar_core::config::load(cwd)?;
        let m = loaded.config.resolve_model(&spec)?;
        let plan = summary::plan(&n, limits, summary::Room::of(&m))?;
        let estimate = summary::estimate(&loaded.config, &spec, &m, &n, &plan);
        let notes = plan_notes(&plan);
        if how.dry_run {
            let requests = summary::dry_run(&m, &n, &plan);
            let of = requests.len();
            for (i, r) in requests.iter().enumerate() {
                if of > 1 {
                    println!("--- request {} of {of} ---", i + 1);
                }
                for msg in &r.messages {
                    for p in &msg.parts {
                        if let telchar_ai::Part::Text(t) = p {
                            println!("{}", t.as_str());
                        }
                    }
                }
            }
            eprintln!(
                "Would summarise {} turns of {} session {} (dry run: nothing sent or written): {}.{notes}",
                plan.total - plan.dropped,
                n.store_name,
                n.session.id,
                estimate.describe()
            );
            return Ok(());
        }
        eprintln!(
            "Summarising {} turns of {} session {}: {}.{notes}",
            plan.total - plan.dropped,
            n.store_name,
            n.session.id,
            estimate.describe()
        );
        if !how.yes {
            confirm()?;
        }
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()?;
        // Into a named session, each call's usage is stored the moment it
        // ends, so what was spent stays counted even if the run is cut
        // short (Ctrl+C, a failure). A new session is made only once the
        // summary is in, so its usage is stored then.
        let mut unrecorded: Option<anyhow::Error> = None;
        let (summary, usages) = summary::summarise(
            &client,
            &m,
            &n,
            &plan,
            &mut |i, of| {
                if of > 1 {
                    eprintln!("Request {} of {of}…", i + 1);
                }
            },
            &mut |u| {
                if let Some(info) = &target {
                    if let Err(e) = telchar_core::session::record_side_call(
                        &db,
                        &info.id,
                        &loaded.config,
                        &spec,
                        *u,
                    ) {
                        unrecorded.get_or_insert(e);
                    }
                }
            },
        )
        .await;
        if let Some(e) = unrecorded {
            eprintln!("warning: the summary's usage wasn't all stored: {e:#}");
        }
        let summary = match summary {
            Ok(s) => s,
            Err(e) => {
                let spent = match &target {
                    Some(info) => format!("\nIts usage is counted in session {}.", info.id),
                    None => spent(&usages),
                };
                return Err(anyhow!("{e:#}{spent}"));
            }
        };
        let built = summary::built(&n, &plan, &summary, &secrets);
        let record = summary::record(&n, &built, &spec);
        // Already stored for a named session.
        let usages = if target.is_some() { Vec::new() } else { usages };
        (built, record, Some((spec, loaded, usages)))
    } else {
        let built = normal::build(&n, how.mode, budget)?;
        if how.dry_run {
            println!("{}", built.text);
            eprintln!("{}", summary_line(&n, &built, None));
            return Ok(());
        }
        let record = normal::record(&n, &built);
        (built, record, None)
    };
    let (id, root) = match target {
        Some(info) => {
            let root = telchar_core::config::project_root(Path::new(&info.directory));
            (info.id, root)
        }
        None => {
            let id = telchar_core::session::new_id();
            let t = store::now();
            let config = loaded.as_ref().map(|l| &l.config);
            db.create(&Info {
                id: id.clone(),
                directory: cwd.display().to_string(),
                title: n.title.as_ref().map(|t| format!("{t} (imported)")),
                agent: config
                    .and_then(|c| c.default_agent.clone())
                    .unwrap_or_else(|| "build".into()),
                model: model.clone().unwrap_or_default(),
                parent_id: None,
                created: t,
                updated: t,
                usage: Default::default(),
            })
            .context("creating the session")?;
            (id, telchar_core::config::project_root(cwd))
        }
    };
    // A new session's summary usage first: it was spent whatever happens
    // to the import, so undoing the import leaves it counted.
    if let Some((spec, loaded, usages)) = &usages {
        for u in usages {
            telchar_core::session::record_side_call(&db, &id, &loaded.config, spec, *u)?;
        }
    }
    // A turn checkpoint first, so `session undo` removes the import alone.
    let snapshots = loaded
        .as_ref()
        .and_then(|l| l.config.snapshots)
        .unwrap_or(true);
    if snapshots {
        if let Some(snaps) = telchar_core::snapshot::Snapshots::for_project(&root) {
            if let Ok(tree) = snaps.begin(&id) {
                db.append(&id, &Record::Snapshot { tree })?;
            }
        }
    }
    db.append(&id, &record)?;
    let by = usages.as_ref().map(|(spec, _, _)| spec.as_str());
    println!("{}", summary_line_by(&n, &built, Some(&id), by));
    if how.session.is_none() {
        println!(
            "Continue it with `telchar --session {id}` or `telchar run --session {id} \"…\"`."
        );
    }
    Ok(())
}

/// What a plan leaves out or clips, as sentences after the estimate.
pub(crate) fn plan_notes(plan: &summary::Plan) -> String {
    let mut out = String::new();
    if plan.dropped > 0 {
        out.push_str(&format!(
            " The {} oldest turns are left out (over the 8 MiB a summary reads).",
            plan.dropped
        ));
    }
    if plan.clipped > 0 {
        out.push_str(&format!(
            " {} turns too long for one request are clipped, keeping their start and end.",
            plan.clipped
        ));
    }
    if plan.summary_clipped {
        out.push_str(
            " That session's own summary is too long for one request: it is clipped, keeping its start and end.",
        );
    }
    out
}

/// The summary's cost confirmed at the terminal. Without one it is
/// refused: only `--yes` sends it unasked.
fn confirm() -> Result<()> {
    use std::io::IsTerminal;
    confirm_with(
        std::io::stdin().is_terminal(),
        std::io::stderr().is_terminal(),
        || crate::cli::read_line("Send it? [y/N] "),
    )
}

/// [`confirm`] with the terminals and the answer given: asked only when
/// both stdin and stderr are terminals; only "y" or "yes" (any case)
/// sends. An empty answer or end of input sends nothing.
fn confirm_with(
    stdin_tty: bool,
    stderr_tty: bool,
    ask: impl FnOnce() -> Result<Option<String>>,
) -> Result<()> {
    if !stdin_tty || !stderr_tty {
        return Err(anyhow!(
            "a summary's cost is confirmed before it is sent, and there's no terminal to ask at: pass --yes to send it, or use --mode last"
        ));
    }
    let answer = ask()?.unwrap_or_default();
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(anyhow!("not sent: nothing was imported"))
    }
}

/// The tokens spent on a summary that failed with no session to count
/// them in.
fn spent(usages: &[telchar_ai::Usage]) -> String {
    let (input, output) = usages.iter().fold((0, 0), |(i, o), u| {
        (i + u.input + u.cache_read + u.cache_write, o + u.output)
    });
    if input + output == 0 {
        return String::new();
    }
    format!(
        "\nIt used {input} input and {output} output tokens; no session was made to count them in."
    )
}

fn summary_line(n: &normal::Normalised, b: &normal::Built, into: Option<&str>) -> String {
    summary_line_by(n, b, into, None)
}

/// One line on an import: what of which session went where, and (`by`)
/// the model that wrote a summary.
fn summary_line_by(
    n: &normal::Normalised,
    b: &normal::Built,
    into: Option<&str>,
    by: Option<&str>,
) -> String {
    let what = match b.mode {
        Mode::Full => format!("all {} turns", b.total),
        Mode::Summary => format!(
            "a summary{} of {} turns",
            by.map(|m| format!(" by {m}")).unwrap_or_default(),
            b.used
        ),
        _ => format!("the last {} of {} turns", b.used, b.total),
    };
    let dropped = if b.dropped > 0 && b.mode == Mode::Summary {
        format!(
            " ({} older turns left out, over the 8 MiB a summary reads)",
            b.dropped
        )
    } else if b.dropped > 0 {
        format!(
            " ({} older turns left out to fit half the model's context window)",
            b.dropped
        )
    } else {
        String::new()
    };
    let redacted = match b.redactions.total() {
        0 => String::new(),
        _ => format!("; redacted {}", b.redactions.describe()),
    };
    let verb = if into.is_some() {
        "Imported"
    } else {
        "Would import"
    };
    let into = match into {
        Some(id) => format!(" into session {id}"),
        None => " (dry run: nothing written)".into(),
    };
    format!(
        "{verb} {what} of {} session {}{into}, about {} tokens{dropped}{redacted}.",
        n.store_name, n.session.id, b.tokens
    )
}

/// A session as JSON, its folder as shown (printable, `secrets`
/// redacted), not as recorded.
fn json_ref(r: &context::SessionRef, secrets: &[String]) -> serde_json::Value {
    let mut v = serde_json::to_value(r).unwrap_or_default();
    if let Some(c) = &r.cwd {
        v["cwd"] = serde_json::Value::String(context::printable(&c.to_string_lossy(), secrets));
    }
    v
}

/// What an unopened session shows for its title.
pub(crate) const UNOPENED: &str = "(not opened: a read rule asks first)";

fn indent(s: &str) -> String {
    s.lines()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn when(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(a: Option<&str>) -> Result<()> {
        let a = a.map(str::to_string);
        confirm_with(true, true, move || Ok(a))
    }

    #[test]
    fn without_both_terminals_nothing_is_asked() {
        for (stdin, stderr) in [(false, false), (true, false), (false, true)] {
            let mut asked = false;
            let e = confirm_with(stdin, stderr, || {
                asked = true;
                Ok(Some("y".into()))
            })
            .unwrap_err();
            assert!(!asked, "({stdin}, {stderr}) asked");
            assert!(e.to_string().contains("pass --yes"), "{e}");
        }
    }

    /// An `external_directory` request as the file tools make it: `file`,
    /// with "always" saving its folder `dir` before narrowing.
    fn outside(file: &Path, dir: &Path) -> Request {
        Request {
            action: "external_directory".into(),
            resources: vec![file.display().to_string()],
            save: vec![format!("{}/*", dir.display())],
            title: format!("Access outside the project: {}", dir.display()),
            access: Some(telchar_core::permission::Access::Read),
        }
    }

    /// #503: with no terminal, the rule suggested is what "always" would
    /// save: for a file directly in the (fake) home folder, that file,
    /// never the whole home folder; for a plain folder, the folder.
    #[test]
    fn no_terminal_suggests_what_always_would_save() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        telchar_core::permission::with_test_home(&home, || {
            let file = home.join("notes.txt");
            let said = no_terminal(&outside(&file, &home));
            let rule = format!(
                "{{\"action\": \"external_directory\", \"resource\": {}, \"effect\": \"allow\"}}",
                serde_json::to_string(&file.display().to_string()).unwrap()
            );
            assert!(said.contains(&rule), "{said}");
            assert!(!said.contains(&format!("{}/*", home.display())), "{said}");

            let dir = home.join("src");
            let said = no_terminal(&outside(&dir.join("a.rs"), &dir));
            assert!(said.contains(&format!("{}/*", dir.display())), "{said}");
        });
    }

    /// #503: when "always" would save nothing (a file whose name a pattern
    /// can't name alone, #502), no rule is suggested, never the raw save.
    #[test]
    fn no_terminal_suggests_no_rule_when_always_saves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        telchar_core::permission::with_test_home(&home, || {
            let said = no_terminal(&outside(&home.join("a?c.txt"), &home));
            assert!(said.contains("no rule could allow only this"), "{said}");
            assert!(!said.contains("\"resource\""), "{said}");
        });
    }

    #[test]
    fn only_yes_sends() {
        for yes in ["y", "Y", "yes", "YES", "Yes", " y ", "y\n"] {
            assert!(answer(Some(yes)).is_ok(), "{yes:?}");
        }
        for no in [
            "",
            " ",
            "n",
            "no",
            "N",
            "yess",
            "ye",
            "yes please",
            "1",
            "\u{1b}[A",
        ] {
            let e = answer(Some(no)).unwrap_err();
            assert!(e.to_string().contains("not sent"), "{no:?}: {e}");
        }
        // End of input (no answer at all) sends nothing.
        assert!(answer(None).is_err());
    }

    #[test]
    fn a_read_error_sends_nothing() {
        assert!(confirm_with(true, true, || Err(anyhow!("closed"))).is_err());
    }
}
