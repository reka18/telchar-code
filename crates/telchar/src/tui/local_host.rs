//! Connecting a local server from `/provider`: asking it for its models
//! because the user chose it (with its key, wherever it is), asking for
//! its port when nothing of its kind answers at the default one, asking
//! for a key when it wants one, and saving the address that worked in the
//! global config.

use super::app::Modal;
use super::bridge::Ev;
use super::{port_view, Runner};
use telchar_core::providers::local::{self, Probe};

/// Why a local server was asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Why {
    /// It was chosen in `/provider`.
    Choose,
    /// Its port was typed in the port dialog.
    Port(String),
    /// A key was just saved for it.
    Login,
}

/// How a server the user chose answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Connected {
    pub provider: String,
    pub base: String,
    pub why: Why,
    /// Whether a key was sent.
    pub keyed: bool,
    pub probe: Probe,
    /// What the server said when it refused (its 401's message).
    pub reason: Option<String>,
}

/// The providers whose server Telchar asks for its port when it isn't at
/// the default one.
const ASKS_FOR_PORT: &[&str] = &["omlx"];

/// The port of `base`, as said to the user: `8000`, or the base itself.
pub fn port_of(base: &str) -> String {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.port_or_known_default())
        .map(|p| p.to_string())
        .unwrap_or_else(|| base.to_string())
}

impl Runner {
    /// Whether `pid` is a local provider (a built-in one, or one with
    /// `settings.discovery`).
    pub(super) fn is_local_provider(&self, pid: &str) -> bool {
        local::providers(&self.loaded.config)
            .iter()
            .any(|p| p == pid)
    }

    /// The base URL provider `pid` is reached at.
    fn local_base(&self, pid: &str) -> Option<String> {
        self.loaded
            .config
            .provider(pid)
            .and_then(|p| p.settings.base_url)
            .filter(|u| !u.is_empty())
    }

    /// The key provider `pid` has, if any.
    fn local_key(&self, pid: &str) -> Option<String> {
        let c = &self.loaded.config;
        c.provider(pid).and_then(|p| c.provider_key(pid, &p))
    }

    /// Where `pid`'s key comes from when a setting wins over the one saved
    /// in the auth store: `$VAR`, or `settings.apiKey`. Pasting a key
    /// can't replace those, so a refused one is named instead.
    fn key_overridden_by(&self, pid: &str) -> Option<String> {
        let p = self.loaded.config.provider(pid)?;
        if p.settings.api_key.as_deref().is_some_and(|k| !k.is_empty()) {
            return Some("settings.apiKey".into());
        }
        p.env
            .iter()
            .find(|v| std::env::var(v).is_ok_and(|k| !k.is_empty()))
            .map(|v| format!("${v}"))
    }

    /// Ask `pid`'s server at its address for its models, with its key;
    /// the answer comes back as `Ev::Connected`.
    pub(super) fn connect_local(&mut self, pid: &str) {
        match self.local_base(pid) {
            Some(base) => self.connect_at(pid, &base, Why::Choose),
            None => self
                .app
                .error(format!("{pid} has no address: set settings.baseURL")),
        }
    }

    fn connect_at(&mut self, pid: &str, base: &str, why: Why) {
        if why == Why::Choose {
            self.app
                .notice(format!("Asking {} at {base}…", self.provider_name(pid)));
        }
        self.connecting += 1;
        let cfg = self.loaded.config.clone();
        let key = self.local_key(pid);
        let (tx, pid, base) = (self.tx.clone(), pid.to_string(), base.to_string());
        tokio::spawn(async move {
            let (probe, reason) = local::connect_with_reason(
                &cfg,
                &telchar_core::providers::live::file(),
                &pid,
                &base,
                key.as_deref(),
            )
            .await;
            let _ = tx.send(Ev::Connected(Connected {
                provider: pid,
                base,
                why,
                keyed: key.is_some(),
                probe,
                reason,
            }));
        });
    }

    /// Open the port dialog for `pid`, saying why.
    fn ask_port(&mut self, pid: &str, reason: &str) {
        let name = self.provider_name(pid);
        self.app.open(Modal::Port(Box::new(port_view::PortView::new(
            pid, &name, reason,
        ))));
    }

    /// Open the sign-in picker on `pid`'s key entry, saying why.
    fn ask_key(&mut self, pid: &str, why: &str) {
        self.app.notice(why.to_string());
        self.open_login();
        if let Some(Modal::Login(v)) = self.app.modal_mut() {
            v.ask_key(pid);
        }
    }

    /// Carry out what the port dialog asked for.
    pub(super) fn port_action(&mut self, out: port_view::Outcome) {
        if let port_view::Outcome::Check { base, port } = out {
            let pid = match self.app.modal() {
                Some(Modal::Port(v)) => v.provider.clone(),
                _ => return,
            };
            self.connect_at(&pid, &base, Why::Port(port));
        }
    }

