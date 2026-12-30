//! `telchar headless [NAME]` (D101): the dashboard of this machine's
//! headless agents, or, with NAME (or no agents yet), the wizard that sets
//! one up or changes it. See [`dash`], [`wizard`], [`save`] and
//! [`signing`].
//!
//! It needs a terminal: with none it says so and exits with code 2
//! ([`NoTerminal`]).

pub(crate) mod dash;
pub(crate) mod draft;
pub(crate) mod save;
pub(crate) mod signing;
pub(crate) mod wizard;

use anyhow::{anyhow, Result};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::cell::RefCell;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;
use telchar_core::agent_service::{self, Places};
use telchar_core::agents::{self, Answers, UserDirs, UserSetup};
use telchar_core::{config, paths};
use wizard::{Backend, ModelRow, ProviderRow};

/// `telchar headless`'s arguments: an optional NAME for the wizard, or the
/// `sign` subcommand, which the caller dispatches to
/// [`crate::headless_sign::run`].
#[derive(clap::Args, Debug, Clone, Default)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct HeadlessArgs {
    /// The agent to set up or change, in the wizard. Without it: the
    /// dashboard of this machine's agents (the wizard, when there are
    /// none yet).
    #[arg(value_name = "NAME")]
    pub name: Option<String>,
    /// Pre-fill NAME's answers from FILE (the format of an agent's
    /// agent.json, never a key): the wizard goes straight to the sign-in,
    /// when one is needed, then to the review. Nothing is saved before
    /// the review.
    #[arg(long, value_name = "FILE", requires = "name")]
    pub answers: Option<PathBuf>,
    /// `telchar headless sign …`: review an agent's work and re-sign it.
    #[command(subcommand)]
    pub what: Option<crate::headless_sign::HeadlessCmd>,
}

/// `telchar headless` was run with no terminal: exit code 2.
#[derive(Debug)]
pub(crate) struct NoTerminal;

impl std::fmt::Display for NoTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "`telchar headless` asks its questions in a terminal, and there is none here: run it from one",
        )
    }
}

impl std::error::Error for NoTerminal {}

/// The exit code for a run with no terminal.
pub(crate) const NO_TERMINAL_CODE: i32 = 2;

/// How long keys are ignored once the wizard asks whether to leave, so the
/// rest of a paste can't answer it (#404).
const LEAVE_DEAF: Duration = Duration::from_millis(300);

/// How long the test request waits for the agent to come on the bus, and
/// then for its answer.
const JOIN_WAIT: Duration = Duration::from_secs(30);
const ANSWER_WAIT: Duration = Duration::from_secs(180);

/// `telchar headless [NAME]`.
pub(crate) async fn run(cwd: &Path, args: HeadlessArgs) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(NoTerminal.into());
    }
    #[cfg(not(unix))]
    {
        let _ = (cwd, args);
        Err(anyhow!("headless agents need macOS or Linux"))
    }
    #[cfg(unix)]
    run_here(cwd, args).await
}

