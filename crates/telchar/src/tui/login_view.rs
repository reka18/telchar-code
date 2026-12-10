//! The sign-in picker (`/login`): every provider with whether it is
//! signed in and where its login comes from; Enter on one shows its ways
//! in (a browser or device login, a key, Claude Code's own login, an AWS
//! profile, …) and signing out of a saved login. The logins are
//! `telchar auth login`'s (see [`crate::cli::run_login`]); this view
//! only asks what they need and shows how they go.
//!
//! Keys and pasted redirects are typed into this dialog, never the
//! prompt: they are drawn masked, kept out of `{:?}`
//! ([`crate::cli::Secret`]), and go only to the auth store or the login
//! waiting for them. Everything else shown (names, URLs, messages) has its
//! control characters escaped. Keyboard only.

use super::keymap::Keymap;
use super::theme;
use crate::cli::{LoginRequest, Secret};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::collections::BTreeMap;
use telchar_core::providers::signin::{Choice, Kind, State};
use telchar_core::providers::verified;

/// What a login reports while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum LoginEv {
    /// The URL to sign in at (opened in the browser too).
    Url(String),
    /// A device code to enter at `uri`.
    Device {
        uri: String,
        code: String,
    },
    Note(String),
    /// It ended: what to say, or why it failed.
    Done(Result<String, String>),
}

/// What a key did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Nothing,
    Close,
    /// Run this sign-in.
    Login(LoginRequest),
    /// Remove the provider's saved login.
    Logout(String),
    /// Open the page in the browser (a provider's API-key page).
    OpenUrl(String),
    /// Hand this pasted redirect to the login waiting for it.
    Paste(Secret),
    /// Stop the login that is waiting.
    Cancel,
    /// Run `claude setup-token` on the terminal for this choice, then save
    /// the token it prints (or ask for it to be pasted).
    SetupToken {
        choice: usize,
    },
    /// Hand the terminal to `telchar` with these arguments (`auth login
    /// --home DIR`, `auth login --to-file PATH`), and take it back when
    /// that ends.
    Handoff(Vec<String>),
    /// The subscription was chosen with no Claude Code here: hand the
    /// terminal to the confirmed install and its login (D114), for this
    /// choice.
    InstallClaude {
        choice: usize,
    },
    /// Claude Code's own login for this choice: `claude auth login` on the
    /// terminal when it isn't logged in, then the check (D114).
    ClaudeLogin {
        choice: usize,
    },
}

/// The rows of "How do you want to use Claude?" (D114).
#[derive(Debug, Clone, Copy, PartialEq)]
enum SetupRow {
    Subscription,
    Api,
    SignOut,
}

/// The ways to sign in elsewhere, each with what it asks and the
/// `telchar` arguments it runs.
pub const ELSEWHERE: [(&str, &str, &str); 2] = [
    (
        "Save a login in another Telchar home",
        "Home folder",
        "an existing folder, not your own home",
    ),
    (
        "Write a key or Claude Code token to a file",
        "File",
        "created readable only by you",
    ),
];

/// What `telchar` is run with for elsewhere choice `what` and its answer.
pub fn elsewhere_args(what: usize, answer: &str) -> Result<Vec<String>, String> {
    let a = answer.trim().to_string();
    if a.is_empty() {
        return Err(format!("{} is required", ELSEWHERE[what].1));
    }
    match what {
        // `--flag=VALUE`, so a value starting with `-` stays a value.
        0 => Ok(vec!["auth".into(), "login".into(), format!("--home={a}")]),
        _ => Ok(vec![
            "auth".into(),
            "login".into(),
            format!("--to-file={a}"),
        ]),
    }
}

/// One answer asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub key: String,
    pub title: String,
    pub placeholder: String,
    pub required: bool,
    /// Drawn masked (a key).
    pub secret: bool,
    pub value: String,
}

