//! `telchar configure` (D92): the dashboard where the Mac's owner sets up
//! background sessions the phone can start: the host's login service,
//! the allowed folders, the defaults a phone-started session gets, the
//! limit, and the background sessions running now (attach, stop).
//! Closing it leaves the host running.

mod dash;

use anyhow::{anyhow, Result};
use dash::{Action, Dash, HostState, Running, Sys};
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::execute;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;
use telchar_core::host::{self, Host, Tmux};
use telchar_core::{host_service, hosting};

/// The dashboard's work on this machine.
struct Real {
    home: PathBuf,
    settings: PathBuf,
}

impl Real {
    fn tmux(&self) -> Option<Tmux> {
        Tmux::open().ok()
    }

    fn host(&self) -> Option<Host> {
        Some(Host {
            tmux: self.tmux()?,
            state: host::state_path(),
            program: std::env::current_exe().ok()?,
        })
    }
}

impl Sys for Real {
    fn host(&self) -> HostState {
        HostState {
            installed: host_service::installed(),
            running: host_service::running(),
        }
    }

    fn install(&mut self) -> Result<String, String> {
        // The host can't run without Telchar's tmux: say so now, not later
        // in its log.
        telchar_core::tmux::locate()?;
        let spec = host_service::Spec::here()?;
        host_service::install(&spec).map(|f| hosting::shown(&f.display().to_string(), &self.home))
    }

    fn uninstall(&mut self) -> Result<(), String> {
        host_service::uninstall()
    }

    fn restart(&mut self) -> Result<(), String> {
        host_service::restart()
    }

    fn sessions(&self) -> Vec<Running> {
        let Some(host) = self.host() else {
            return Vec::new();
        };
        let attached: std::collections::HashMap<String, u32> =
            host.tmux.list().into_iter().collect();
        let store = crate::cli::open_store().ok();
        host.running()
            .into_iter()
            .map(|e| {
                let title = store
                    .as_ref()
                    .and_then(|s| s.get(&e.session).ok().flatten())
                    .and_then(|i| i.title)
                    .unwrap_or_else(|| "new session".into());
                Running {
                    attached: attached.get(&e.session).copied().unwrap_or(0),
                    folder: hosting::shown(&e.directory, &self.home),
                    title,
                    by: e.by,
                    started: e.started,
                    id: e.session,
                }
            })
            .collect()
    }

    fn stop(&mut self, id: &str) -> Result<(), String> {
        self.host()
            .ok_or("Telchar's tmux isn't installed")?
            .stop(id)
    }

    fn save(&mut self, s: &hosting::Settings) -> Result<(), String> {
        hosting::save(&self.settings, s).map_err(|e| e.to_string())
    }

    fn complete(&self, query: &str) -> Vec<String> {
        crate::tui::dirs::complete(query, &self.home, &self.home)
            .into_iter()
            .map(|(v, _)| v)
            .filter(|v| v != "..")
            .collect()
    }

    fn service_file(&self) -> String {
        host::service_path()
            .map(|p| hosting::shown(&p.display().to_string(), &self.home))
            .unwrap_or_default()
    }

    fn service_kind(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "launchd agent"
        } else {
            "systemd user service"
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The agents a session can start with.
fn agents(cwd: &Path) -> Vec<String> {
    let Ok(loaded) = telchar_core::config::load(cwd) else {
        return Vec::new();
    };
    telchar_core::agent::list(&loaded.config)
        .into_iter()
        .filter(|id| {
            telchar_core::agent::resolve(&loaded.config, id)
                .is_some_and(|a| telchar_core::agent::selectable(&a))
        })
        .collect()
}

/// The models a session can start with.
async fn models(cwd: &Path) -> Vec<String> {
    let Ok(loaded) = telchar_core::config::load(cwd) else {
        return Vec::new();
    };
    telchar_core::providers::local::discover_local(
        &loaded.config,
        &telchar_core::providers::live::file(),
    )
    .await;
    crate::cli::model_choices(&loaded.config)
}

/// `telchar configure`.
pub(crate) async fn run(cwd: &Path) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(anyhow!(
            "`telchar configure` is a dashboard: run it in a terminal"
        ));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("no home folder"))?;
    let path = host::settings_path();
    let (settings, existed) = hosting::load(&path);
    let mut sys = Real {
        home: home.clone(),
        settings: path.clone(),
    };
    // Having run it at all is what turns the phone's side on (with the
    // host running), so the settings are saved now.
    if !existed {
        sys.save(&settings)
            .map_err(|e| anyhow!("{}: {e}", path.display()))?;
    }
    let models = models(cwd).await;
    let agents = agents(cwd);
    let mut d = Dash::new(settings, home, models, agents, &sys);
    d.now = now_ms();
    loop {
        match screen(&mut d, &mut sys)? {
            Action::Attach { id, title } => attach(&mut d, &mut sys, &id, &title),
            _ => return Ok(()),
        }
    }
}

/// Run the dashboard's screen until a key leaves it.
fn screen(d: &mut Dash, sys: &mut Real) -> Result<Action> {
    let mut term = ratatui::init();
    let r = (|| -> Result<Action> {
        let mut last = std::time::Instant::now();
        loop {
            term.draw(|f| d.draw(f, sys))?;
            if event::poll(Duration::from_millis(500))? {
                if let Event::Key(k) = event::read()? {
                    // Esc then a control key is two keys (D107).
                    for k in crate::tui::keymap::split_key(k) {
                        if k.kind == KeyEventKind::Release {
                            continue;
                        }
                        match d.key(k, sys) {
                            Action::None => {}
                            a => return Ok(a),
                        }
                    }
                }
            }
            if last.elapsed() >= Duration::from_secs(1) {
                d.now = now_ms();
                d.refresh(sys);
                last = std::time::Instant::now();
            }
        }
    })();
    ratatui::restore();
    r
}

/// Attach to a background session from the dashboard, saying how to
/// detach before and after, then come back.
fn attach(d: &mut Dash, sys: &mut Real, id: &str, title: &str) {
    let _ = execute!(
        std::io::stdout(),
        ratatui::crossterm::terminal::Clear(ratatui::crossterm::terminal::ClearType::All)
    );
    let Some(t) = sys.tmux() else {
        d.note = "Telchar's tmux isn't installed".into();
        return;
    };
    println!("{}", crate::attach::before(title));
    let _ = t.attach_command(id).status();
    let still = t.running(id);
    d.note = crate::attach::after(title, id, still);
    d.refresh(sys);
}