#[cfg(unix)]
async fn run_here(cwd: &Path, args: HeadlessArgs) -> Result<()> {
    let real = Real::new(cwd)?;
    let places = Places::user().map_err(|e| anyhow!(e))?;
    let runner = agent_service::System;
    let mut screen = match &args.name {
        Some(n) => {
            if !agents::valid_name(n) {
                return Err(anyhow!(
                    "{n:?} can't name an agent: use lowercase letters, digits and single dashes, starting with a letter"
                ));
            }
            let existing = if agents::list(&real.root).contains(n) {
                Some(agents::load(&real.root, n).map_err(|e| anyhow!(e))?)
            } else {
                None
            };
            let w = match &args.answers {
                Some(file) => {
                    let given = draft::answers_file(file, n).map_err(|e| anyhow!(e))?;
                    wizard::Wizard::from_file(&real, given, existing)
                }
                None => wizard::Wizard::new(&real, Some(n), existing),
            };
            Screen::Wizard(Box::new(w), false)
        }
        None if agents::list(&real.root).is_empty() => {
            Screen::Wizard(Box::new(wizard::Wizard::new(&real, None, None)), true)
        }
        None => Screen::Dash,
    };
    let mut sys = dash::Agents {
        root: real.root.clone(),
        places: places.clone(),
        runner: &runner,
        user_dirs: real.user_dirs.clone(),
        homes: real.user.homes.clone(),
        requests: dash::bus_requests,
        tailbus: telchar_core::tailbus_peer::here,
    };
    let mut d = dash::Dash::new(&sys);
    let mut term = ratatui::init();
    let r: Result<()> = async {
        let mut last = std::time::Instant::now();
        loop {
            match &screen {
                Screen::Dash => term.draw(|f| d.draw(f))?,
                Screen::Wizard(w, _) => term.draw(|f| w.draw(f, &real))?,
            };
            if matches!(screen, Screen::Dash) && last.elapsed() >= Duration::from_secs(2) {
                d.refresh(&sys);
                last = std::time::Instant::now();
            }
            if !event::poll(Duration::from_millis(500))? {
                continue;
            }
            let Event::Key(k) = event::read()? else {
                continue;
            };
            // Esc then a control key is two keys (D107).
            for k in crate::tui::keymap::split_key(k) {
                if k.kind == KeyEventKind::Release {
                    continue;
                }
                match &mut screen {
                    Screen::Dash => {
                        d.page = term
                            .size()
                            .map(|s| s.height as usize)
                            .unwrap_or(24)
                            .saturating_sub(3);
                        match d.key(k, &mut sys) {
                            dash::Action::None => {}
                            dash::Action::Quit => return Ok(()),
                            dash::Action::New => {
                                screen = Screen::Wizard(
                                    Box::new(wizard::Wizard::new(&real, None, None)),
                                    true,
                                )
                            }
                            dash::Action::Edit(name) => match agents::load(&real.root, &name) {
                                Ok(a) => {
                                    screen = Screen::Wizard(
                                        Box::new(wizard::Wizard::new(&real, Some(&name), Some(a))),
                                        true,
                                    )
                                }
                                Err(e) => d.note = e,
                            },
                            dash::Action::Tailbus(name, on) => {
                                term.draw(|f| d.draw(f))?;
                                d.tailbus(&name, on, &mut sys);
                            }
                            dash::Action::Repos(name) => match agents::load(&real.root, &name) {
                                Ok(a) => {
                                    let mut w = wizard::Wizard::new(&real, Some(&name), Some(a));
                                    w.open_repositories(&real);
                                    screen = Screen::Wizard(Box::new(w), true)
                                }
                                Err(e) => d.note = e,
                            },
                        }
                    }
                    Screen::Wizard(w, to_dash) => match w.key(k, &real) {
                        wizard::Action::None if w.leaving => {
                            // Asking whether to leave: what's left of a
                            // paste (a pasted Ctrl-C, say, whose rest can
                            // come in chunks over ssh) never answers it:
                            // keys in the next 300 ms are dropped (#404).
                            let until = std::time::Instant::now() + LEAVE_DEAF;
                            let mut n = 0;
                            while n < 100_000 {
                                let left =
                                    until.saturating_duration_since(std::time::Instant::now());
                                if left.is_zero() || !event::poll(left)? {
                                    break;
                                }
                                let _ = event::read()?;
                                n += 1;
                            }
                            break;
                        }
                        wizard::Action::None => {}
                        wizard::Action::Cancel | wizard::Action::Close => {
                            if !*to_dash {
                                return Ok(());
                            }
                            let name = w.a.name.clone();
                            screen = Screen::Dash;
                            d.refresh(&sys);
                            d.select(&name);
                        }
                        wizard::Action::StartService => {
                            let name = w.a.name.clone();
                            if let Ok(l) = agents::Layout::new(&real.root, &name) {
                                agents::clear_tailbus_status(&l.tailbus_status());
                                agents::clear_failure(&l.last_failure());
                            }
                            w.service_started(agent_service::start(&places, &name, &runner));
                        }
                        wizard::Action::SetupToken => {
                            ratatui::restore();
                            let r = crate::claude_token::create_on_terminal()
                                .map_err(|e| format!("{e:#}"));
                            term = ratatui::init();
                            crate::tui::term::clear_screen(&mut term)?;
                            w.token_made(&real, r);
                        }
                        wizard::Action::InstallClaude => {
                            // Only the wizard's own pick can install.
                            let Some(picked) = crate::claude_setup::picked_in_wizard(w) else {
                                continue;
                            };
                            ratatui::restore();
                            let done = install_claude(picked).await;
                            term = ratatui::init();
                            crate::tui::term::clear_screen(&mut term)?;
                            done.apply(w, &real);
                        }
                        wizard::Action::Save(plan) => {
                            ratatui::restore();
                            eprintln!();
                            let o = save_and_try(&real, &places, &runner, &plan).await;
                            term = ratatui::init();
                            crate::tui::term::clear_screen(&mut term)?;
                            w.finished(&real, o);
                        }
                    },
                }
            }
        }
    }
    .await;
    ratatui::restore();
    r
}

/// How the install for a subscription ended.
#[derive(Debug, PartialEq)]
enum Installed {
    /// Installed (or found, and new enough), with `claude setup-token`'s
    /// outcome.
    Yes(Result<Option<String>, String>),
    /// Installed (or found), but a Ctrl-C stopped before `claude
    /// setup-token` started: what to say.
    TokenStopped(String),
    UseApi,
    /// Its version is below Telchar's minimum: what to run.
    TooOld(String),
    No,
}

impl Installed {
    fn from(r: crate::claude_setup::ForAgent) -> Installed {
        use crate::claude_setup::ForAgent;
        match r {
            ForAgent::Ready(_, token) => Installed::Yes(token),
            ForAgent::TokenStopped(found) => {
                Installed::TokenStopped(crate::claude_setup::token_stopped_message(&found.path))
            }
            ForAgent::UseApi => Installed::UseApi,
            // Too old: no token is made, and the wizard says why.
            ForAgent::TooOld(why) => Installed::TooOld(why),
            ForAgent::Stopped => Installed::No,
        }
    }

    /// Take the wizard to the step after this install.
    fn apply(self, w: &mut wizard::Wizard, b: &dyn wizard::Backend) {
        match self {
            Installed::Yes(token) => w.claude_installed(b, token),
            Installed::TokenStopped(note) => w.claude_token_stopped(b, note),
            Installed::UseApi => w.use_api(b),
            Installed::TooOld(why) => w.note = why,
            Installed::No => w.note = "Claude Code wasn't installed.".into(),
        }
    }
}

/// On the terminal: Claude Code installed with consent (D114), then a
/// Claude Code token created for the agent, then Enter to go back.
async fn install_claude(picked: crate::claude_setup::Picked) -> Installed {
    use crate::claude_setup;
    let Some(mut tty) = claude_setup::Tty::open() else {
        return Installed::No;
    };
    eprintln!();
    let setup = claude_setup::Setup::here();
    let r = claude_setup::install_for_agent(&mut tty, &setup, picked, &mut |claude| {
        crate::claude_token::create_on_terminal_at(claude, |c| setup.child_env(c))
            .map_err(|e| format!("{e:#}"))
    })
    .await;
    tty.pause("\nPress Enter to go back to the wizard. ");
    Installed::from(r)
}