/// A row of a provider's menu.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Method(usize),
    KeyPage,
    SignOut,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    List,
    Methods {
        choice: usize,
        sel: usize,
    },
    Ask {
        choice: usize,
        method: usize,
        inputs: Vec<Input>,
        at: usize,
        /// Why a client id is asked for, and where to register one.
        help: Option<String>,
        error: Option<String>,
    },
    Waiting {
        choice: usize,
        label: String,
        /// Whether a pasted redirect completes it.
        paste: bool,
        url: Option<String>,
        device: Option<(String, String)>,
        typed: String,
        notes: Vec<String>,
    },
    Done {
        ok: bool,
        message: String,
    },
    /// Signing in for another home or a file: which way.
    Elsewhere {
        sel: usize,
    },
    /// What that way asks: a folder or a file.
    ElsewhereAsk {
        what: usize,
        value: String,
        error: Option<String>,
    },
    /// Claude picked with no Claude Code here: the API or a subscription
    /// (D114).
    Setup {
        choice: usize,
        sel: usize,
    },
    /// The manual steps, where Telchar won't install (`--read-only`).
    Manual {
        choice: usize,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoginView {
    pub choices: Vec<Choice>,
    /// For providers whose browser or device login has no client id
    /// configured: why, and where to register one.
    pub client_help: BTreeMap<String, String>,
    pub filter: String,
    /// The selected row of the filtered list.
    pub sel: usize,
    pub stage: Stage,
    /// No `claude` is found: picking Claude asks the API or a subscription.
    pub claude_missing: bool,
    /// A `--read-only` process: the subscription shows the manual steps.
    pub read_only: bool,
}

/// Masked text: one bullet a character, at most 24.
fn mask(s: &str) -> String {
    let n = s.chars().count();
    let shown = "•".repeat(n.min(24));
    if n > 24 {
        format!("{shown}… ({n} characters)")
    } else {
        shown
    }
}

/// Typed or pasted text without control characters.
fn clean(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().filter(|c| !c.is_control())
}

impl LoginView {
    pub fn new(choices: Vec<Choice>, client_help: BTreeMap<String, String>) -> LoginView {
        LoginView {
            choices,
            client_help,
            filter: String::new(),
            sel: 0,
            stage: Stage::List,
            claude_missing: false,
            read_only: false,
        }
    }

    /// Whether Claude Code is missing, and the process read-only.
    pub fn with_claude(mut self, missing: bool, read_only: bool) -> LoginView {
        self.claude_missing = missing;
        self.read_only = read_only;
        self
    }

    /// Whether picking `choice` asks "How do you want to use Claude?".
    fn asks_setup(&self, choice: usize) -> bool {
        self.claude_missing
            && matches!(
                self.choices[choice].id.as_str(),
                "anthropic" | telchar_core::providers::claude_agent::ID
            )
    }

    /// Whether the dialog shows "Use your Claude subscription" picked for
    /// `choice` (the setup question open on it, that row selected, and
    /// not read-only): what [`crate::claude_setup::picked_in_dialog`]
    /// requires before an install.
    pub fn subscription_picked(&self, choice: usize) -> bool {
        match self.stage {
            Stage::Setup { choice: c, sel } => {
                c == choice
                    && !self.read_only
                    && self.asks_setup(c)
                    && self.setup_rows(c).get(sel) == Some(&SetupRow::Subscription)
            }
            _ => false,
        }
    }

    fn setup_rows(&self, choice: usize) -> Vec<SetupRow> {
        let mut rows = vec![SetupRow::Subscription, SetupRow::Api];
        if self.choices[choice].state.saved() {
            rows.push(SetupRow::SignOut);
        }
        rows
    }

    /// Open a provider's menu: the setup question for Claude without
    /// Claude Code, else its ways in.
    fn open_choice(&mut self, choice: usize) {
        self.stage = if self.asks_setup(choice) {
            Stage::Setup { choice, sel: 0 }
        } else {
            Stage::Methods { choice, sel: 0 }
        };
    }

    /// Start Claude Code's check for `choice` (after its own login, or
    /// once it is installed): the waiting stage, and the request to run.
    pub fn check_claude(&mut self, choice: usize) -> Option<LoginRequest> {
        let m = self
            .choices
            .get(choice)?
            .methods
            .iter()
            .position(|m| m.kind == Kind::ClaudeCode)?;
        match self.start(choice, m, Vec::new()) {
            Outcome::Login(req) => Some(req),
            _ => None,
        }
    }

    /// The API from the setup question: Anthropic's key entry.
    fn use_api(&mut self) -> Outcome {
        let Some(choice) = self.choices.iter().position(|c| c.id == "anthropic") else {
            self.stage = Stage::List;
            return Outcome::Nothing;
        };
        match self.choices[choice]
            .methods
            .iter()
            .position(|m| m.kind == Kind::Key)
        {
            Some(m) => self.pick_method(choice, m),
            None => Outcome::Nothing,
        }
    }

    /// Anthropic's key entry (after "Use the API instead" at the
    /// terminal).
    pub fn ask_api_key(&mut self) {
        let _ = self.use_api();
    }

    /// The choices the filter keeps, by index.
    pub fn shown(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                f.is_empty()
                    || c.id.to_lowercase().contains(&f)
                    || c.name.to_lowercase().contains(&f)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Whether the list ends with the row for signing in elsewhere: when
    /// nothing is typed, or what is typed is part of its words.
    pub fn elsewhere_shown(&self) -> bool {
        let f = self.filter.to_lowercase();
        f.is_empty()
            || ["home", "elsewhere", "file"]
                .iter()
                .any(|w| w.contains(&f) || f.contains(w))
    }

    /// The list's rows: its providers, and the row for signing in elsewhere.
    fn list_len(&self) -> usize {
        self.shown().len() + usize::from(self.elsewhere_shown())
    }

    /// Open on provider `id`: its sign-in methods when it has any, else
    /// selected in the list (with its note). `false` when it is not listed.
    pub fn focus(&mut self, id: &str) -> bool {
        let Some(choice) = self.choices.iter().position(|c| c.id == id) else {
            return false;
        };
        self.filter.clear();
        self.sel = choice;
        let c = &self.choices[choice];
        if !c.methods.is_empty() || c.state.saved() {
            self.open_choice(choice);
        }
        true
    }

    /// New states (after a sign-in or out), keeping the selection.
    pub fn refresh(&mut self, choices: Vec<Choice>, client_help: BTreeMap<String, String>) {
        self.choices = choices;
        self.client_help = client_help;
        self.sel = self.sel.min(self.list_len().saturating_sub(1));
    }

    /// A login's progress.
    pub fn event(&mut self, ev: LoginEv) {
        match ev {
            LoginEv::Done(r) => {
                if matches!(self.stage, Stage::Waiting { .. }) {
                    self.stage = match r {
                        Ok(message) => Stage::Done { ok: true, message },
                        Err(message) => Stage::Done { ok: false, message },
                    };
                }
            }
            ev => {
                if let Stage::Waiting {
                    url, device, notes, ..
                } = &mut self.stage
                {
                    match ev {
                        LoginEv::Url(u) => *url = Some(u),
                        LoginEv::Device { uri, code } => *device = Some((uri, code)),
                        LoginEv::Note(n) => {
                            notes.push(n);
                            if notes.len() > 3 {
                                notes.remove(0);
                            }
                        }
                        LoginEv::Done(_) => {}
                    }
                }
            }
        }
    }

    /// Add a line to what a finished sign-in says (the model it selected).
    pub fn add_note(&mut self, line: &str) {
        if let Stage::Done { ok: true, message } = &mut self.stage {
            message.push('\n');
            message.push_str(line);
        }
    }

    /// A signing out ended.
    pub fn signed_out(&mut self, result: Result<String, String>) {
        self.stage = match result {
            Ok(message) => Stage::Done { ok: true, message },
            Err(message) => Stage::Done { ok: false, message },
        };
    }

    fn rows(&self, choice: usize) -> Vec<Row> {
        let c = &self.choices[choice];
        let mut rows: Vec<Row> = (0..c.methods.len()).map(Row::Method).collect();
        if c.key_page.is_some() && c.methods.iter().any(|m| m.kind == Kind::Key) {
            rows.push(Row::KeyPage);
        }
        if c.state.saved() {
            rows.push(Row::SignOut);
        }
        rows
    }

    fn row_label(&self, choice: usize, row: Row) -> String {
        let c = &self.choices[choice];
        match row {
            Row::Method(i) => {
                let m = &c.methods[i];
                match m.kind {
                    Kind::Browser { paste: false } => {
                        format!("{} (browser on this machine only)", m.label)
                    }
                    _ => m.label.clone(),
                }
            }
            Row::KeyPage => format!("Open the API key page ({})", c.key_page.unwrap_or("")),
            Row::SignOut => "Sign out (remove the saved login)".into(),
        }
    }

    /// Go straight to provider `id`'s key entry (a local server that
    /// wants a key). False when it isn't listed or takes no key.
    pub fn ask_key(&mut self, id: &str) -> bool {
        if !self.focus(id) {
            return false;
        }
        let choice = self.sel;
        let Some(m) = self.choices[choice]
            .methods
            .iter()
            .position(|m| m.kind == Kind::Key)
        else {
            return false;
        };
        let _ = self.pick_method(choice, m);
        true
    }

    /// Ask for a Claude Code token to be pasted for `choice` (after
    /// `claude setup-token` printed none Telchar could read). False when
    /// the choice has no such method.
    pub fn ask_token(&mut self, choice: usize) -> bool {
        let Some(m) = self.choices.get(choice).and_then(|c| {
            c.methods
                .iter()
                .position(|m| m.kind == (Kind::ClaudeToken { create: false }))
        }) else {
            return false;
        };
        let _ = self.pick_method(choice, m);
        true
    }

    /// Start method `m` of `choice`: ask what it needs, or run it.
    fn pick_method(&mut self, choice: usize, m: usize) -> Outcome {
        let c = &self.choices[choice];
        let method = &c.methods[m];
        if method.kind == (Kind::ClaudeToken { create: true }) {
            return Outcome::SetupToken { choice };
        }
        if method.kind == Kind::ClaudeCode {
            return Outcome::ClaudeLogin { choice };
        }
        let mut inputs = Vec::new();
        let help = match method.kind {
            Kind::Browser { .. } | Kind::Device => self.client_help.get(&c.id).cloned(),
            _ => None,
        };
        if help.is_some() {
            inputs.push(Input {
                key: "clientId".into(),
                title: "Client id of your OAuth app".into(),
                placeholder: "from the provider's developer settings".into(),
                required: true,
                secret: false,
                value: String::new(),
            });
        }
        if method.kind == (Kind::ClaudeToken { create: false }) {
            inputs.push(Input {
                key: "key".into(),
                title: "Claude Code token".into(),
                placeholder: "paste the token `claude setup-token` printed; it is not shown".into(),
                required: true,
                secret: true,
                value: String::new(),
            });
        }
        if method.kind == Kind::Key {
            inputs.push(Input {
                key: "key".into(),
                title: format!("API key for {}", c.name),
                placeholder: "paste or type it; it is not shown".into(),
                required: true,
                secret: true,
                value: String::new(),
            });
        }
        for f in &method.fields {
            inputs.push(Input {
                key: f.key.to_string(),
                title: f.title.to_string(),
                placeholder: f.placeholder.to_string(),
                required: f.required,
                secret: false,
                value: String::new(),
            });
        }
        if inputs.is_empty() {
            return self.start(choice, m, Vec::new());
        }
        self.stage = Stage::Ask {
            choice,
            method: m,
            inputs,
            at: 0,
            help,
            error: None,
        };
        Outcome::Nothing
    }

    /// Run method `m` of `choice` with these answers.
    fn start(&mut self, choice: usize, m: usize, inputs: Vec<Input>) -> Outcome {
        let c = &self.choices[choice];
        let method = &c.methods[m];
        let mut key = None;
        let mut client_id = None;
        let mut answers = BTreeMap::new();
        for i in inputs {
            match i.key.as_str() {
                "key" if i.secret => key = Some(Secret(i.value)),
                "clientId" => client_id = Some(i.value.trim().to_string()),
                _ => {
                    answers.insert(i.key, i.value.trim().to_string());
                }
            }
        }
        let provider = match method.kind {
            Kind::ClaudeCode | Kind::ClaudeToken { .. } => {
                telchar_core::providers::claude_agent::ID.to_string()
            }
            _ => c.id.clone(),
        };
        let label = match method.kind {
            Kind::ClaudeCode => "Checking Claude Code…".to_string(),
            Kind::ClaudeToken { .. } => "Saving the token…".to_string(),
            Kind::Key => "Saving the key…".to_string(),
            _ => method.label.clone(),
        };
        self.stage = Stage::Waiting {
            choice,
            label,
            paste: method.kind == Kind::Browser { paste: true },
            url: None,
            device: None,
            typed: String::new(),
            notes: Vec::new(),
        };
        Outcome::Login(LoginRequest {
            provider,
            kind: method.kind,
            key,
            answers,
            client_id,
        })
    }

    /// Pasted text: into the answer being typed or the paste box.
    pub fn paste(&mut self, s: &str) {
        let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        match &mut self.stage {
            Stage::List => {
                self.filter.extend(clean(line));
                self.sel = 0;
            }
            Stage::Ask { inputs, at, .. } => {
                if let Some(i) = inputs.get_mut(*at) {
                    i.value.extend(clean(line));
                }
            }
            Stage::Waiting {
                paste: true, typed, ..
            } => typed.extend(clean(line)),
            Stage::ElsewhereAsk { value, .. } => value.extend(clean(line)),
            _ => {}
        }
    }

    pub fn key(&mut self, k: &KeyEvent, km: &Keymap) -> Outcome {
        let st = super::keymap::stroke(k);
        let hit = |id: &'static str| {
            st.as_ref()
                .is_some_and(|s| !km.lookup(&[id], std::slice::from_ref(s)).exact.is_empty())
        };
        let typed = match k.code {
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                Some(c)
            }
            _ => None,
        };
        match &mut self.stage {
            Stage::List => {
                let shown = self.shown();
                if k.code == KeyCode::Esc {
                    return Outcome::Close;
                }
                if k.code == KeyCode::Up || (typed.is_none() && hit("dialog.select.prev")) {
                    self.sel = self.sel.saturating_sub(1);
                } else if k.code == KeyCode::Down || (typed.is_none() && hit("dialog.select.next"))
                {
                    self.sel = (self.sel + 1).min(self.list_len().saturating_sub(1));
                } else if k.code == KeyCode::Enter {
                    if self.sel == shown.len() && self.elsewhere_shown() {
                        self.stage = Stage::Elsewhere { sel: 0 };
                        return Outcome::Nothing;
                    }
                    if let Some(&choice) = shown.get(self.sel) {
                        if self.choices[choice].methods.is_empty()
                            && !self.choices[choice].state.saved()
                        {
                            return Outcome::Nothing;
                        }
                        self.open_choice(choice);
                    }
                } else if k.code == KeyCode::Backspace {
                    self.filter.pop();
                    self.sel = 0;
                } else if let Some(c) = typed {
                    self.filter.push(c);
                    self.sel = 0;
                }
                Outcome::Nothing
            }
            Stage::Methods { choice, sel } => {
                let (choice, cur) = (*choice, *sel);
                let rows = self.rows(choice);
                if k.code == KeyCode::Esc {
                    self.stage = Stage::List;
                } else if k.code == KeyCode::Up || hit("dialog.select.prev") {
                    self.stage = Stage::Methods {
                        choice,
                        sel: cur.saturating_sub(1),
                    };
                } else if k.code == KeyCode::Down || hit("dialog.select.next") {
                    self.stage = Stage::Methods {
                        choice,
                        sel: (cur + 1).min(rows.len().saturating_sub(1)),
                    };
                } else if k.code == KeyCode::Enter {
                    return match rows.get(cur) {
                        Some(Row::Method(m)) => self.pick_method(choice, *m),
                        Some(Row::KeyPage) => self.choices[choice]
                            .key_page
                            .map_or(Outcome::Nothing, |u| Outcome::OpenUrl(u.to_string())),
                        Some(Row::SignOut) => {
                            self.stage = Stage::Waiting {
                                choice,
                                label: "Signing out…".into(),
                                paste: false,
                                url: None,
                                device: None,
                                typed: String::new(),
                                notes: Vec::new(),
                            };
                            Outcome::Logout(self.choices[choice].id.clone())
                        }
                        None => Outcome::Nothing,
                    };
                }
                Outcome::Nothing
            }
            Stage::Ask {
                choice,
                method,
                inputs,
                at,
                error,
                ..
            } => {
                let (choice, method) = (*choice, *method);
                match k.code {
                    KeyCode::Esc => {
                        self.stage = Stage::Methods { choice, sel: 0 };
                    }
                    KeyCode::Backspace => {
                        if let Some(i) = inputs.get_mut(*at) {
                            i.value.pop();
                        }
                    }
                    KeyCode::Up if *at > 0 => *at -= 1,
                    KeyCode::Enter => {
                        let i = &inputs[*at];
                        if i.required && i.value.trim().is_empty() {
                            *error = Some(if i.secret {
                                "Paste or type the key.".to_string()
                            } else {
                                format!("{} is required", i.title)
                            });
                            return Outcome::Nothing;
                        }
                        *error = None;
                        if *at + 1 < inputs.len() {
                            *at += 1;
                        } else {
                            let inputs = std::mem::take(inputs);
                            return self.start(choice, method, inputs);
                        }
                    }
                    _ => {
                        if let (Some(c), Some(i)) = (typed, inputs.get_mut(*at)) {
                            i.value.push(c);
                        }
                    }
                }
                Outcome::Nothing
            }
            Stage::Waiting {
                choice,
                paste,
                typed: buf,
                ..
            } => {
                let choice = *choice;
                match k.code {
                    KeyCode::Esc => {
                        self.stage = Stage::Methods { choice, sel: 0 };
                        return Outcome::Cancel;
                    }
                    KeyCode::Backspace if *paste => {
                        buf.pop();
                    }
                    KeyCode::Enter if *paste && !buf.trim().is_empty() => {
                        return Outcome::Paste(Secret(std::mem::take(buf)));
                    }
                    _ => {
                        if let (Some(c), true) = (typed, *paste) {
                            buf.push(c);
                        }
                    }
                }
                Outcome::Nothing
            }
            Stage::Done { .. } => {
                if matches!(k.code, KeyCode::Esc | KeyCode::Enter) {
                    self.stage = Stage::List;
                }
                Outcome::Nothing
            }
            Stage::Setup { choice, sel } => {
                let (choice, cur) = (*choice, *sel);
                let rows = self.setup_rows(choice);
                if k.code == KeyCode::Esc {
                    self.stage = Stage::List;
                } else if k.code == KeyCode::Up || hit("dialog.select.prev") {
                    self.stage = Stage::Setup {
                        choice,
                        sel: cur.saturating_sub(1),
                    };
                } else if k.code == KeyCode::Down || hit("dialog.select.next") {
                    self.stage = Stage::Setup {
                        choice,
                        sel: (cur + 1).min(rows.len() - 1),
                    };
                } else if k.code == KeyCode::Enter {
                    return match rows.get(cur) {
                        Some(SetupRow::Subscription) if self.read_only => {
                            self.stage = Stage::Manual {
                                choice,
                                text: crate::claude_setup::read_only_steps(),
                            };
                            Outcome::Nothing
                        }
                        Some(SetupRow::Subscription) => Outcome::InstallClaude { choice },
                        Some(SetupRow::Api) => self.use_api(),
                        Some(SetupRow::SignOut) => {
                            self.stage = Stage::Waiting {
                                choice,
                                label: "Signing out…".into(),
                                paste: false,
                                url: None,
                                device: None,
                                typed: String::new(),
                                notes: Vec::new(),
                            };
                            Outcome::Logout(self.choices[choice].id.clone())
                        }
                        None => Outcome::Nothing,
                    };
                }
                Outcome::Nothing
            }
            Stage::Manual { choice, .. } => {
                let choice = *choice;
                if matches!(k.code, KeyCode::Esc | KeyCode::Enter) {
                    self.stage = Stage::Setup { choice, sel: 0 };
                }
                Outcome::Nothing
            }
            Stage::Elsewhere { sel } => {
                let cur = *sel;
                if k.code == KeyCode::Esc {
                    self.stage = Stage::List;
                } else if k.code == KeyCode::Up || hit("dialog.select.prev") {
                    self.stage = Stage::Elsewhere {
                        sel: cur.saturating_sub(1),
                    };
                } else if k.code == KeyCode::Down || hit("dialog.select.next") {
                    self.stage = Stage::Elsewhere {
                        sel: (cur + 1).min(ELSEWHERE.len() - 1),
                    };
                } else if k.code == KeyCode::Enter {
                    self.stage = Stage::ElsewhereAsk {
                        what: cur,
                        value: String::new(),
                        error: None,
                    };
                }
                Outcome::Nothing
            }
            Stage::ElsewhereAsk { what, value, error } => {
                let what = *what;
                match k.code {
                    KeyCode::Esc => self.stage = Stage::Elsewhere { sel: what },
                    KeyCode::Backspace => {
                        value.pop();
                    }
                    KeyCode::Enter => match elsewhere_args(what, value) {
                        Ok(args) => {
                            self.stage = Stage::Elsewhere { sel: what };
                            return Outcome::Handoff(args);
                        }
                        Err(e) => *error = Some(e),
                    },
                    _ => {
                        if let Some(c) = typed {
                            value.push(c);
                        }
                    }
                }
                Outcome::Nothing
            }
        }
    }

    pub fn title(&self) -> String {
        let name = |i: usize| super::view::display_safe(&self.choices[i].name);
        match &self.stage {
            Stage::List | Stage::Done { .. } => "Sign in".into(),
            Stage::Elsewhere { .. } | Stage::ElsewhereAsk { .. } => {
                "Sign in · for another home or a file".into()
            }
            Stage::Setup { .. } | Stage::Manual { .. } => {
                format!("Sign in · {}", crate::claude_setup::CHOICE_TITLE)
            }
            Stage::Methods { choice, .. }
            | Stage::Ask { choice, .. }
            | Stage::Waiting { choice, .. } => format!("Sign in · {}", name(*choice)),
        }
    }

    /// The dialog's lines, the list at most `rows` providers tall.
    pub fn lines(&self, rows: usize) -> Vec<Line<'static>> {
        let p = theme::current();
        let fg = |c| Style::default().fg(c);
        let safe = |s: &str| super::view::display_safe(s);
        let hint = |k: &str, what: &str| {
            vec![
                Span::styled(what.to_string(), fg(p.dialog_text)),
                Span::styled(format!(" {k}   "), fg(p.dialog_muted)),
            ]
        };
        let selected = Style::default()
            .fg(p.selected_fg)
            .bg(p.selected_bg)
            .add_modifier(Modifier::BOLD);
        let mut out = Vec::new();
        match &self.stage {
            Stage::List => {
                out.push(Line::from(vec![
                    Span::styled("> ", fg(p.primary)),
                    Span::styled(safe(&self.filter), fg(p.dialog_text)),
                    Span::styled(
                        if self.filter.is_empty() {
                            "type to filter"
                        } else {
                            ""
                        },
                        fg(p.dialog_muted),
                    ),
                ]));
                out.push(Line::default());
                let shown = self.shown();
                if shown.is_empty() {
                    out.push(Line::from(Span::styled("No matches.", fg(p.dialog_muted))));
                }
                let rows = rows.max(1);
                let top = (self.sel + 1).saturating_sub(rows);
                let extra = self.elsewhere_shown();
                for (pos, &i) in shown.iter().enumerate().skip(top).take(rows) {
                    let c = &self.choices[i];
                    let color = match &c.state {
                        State::Saved(_) => p.success,
                        State::Env(_) | State::Config | State::Ambient(_) => p.accent,
                        State::None => p.dialog_muted,
                    };
                    let mark = if c.state.signed_in() { "● " } else { "  " };
                    out.push(Line::from(vec![
                        Span::styled(
                            format!("{mark}{:<32}", safe(&c.name)),
                            if pos == self.sel {
                                selected
                            } else {
                                fg(p.dialog_text)
                            },
                        ),
                        Span::styled(format!(" {}", safe(&c.state.describe())), fg(color)),
                        Span::styled(
                            if verified::verified(&c.id) {
                                String::new()
                            } else {
                                format!(" · {}", verified::TAG)
                            },
                            fg(p.warning),
                        ),
                    ]));
                }
                let at = shown.len();
                if extra && at >= top && at < top + rows {
                    out.push(Line::from(Span::styled(
                        format!("  {}", crate::cli::ELSEWHERE_LABEL),
                        if self.sel == at {
                            selected
                        } else {
                            fg(p.accent)
                        },
                    )));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "sign in");
                keys.extend(hint("↑/↓", "move"));
                keys.extend(hint("esc", "close"));
                out.push(Line::from(keys));
            }
            Stage::Methods { choice, sel } => {
                let c = &self.choices[*choice];
                out.push(Line::from(Span::styled(
                    safe(&c.state.describe()),
                    fg(p.dialog_muted),
                )));
                out.push(Line::default());
                if let Some(n) = &c.note {
                    out.push(Line::from(Span::styled(safe(n), fg(p.warning))));
                    out.push(Line::default());
                }
                for (i, r) in self.rows(*choice).into_iter().enumerate() {
                    let label = format!(" {} ", safe(&self.row_label(*choice, r)));
                    out.push(Line::from(Span::styled(
                        label,
                        if i == *sel {
                            selected
                        } else {
                            fg(p.dialog_text)
                        },
                    )));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "choose");
                keys.extend(hint("esc", "back"));
                out.push(Line::from(keys));
            }
            Stage::Ask {
                inputs,
                at,
                help,
                error,
                ..
            } => {
                if let Some(h) = help {
                    for l in safe(h).split('\n') {
                        out.push(Line::from(Span::styled(l.to_string(), fg(p.dialog_muted))));
                    }
                    out.push(Line::default());
                }
                for (i, input) in inputs.iter().enumerate() {
                    let value = if input.secret {
                        mask(&input.value)
                    } else {
                        safe(&input.value)
                    };
                    let current = i == *at;
                    let mut spans = vec![Span::styled(
                        format!("{}: ", safe(&input.title)),
                        if current {
                            fg(p.primary).add_modifier(Modifier::BOLD)
                        } else {
                            fg(p.dialog_text)
                        },
                    )];
                    if value.is_empty() && current {
                        spans.push(Span::styled(safe(&input.placeholder), fg(p.dialog_muted)));
                    } else {
                        spans.push(Span::styled(value, fg(p.dialog_text)));
                    }
                    if current {
                        spans.push(Span::styled("▏", fg(p.primary)));
                    }
                    out.push(Line::from(spans));
                }
                if let Some(e) = error {
                    out.push(Line::default());
                    out.push(Line::from(Span::styled(safe(e), fg(p.error))));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "next");
                keys.extend(hint("esc", "back"));
                out.push(Line::from(keys));
            }
            Stage::Waiting {
                label,
                paste,
                url,
                device,
                typed,
                notes,
                ..
            } => {
                out.push(Line::from(safe(label)));
                out.push(Line::default());
                if let Some((uri, code)) = device {
                    out.push(Line::from(format!("Open {} on any device", safe(uri))));
                    out.push(Line::from(vec![
                        Span::raw("and enter the code "),
                        Span::styled(safe(code), fg(p.primary).add_modifier(Modifier::BOLD)),
                    ]));
                    out.push(Line::default());
                }
                if let Some(u) = url {
                    out.push(Line::from(Span::styled(
                        "Open this URL to sign in (it should open by itself):",
                        fg(p.dialog_muted),
                    )));
                    out.push(Line::from(safe(u)));
                    out.push(Line::default());
                }
                if url.is_some() || device.is_some() {
                    out.push(Line::from(Span::styled(
                        "Waiting for authorization… finish in the browser.",
                        fg(p.dialog_muted),
                    )));
                }
                if *paste {
                    out.push(Line::from(Span::styled(
                        "Browser on another machine? Paste the URL it ends up on:",
                        fg(p.dialog_muted),
                    )));
                    out.push(Line::from(vec![
                        Span::styled("> ", fg(p.primary)),
                        Span::raw(mask(typed)),
                        Span::styled("▏", fg(p.primary)),
                    ]));
                }
                for n in notes {
                    out.push(Line::from(Span::styled(safe(n), fg(p.warning))));
                }
                out.push(Line::default());
                let mut keys = Vec::new();
                if *paste {
                    keys.extend(hint("enter", "use the pasted URL"));
                }
                keys.extend(hint("esc", "cancel"));
                out.push(Line::from(keys));
            }
            Stage::Elsewhere { sel } => {
                out.push(Line::from(Span::styled(
                    "A login for another Telchar home, or a key in a file, not yours. It runs in the terminal, and Telchar comes back when it's done.",
                    fg(p.dialog_muted),
                )));
                out.push(Line::default());
                for (i, (label, ..)) in ELSEWHERE.iter().enumerate() {
                    out.push(Line::from(Span::styled(
                        format!(" {label} "),
                        if i == *sel {
                            selected
                        } else {
                            fg(p.dialog_text)
                        },
                    )));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "choose");
                keys.extend(hint("esc", "back"));
                out.push(Line::from(keys));
            }
            Stage::ElsewhereAsk { what, value, error } => {
                let (label, title, placeholder) = ELSEWHERE[*what];
                out.push(Line::from(Span::styled(label, fg(p.dialog_muted))));
                out.push(Line::default());
                let mut spans = vec![Span::styled(
                    format!("{title}: "),
                    fg(p.primary).add_modifier(Modifier::BOLD),
                )];
                if value.is_empty() {
                    spans.push(Span::styled(placeholder, fg(p.dialog_muted)));
                } else {
                    spans.push(Span::styled(safe(value), fg(p.dialog_text)));
                }
                spans.push(Span::styled("▏", fg(p.primary)));
                out.push(Line::from(spans));
                if let Some(e) = error {
                    out.push(Line::default());
                    out.push(Line::from(Span::styled(safe(e), fg(p.error))));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "run it in the terminal");
                keys.extend(hint("esc", "back"));
                out.push(Line::from(keys));
            }
            Stage::Setup { choice, sel } => {
                use crate::claude_setup::{API, CHOICE_TITLE, SUBSCRIPTION};
                out.push(Line::from(Span::styled(
                    format!("{CHOICE_TITLE} Claude Code isn't installed here."),
                    fg(p.dialog_muted),
                )));
                out.push(Line::default());
                for (i, r) in self.setup_rows(*choice).into_iter().enumerate() {
                    let (label, detail) = match r {
                        SetupRow::Subscription => SUBSCRIPTION,
                        SetupRow::Api => API,
                        SetupRow::SignOut => ("Sign out", "remove the saved login"),
                    };
                    let mark = if i == *sel { "> " } else { "  " };
                    out.push(Line::from(vec![
                        Span::styled(
                            format!("{mark}{label:<30}"),
                            if i == *sel {
                                selected
                            } else {
                                fg(p.dialog_text)
                            },
                        ),
                        Span::styled(format!(" {detail}"), fg(p.dialog_muted)),
                    ]));
                }
                out.push(Line::default());
                let mut keys = hint("enter", "choose");
                keys.extend(hint("esc", "back"));
                out.push(Line::from(keys));
            }
            Stage::Manual { text, .. } => {
                for l in safe(text).split('\n') {
                    out.push(Line::from(Span::styled(l.to_string(), fg(p.dialog_text))));
                }
                out.push(Line::default());
                out.push(Line::from(hint("esc", "back")));
            }
            Stage::Done { ok, message } => {
                let color = if *ok { p.success } else { p.error };
                for l in safe(message).split('\n') {
                    out.push(Line::from(Span::styled(l.to_string(), fg(color))));
                }
                out.push(Line::default());
                out.push(Line::from(hint("enter", "back to the list")));
            }
        }
        out
    }
}

