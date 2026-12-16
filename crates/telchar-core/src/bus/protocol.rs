//! The local bus's wire protocol: one JSON object per line, at most
//! [`MAX_FRAME`] bytes. A client's first line is a [`Hello`] (or a
//! [`Request::Shutdown`]); after the broker's welcome it sends
//! [`Envelope`]s, each with an id the broker's [`Reply`] carries back, and
//! the broker also pushes [`Frame::Deliver`] whenever a message arrives.
//!
//! `Hello` and `Shutdown` never change shape, so a newer Telchar can
//! always ask an older broker to make way, whatever else changed.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped by any change an older side can't read.
pub const PROTOCOL: u32 = 1;
/// The longest line either side sends or accepts.
pub const MAX_FRAME: usize = 256 * 1024;
/// The longest message body.
pub const MAX_BODY: usize = 64 * 1024;
/// A request sent from a turn that a chain of this many requests started
/// is refused: [`crate::relayed::MAX_HOPS`], the one limit for every
/// transport (D125), under the name the bus has always had for it.
pub const MAX_HOPS: u32 = crate::relayed::MAX_HOPS;
/// The longest session name.
pub const MAX_NAME: usize = 48;
/// The longest `repo` or `task` on a request (D110).
pub const MAX_TARGET: usize = 4096;

/// What a broker publishes in its registration file (0600).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub pid: u32,
    pub protocol: u32,
    pub version: String,
    pub socket: String,
    pub token: String,
    /// Unix milliseconds.
    pub started: i64,
}

/// What a message is. `ask` and `answer` are Telchar's own (D101): a
/// headless agent's permission request or question to the session whose
/// request it's serving, and that session's answer (or the agent's
/// withdrawal of the ask). `cancel` is a request's sender calling it off.
/// A model can't send these three (`bus_send`), and a wait for a response
/// never takes them. See [`super::ask`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Request,
    Progress,
    Response,
    Ask,
    Answer,
    Cancel,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Request => "request",
            Kind::Progress => "progress",
            Kind::Response => "response",
            Kind::Ask => "ask",
            Kind::Answer => "answer",
            Kind::Cancel => "cancel",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "request" => Some(Kind::Request),
            "progress" => Some(Kind::Progress),
            "response" => Some(Kind::Response),
            "ask" => Some(Kind::Ask),
            "answer" => Some(Kind::Answer),
            "cancel" => Some(Kind::Cancel),
            _ => None,
        }
    }
}

/// What joins: a session, or an observer (`telchar bus peers`) that only
/// looks. (A relay, which carried one tailbus message, went with tailbus's
/// bridges, D101: an older one joining is refused as a bad hello.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Session,
    Observer,
}

/// What kind of session a member is, as it says itself (D101): a headless
/// agent answers only interactive ones. A member that doesn't say (an
/// older Telchar, a relay, an observer) is none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    /// The interactive UI in a terminal: the user's foreground session.
    Interactive,
    /// A background session the phone host runs (D92).
    Background,
    /// `telchar --headless`, a headless agent among them.
    Headless,
    /// `telchar run`, an automation's run included.
    Run,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionKind::Interactive => "interactive",
            SessionKind::Background => "background",
            SessionKind::Headless => "headless",
            SessionKind::Run => "run",
        }
    }

    pub fn parse(s: &str) -> Option<SessionKind> {
        [
            SessionKind::Interactive,
            SessionKind::Background,
            SessionKind::Headless,
            SessionKind::Run,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }
}

/// A member as it introduces itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub role: Role,
    /// The session id (an observer's own, made up).
    pub session: String,
    /// The name asked for with `/bus name`; otherwise the broker picks one
    /// from `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub busy: bool,
    /// Whether requests are delivered to it (`telchar run` takes only
    /// replies to what it sent; requests wait for the session to open).
    #[serde(default)]
    pub accepts: bool,
    /// What kind of session it is, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SessionKind>,
    /// A headless agent's repositories (D110): a request may name one with
    /// `repo`. Sessions that aren't such agents list none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<PeerRepo>,
    /// A headless agent's requests running now (D110, stage 3).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub running: u32,
    /// A headless agent's requests waiting for one of those to end.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub queued: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One of a headless agent's repositories, as it lists them on the bus
/// (D110).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRepo {
    /// What a request names it by.
    pub name: String,
    /// Its top folder's real path.
    pub path: String,
    /// The one a request that names none works in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