enum Screen {
    Dash,
    /// The wizard; `true`: back to the dashboard when it's done.
    Wizard(Box<wizard::Wizard>, bool),
}

#[cfg(unix)]
/// Save `plan` on the terminal (gpg's pinentry and a browser login may
/// ask there), then send the agent the test request.
async fn save_and_try(
    real: &Real,
    places: &Places,
    runner: &dyn agent_service::Runner,
    plan: &save::Plan,
) -> wizard::Outcome {
    let env = |k: &str| std::env::var(k).ok();
    let passphrase = |prompt: &str| crate::cli::read_secret(prompt).map_err(|e| format!("{e:#}"));
    let say = |m: &str| eprintln!("{}", crate::render::safe(m));
    let ctx = save::Ctx {
        root: real.root.clone(),
        user: real.user.clone(),
        user_dirs: real.user_dirs.clone(),
        places: places.clone(),
        runner,
        cwd: real.cwd.clone(),
        user_gpg: real.user_gpg(),
        terminal: true,
        env: &env,
        user_home: real.home.clone(),
        user_config_dir: real.config_dir.clone(),
        passphrase: &passphrase,
        say: &say,
    };
    match save::save(&ctx, plan).await {
        Ok(s) => {
            eprintln!("Sending {} a test request…", s.answers.name);
            let logged_before = std::fs::metadata(s.layout.log())
                .map(|m| m.len())
                .unwrap_or(0);
            let tried = agents::send_try(
                &s.answers.name,
                agents::TRY_BODY,
                None,
                JOIN_WAIT,
                ANSWER_WAIT,
            )
            .await;
            // A turn of its own that failed is a failure, whatever it
            // answered; only then is its service stopped (#405). No answer
            // in time, or no bus, is said, and it keeps running: a first
            // turn can be slow.
            let (answer, turn_failed) =
                save::judge_answer(&tried, &save::log_since(&s.layout.log(), logged_before));
            let log = if answer.is_err() {
                save::log_tail(&s.layout.log(), 20)
            } else {
                String::new()
            };
            let stop = turn_failed.then(|| agent_service::stop(places, &s.answers.name, runner));
            let mut notes = s.notes;
            notes.insert(0, format!("Its service: {}", s.service.display()));
            wizard::Outcome {
                saved: Ok(notes),
                answer: Some(answer),
                log,
                stop,
            }
        }
        Err(e) => wizard::Outcome {
            saved: Err(e),
            answer: None,
            log: String::new(),
            stop: None,
        },
    }
}

/// tailbus on this machine (D126), looked for on a thread of its own
/// ([`telchar_core::tailbus_peer::here`] runs `tailbus` and may take
/// seconds), so the screens never wait for it unless asked before it's
/// done.
pub(crate) struct Probe {
    rx: std::sync::Mutex<
        Option<std::sync::mpsc::Receiver<Option<telchar_core::tailbus_peer::Here>>>,
    >,
    got: std::sync::Mutex<Option<Option<telchar_core::tailbus_peer::Here>>>,
}

impl Probe {
    pub(crate) fn start() -> Probe {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(telchar_core::tailbus_peer::here());
        });
        Probe {
            rx: std::sync::Mutex::new(Some(rx)),
            got: std::sync::Mutex::new(None),
        }
    }

    /// What was found, waiting for it when it isn't in yet.
    pub(crate) fn get(&self) -> Option<telchar_core::tailbus_peer::Here> {
        let mut got = self.got.lock().unwrap_or_else(|e| e.into_inner());
        if got.is_none() {
            let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner()).take();
            *got = Some(rx.and_then(|r| r.recv().ok()).flatten());
        }
        got.clone().flatten()
    }
}

/// This machine, for the wizard.
pub(crate) struct Real {
    pub root: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub config_dir: PathBuf,
    pub user: UserSetup,
    pub user_dirs: UserDirs,
    /// An empty folder the agent's config is read from (with its text
    /// given whole), so no file of anyone's is read along.
    scratch: PathBuf,
    /// The models Bifrost listed last, for their effort levels.
    bifrost: RefCell<Vec<telchar_core::catalog::Model>>,
    /// tailbus here (D126), looked for off the UI thread from the start.
    tailbus: Probe,
}