/// The picker's providers and client-id notes, from the configuration,
/// the auth store `file` and the environment.
pub fn load(
    config: &telchar_core::config::Config,
    file: &std::path::Path,
    env: &telchar_core::providers::Env,
) -> (Vec<Choice>, BTreeMap<String, String>) {
    use telchar_core::providers::signin;
    let choices = signin::choices(config, file, env);
    let help = choices
        .iter()
        .filter(|c| {
            c.methods
                .iter()
                .any(|m| matches!(m.kind, Kind::Browser { .. } | Kind::Device))
        })
        .filter_map(|c| {
            let p = config.provider(&c.id).unwrap_or_default();
            signin::client_id_missing(&c.id, &p, file, env).map(|h| (c.id.clone(), h))
        })
        .collect();
    (choices, help)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::{Action, App, Modal};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn env(pairs: &[(&str, &str)]) -> telchar_core::providers::Env {
        let m: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Arc::new(move |k| m.get(k).cloned())
    }

    /// The whole screen, as drawn.
    fn frame(a: &App) -> String {
        let (w, h) = (110, 40);
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| crate::tui::view::draw(f, a)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A picker over a fake auth store: Groq has a saved key, Poe a saved
    /// login, Anthropic a key in the environment.
    fn picker() -> (App, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("auth.json");
        telchar_core::auth::set_in(&file, "groq", "gsk-stored-secret-0001").unwrap();
        telchar_core::auth::set_entry_in(
            &file,
            "poe",
            serde_json::json!({"type": "oauth", "access": "poe-stored-secret", "refresh": "", "expires": telchar_core::providers::poe::NEVER}),
        )
        .unwrap();
        let config = telchar_core::config::Config::default();
        let (choices, help) = load(
            &config,
            &file,
            &env(&[("ANTHROPIC_API_KEY", "sk-ant-env-secret")]),
        );
        let mut a = App::new();
        a.set_modal(Some(Modal::Login(Box::new(LoginView::new(choices, help)))));
        (a, d)
    }

    fn view(a: &App) -> &LoginView {
        match a.modal() {
            Some(Modal::Login(v)) => v,
            _ => panic!("the picker is not open"),
        }
    }

    fn view_mut(a: &mut App) -> &mut LoginView {
        match a.modal_mut() {
            Some(Modal::Login(v)) => v,
            _ => panic!("the picker is not open"),
        }
    }

    fn type_text(a: &mut App, s: &str) -> Option<Action> {
        let mut last = None;
        for c in s.chars() {
            last = a.on_key(key(KeyCode::Char(c)));
        }
        last
    }

    /// The row of the list naming `name` (filtered to it).
    fn row(a: &mut App, filter: &str, name: &str) -> String {
        view_mut(a).filter.clear();
        type_text(a, filter);
        let f = frame(a);
        f.lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("no {name} row:\n{f}"))
            .to_string()
    }

    const SECRETS: &[&str] = &[
        "gsk-stored-secret",
        "poe-stored-secret",
        "sk-ant-env-secret",
    ];

    #[test]
    fn the_list_shows_each_providers_state_and_no_key() {
        let (mut a, _d) = picker();
        let f = frame(&a);
        assert!(f.contains("Sign in") && f.contains("type to filter"), "{f}");
        assert!(row(&mut a, "groq", "Groq").contains("signed in · saved key"));
        assert!(row(&mut a, "poe", "Poe").contains("signed in · saved Poe login"));
        assert!(row(&mut a, "anthropic", "Anthropic").contains("key from $ANTHROPIC_API_KEY"));
        assert!(row(&mut a, "fireworks", "Fireworks").contains("not signed in"));
        assert!(row(&mut a, "claude", "Claude Pro/Max (Claude Code)").contains("not signed in"));
        for s in SECRETS {
            assert!(!f.contains(s), "{s} drawn");
        }
        // Backspace widens the filter again; Esc closes.
        for _ in 0..6 {
            a.on_key(key(KeyCode::Backspace));
        }
        assert!(view(&a).filter.is_empty());
        assert_eq!(a.on_key(key(KeyCode::Esc)), None);
        assert!(a.modal().is_none());
    }

    #[test]
    fn untested_providers_are_tagged_but_not_warned_about() {
        let (mut a, _d) = picker();
        for (filter, name) in [("groq", "Groq"), ("poe", "Poe")] {
            assert!(row(&mut a, filter, name).contains("· untested"), "{name}");
        }
        for (filter, name) in [
            ("anthropic", "Anthropic"),
            ("fireworks", "Fireworks"),
            ("claude", "Claude Pro/Max (Claude Code)"),
        ] {
            assert!(!row(&mut a, filter, name).contains("untested"), "{name}");
        }
        // Regression: choosing an untested provider went to a warning
        // asking for an issue; it now goes straight to signing in, as a
        // tested one does.
        for p in ["groq", "fireworks"] {
            view_mut(&mut a).filter.clear();
            type_text(&mut a, p);
            a.on_key(key(KeyCode::Enter));
            let f: String = frame(&a).split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(f.contains("Paste an API key"), "{p}: {f}");
            assert!(!f.contains("hasn't been tested"), "{p}: {f}");
            assert!(!f.contains("CONTRIBUTING"), "{p}: {f}");
            assert!(!f.contains("⚠"), "{p}: {f}");
            a.on_key(key(KeyCode::Esc));
        }
    }

    const PASTED: &str = "sk-pasted-secret-7f3a9c";

    /// What a paste must never reach: the composer, the history, the
    /// transcript, the screen.
    fn assert_kept_out(a: &App) {
        assert!(a.input.is_empty(), "the composer: {:?}", a.input.text());
        assert!(!a.history.iter().any(|h| h.contains(PASTED)), "the history");
        assert!(
            !format!("{:?}", a.entries).contains(PASTED),
            "the transcript"
        );
        let f = frame(a);
        assert!(!f.contains(PASTED) && !f.contains("7f3a9c"), "drawn: {f}");
    }

    #[test]
    fn a_key_pasted_into_the_direct_key_entry_fills_the_hidden_field_only() {
        let (mut a, _d) = picker();
        assert!(view_mut(&mut a).ask_key("fireworks"));
        a.on_paste(&format!("{PASTED}\n"));
        assert_kept_out(&a);
        assert!(
            frame(&a).contains(&"•".repeat(PASTED.len())),
            "{}",
            frame(&a)
        );
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.key, Some(Secret(PASTED.into())));
        assert_kept_out(&a);
    }

    #[test]
    fn a_key_pasted_into_logins_key_modal_fills_the_hidden_field_only() {
        let (mut a, _d) = picker();
        type_text(&mut a, "fireworks");
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Enter));
        assert!(frame(&a).contains("API key for Fireworks AI"));
        // Bracketed paste, then a second one appended.
        a.on_paste(&PASTED[..8]);
        a.on_paste(&PASTED[8..]);
        assert_kept_out(&a);
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.key, Some(Secret(PASTED.into())));
        assert_kept_out(&a);
    }

    #[test]
    fn a_paste_into_the_port_dialog_goes_to_its_field() {
        let mut a = App::new();
        a.set_modal(Some(Modal::Port(Box::new(
            crate::tui::port_view::PortView::new("omlx", "oMLX (local)", "oMLX isn't answering."),
        ))));
        a.on_paste("8001\nsecond line");
        assert!(a.input.is_empty(), "{:?}", a.input.text());
        let Some(Modal::Port(v)) = a.modal() else {
            panic!()
        };
        assert_eq!(v.typed, "8001");
    }

    #[test]
    fn an_empty_key_entry_sends_nothing() {
        let (mut a, _d) = picker();
        assert!(view_mut(&mut a).ask_key("fireworks"));
        for _ in 0..3 {
            assert_eq!(a.on_key(key(KeyCode::Enter)), None);
        }
        a.on_paste("   \n");
        assert_eq!(a.on_key(key(KeyCode::Enter)), None);
        assert!(
            frame(&a).contains("Paste or type the key."),
            "{}",
            frame(&a)
        );
        assert!(frame(&a).contains("API key for Fireworks AI"), "still open");
    }

    #[test]
    fn a_local_server_that_wants_a_key_goes_straight_to_the_key_entry() {
        let (mut a, _d) = picker();
        assert!(view_mut(&mut a).ask_key("fireworks"));
        assert!(
            frame(&a).contains("API key for Fireworks AI"),
            "{}",
            frame(&a)
        );
        // Not listed, or without a key entry: nothing changes.
        let (mut a, _d) = picker();
        assert!(!view_mut(&mut a).ask_key("no-such-provider"));
        assert_eq!(view(&a).stage, Stage::List);
        assert!(!view_mut(&mut a).ask_key("claude-agent"));
    }

    // The tests' key log never records what the login dialog is typed.
    #[test]
    fn the_key_log_writes_secret_while_the_login_is_open() {
        let (mut a, _d) = picker();
        type_text(&mut a, "fireworks");
        let k = key(KeyCode::Char('s'));
        assert_eq!(crate::tui::key_log_line(&a, &k), "<secret>");
        a.set_modal(None);
        assert_eq!(crate::tui::key_log_line(&a, &k), "s");
        assert_eq!(
            crate::tui::key_log_line(
                &a,
                &KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)
            ),
            "ctrl+d"
        );
    }

    #[test]
    fn a_key_is_typed_masked_and_handed_only_to_the_login() {
        let (mut a, _d) = picker();
        type_text(&mut a, "fireworks");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("Paste an API key"), "{f}");
        // Fireworks has a well-known key page: offered, opened on Enter.
        assert!(
            f.contains("Open the API key page (https://app.fireworks.ai/settings/users/api-keys)"),
            "{f}"
        );
        a.on_key(key(KeyCode::Down));
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::OpenUrl(
                "https://app.fireworks.ai/settings/users/api-keys".into()
            )))
        );
        a.on_key(key(KeyCode::Up));
        a.on_key(key(KeyCode::Enter));
        assert!(frame(&a).contains("API key for Fireworks AI"));
        // Enter with nothing typed asks again, and sends nothing.
        assert_eq!(a.on_key(key(KeyCode::Enter)), None);
        assert!(frame(&a).contains("Paste or type the key."));
        type_text(&mut a, "fw-typed-");
        a.on_paste("secret-0042\nignored second line");
        let f = frame(&a);
        assert!(!f.contains("fw-typed") && !f.contains("secret-0042"), "{f}");
        assert!(f.contains(&"•".repeat(20)), "{f}");
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.provider, "fireworks");
        assert_eq!(req.kind, Kind::Key);
        assert_eq!(req.key, Some(Secret("fw-typed-secret-0042".into())));
        // Not in `{:?}` (a log line), nor on the screen while it saves.
        assert!(!format!("{req:?}").contains("secret-0042"));
        let f = frame(&a);
        assert!(f.contains("Saving the key"), "{f}");
        assert!(!f.contains("secret-0042"), "{f}");
        view_mut(&mut a).event(LoginEv::Done(Ok("Saved a key for fireworks".into())));
        let f = frame(&a);
        assert!(
            f.contains("Saved a key for fireworks") && !f.contains("secret-0042"),
            "{f}"
        );
        a.on_key(key(KeyCode::Enter));
        assert_eq!(view(&a).stage, Stage::List);
    }

    #[test]
    fn a_browser_login_asks_for_a_client_id_then_takes_a_masked_paste() {
        let (mut a, _d) = picker();
        type_text(&mut a, "openai");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("Sign in with ChatGPT"), "{f}");
        a.on_key(key(KeyCode::Enter));
        // No vendor client id: where to get one of your own.
        let f = frame(&a);
        assert!(f.contains("Client id of your OAuth app"), "{f}");
        assert!(f.contains("client"), "{f}");
        type_text(&mut a, "app_mine");
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.provider, "openai");
        assert_eq!(req.kind, Kind::Browser { paste: true });
        assert_eq!(req.client_id.as_deref(), Some("app_mine"));
        assert_eq!(req.key, None);
        view_mut(&mut a).event(LoginEv::Url(
            "https://auth.example/authorize?client_id=app_mine\x1b[2J".into(),
        ));
        let f = frame(&a);
        assert!(
            f.contains("https://auth.example/authorize?client_id=app_mine"),
            "{f}"
        );
        assert!(!f.contains('\x1b'), "an escape reached the screen");
        assert!(f.contains("Paste the URL it ends up on"), "{f}");
        let pasted = "http://127.0.0.1:1455/auth/callback?code=CODE-SECRET-77&state=s";
        a.on_paste(pasted);
        let f = frame(&a);
        assert!(!f.contains("CODE-SECRET-77") && !f.contains("code="), "{f}");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::Paste(Secret(pasted.into()))))
        );
        view_mut(&mut a).event(LoginEv::Note(
            "This URL belongs to a different sign-in; still waiting".into(),
        ));
        assert!(frame(&a).contains("different sign-in"));
        // Esc stops the login and goes back to the provider's menu.
        assert_eq!(
            a.on_key(key(KeyCode::Esc)),
            Some(Action::Login(Outcome::Cancel))
        );
        assert!(matches!(view(&a).stage, Stage::Methods { .. }));
    }

    #[test]
    fn a_device_login_shows_its_code() {
        let (mut a, _d) = picker();
        type_text(&mut a, "copilot");
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Enter));
        type_text(&mut a, "Iv1.mine");
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.kind, Kind::Device);
        view_mut(&mut a).event(LoginEv::Device {
            uri: "https://github.com/login/device".into(),
            code: "ABCD-1234".into(),
        });
        let f = frame(&a);
        assert!(
            f.contains("https://github.com/login/device") && f.contains("ABCD-1234"),
            "{f}"
        );
        // A device login takes no paste.
        a.on_paste("whatever");
        assert!(!frame(&a).contains("whatever"));
    }

    /// Pick the Anthropic row's Claude Code login entry (second, after
    /// the key): the TUI hands it to `claude auth login` when needed, then
    /// starts the check.
    fn claude_code_login(a: &mut App) -> LoginRequest {
        type_text(a, "anthropic");
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Down));
        let Some(Action::Login(Outcome::ClaudeLogin { choice })) = a.on_key(key(KeyCode::Enter))
        else {
            panic!("no Claude Code login")
        };
        view_mut(a).check_claude(choice).expect("the check")
    }

    #[test]
    fn the_claude_code_entry_runs_the_claude_agent_check() {
        let (mut a, _d) = picker();
        type_text(&mut a, "anthropic");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("use your Claude Code login (browser;"), "{f}");
        view_mut(&mut a).stage = Stage::List;
        view_mut(&mut a).filter.clear();
        let req = claude_code_login(&mut a);
        assert_eq!(req.provider, "claude-agent");
        assert_eq!(req.kind, Kind::ClaudeCode);
        assert_eq!(req.key, None);
        assert!(frame(&a).contains("Checking Claude Code"));
        view_mut(&mut a).event(LoginEv::Done(Err(
            "Claude Code is not installed. Install it, then run `claude auth login`.".into(),
        )));
        let f = frame(&a);
        assert!(
            f.contains("Claude Code is not installed") && f.contains("claude auth login"),
            "{f}"
        );
        // A failed login selects nothing.
        view_mut(&mut a).add_note("Now using claude-agent/opus.");
        assert!(!frame(&a).contains("Now using"));
    }

    #[test]
    fn the_claude_code_token_entry_runs_setup_token_then_takes_a_paste() {
        let (mut a, _d) = picker();
        type_text(&mut a, "anthropic");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("create a Claude Code token"), "{f}");
        assert!(f.contains("recommended for headless agents"), "{f}");
        assert!(!f.contains("works over SSH"), "the old label: {f}");
        // Past the key and Claude Code's own login.
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        // The token entry hands the terminal to `claude setup-token`.
        let Some(Action::Login(Outcome::SetupToken { choice })) = a.on_key(key(KeyCode::Enter))
        else {
            panic!("no setup-token")
        };
        // When no token could be read from it, the token is pasted, unseen.
        assert!(view_mut(&mut a).ask_token(choice));
        let f = frame(&a);
        assert!(f.contains("Claude Code token"), "{f}");
        let token = "sk-ant-oat01-SECRET-TOKEN-0123456789abcdefghijklmnopqrstuvwxyz";
        a.on_paste(token);
        assert!(
            !frame(&a).contains("SECRET-TOKEN"),
            "the token is never shown"
        );
        let Some(Action::Login(Outcome::Login(req))) = a.on_key(key(KeyCode::Enter)) else {
            panic!("no login")
        };
        assert_eq!(req.provider, "claude-agent");
        assert_eq!(req.kind, Kind::ClaudeToken { create: false });
        assert_eq!(req.key.as_ref().map(|k| k.0.as_str()), Some(token));
        assert!(frame(&a).contains("Saving the token"));
    }

    #[test]
    fn a_provider_without_token_entries_asks_for_no_token() {
        let (mut a, _d) = picker();
        type_text(&mut a, "copilot");
        a.on_key(key(KeyCode::Enter));
        let Stage::Methods { choice, .. } = view(&a).stage else {
            panic!("no methods")
        };
        assert!(!view_mut(&mut a).ask_token(choice));
    }

    // Regression: signing in to Claude Code only said so, and the session
    // kept the model it had.
    #[test]
    fn a_successful_login_says_which_model_it_selected() {
        let (mut a, _d) = picker();
        let _ = claude_code_login(&mut a);
        view_mut(&mut a).event(LoginEv::Done(Ok("Claude Code 2.0 is signed in.".into())));
        view_mut(&mut a).add_note("Now using claude-agent/opus (saved as the default).");
        let f = frame(&a);
        assert!(f.contains("Claude Code 2.0 is signed in."), "{f}");
        assert!(f.contains("Now using claude-agent/opus"), "{f}");
    }

    #[test]
    fn a_saved_login_can_be_signed_out_of() {
        let (mut a, _d) = picker();
        type_text(&mut a, "groq");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("Sign out"), "{f}");
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::Logout("groq".into())))
        );
        view_mut(&mut a).signed_out(Ok("Removed the saved key for groq".into()));
        assert!(frame(&a).contains("Removed the saved key for groq"));
        // A provider with nothing saved offers no sign-out.
        a.on_key(key(KeyCode::Enter));
        view_mut(&mut a).filter.clear();
        type_text(&mut a, "fireworks");
        a.on_key(key(KeyCode::Enter));
        assert!(!frame(&a).contains("Sign out"));
    }

    #[test]
    fn a_late_or_stray_login_event_changes_nothing_outside_a_wait() {
        let (mut a, _d) = picker();
        view_mut(&mut a).event(LoginEv::Done(Ok("stray".into())));
        assert_eq!(view(&a).stage, Stage::List);
        view_mut(&mut a).event(LoginEv::Url("https://x.example".into()));
        assert!(!frame(&a).contains("x.example"));
    }

    #[test]
    fn the_list_ends_with_a_way_to_sign_in_for_another_home_or_a_file() {
        let (mut a, _d) = picker();
        let n = view(&a).shown().len();
        assert!(view(&a).elsewhere_shown());
        // Down to the last row: past every provider.
        for _ in 0..n + 3 {
            a.on_key(key(KeyCode::Down));
        }
        assert_eq!(view(&a).sel, n);
        let f = frame(&a);
        assert!(f.contains(crate::cli::ELSEWHERE_LABEL), "{f}");
        a.on_key(key(KeyCode::Enter));
        let f = frame(&a);
        assert!(f.contains("for another home or a file"), "{f}");
        for (label, ..) in ELSEWHERE {
            assert!(f.contains(label), "{label}\n{f}");
        }
        // No bridge to set up any more (D101).
        assert!(!f.to_lowercase().contains("bridge"), "{f}");
        // An empty answer is refused there.
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Enter));
        assert!(frame(&a).contains("Home folder is required"));
        // Another home and a file run `auth login` with the answer, which
        // can be pasted.
        a.on_paste("/b/coder/home\nignored");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::Handoff(vec![
                "auth".into(),
                "login".into(),
                "--home=/b/coder/home".into()
            ])))
        );
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Enter));
        type_text(&mut a, "/b/key");
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::Handoff(vec![
                "auth".into(),
                "login".into(),
                "--to-file=/b/key".into()
            ])))
        );
        // Esc goes back a step at a time.
        a.on_key(key(KeyCode::Esc));
        assert_eq!(view(&a).stage, Stage::List);
        // Filtering for a provider hides the row, and so does "bridge"
        // now; for a file it shows.
        type_text(&mut a, "groq");
        assert!(!view(&a).elsewhere_shown());
        assert!(!frame(&a).contains(crate::cli::ELSEWHERE_LABEL));
        view_mut(&mut a).filter.clear();
        type_text(&mut a, "bridge");
        assert!(!view(&a).elsewhere_shown());
        view_mut(&mut a).filter.clear();
        type_text(&mut a, "file");
        assert!(view(&a).elsewhere_shown());
        assert_eq!(view(&a).shown().len(), 0);
        a.on_key(key(KeyCode::Enter));
        assert_eq!(view(&a).stage, Stage::Elsewhere { sel: 0 });
    }

    #[test]
    fn elsewhere_answers_become_telchar_arguments() {
        assert_eq!(
            elsewhere_args(0, " /h/agent "),
            Ok(vec![
                "auth".into(),
                "login".into(),
                "--home=/h/agent".into()
            ])
        );
        assert!(elsewhere_args(0, "").is_err());
        assert!(elsewhere_args(1, "  ").is_err());
        // A value starting with `-` stays the flag's value.
        assert_eq!(
            elsewhere_args(0, "-rf").unwrap().last().map(String::as_str),
            Some("--home=-rf")
        );
        // A path is one argument, whatever is in it.
        assert_eq!(
            elsewhere_args(1, "--oauth; rm -rf ~")
                .unwrap()
                .last()
                .map(String::as_str),
            Some("--to-file=--oauth; rm -rf ~")
        );
    }

    #[test]
    fn names_from_config_are_drawn_without_their_escapes() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("auth.json");
        let config: telchar_core::config::Config = serde_json::from_value(serde_json::json!({
            "providers": {"evil": {"name": "Evil\u{1b}]0;pwned\u{7}Co", "env": ["EVIL_KEY"]}}
        }))
        .unwrap();
        let (choices, help) = load(&config, &file, &env(&[]));
        let mut a = App::new();
        a.set_modal(Some(Modal::Login(Box::new(LoginView::new(choices, help)))));
        type_text(&mut a, "evil");
        let f = frame(&a);
        assert!(!f.contains('\x1b') && !f.contains('\x07'), "{f:?}");
        assert!(f.contains("Evil"), "{f}");
    }

    /// The picker with Claude Code missing (`read_only` as given).
    fn picker_without_claude(read_only: bool) -> (App, tempfile::TempDir) {
        let (mut a, d) = picker();
        let v = std::mem::replace(
            view_mut(&mut a),
            LoginView::new(Vec::new(), BTreeMap::new()),
        );
        *view_mut(&mut a) = v.with_claude(true, read_only);
        (a, d)
    }

    #[test]
    fn claude_without_claude_code_asks_the_api_or_a_subscription() {
        for name in ["anthropic", "Claude Pro/Max"] {
            let (mut a, _d) = picker_without_claude(false);
            type_text(&mut a, name);
            a.on_key(key(KeyCode::Enter));
            let Stage::Setup { choice, sel: 0 } = view(&a).stage else {
                panic!("{name}: no setup question: {:?}", view(&a).stage)
            };
            let f = frame(&a);
            for want in [
                "How do you want to use Claude?",
                "> Use your Claude subscription",
                "Pro, Max, Team or Enterprise, through Claude Code (installs it)",
                "Use the API",
                "An Anthropic API key, billed per token",
                "choose",
                "back",
            ] {
                assert!(f.contains(want), "{name}: {want:?} in {f}");
            }
            // Enter on the first row (the default) hands over to the install.
            assert_eq!(
                a.on_key(key(KeyCode::Enter)),
                Some(Action::Login(Outcome::InstallClaude { choice }))
            );
            // Down, then Enter: Anthropic's key entry.
            a.on_key(key(KeyCode::Down));
            assert_eq!(a.on_key(key(KeyCode::Enter)), None);
            let Stage::Ask {
                choice: c, inputs, ..
            } = &view(&a).stage
            else {
                panic!("{name}: no key entry")
            };
            assert_eq!(view(&a).choices[*c].id, "anthropic");
            assert!(inputs[0].secret);
        }
    }

    #[test]
    fn esc_at_the_question_goes_back_and_installs_nothing() {
        let (mut a, _d) = picker_without_claude(false);
        type_text(&mut a, "Claude Pro/Max");
        a.on_key(key(KeyCode::Enter));
        assert!(matches!(view(&a).stage, Stage::Setup { .. }));
        assert_eq!(a.on_key(key(KeyCode::Esc)), None);
        assert_eq!(view(&a).stage, Stage::List);
        // Up and down stop at the ends.
        a.on_key(key(KeyCode::Enter));
        for _ in 0..5 {
            a.on_key(key(KeyCode::Down));
        }
        assert!(matches!(view(&a).stage, Stage::Setup { sel: 1, .. }));
        for _ in 0..5 {
            a.on_key(key(KeyCode::Up));
        }
        assert!(matches!(view(&a).stage, Stage::Setup { sel: 0, .. }));
    }

    #[test]
    fn a_read_only_ui_shows_the_manual_steps_instead_of_installing() {
        let (mut a, _d) = picker_without_claude(true);
        type_text(&mut a, "Claude Pro/Max");
        a.on_key(key(KeyCode::Enter));
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            None,
            "no install in --read-only"
        );
        let f = frame(&a);
        assert!(f.contains("--read-only"), "{f}");
        assert!(
            f.contains("curl -fsSL https://claude.ai/install.sh | bash"),
            "{f}"
        );
        a.on_key(key(KeyCode::Esc));
        assert!(matches!(view(&a).stage, Stage::Setup { .. }));
        // The API still works: saving a login isn't a session action.
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Enter));
        assert!(matches!(view(&a).stage, Stage::Ask { .. }));
    }

    #[test]
    fn with_claude_code_found_there_is_no_question() {
        let (mut a, _d) = picker();
        type_text(&mut a, "Claude Pro/Max");
        a.on_key(key(KeyCode::Enter));
        assert!(matches!(view(&a).stage, Stage::Methods { .. }));
        // Claude Code's own login is the first entry, so Enter picks it.
        assert!(matches!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::ClaudeLogin { .. }))
        ));
    }

    #[test]
    fn the_provider_picker_focus_asks_the_question_too() {
        let (mut a, _d) = picker_without_claude(false);
        assert!(view_mut(&mut a).focus("claude-agent"));
        assert!(matches!(view(&a).stage, Stage::Setup { .. }));
        // Other providers are unaffected.
        assert!(view_mut(&mut a).focus("groq"));
        assert!(matches!(view(&a).stage, Stage::Methods { .. }));
    }

    #[test]
    fn a_saved_claude_login_can_still_be_signed_out_of_from_the_question() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("auth.json");
        telchar_core::providers::claude_agent::save_token_in(
            &file,
            "sk-ant-oat01-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-xyzAA",
            1,
        )
        .unwrap();
        let (choices, help) = load(&telchar_core::config::Config::default(), &file, &env(&[]));
        let mut a = App::new();
        a.set_modal(Some(Modal::Login(Box::new(
            LoginView::new(choices, help).with_claude(true, false),
        ))));
        type_text(&mut a, "Claude Pro/Max");
        a.on_key(key(KeyCode::Enter));
        assert!(frame(&a).contains("Sign out"));
        a.on_key(key(KeyCode::Down));
        a.on_key(key(KeyCode::Down));
        assert_eq!(
            a.on_key(key(KeyCode::Enter)),
            Some(Action::Login(Outcome::Logout("claude-agent".into())))
        );
    }
}