/// A live session as peers see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub session: String,
    pub project: String,
    pub agent: String,
    pub model: String,
    pub busy: bool,
    pub accepts: bool,
    pub paused: bool,
    /// Unix milliseconds.
    pub joined: i64,
    /// What kind of session it is, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SessionKind>,
    /// A headless agent's repositories (D110), as its member lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<PeerRepo>,
    /// A headless agent's requests running now, as its member says (D110,
    /// stage 3): a count without its limit, as Claude Code's agent view
    /// shows.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub running: u32,
    /// A headless agent's requests waiting their turn.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub queued: u32,
}

/// One message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub kind: Kind,
    /// Sender's session id and name.
    pub from: String,
    pub from_name: String,
    /// Recipient's session id and name.
    pub to: String,
    pub to_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub body: String,
    /// Unix milliseconds.
    pub sent: i64,
    #[serde(default)]
    pub hop: u32,
    /// The sender's project folder.
    #[serde(default)]
    pub project: String,
    /// Where a relayed request came from (`tailbus: helper@other-mac`).
    /// Nothing sets it since relays went (D101); kept so an older
    /// mailbox's messages and an older peer's frames still read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// What kind of session the sender said it is when it joined, set by
    /// the broker (none for a relay or a member that didn't say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_kind: Option<SessionKind>,
    /// On a request to a headless agent (D110): the repository to work in,
    /// a name from its list or an absolute path (the sender resolved `~/`
    /// and relative ones). None: the agent's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// On a request to a headless agent (D110): the worktree to make, or
    /// to carry on in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub op: String,
    pub protocol: u32,
    pub version: String,
    pub token: String,
    pub member: Member,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Change what peers see.
    Update {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        busy: Option<bool>,
        /// A headless agent's requests running and waiting (D110).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        running: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queued: Option<u32>,
    },
    Send {
        to: String,
        kind: Kind,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        #[serde(default)]
        hop: u32,
        /// A request's repository (D110); refused on any other kind.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        /// A request's worktree (D110); refused on any other kind.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    Peers,
    /// Messages to this session not yet handled; an observer names one.
    Inbox {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// Mark a message to this session handled.
    Ack {
        id: String,
    },
    /// Where a message this session sent, or was sent, is now (#408):
    /// answered with a [`Status`].
    Status {
        id: String,
    },
    /// Stop or start taking new requests.
    Pause {
        on: bool,
    },
    /// Stop the broker (a newer Telchar taking over). Sent as a first
    /// line with `token`, or later on a welcomed connection.
    Shutdown {
        #[serde(default)]
        token: String,
        #[serde(default)]
        version: String,
    },
}

/// Where a message is now, as the broker's mailbox has it (#408): what a
/// `status` request answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub id: String,
    pub kind: Kind,
    /// The name it was sent to, and the sender's.
    pub to_name: String,
    pub from_name: String,
    /// `queued` (stored until its recipient opens), `delivered` (not yet
    /// handled), or `acked` (handled: read, or its turn ran).
    pub state: String,
    /// For a request or ask: whether it has been answered.
    #[serde(default)]
    pub answered: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub rid: u64,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub rid: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the broker sends. (A delivery is most frames, so its message
/// isn't boxed.)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Frame {
    Welcome {
        name: String,
        version: String,
        protocol: u32,
    },
    Reply(Reply),
    Deliver {
        message: Message,
    },
    /// The connection is refused or ends; why.
    Bye {
        reason: String,
    },
}

/// Unix milliseconds now.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A new message id: a ULID (48 bits of milliseconds, 80 random bits, in
/// Crockford base 32), so ids sort in time order.
pub fn new_id() -> String {
    use rand::RngCore;
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let ms = now_ms().max(0) as u128 & ((1u128 << 48) - 1);
    let mut r = [0u8; 10];
    rand::thread_rng().fill_bytes(&mut r);
    let mut v = ms << 80;
    for (i, b) in r.iter().enumerate() {
        v |= (*b as u128) << (72 - 8 * i);
    }
    (0..26)
        .rev()
        .map(|i| ALPHABET[((v >> (5 * i)) & 31) as usize] as char)
        .collect()
}

/// Whether `name` is a session name: lowercase letters, digits and
/// dashes, starting with a letter, at most [`MAX_NAME`].
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// The longest message id [`valid_id`] takes.
pub const MAX_ID: usize = crate::relayed::frame::MAX_ID;

/// Whether `id` has the form of a message id: ASCII letters and digits
/// only, at most [`MAX_ID`]. Every id the broker makes ([`new_id`]) has it.
pub fn valid_id(id: &str) -> bool {
    crate::relayed::frame::is_plain_id(id)
}

/// Whether a message's sender and recipient names, id and `reply_to`
/// have their plain forms ([`valid_name`], [`valid_id`]), the only forms
/// the broker delivers (#327): the instructions a session's model gets
/// with a message repeat some of them as they are.
pub fn sound(m: &Message) -> bool {
    not_plain(m).is_none()
}

/// Which of a message's names and ids isn't in its plain form, the first
/// found ([`sound`]); `None` when all are.
pub fn not_plain(m: &Message) -> Option<&'static str> {
    if !valid_name(&m.from_name) {
        Some("its sender's name isn't a session name")
    } else if !valid_name(&m.to_name) {
        Some("its recipient's name isn't a session name")
    } else if !valid_id(&m.id) {
        Some("its id isn't a message id")
    } else if !m.reply_to.as_deref().is_none_or(valid_id) {
        Some("its reply_to isn't a message id")
    } else {
        None
    }
}