#[cfg(test)]
impl Real {
    /// A `Real` over the agents' folder `root` and home `home`, for the
    /// user setup `user`, reading no one's config and asking no tailbus.
    pub(crate) fn for_test(root: &Path, home: &Path, user: UserSetup) -> Real {
        let scratch = home.join(format!(".scratch-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        Real {
            root: root.to_path_buf(),
            home: home.to_path_buf(),
            cwd: home.to_path_buf(),
            config_dir: home.join(".config/telchar"),
            user,
            user_dirs: UserDirs {
                data: root.parent().unwrap_or(root).to_path_buf(),
                state: home.join(".local/state/telchar"),
                services: home.join("services"),
                tailbus: home.join(".local/state/tailbus"),
            },
            scratch,
            bifrost: RefCell::new(Vec::new()),
            tailbus: Probe {
                rx: std::sync::Mutex::new(None),
                got: std::sync::Mutex::new(Some(None)),
            },
        }
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

impl Real {
    fn new(cwd: &Path) -> Result<Real> {
        let home = paths::account_home()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .ok_or_else(|| anyhow!("no home folder"))?;
        let config_dir = paths::config_dir();
        let text = config::NAMES
            .iter()
            .find_map(|n| std::fs::read_to_string(config_dir.join(n)).ok())
            .unwrap_or_else(|| "{}".into());
        let user = UserSetup::from_config_text(&text, &config_dir, telchar_core::folder::homes());
        let user_dirs = UserDirs::here().ok_or_else(|| anyhow!("no home folder"))?;
        let scratch = paths::new_private_temp_dir("telchar-headless-")?;
        Ok(Real {
            root: agents::root(),
            home,
            cwd: cwd.to_path_buf(),
            config_dir,
            user,
            user_dirs,
            scratch,
            bifrost: RefCell::new(Vec::new()),
            tailbus: Probe::start(),
        })
    }

    fn user_gpg(&self) -> signing::Gpg {
        let program = self
            .git_default("gpg.program")
            .unwrap_or_else(|| "gpg".into());
        signing::Gpg::new(program, None)
    }

    /// The config `content` gives, alone.
    fn config_of(&self, content: &serde_json::Value) -> Option<config::Config> {
        let sources = config::Sources {
            global_dir: self.scratch.clone(),
            file: None,
            content: Some(content.to_string()),
            project: false,
            per_repo: false,
        };
        let mut loaded = config::load_from(&self.scratch, &sources).ok()?;
        let c = &loaded.config.catalog;
        let options = telchar_core::catalog::Options::resolve(c.fetch, c.url.as_deref());
        loaded.config.models_dev = Some(telchar_core::catalog::ModelsDev::global(options));
        Some(loaded.config)
    }

    /// The config the agent will have with answers `a`.
    fn agent_config(&self, a: &Answers) -> Option<config::Config> {
        let name = if agents::valid_name(&a.name) {
            a.name.as_str()
        } else {
            "agent"
        };
        let layout = agents::Layout::new(&self.root, name).ok()?;
        // As saving writes it: with the settings set by hand in its own
        // config kept (#405), so the route probe sends what it will.
        let saved = std::fs::symlink_metadata(layout.answers()).is_ok();
        self.config_of(&agents::config_to_save(
            &layout,
            agents::config_json(a, &layout, &self.user),
            saved,
        ))
    }
}

/// How an agent signs in to `provider` for auto mode's classifier (D113),
/// in the user's providers `cfg`, as the provider step would offer it
/// (`none`: an auth store with nothing in it): nothing needed when the
/// sign-in picker doesn't list it and it's a local server; not offered
/// when it isn't listed otherwise (Claude on Vertex, say); else only the
/// ways in an agent can use on its own.
fn classifier_signin(
    cfg: &config::Config,
    none: &Path,
    provider: &str,
) -> wizard::ClassifierSignIn {
    use telchar_core::providers::signin;
    let Some(choice) = signin::choices(cfg, none, &crate::cli::no_env())
        .into_iter()
        .find(|c| c.id == provider)
    else {
        // Not listed: nothing to sign in to for a local server; any other
        // isn't offered here, and keeps the review's warning.
        let p = cfg.provider(provider).unwrap_or_default();
        let local = p
            .settings
            .base_url
            .as_deref()
            .is_some_and(|u| p.is_local(u));
        return if local {
            wizard::ClassifierSignIn::NotNeeded
        } else {
            wizard::ClassifierSignIn::NotOffered {
                name: p.name.clone().unwrap_or_else(|| provider.to_string()),
                ways: Vec::new(),
            }
        };
    };
    let name = choice.name.clone();
    let ways: Vec<String> = choice.methods.iter().map(|m| m.label.clone()).collect();
    match crate::cli::portable_choices(vec![choice], false).pop() {
        Some(c) => wizard::ClassifierSignIn::Offered(provider_row(cfg, c)),
        None => wizard::ClassifierSignIn::NotOffered { name, ways },
    }
}

/// A provider as the wizard offers it, with its ways in `c`.
fn provider_row(cfg: &config::Config, c: telchar_core::providers::signin::Choice) -> ProviderRow {
    ProviderRow {
        untested: !telchar_core::providers::verified::verified(&c.id),
        env_var: crate::cli::key_var(cfg, &c.id),
        methods: c
            .methods
            .iter()
            .map(|m| wizard::MethodRow {
                label: m.label.clone(),
                kind: m.kind,
            })
            .collect(),
        key_page: c.key_page.map(str::to_string),
        name: c.name,
        id: c.id,
    }
}

/// The chat models the Bifrost gateway of the agent's config `cfg` lists
/// for `key`; when there are none, why, in plain words (#404): the gateway
/// refused the key, couldn't be reached, or lists no models for it.
pub(crate) async fn gateway_models(
    cfg: &config::Config,
    key: &str,
) -> Result<Vec<telchar_core::catalog::Model>, String> {
    use telchar_core::providers::bifrost;
    let urls = cfg
        .provider(bifrost::ID)
        .and_then(|p| bifrost::urls(&p.settings, &cli_env()).ok().flatten())
        .ok_or("the gateway's URL isn't set: Esc back to it")?;
    let mut m = cfg
        .resolve_model(&format!("{}/_", bifrost::ID))
        .map_err(|e| format!("{e:#}"))?;
    m.provider.api_key = Some(key.to_string());
    let client = reqwest::Client::new();
    let data = bifrost::fetch(&client, &m.provider, &urls)
        .await
        .map_err(|e| gateway_problem(&e, &urls.models.url, key))?;
    let catalog = cfg.models_dev.as_ref().map(|c| c.catalog());
    let listed: Vec<telchar_core::catalog::Model> =
        bifrost::derive(&bifrost::normalize(&data), catalog.as_deref())
            .into_iter()
            .filter(|m| m.kind == "chat")
            .collect();
    if listed.is_empty() {
        return Err(format!(
            "the gateway lists no models for this key (at {})",
            bifrost::shown(&urls.models.url)
        ));
    }
    Ok(listed)
}

/// The gateway key to list models and try requests with (#451): a new
/// one given on the key step, else the one the agent has saved
/// (`saved`, read only then), changing an agent; never none.
pub(crate) fn gateway_key(
    cred: &save::Cred,
    saved: impl FnOnce() -> Option<String>,
) -> Result<String, String> {
    match cred {
        save::Cred::Key(k) => Ok(k.0.clone()),
        save::Cred::Keep => saved().ok_or_else(|| {
            "the agent has no gateway key saved in its auth store: re-enter the key".to_string()
        }),
        _ => Err("no key for the gateway is given: enter one on the key step".into()),
    }
}

/// The API key agent `name` (in the agents' folder `root`) has saved for
/// `provider` in its own auth store, if any.
pub(crate) fn saved_key(root: &Path, name: &str, provider: &str) -> Option<String> {
    let layout = agents::Layout::new(root, name).ok()?;
    telchar_core::auth::key_in(&telchar_core::home::auth_file(&layout.home()), provider)
}

/// Whether the Bifrost gateway of the agent's config `cfg` takes `model`
/// with `key` (#451), when its list can't be fetched: the wizard's one
/// small request ([`probe_body`], one token), sent where the agent's
/// requests for `model` go (its own `api` honoured). Refused when the
/// gateway answers with an API error that refuses the model (403, 404);
/// the key refused (a 401, or a 403 about the key alone) is its own
/// outcome; not checked when it can't say (the route itself refused, a
/// 400 about the request, a 429, a 5xx, no answer), or for a model the
/// gateway's OpenAI surface doesn't carry.
pub(crate) async fn probe_model(
    cfg: &config::Config,
    key: &str,
    model: &str,
) -> wizard::ModelCheck {
    use telchar_core::providers::bifrost;
    use wizard::ModelCheck;
    // As the agent will send it: the model's own route, protocol and
    // headers.
    let mut m = match cfg.resolve_model(&format!("{}/{model}", bifrost::ID)) {
        Ok(m) => m,
        Err(e) => {
            return ModelCheck::Unchecked(format!(
                "couldn't work out where its requests go: {}",
                crate::render::safe(&format!("{e:#}"))
            ))
        }
    };
    if m.provider.protocol != telchar_ai::Protocol::OpenaiChat {
        return ModelCheck::Unchecked(
            "the gateway sends it on its Anthropic surface, and Telchar checks an id there only against the gateway's list, which it couldn't fetch".into(),
        );
    }
    m.provider.api_key = Some(key.to_string());
    let url = format!(
        "{}/chat/completions",
        m.provider.base_url.trim_end_matches('/')
    );
    let said =
        |body: &str| crate::render::safe(&telchar_ai::bifrost::gateway_message(body, Some(key)));
    match telchar_ai::bifrost::post_json(
        &m.provider,
        &reqwest::Client::new(),
        &url,
        &probe_body(model),
        Duration::from_secs(30),
    )
    .await
    {
        Ok(_) => ModelCheck::Answered,
        Err(telchar_ai::Error::Status { status, body, .. })
            if telchar_ai::bifrost::is_route_refusal(status, &body) =>
        {
            ModelCheck::Unchecked(format!(
                "{} answered HTTP {status}: {}",
                bifrost::shown(&url),
                said(&body)
            ))
        }
        Err(telchar_ai::Error::Status { status, body, .. }) if key_refusal(status, &body) => {
            ModelCheck::KeyRefused(format!("HTTP {status}: {}", said(&body)))
        }
        Err(telchar_ai::Error::Status {
            status: status @ (403 | 404),
            body,
            ..
        }) => ModelCheck::Refused(format!("HTTP {status}: {}", said(&body))),
        Err(telchar_ai::Error::Status { status, body, .. }) => ModelCheck::Unchecked(format!(
            "the gateway answered a small request to it HTTP {status}: {}",
            said(&body)
        )),
        Err(e) => ModelCheck::Unchecked(format!(
            "couldn't reach the gateway at {}: {}",
            bifrost::shown(&url),
            crate::render::safe(&telchar_ai::bifrost::redact(&e.to_string(), Some(key)))
        )),
    }
}

/// Whether a gateway's API error `status` with `body` refuses the key, not
/// the model (#451): a 401, or a 403 whose message is about the key and
/// doesn't name a model.
pub(crate) fn key_refusal(status: u16, body: &str) -> bool {
    let said = telchar_ai::bifrost::gateway_message(body, None).to_lowercase();
    status == 401 || (status == 403 && said.contains("key") && !said.contains("model"))
}

/// The body of the wizard's one small request on each route (#405): one
/// token at most.
pub(crate) fn probe_body(model: &str) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": "Reply with one word: ready."}],
        "max_tokens": 1,
        "stream": false,
    })
}

