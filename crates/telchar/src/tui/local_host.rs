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

/// Open the port dialog for `pid` a server check asked for, saying why.
/// The check answers in the background, so a prompt that shows meanwhile
/// keeps its keys: the dialog waits behind it (#204).
pub(super) fn show_port(app: &mut super::app::App, pid: &str, name: &str, reason: &str) {
    app.open_after_prompts(Modal::Port(Box::new(port_view::PortView::new(
        pid, name, reason,
    ))));
}

/// Open the sign-in picker on `pid`'s key entry a server check asked for,
/// saying why: behind a prompt that shows, like [`show_port`], so the
/// prompt's keys never go into the masked key field (#204).
pub(super) fn show_key_entry(
    app: &mut super::app::App,
    choices: Vec<telchar_core::providers::signin::Choice>,
    help: std::collections::BTreeMap<String, String>,
    pid: &str,
    why: &str,
) {
    app.notice(why.to_string());
    let mut v = super::login_view::LoginView::new(choices, help);
    v.ask_key(pid);
    app.open_after_prompts(Modal::Login(Box::new(v)));
}

/// Hand over what was pasted while a server check ran: to the dialog its
/// answer opened, also one waiting behind a prompt, never into the
/// prompt's feedback (#204).
pub(super) fn hand_over_pastes(app: &mut super::app::App, pastes: Vec<String>) {
    for s in pastes {
        app.paste_held(&s);
    }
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

    /// Ask `pid`'s server at `base`, as chosen in `/provider`.
    pub(super) fn connect_local_at(&mut self, pid: &str, base: &str) {
        self.connect_at(pid, base, Why::Choose);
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
        show_port(&mut self.app, pid, &name, reason);
    }

    /// Open the sign-in picker on `pid`'s key entry, saying why.
    fn ask_key(&mut self, pid: &str, why: &str) {
        let (choices, help) = super::login_view::load(
            &self.loaded.config,
            &telchar_core::paths::auth_file(),
            &telchar_core::providers::process_env(),
        );
        show_key_entry(&mut self.app, choices, help, pid, why);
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
        // What was pasted meanwhile goes to the key entry this answer
        // opened, also one waiting behind a prompt, else to the composer.
        if self.connecting == 0 {
            hand_over_pastes(&mut self.app, std::mem::take(&mut self.held_pastes));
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
                // listings send it there. An oMLX cluster saves its head's
                // id instead, never an address (D122).
                if c.keyed && pid != telchar_core::providers::omlx_cluster::ID {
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

#[cfg(test)]
mod tests {
    //! A server check answering while a prompt is open (#204). The runner
    //! has no test constructor (it needs the session store, MCP and the
    //! tabs), so these drive the openers [`Runner::connected`] calls.

    use super::super::app::App;
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent};
    use telchar_core::permission::{Reply, Request};
    use tokio::sync::oneshot;

    fn ask(app: &mut App) -> oneshot::Receiver<Reply> {
        let (tx, rx) = oneshot::channel();
        app.on_event(Ev::Permission(
            Request {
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

    fn type_keys(app: &mut App, s: &str) {
        for c in s.chars() {
            app.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
    }

    fn comment(app: &App) -> String {
        match app.modal() {
            Some(Modal::Permission { comment, .. }) => comment.clone().unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The sign-in choices of an empty home: a temp auth file, no
    /// environment, and a provider among them that takes a key.
    fn key_choices() -> (
        Vec<telchar_core::providers::signin::Choice>,
        std::collections::BTreeMap<String, String>,
        String,
    ) {
        let d = tempfile::tempdir().unwrap();
        let env: telchar_core::providers::Env = std::sync::Arc::new(|_| None);
        let (choices, help) = super::super::login_view::load(
            &telchar_core::config::Config::default(),
            &d.path().join("auth.json"),
            &env,
        );
        let pid = choices
            .iter()
            .map(|c| c.id.clone())
            .find(|id| {
                super::super::login_view::LoginView::new(choices.clone(), help.clone()).ask_key(id)
            })
            .expect("a provider that takes a key");
        (choices, help, pid)
    }

    fn key_typed(app: &App) -> Option<String> {
        use super::super::login_view::Stage;
        match app.modal() {
            Some(Modal::Login(v)) => match &v.stage {
                Stage::Ask { inputs, at, .. } => inputs.get(*at).map(|i| i.value.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Regression (review of #204): a server that isn't answering, found
    /// while a prompt is open, doesn't jump over it with the port dialog:
    /// the person's keys go to the prompt, and the dialog shows once it is
    /// answered.
    #[test]
    fn the_port_dialog_waits_behind_an_open_prompt() {
        let mut app = App::new();
        let mut rx = ask(&mut app);
        show_port(
            &mut app,
            "omlx",
            "oMLX",
            "oMLX isn't answering on port 8000.",
        );
        assert!(matches!(app.modal(), Some(Modal::Permission { .. })));
        // Enter starts on Yes (D112).
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Once(None));
        assert!(matches!(app.modal(), Some(Modal::Port(v)) if v.provider == "omlx"));
        // Without a prompt it opens at once.
        let mut app = App::new();
        show_port(&mut app, "omlx", "oMLX", "why");
        assert!(matches!(app.modal(), Some(Modal::Port(_))));
    }

    /// Regression (review of #204): a server that wants a key, found while
    /// a prompt is open: what the person types goes to the prompt, not
    /// into the masked key field, and Enter answers the prompt instead of
    /// submitting it as a key. The key entry shows once the prompt is
    /// answered, with the key pasted meanwhile in it, not in the prompt's
    /// comment.
    #[test]
    fn the_key_entry_waits_behind_an_open_prompt_and_gets_the_paste() {
        let (choices, help, pid) = key_choices();
        let mut app = App::new();
        let mut rx = ask(&mut app);
        show_key_entry(&mut app, choices, help, &pid, "it wants a key");
        hand_over_pastes(&mut app, vec!["sk-pasted-key".into()]);
        assert!(matches!(app.modal(), Some(Modal::Permission { .. })));
        assert_eq!(comment(&app), "", "the paste isn't the prompt's comment");
        // A letter typed at the ask does nothing (D112); on No, Tab opens
        // the comment, what is typed goes there, and Enter sends it.
        type_keys(&mut app, "zz");
        assert!(rx.try_recv().is_err());
        assert_eq!(comment(&app), "");
        app.on_key(KeyEvent::from(KeyCode::Down));
        app.on_key(KeyEvent::from(KeyCode::Tab));
        type_keys(&mut app, "zz");
        assert!(rx.try_recv().is_err());
        assert_eq!(comment(&app), "zz");
        app.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(rx.try_recv().unwrap(), Reply::Reject(Some("zz".into())));
        assert_eq!(key_typed(&app).as_deref(), Some("sk-pasted-key"));
    }

    /// Edge: with no prompt open the key entry opens at once and the paste
    /// lands in it, as before.
    #[test]
    fn without_a_prompt_the_key_entry_opens_at_once() {
        let (choices, help, pid) = key_choices();
        let mut app = App::new();
        show_key_entry(&mut app, choices, help, &pid, "it wants a key");
        hand_over_pastes(&mut app, vec!["sk-now".into()]);
        assert_eq!(key_typed(&app).as_deref(), Some("sk-now"));
    }

    /// Edge: a paste held while a check ran that opened nothing, with a
    /// prompt open, goes to the composer, not the prompt's comment.
    #[test]
    fn a_held_paste_with_nothing_opened_goes_to_the_composer() {
        let mut app = App::new();
        let _rx = ask(&mut app);
        hand_over_pastes(&mut app, vec!["hello".into()]);
        assert_eq!(comment(&app), "");
        assert!(app.input.text().contains("hello"));
    }
}