/// Whether a request's `repo` and `task` (D110) can go on the bus: only on
/// a request, each non-empty, at most [`MAX_TARGET`] bytes, with no control
/// character or other line break (the line and paragraph separators,
/// [`crate::relayed::frame::breaks`], #343), so no member is ever sent one.
/// What they name is the receiving agent's to check.
pub fn check_target(kind: Kind, repo: Option<&str>, task: Option<&str>) -> Result<(), String> {
    for (what, v) in [("repo", repo), ("task", task)] {
        let Some(v) = v else { continue };
        if kind != Kind::Request {
            return Err(format!(
                "only a request can name a {what}, not a {}",
                kind.as_str()
            ));
        }
        if v.is_empty() {
            return Err(format!("the {what} is empty"));
        }
        if v.len() > MAX_TARGET {
            return Err(format!(
                "the {what} is {} bytes; the most is {MAX_TARGET}",
                v.len()
            ));
        }
        if v.chars()
            .any(|c| c.is_control() || crate::relayed::frame::breaks(c))
        {
            return Err(format!("the {what} has a line break or control character"));
        }
    }
    Ok(())
}

/// A session name from a title: lowercase words joined by dashes, cut at
/// a word boundary to fit; `session` when nothing is left.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    for word in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let w = word.to_ascii_lowercase();
        let extra = if out.is_empty() { w.len() } else { w.len() + 1 };
        if out.len() + extra > 32 {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&w);
    }
    let trimmed = out.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
    if trimmed.is_empty() {
        "session".into()
    } else {
        trimmed.to_string()
    }
}