/// Each of the Bifrost gateway's API routes in the agent's config `cfg`,
/// tried with one small request (one token) to `model` with `key`: the
/// route's name, and `Ok` with what it answered when the route is served
/// (an API error such as 400, 401, 429 or 5xx means it is), `Err` when
/// the gateway refused the route itself or couldn't be reached (#405).
/// None to try for a model that isn't sent as OpenAI chat (`anthropic/…`
/// goes to the gateway's Anthropic surface, whatever the route), when a
/// URL for OpenAI-shaped requests is set (`openaiBaseURL`), or when the
/// gateway's URL isn't.
pub(crate) async fn probe_routes(
    cfg: &config::Config,
    key: &str,
    model: &str,
) -> Vec<(String, Result<String, String>)> {
    use telchar_core::providers::bifrost::{self, Api};
    let Some(urls) = cfg
        .provider(bifrost::ID)
        .and_then(|p| bifrost::urls(&p.settings, &cli_env()).ok().flatten())
    else {
        return Vec::new();
    };
    if urls.openai_override.is_some() {
        return Vec::new();
    }
    let protocol = cfg
        .resolve_model(&format!("{}/{model}", bifrost::ID))
        .map(|m| m.provider.protocol)
        .unwrap_or_else(|_| bifrost::protocol_for(model, None));
    if protocol != telchar_ai::Protocol::OpenaiChat {
        return Vec::new();
    }
    let Ok(mut m) = cfg.resolve_model(&format!("{}/_", bifrost::ID)) else {
        return Vec::new();
    };
    m.provider.api_key = Some(key.to_string());
    let client = reqwest::Client::new();
    let body = probe_body(model);
    let mut out = Vec::new();
    for api in [Api::Unified, Api::Openai] {
        let url = format!("{}/chat/completions", api.root(&urls.root));
        let shown = bifrost::shown(&url);
        let said = |body: &str| {
            crate::render::safe(&telchar_ai::bifrost::gateway_message(body, Some(key)))
        };
        let r = match telchar_ai::bifrost::post_json(
            &m.provider,
            &client,
            &url,
            &body,
            Duration::from_secs(30),
        )
        .await
        {
            Ok(_) => Ok("answered".to_string()),
            // The gateway doesn't serve this route at all.
            Err(telchar_ai::Error::Status { status, body, .. })
                if telchar_ai::bifrost::is_route_refusal(status, &body) =>
            {
                Err(format!("{shown} answered HTTP {status}: {}", said(&body)))
            }
            // An API's own error: the route is there.
            Err(telchar_ai::Error::Status { status, body, .. }) => Ok(format!(
                "answered HTTP {status} ({}): the route is served",
                said(&body)
            )),
            Err(e) => Err(format!(
                "{shown}: {}",
                crate::render::safe(&telchar_ai::bifrost::redact(&e.to_string(), Some(key)))
            )),
        };
        out.push((api.name().to_string(), r));
    }
    out
}