    /// Use `base` as `pid`'s address in this run, without saving it.
    fn use_base(&mut self, pid: &str, base: &str) {
        self.loaded
            .config
            .providers
            .entry(pid.to_string())
            .or_default()
            .settings
            .base_url = Some(base.to_string());
    }

    /// Save `base` as `pid`'s address in the global config, and use it
    /// now (also when it can't be saved).
    fn save_base(&mut self, pid: &str, base: &str) {
        let name = self.provider_name(pid);
        let pending = self.pending_base.get(pid).map(String::as_str) == Some(base);
        let configured = self
            .loaded
            .config
            .providers
            .get(pid)
            .and_then(|p| p.settings.base_url.as_deref())
            == Some(base);
        if configured && !pending {
            return;
        }
        self.use_base(pid, base);
        self.pending_base.remove(pid);
        match local::save_base_url(&telchar_core::paths::config_dir(), pid, base) {
            Ok(file) => self.app.notice(format!(
                "{name}: its address {base} is saved in {}",
                file.display()
            )),
            Err(e) => self
                .app
                .error(format!("{name}: could not save its address {base}: {e:#}")),
        }
    }

    /// What asking a server the user chose found.
    pub(super) fn connected(&mut self, c: Connected) {
        self.connecting = self.connecting.saturating_sub(1);
        self.answered(c);
        // What was pasted meanwhile goes where a paste goes now: the key
        // entry this answer opened, else the prompt as usual.
        if self.connecting == 0 {
            for s in std::mem::take(&mut self.held_pastes) {
                self.app.on_paste(&s);
            }
        }
    }

    fn answered(&mut self, c: Connected) {
        let name = self.provider_name(&c.provider);
        let pid = c.provider.clone();
        let port = port_of(&c.base);
        let _ = self.tx.send(Ev::LocalModels);
        if let Why::Port(typed) = &c.why {
            // Only while its dialog is still open: Esc cancelled it.
            let open = matches!(self.app.modal(), Some(Modal::Port(v)) if v.provider == pid);
            if !open {
                return;
            }
            let failed = match &c.probe {
                Probe::Listed(_) | Probe::NeedsKey => None,
                Probe::NotAnswering => Some(format!("Nothing is answering on {typed}.")),
                Probe::NotThisServer => Some(format!("{typed} answers, but not as {name}.")),
                Probe::Failed(e) => Some(format!("{typed}: {e}")),
            };
            if let Some(e) = failed {
                if let Some(Modal::Port(v)) = self.app.modal_mut() {
                    v.failed(e);
                }
                return;
            }
            self.app.close_dialog();
            if matches!(c.probe, Probe::Listed(_)) {
                self.save_base(&pid, &c.base);
            } else {
                // It wants a key: the address is used, and saved only once
                // a key works there, since a saved address gets the key.
                self.use_base(&pid, &c.base);
                self.pending_base.insert(pid.clone(), c.base.clone());
            }
        }
        match c.probe {
            Probe::Listed(0) => self.app.notice(format!(
                "{name} answers at {}, but lists no models: load one in {name}, then choose it again",
                c.base
            )),
            Probe::Listed(_) => {
                // A key that worked vouches for the address: later
                // listings send it there.
                if c.keyed {
                    self.save_base(&pid, &c.base);
                }
                if let Err(e) = self.choose_provider(&pid) {
                    self.app.error(format!("{e:#}"));
                }
            }
            Probe::NeedsKey => {
                let why = local::refusal(
                    &self.loaded.config,
                    &pid,
                    &c.base,
                    c.keyed,
                    c.reason.as_deref(),
                );
                match (c.keyed, self.key_overridden_by(&pid)) {
                    // A key from the environment or config wins over a
                    // pasted one, so asking for a paste would loop.
                    (true, Some(_)) => self.app.error(why),
                    _ => self.ask_key(&pid, &why),
                }
            }
            Probe::NotAnswering if ASKS_FOR_PORT.contains(&pid.as_str()) => {
                self.ask_port(&pid, &format!("{name} isn't answering on port {port}."));
            }
            Probe::NotThisServer if ASKS_FOR_PORT.contains(&pid.as_str()) => {
                self.ask_port(
                    &pid,
                    &format!("What answers on port {port} isn't {name}."),
                );
            }
            Probe::NotAnswering => self.app.error(format!(
                "{name} is not answering at {}; start it, then try again",
                c.base
            )),
            Probe::NotThisServer => self.app.error(format!(
                "what answers at {} isn't {name}: set its settings.baseURL",
                c.base
            )),
            Probe::Failed(e) => self.app.error(format!("{name}: {e}")),
        }
    }

    /// After a key was saved for local provider `pid`: ask its server with it.
    pub(super) fn connect_after_login(&mut self, pid: &str) {
        if let Some(base) = self.local_base(pid) {
            self.connect_at(pid, &base, Why::Login);
        }
    }
}