/// Whether version `a` is newer than `b` (dotted numbers; anything that
/// isn't a number counts as 0).
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.split(['.', '-', '+'])
            .take(3)
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    parse(a) > parse(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_ulids_in_time_order() {
        let a = new_id();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = new_id();
        assert_eq!(a.len(), 26);
        assert!(a < b, "{a} {b}");
        assert!(a
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        let many: std::collections::HashSet<String> = (0..2000).map(|_| new_id()).collect();
        assert_eq!(many.len(), 2000);
    }

    #[test]
    fn names_are_plain() {
        for ok in ["reviewer", "fix-login", "a1", "x-2"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "Reviewer",
            "-x",
            "x-",
            "a--b",
            "1abc",
            "a b",
            "a/b",
            "a.b",
            "é",
            &"a".repeat(MAX_NAME + 1),
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    /// #327: every id the broker makes is a [`valid_id`], and nothing but
    /// letters and digits is.
    #[test]
    fn ids_are_plain() {
        for _ in 0..200 {
            let id = new_id();
            assert!(valid_id(&id), "{id}");
        }
        assert!(valid_id("01ABC") && valid_id(&"A".repeat(MAX_ID)));
        for bad in [
            "",
            "01A B",
            "01A\n",
            "01A\"",
            "01A)",
            "01A-B",
            "０１",
            "01É",
            &"A".repeat(MAX_ID + 1),
        ] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn slugs_are_valid_names() {
        assert_eq!(slug("Fix the login page"), "fix-the-login-page");
        assert_eq!(slug("  ##  "), "session");
        assert_eq!(slug("2026 roadmap"), "roadmap");
        assert_eq!(slug("Ünïcode only"), "n-code-only");
        let long = slug("one two three four five six seven eight nine ten");
        assert!(long.len() <= 32, "{long}");
        // Bounded property: any title gives a valid name.
        let alphabet = ['a', 'Z', '9', ' ', '-', '_', '.', 'é', '/', '#'];
        let mut seed = 7u64;
        for _ in 0..3000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (seed >> 33) as usize % 60;
            let t: String = (0..len)
                .map(|i| alphabet[((seed >> (i % 50)) as usize + i) % alphabet.len()])
                .collect();
            let s = slug(&t);
            assert!(valid_name(&s), "{t:?} -> {s:?}");
        }
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("0.5.0", "0.4.10"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("0.4.1", "0.4.1"));
        assert!(!newer("0.4.0", "0.4.1"));
        assert!(newer("1.0.0", "0.99.99"));
    }

    #[test]
    fn frames_round_trip() {
        let m = Message {
            id: new_id(),
            kind: Kind::Request,
            from: "s1".into(),
            from_name: "a".into(),
            to: "s2".into(),
            to_name: "b".into(),
            reply_to: None,
            body: "hi\nthere \u{202e}".into(),
            sent: 1,
            hop: 2,
            project: "/p".into(),
            via: Some("tailbus: x@y".into()),
            from_kind: Some(SessionKind::Interactive),
            repo: Some("repo-a".into()),
            task: Some("fix-date".into()),
        };
        let f = Frame::Deliver { message: m.clone() };
        let line = serde_json::to_string(&f).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Frame>(&line).unwrap(), f);
        let e = Envelope {
            rid: 9,
            request: Request::Send {
                to: "b".into(),
                kind: Kind::Response,
                body: "ok".into(),
                reply_to: Some(m.id.clone()),
                hop: 0,
                repo: None,
                task: None,
            },
        };
        let line = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Envelope>(&line).unwrap(), e);
        // Without them, the fields aren't written, so an older side reads
        // the line as it always did.
        assert!(!line.contains("repo") && !line.contains("task"), "{line}");
    }

    /// D110: `repo` and `task` round-trip, and a message or send without
    /// them (an older Telchar's) still reads.
    #[test]
    fn repo_and_task_are_optional_on_the_wire() {
        let old = r#"{"id":"01A","kind":"request","from":"s1","from_name":"a","to":"s2","to_name":"b","body":"hi","sent":1}"#;
        let m: Message = serde_json::from_str(old).unwrap();
        assert_eq!((m.repo, m.task), (None, None));
        let send = r#"{"rid":1,"op":"send","to":"b","kind":"request","body":"x","repo":"/w/a","task":"t"}"#;
        match serde_json::from_str::<Envelope>(send).unwrap().request {
            Request::Send { repo, task, .. } => {
                assert_eq!(
                    (repo.as_deref(), task.as_deref()),
                    (Some("/w/a"), Some("t"))
                )
            }
            other => panic!("{other:?}"),
        }
        // A member and peer without repositories read, and one with them
        // round-trips.
        let p: Peer = serde_json::from_str(
            r#"{"name":"a","session":"s","project":"","agent":"","model":"","busy":false,"accepts":true,"paused":false,"joined":0}"#,
        )
        .unwrap();
        assert!(p.repositories.is_empty());
        let mut q = p.clone();
        q.repositories = vec![PeerRepo {
            name: "repo-a".into(),
            path: "/w/a".into(),
            default: true,
        }];
        let line = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Peer>(&line).unwrap(), q);
        assert!(!serde_json::to_string(&p).unwrap().contains("repositories"));
    }

    #[test]
    fn targets_are_checked() {
        assert!(check_target(Kind::Request, None, None).is_ok());
        assert!(check_target(Kind::Request, Some("repo-a"), Some("t")).is_ok());
        for k in [
            Kind::Response,
            Kind::Progress,
            Kind::Cancel,
            Kind::Ask,
            Kind::Answer,
        ] {
            let e = check_target(k, Some("repo-a"), None).unwrap_err();
            assert!(e.contains("only a request"), "{e}");
            assert!(check_target(k, None, Some("t")).is_err());
            assert!(check_target(k, None, None).is_ok());
        }
        assert!(check_target(Kind::Request, Some(""), None).is_err());
        assert!(check_target(Kind::Request, Some("a\nb"), None).is_err());
        assert!(check_target(Kind::Request, Some("/a b/é"), None).is_ok());
        assert!(check_target(Kind::Request, None, Some("t\u{7}")).is_err());
        // Every line break, the line and paragraph separators too (#343).
        for b in [
            '\n', '\u{b}', '\u{c}', '\r', '\u{85}', '\u{2028}', '\u{2029}',
        ] {
            for (repo, task) in [
                (Some(format!("a{b}b")), None),
                (None, Some(format!("t{b}"))),
            ] {
                let e = check_target(Kind::Request, repo.as_deref(), task.as_deref()).unwrap_err();
                assert!(e.contains("has a line break or control character"), "{e}");
            }
        }
        let long = "a".repeat(MAX_TARGET + 1);
        assert!(check_target(Kind::Request, Some(&long), None).is_err());
        assert!(check_target(Kind::Request, Some(&long[1..]), None).is_ok());
    }
}