/// Why listing the gateway's models at `url` failed, in plain words, with
/// `key` never in it.
fn gateway_problem(e: &anyhow::Error, url: &str, key: &str) -> String {
    use telchar_ai::bifrost as bf;
    let shown = telchar_core::providers::bifrost::shown(url);
    match e.downcast_ref::<telchar_ai::Error>() {
        Some(telchar_ai::Error::Status {
            status: s @ (401 | 403),
            body,
            ..
        }) => format!(
            "the gateway refused this key (HTTP {s}: {})",
            bf::gateway_message(body, Some(key))
        ),
        Some(telchar_ai::Error::Transport(why)) => format!(
            "couldn't reach the gateway at {shown}: {}",
            bf::redact(&telchar_ai::redact_urls(why), Some(key))
        ),
        _ => format!(
            "couldn't list the gateway's models for this key at {shown}: {}",
            bf::redact(&format!("{e:#}"), Some(key))
        ),
    }
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

impl Backend for Real {
    fn tailbus(&self) -> Option<telchar_core::tailbus_peer::Here> {
        self.tailbus.get()
    }

    fn running(&self, name: &str) -> bool {
        Places::user()
            .map(|p| agent_service::status(&p, name, &agent_service::System).running)
            .unwrap_or(false)
    }

    fn agents(&self) -> Vec<String> {
        agents::list(&self.root)
    }

    fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    fn check_repository(&self, p: &Path) -> Result<PathBuf, String> {
        agents::check_repository(p, &self.root, &self.user.homes)?;
        p.canonicalize()
            .map_err(|e| format!("{}: {e}", p.display()))
    }

    fn complete(&self, query: &str) -> Vec<String> {
        crate::tui::dirs::complete(query, &self.home, &self.home)
            .into_iter()
            .map(|(v, _)| v)
            .filter(|v| v != "..")
            .collect()
    }

    fn providers(&self) -> Vec<ProviderRow> {
        use telchar_core::providers::signin;
        let Some(cfg) = self.config_of(&serde_json::json!({"providers": self.user.providers}))
        else {
            return Vec::new();
        };
        let none = self.scratch.join("auth.json");
        crate::cli::portable_choices(signin::choices(&cfg, &none, &crate::cli::no_env()), false)
            .into_iter()
            .map(|c| provider_row(&cfg, c))
            .collect()
    }

    fn bifrost_url(&self) -> String {
        use telchar_core::providers::{bifrost, process_env};
        self.config_of(&serde_json::json!({"providers": self.user.providers}))
            .and_then(|c| c.provider(bifrost::ID))
            .and_then(|p| bifrost::root(&p.settings, &process_env()))
            .unwrap_or_default()
    }

    fn models(&self, a: &Answers, cred: &save::Cred) -> Result<Vec<ModelRow>, String> {
        use telchar_core::providers::bifrost;
        let pid = a.provider.clone().ok_or("no provider chosen")?;
        let cfg = self
            .agent_config(a)
            .ok_or("couldn't read the agent's config")?;
        if pid == bifrost::ID {
            let key = gateway_key(cred, || saved_key(&self.root, &a.name, bifrost::ID))?;
            let listed = block_on(gateway_models(&cfg, &key))?;
            let rows = listed
                .iter()
                .map(|m| ModelRow {
                    id: m.id.clone(),
                    detail: if m.name != m.id {
                        m.name.clone()
                    } else {
                        String::new()
                    },
                })
                .collect();
            *self.bifrost.borrow_mut() = listed;
            return Ok(rows);
        }
        Ok(crate::tui::provider_pick::model_items(&cfg, "", &pid)
            .into_iter()
            .map(|i| ModelRow {
                id: i
                    .id
                    .strip_prefix(&format!("{pid}/"))
                    .unwrap_or(&i.id)
                    .to_string(),
                detail: i.detail,
            })
            .collect())
    }

    fn routes(&self, a: &Answers, cred: &save::Cred) -> Vec<(String, Result<String, String>)> {
        use telchar_core::providers::bifrost;
        let Some(model) = &a.model else {
            return Vec::new();
        };
        if a.provider.as_deref() != Some(bifrost::ID) {
            return Vec::new();
        }
        // The new key, else the one the agent has (#451).
        let Ok(key) = gateway_key(cred, || saved_key(&self.root, &a.name, bifrost::ID)) else {
            return Vec::new();
        };
        let Some(cfg) = self.agent_config(a) else {
            return Vec::new();
        };
        block_on(probe_routes(&cfg, &key, model))
    }

    fn check_model(&self, a: &Answers, cred: &save::Cred) -> wizard::ModelCheck {
        use telchar_core::providers::bifrost;
        use wizard::ModelCheck;
        let (Some(pid), Some(model)) = (&a.provider, &a.model) else {
            return ModelCheck::Unchecked("no model given".into());
        };
        if pid != bifrost::ID {
            // The model the agent runs now, or one the step offers for it.
            // The list is Telchar's own catalog, not the provider's answer,
            // so an id it lacks (a new model, an alias) isn't refused: it's
            // not checked, and the review says so.
            let saved = agents::load(&self.root, &a.name).ok();
            if saved.is_some_and(|s| s.provider == a.provider && s.model == a.model) {
                return ModelCheck::Listed;
            }
            return match self.models(a, cred) {
                Ok(rows) if rows.iter().any(|r| &r.id == model) => ModelCheck::Listed,
                Ok(rows) if !rows.is_empty() => ModelCheck::Unchecked(format!(
                    "Telchar's list of {pid}'s models doesn't have it, and Telchar can't ask {pid} before saving"
                )),
                _ => ModelCheck::Unchecked(format!(
                    "Telchar has no list of {pid}'s models to check it against"
                )),
            };
        }
        let key = match gateway_key(cred, || saved_key(&self.root, &a.name, bifrost::ID)) {
            Ok(k) => k,
            Err(e) => return ModelCheck::Unchecked(e),
        };
        let Some(cfg) = self.agent_config(a) else {
            return ModelCheck::Unchecked("couldn't read the agent's config".into());
        };
        // Its list, when the gateway gives one; else one small request.
        match block_on(gateway_models(&cfg, &key)) {
            Ok(listed) => {
                let found = listed.iter().any(|m| &m.id == model);
                *self.bifrost.borrow_mut() = listed;
                if found {
                    ModelCheck::Listed
                } else {
                    ModelCheck::Refused(format!("the gateway doesn't list {model} for this key"))
                }
            }
            Err(_) => block_on(probe_model(&cfg, &key, model)),
        }
    }

    fn efforts(&self, a: &Answers, _cred: &save::Cred) -> Vec<String> {
        use telchar_core::providers::bifrost;
        let (Some(pid), Some(model)) = (&a.provider, &a.model) else {
            return Vec::new();
        };
        let Some(cfg) = self.agent_config(a) else {
            return Vec::new();
        };
        let spec = format!("{pid}/{model}");
        if pid == bifrost::ID {
            if let Some(m) = self.bifrost.borrow().iter().find(|m| &m.id == model) {
                let protocol = bifrost::protocol_for(
                    model,
                    cfg.provider(pid)
                        .and_then(|p| p.models.get(model).and_then(|c| c.protocol).or(p.protocol)),
                );
                if let Some(v) = bifrost::variants(m, protocol) {
                    return v.into_iter().map(|v| v.id).collect();
                }
            }
        }
        let variants = cfg
            .resolve_model(&spec)
            .map(|m| m.variants)
            .unwrap_or_default();
        crate::tui::effort::levels(&variants)
    }

    fn env(&self, var: &str) -> Option<String> {
        std::env::var(var).ok()
    }

    fn check_token(&self, t: &str) -> Result<String, String> {
        telchar_ai::claude_agent::token::validate(t)
    }

    fn agent_choices(&self) -> Vec<String> {
        let mut v: Vec<String> = ["build", "plan", "review"].map(String::from).to_vec();
        for (id, def) in &self.user.agents {
            let sub = def["mode"].as_str() == Some("subagent");
            let off =
                def["disabled"].as_bool() == Some(true) || def["disable"].as_bool() == Some(true);
            if !sub && !off && !v.contains(id) && id != telchar_core::title::AGENT {
                v.push(id.clone());
            }
        }
        v
    }

    fn mcp(&self) -> Vec<(String, bool)> {
        self.user
            .mcp
            .iter()
            .map(|(n, d)| (n.clone(), !agents::secret_refs(n, d).is_empty()))
            .collect()
    }

    fn skills(&self) -> Vec<String> {
        self.user.skills.clone()
    }

    fn git_default(&self, key: &str) -> Option<String> {
        git_default(&self.home, key)
    }

    fn primaries(&self) -> Result<Vec<signing::SecretKey>, String> {
        self.user_gpg().primaries()
    }

    fn key_file(&self, p: &Path) -> Result<(), String> {
        signing::check_key_file(p)
    }

    fn places(&self) -> Places {
        Places::user().unwrap_or(Places {
            os: agent_service::Os::here(),
            dir: self.home.join("Library/LaunchAgents"),
            uid: 0,
        })
    }

    fn user_dirs(&self) -> UserDirs {
        self.user_dirs.clone()
    }

    fn path(&self) -> String {
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into())
    }

    fn has_login(&self, name: &str, provider: &str) -> bool {
        let Ok(l) = agents::Layout::new(&self.root, name) else {
            return false;
        };
        telchar_core::auth::entry_in(&telchar_core::home::auth_file(&l.home()), provider).is_some()
    }

    fn claude(&self) -> Option<telchar_ai::claude_agent::Found> {
        crate::claude_setup::find()
    }

    fn claude_problem(&self, found: &telchar_ai::claude_agent::Found) -> Option<String> {
        crate::claude_setup::version_problem(found)
    }

    fn worktrees(&self, agent: &str, repo: &Path) -> Vec<wizard::WorktreeRow> {
        worktree_rows(&self.root, agent, repo)
    }

    fn repo_config(&self, repo: &Path) -> Result<Vec<String>, String> {
        agents::per_repo_files(&self.config_dir, &self.home, repo)
    }

    fn classifier(&self, a: &Answers) -> wizard::ClassifierView {
        let name = if agents::valid_name(&a.name) {
            a.name.as_str()
        } else {
            "agent"
        };
        let classifier = match agents::Layout::new(&self.root, name) {
            Ok(layout) => agents::classifier_with(a, &layout, &self.user, |mut c| {
                let options = telchar_core::catalog::Options::resolve(
                    c.catalog.fetch,
                    c.catalog.url.as_deref(),
                );
                c.models_dev = Some(telchar_core::catalog::ModelsDev::global(options));
                c
            }),
            Err(e) => agents::Classifier::Unavailable(e),
        };
        wizard::ClassifierView {
            classifier,
            missing: self.user.auto_mode_missing.clone(),
            copied: self.user.auto_mode.is_some(),
        }
    }

    fn classifier_signin(&self, provider: &str) -> wizard::ClassifierSignIn {
        match self.config_of(&serde_json::json!({"providers": self.user.providers})) {
            Some(cfg) => classifier_signin(&cfg, &self.scratch.join("auth.json"), provider),
            // Not known to need nothing: the review keeps its warning.
            None => wizard::ClassifierSignIn::NotOffered {
                name: provider.to_string(),
                ways: Vec::new(),
            },
        }
    }

    fn config_key(&self, provider: &str) -> Option<agents::ConfigKey> {
        let def = self.user.providers.get(provider)?;
        agents::config_key(provider, def, &self.config_dir, &self.home, &|v| {
            std::env::var(v).ok()
        })
    }

    fn own_copy(&self, provider: &str) -> Option<agents::OwnCopy> {
        self.user
            .providers
            .get(provider)
            .map(|def| agents::own_copy(provider, def))
    }

    fn secrets_ok(&self, server: &str) -> Result<(), String> {
        secrets_ok(
            &self.user,
            server,
            &|k| std::env::var(k).ok(),
            &self.home,
            &self.config_dir,
        )
    }
}

/// Agent `agent`'s worktrees (under its `worktrees/`, any depth, so a
/// version 1 agent's too) of repository `repo`.
pub(crate) fn worktree_rows(root: &Path, agent: &str, repo: &Path) -> Vec<wizard::WorktreeRow> {
    let Ok(layout) = agents::Layout::new(root, agent) else {
        return Vec::new();
    };
    let git = save::git();
    telchar_core::sign_work::worktrees(&git, repo, &layout.worktrees())
        .unwrap_or_default()
        .into_iter()
        .map(|w| wizard::WorktreeRow {
            clean: !w.missing && w.dirty.is_empty() && w.leftovers.is_empty(),
            unsigned: !w.missing && telchar_core::sign_work::tip_unsigned(&git, &w.path),
            branch: w.branch,
            path: w.path,
        })
        .collect()
}

fn cli_env() -> telchar_core::providers::Env {
    telchar_core::providers::process_env()
}

/// Whether every secret MCP server `server` reads can be copied: its
/// variables set in `env`, its files readable.
pub(crate) fn secrets_ok(
    user: &UserSetup,
    server: &str,
    env: &dyn Fn(&str) -> Option<String>,
    home: &Path,
    config_dir: &Path,
) -> Result<(), String> {
    let def = user
        .mcp
        .get(server)
        .ok_or_else(|| format!("there's no MCP server {server} in your config"))?;
    for r in agents::secret_refs(server, def) {
        match &r.source {
            agents::SecretSource::Env(v) => {
                if env(v).is_none_or(|x| x.trim().is_empty()) {
                    return Err(format!(
                        "{server}'s secret ${v} isn't set here, so it can't be copied"
                    ));
                }
            }
            agents::SecretSource::File(raw) => {
                let p = match raw.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => config_dir.join(raw),
                };
                std::fs::File::open(&p)
                    .map_err(|e| format!("{server}'s secret file {}: {e}", p.display()))?;
            }
        }
    }
    Ok(())
}

/// `key` in the user's global git config, else the system's; never a
/// repository's.
pub(crate) fn git_default(home: &Path, key: &str) -> Option<String> {
    for scope in ["--global", "--system"] {
        let out = telchar_core::git::command(home)
            .args(["config", scope, "--get", key])
            .current_dir(home)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if out.status.success() {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !v.is_empty() && !v.chars().any(char::is_control) {
                return Some(v);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
