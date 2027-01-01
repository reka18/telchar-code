//! Session exports: OpenCode's export (the UI's `session.export` and the
//! CLI's `session export`), as a Markdown transcript or as the stored
//! session's JSON, raw or sanitized, and a private file to save one in.
//!
//! What each form leaves out:
//!
//! - **Every export** has the credentials Telchar itself holds replaced
//!   with `[redacted:credential]` wherever they appear ([`known_secrets`]:
//!   the providers' configured and saved keys and tokens, the values of
//!   their key variables, and the MCP servers' configured headers and
//!   environment), then secret-shaped text with `[redacted:secret]`
//!   ([`redact_patterns`]: private keys, well-known key prefixes,
//!   authorization headers, JSON web tokens, `password=` and the like). A
//!   secret that looks like ordinary text is not recognized. Context
//!   imports ([`crate::context`]) use the same detector.
//! - **Markdown** keeps the conversation as shown: prompts, replies,
//!   thinking when asked for, and tool calls with their input and output
//!   when asked for. URL query strings in tool input and output are
//!   replaced with `?…` (as error messages show URLs), and control
//!   characters other than newlines and tabs are dropped. Images and files
//!   are named, never included.
//! - **Raw JSON** is the whole stored session (for `session import`),
//!   credentials aside.
//! - **Sanitized JSON** (OpenCode's `--sanitize`) keeps the shape and drops
//!   the content: every text, tool input and output, reasoning, file
//!   change, summary, path and title becomes `[redacted:<field>:<record>]`
//!   (an empty one stays empty), media data included. Kept: record kinds
//!   and order, roles, ids, tool names, the agent and model, times and
//!   token counts. It still imports.

use crate::config::Config;
use crate::store::{Export, Record};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use telchar_ai::{Message, Part, Role};

/// What the Markdown transcript includes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transcript {
    pub thinking: bool,
    pub tools: bool,
}

/// The marker a sanitized or scrubbed value is replaced with.
const CREDENTIAL: &str = "[redacted:credential]";

/// The shortest value taken as a credential: shorter ones would match
/// ordinary words.
const MIN_SECRET: usize = 8;

/// Credentials Telchar holds for this config: configured and saved
/// provider keys and tokens, the values of the providers' key variables,
/// and MCP servers' configured header and environment values. Longest
/// first, so a secret that contains another is replaced whole.
pub fn known_secrets(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut ids: Vec<String> = config.providers.keys().cloned().collect();
    ids.extend(config.keyed_catalog_providers());
    ids.extend(crate::auth::providers_in(&crate::paths::auth_file()));
    for id in &ids {
        if let Some(p) = config.provider(id) {
            out.extend(p.settings.api_key.clone());
            for var in &p.env {
                out.extend(std::env::var(var).ok());
            }
        }
        if let Some(entry) = crate::auth::entry(id) {
            collect_strings(&entry, &mut out);
        }
    }
    for server in config.mcp.servers.values() {
        match server {
            crate::mcp::ServerConfig::Local { environment, .. } => {
                out.extend(environment.values().cloned())
            }
            crate::mcp::ServerConfig::Remote { headers, .. } => {
                for v in headers.values() {
                    out.push(v.clone());
                    // `Bearer <token>`: the token alone too.
                    if let Some((_, token)) = v.split_once(' ') {
                        out.push(token.to_string());
                    }
                }
            }
        }
    }
    out.retain(|s| s.chars().count() >= MIN_SECRET);
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out.dedup();
    out
}

/// The string values of a saved login (its key, tokens, ids).
fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(o) => {
            for (k, x) in o {
                // The login's kind and method are no secret.
                if !matches!(k.as_str(), "type" | "method") {
                    collect_strings(x, out);
                }
            }
        }
        _ => {}
    }
}

/// `text` with each of `secrets` replaced by `[redacted:credential]`.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    scrub_counted(text, secrets, &mut Redactions::default())
}

fn scrub_counted(text: &str, secrets: &[String], counts: &mut Redactions) -> String {
    let mut text = text.to_string();
    for s in secrets.iter().filter(|s| s.chars().count() >= MIN_SECRET) {
        let n = text.matches(s.as_str()).count();
        if n > 0 {
            text = text.replace(s.as_str(), CREDENTIAL);
            counts.credential += n;
        }
    }
    text
}

/// The marker secret-shaped text is replaced with.
pub const SECRET: &str = "[redacted:secret]";

/// How many secrets a redaction replaced, by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Redactions {
    /// Credentials Telchar holds ([`known_secrets`]).
    pub credential: usize,
    /// PEM private key blocks.
    pub private_key: usize,
    /// Keys and tokens with a well-known prefix (`sk-`, `ghp_`, `AKIA`, …).
    pub key: usize,
    /// `Authorization: Bearer …` and `Basic …` values.
    pub authorization: usize,
    /// JSON Web Tokens.
    pub jwt: usize,
    /// Values of `password=`, `"token": "…"` and the like.
    pub assignment: usize,
}

impl Redactions {
    pub fn total(&self) -> usize {
        self.credential
            + self.private_key
            + self.key
            + self.authorization
            + self.jwt
            + self.assignment
    }

    pub fn add(&mut self, o: &Redactions) {
        self.credential += o.credential;
        self.private_key += o.private_key;
        self.key += o.key;
        self.authorization += o.authorization;
        self.jwt += o.jwt;
        self.assignment += o.assignment;
    }

    /// `2 credentials, 1 private key`, or `none`.
    pub fn describe(&self) -> String {
        let kinds = [
            (self.credential, "credential", "credentials"),
            (self.private_key, "private key", "private keys"),
            (self.key, "API key or token", "API keys or tokens"),
            (
                self.authorization,
                "authorization header",
                "authorization headers",
            ),
            (self.jwt, "JSON web token", "JSON web tokens"),
            (
                self.assignment,
                "password or secret value",
                "password or secret values",
            ),
        ];
        let parts: Vec<String> = kinds
            .iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if *n == 1 { one } else { many }))
            .collect();
        if parts.is_empty() {
            "none".into()
        } else {
            parts.join(", ")
        }
    }
}

/// `text` with the credentials in `secrets` replaced by
/// `[redacted:credential]`, then secret-shaped text (see [`redact_patterns`])
/// by `[redacted:secret]`.
pub fn redact_text(text: &str, secrets: &[String]) -> String {
    redact(text, secrets, &mut Redactions::default())
}

/// [`redact_text`], counting what it replaced into `counts`.
pub fn redact(text: &str, secrets: &[String], counts: &mut Redactions) -> String {
    let text = scrub_counted(text, secrets, counts);
    redact_patterns(&text, counts)
}

/// Secret-shaped text replaced by `[redacted:secret]`, counted into
/// `counts`. A small, conservative list, so ordinary text is left alone:
///
/// - PEM private key blocks (`-----BEGIN … PRIVATE KEY-----`), through
///   their END line, or through the key's lines when it has none;
/// - keys with a well-known prefix: `sk-`/`sk-ant-`, `ghp_`, `gho_`,
///   `ghs_`, `ghu_`, `ghr_`, `github_pat_`, `glpat-`, `xox[abpr]-`, `AKIA`/`ASIA`
///   access key ids, `AIza…`;
/// - the value of an `Authorization: Bearer …` (or `Basic`, `Token`) header;
/// - JSON web tokens (three base64url segments starting `eyJ`);
/// - the value of `password=`, `secret=`, `token=`, `api_key=` and the
///   like (URL queries and env lines, no spaces around the `=`), and of
///   JSON fields so named. Empty values, `$VAR` references, `<…>` and
///   placeholders (`your…`, `example`, `changeme`, `xxx`, `***`) stay;
/// - credentials in commands (#532): the password in a URL's
///   `user:password@`, the value of an `x-api-key`, `api-key`,
///   `x-auth-token` or `private-token` header (8 characters or more), the
///   password in curl's `-u`/`--user user:password`, and the value after a
///   `--password`, `--token`, `--secret` or `--api-key` style flag (the
///   flag's name ends so), with the same exceptions.
///
/// Patterns miss secrets that look like ordinary text: redaction lowers the
/// risk of sharing a transcript; it doesn't remove it.
pub fn redact_patterns(text: &str, counts: &mut Redactions) -> String {
    use regex::{Captures, Regex};
    use std::sync::LazyLock;
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:(sk-ant-|sk-|xox[abpr]-|glpat-)([A-Za-z0-9_\-]+)",
            r"|(gh[opsur]_|github_pat_)([A-Za-z0-9_]+)",
            r"|(AKIA|ASIA)([0-9A-Z]{16})\b",
            r"|(AIza)([0-9A-Za-z_\-]{35}))",
        ))
        .unwrap()
    });
    static AUTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(\bauthorization"?\s*[:=]\s*"?\s*(?:bearer|basic|token)\s+)([A-Za-z0-9._~+/\-]+=*)"#,
        )
        .unwrap()
    });
    static JWT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\beyJ[A-Za-z0-9_\-]{5,}\.[A-Za-z0-9_\-]{5,}\.[A-Za-z0-9_\-]{5,}").unwrap()
    });
    static JSON_FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r#"(?i)("[A-Za-z0-9_\-]*{SECRET_NAME}"\s*:\s*")((?:[^"\\]|\\.)*)""#
        ))
        .unwrap()
    });
    static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r#"(?i)(\b[A-Za-z0-9_\-]*{SECRET_NAME}=)([^\s&"'<>;,#()\[\]{{}}]+)"#
        ))
        .unwrap()
    });
    let mut text = redact_pem(text, counts);
    let mut n = 0;
    text = PREFIX
        .replace_all(&text, |c: &Captures| {
            let (prefix, body) = (1..=8)
                .step_by(2)
                .find_map(|i| Some((c.get(i)?.as_str(), c.get(i + 1)?.as_str())))
                .unwrap_or(("", ""));
            let long = match prefix {
                "sk-" | "sk-ant-" | "glpat-" => body.len() >= 20,
                "github_pat_" => body.len() >= 30,
                p if p.starts_with("gh") => body.len() >= 30,
                p if p.starts_with("xox") => body.len() >= 10,
                _ => true,
            };
            // A hyphenated phrase (`sk-learn-…`) is no key: keys mix in
            // digits.
            let keyish = match prefix {
                "sk-" | "sk-ant-" | "glpat-" | "xoxa-" | "xoxb-" | "xoxp-" | "xoxr-" => {
                    body.bytes().any(|b| b.is_ascii_digit())
                }
                _ => true,
            };
            if long && keyish {
                n += 1;
                SECRET.to_string()
            } else {
                c[0].to_string()
            }
        })
        .into_owned();
    counts.key += n;
    let mut n = 0;
    text = AUTH
        .replace_all(&text, |c: &Captures| {
            if c[2].len() >= 8 {
                n += 1;
                format!("{}{SECRET}", &c[1])
            } else {
                c[0].to_string()
            }
        })
        .into_owned();
    counts.authorization += n;
    let mut n = 0;
    text = JWT
        .replace_all(&text, |_: &Captures| {
            n += 1;
            SECRET
        })
        .into_owned();
    counts.jwt += n;
    let mut n = 0;
    text = JSON_FIELD
        .replace_all(&text, |c: &Captures| {
            if secret_value(&c[2]) {
                n += 1;
                format!("{}{SECRET}\"", &c[1])
            } else {
                c[0].to_string()
            }
        })
        .into_owned();
    // `n` goes on counting: both are assignments.
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for c in ASSIGN.captures_iter(&text) {
        let all = c.get(0).unwrap();
        // The value must end the token (`token=abc&`, `PASSWORD=x\n`), not
        // run into code (`token=parse(x)`).
        let ends = text[all.end()..]
            .chars()
            .next()
            .is_none_or(|ch| ch.is_whitespace() || "&\"';,#<>".contains(ch));
        if ends && secret_value(&c[2]) {
            out.push_str(&text[last..all.start()]);
            out.push_str(&c[1]);
            out.push_str(SECRET);
            last = all.end();
            n += 1;
        }
    }
    out.push_str(&text[last..]);
    counts.assignment += n;
    redact_command_credentials(&out, counts)
}

/// The credentials in commands [`redact_patterns`] lists last, counted as
/// assignments.
fn redact_command_credentials(text: &str, counts: &mut Redactions) -> String {
    use regex::{Captures, Regex};
    use std::sync::LazyLock;
    // `https://user:password@host`: the user stays.
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(\b[a-z][a-z0-9+.\-]*://[^\s:/@'\x22]+:)([^\s@/'\x22]+)(@)").unwrap()
    });
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(\b(?:x-api-key|api-key|x-auth-token|private-token)\s*:\s*)([^\s'\x22,;]+)",
        )
        .unwrap()
    });
    // `curl -u user:password`, `--user=user:password`; only on a line that
    // runs curl, as `-u` means something else elsewhere.
    static CURL_USER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"((?:^|\s)(?:-u|--user)(?:\s+|=)['\x22]?[^\s:'\x22]+:)([^\s'\x22]+)").unwrap()
    });
    static FLAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)((?:^|\s)--[a-z0-9\-]*(?:password|passwd|passphrase|token|secret|api-?key)(?:\s+|=)['\x22]?)([^\s'\x22]+)")
            .unwrap()
    });
    let mut n = 0;
    let mut swap = |re: &Regex, text: &str, ok: &dyn Fn(&str, &Captures) -> bool| -> String {
        re.replace_all(text, |c: &Captures| {
            let tail = c.get(3).map_or("", |m| m.as_str());
            if ok(text, c) && secret_value(&c[2]) && !c[2].starts_with('-') {
                n += 1;
                format!("{}{SECRET}{tail}", &c[1])
            } else {
                c[0].to_string()
            }
        })
        .into_owned()
    };
    let t = swap(&URL, text, &|_, _| true);
    let t = swap(&HEADER, &t, &|_, c| c[2].len() >= 8);
    let t = swap(&CURL_USER, &t, &|all, c| {
        let at = c.get(0).unwrap().start();
        let line = all[..at].rsplit('\n').next().unwrap_or("");
        line.split(|ch: char| ch.is_whitespace() || ch == '/')
            .any(|w| w == "curl")
    });
    let t = swap(&FLAG, &t, &|_, _| true);
    counts.assignment += n;
    t
}

/// What a field or variable holding a secret is called: the name ends in
/// one of these.
const SECRET_NAME: &str = "(?:password|passwd|passphrase|secret|token|api_?key|api-key|access_?key|private_?key|credentials?)";

/// Whether a value assigned to a secret-named field is one, not empty, a
/// reference, a placeholder or a number.
fn secret_value(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    !(v.trim().is_empty()
        || v.starts_with(['$', '<', '{', '%', '*', '='])
        || v.starts_with("[redacted")
        || v.bytes().all(|b| b.is_ascii_digit())
        || matches!(l.as_str(), "true" | "false" | "null" | "none" | "undefined")
        || l.starts_with("your")
        || [
            "example",
            "changeme",
            "placeholder",
            "xxx",
            "***",
            "...",
            "…",
        ]
        .iter()
        .any(|p| l.contains(p)))
}

/// PEM private key blocks replaced by `[redacted:secret]`: from the BEGIN
/// line through the END line within 64 KiB, or, with none, through the
/// lines of key text that follow (a block cut short).
fn redact_pem(text: &str, counts: &mut Redactions) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const SPAN: usize = 64 * 1024;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(BEGIN) {
        let after = &rest[i + BEGIN.len()..];
        // The label: `RSA PRIVATE KEY`, `OPENSSH PRIVATE KEY`, `PGP PRIVATE KEY BLOCK`.
        let label_end = after.find("-----").filter(|e| *e <= 64);
        let private = label_end.is_some_and(|e| {
            let label = &after[..e];
            (label.ends_with("PRIVATE KEY") || label.ends_with("PRIVATE KEY BLOCK"))
                && label
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
        });
        let Some(label_end) = label_end.filter(|_| private) else {
            out.push_str(&rest[..i + BEGIN.len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..i]);
        let body = &after[label_end + 5..];
        let window = &body[..floor_boundary(body, SPAN)];
        let end = match window.find("-----END ") {
            Some(e) => {
                let tail = &body[e + 9..];
                match tail.find("-----").filter(|t| *t <= 64) {
                    Some(t) => e + 9 + t + 5,
                    None => e + 9,
                }
            }
            // No END: the key's own lines (base64, and headers such as
            // `Proc-Type:`), up to the first line that is anything else.
            None => {
                let mut end = 0;
                for line in body.split_inclusive('\n') {
                    let t = line.trim();
                    let keyish = t
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=:-, ".contains(&b));
                    if !keyish {
                        break;
                    }
                    end += line.len();
                }
                // Keep the line break that ended the key.
                if body[..end].ends_with('\n') {
                    end -= 1;
                }
                end
            }
        };
        out.push_str(SECRET);
        counts.private_key += 1;
        rest = &body[end..];
    }
    out.push_str(rest);
    out
}

/// The largest char boundary of `s` at or below `i`.
fn floor_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Fields whose values are opaque provider state or media bytes, never
/// text: left alone by pattern redaction (base64 can hold anything).
const OPAQUE: [&str; 5] = ["source", "meta", "encrypted", "tree", "after"];

/// Every string in `v` redacted (keys of maps too, for the credentials):
/// the credentials in `secrets`, then secret-shaped text, and the value of
/// a field whose name says it holds a secret (`"password": "…"`).
fn scrub_value(v: &mut Value, secrets: &[String], counts: &mut Redactions) {
    match v {
        Value::String(s) => *s = redact(s, secrets, counts),
        Value::Array(a) => a.iter_mut().for_each(|x| scrub_value(x, secrets, counts)),
        Value::Object(o) => {
            let old = std::mem::take(o);
            for (k, mut x) in old {
                if OPAQUE.contains(&k.as_str()) {
                    // Credentials still go, wherever they are.
                    scrub_known(&mut x, secrets, counts);
                } else if secret_field(&k) {
                    match &mut x {
                        Value::String(s) if secret_value(s) => {
                            *s = SECRET.to_string();
                            counts.assignment += 1;
                        }
                        _ => scrub_value(&mut x, secrets, counts),
                    }
                } else {
                    scrub_value(&mut x, secrets, counts);
                }
                o.insert(scrub_counted(&k, secrets, counts), x);
            }
        }
        _ => {}
    }
}

/// Only the credentials in `secrets` scrubbed from every string in `v`.
fn scrub_known(v: &mut Value, secrets: &[String], counts: &mut Redactions) {
    match v {
        Value::String(s) => *s = scrub_counted(s, secrets, counts),
        Value::Array(a) => a.iter_mut().for_each(|x| scrub_known(x, secrets, counts)),
        Value::Object(o) => {
            let old = std::mem::take(o);
            for (k, mut x) in old {
                scrub_known(&mut x, secrets, counts);
                o.insert(scrub_counted(&k, secrets, counts), x);
            }
        }
        _ => {}
    }
}

/// Whether a JSON field's name says it holds a secret.
fn secret_field(name: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i)^[A-Za-z0-9_\-]*{SECRET_NAME}$")).unwrap());
    NAME.is_match(name)
}

/// The raw JSON export, credentials and secret-shaped text redacted.
pub fn raw_json(e: &Export, secrets: &[String]) -> Value {
    raw_json_counted(e, secrets).0
}

/// [`raw_json`] and what it redacted.
pub fn raw_json_counted(e: &Export, secrets: &[String]) -> (Value, Redactions) {
    let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
    let mut counts = Redactions::default();
    scrub_value(&mut v, secrets, &mut counts);
    (v, counts)
}

/// OpenCode's redaction marker: empty text stays empty.
fn marker(kind: &str, id: &str, value: &str) -> String {
    if value.trim().is_empty() {
        value.to_string()
    } else {
        format!("[redacted:{kind}:{id}]")
    }
}

/// String fields kept as they are: tags, roles, ids, the session's agent
/// and model, a media type. Everything else that is a string is content.
const KEEP: [&str; 9] = [
    "kind",
    "type",
    "role",
    "id",
    "parent_id",
    "agent",
    "model",
    "mime",
    "protocol",
];

/// The sanitized JSON export (see the module docs): the shape kept, every
/// piece of content replaced with a marker naming its field and record.
pub fn sanitized(e: &Export) -> Value {
    let id = e.info.id.as_str();
    let mut info = serde_json::to_value(&e.info).unwrap_or(Value::Null);
    if let Some(t) = e.info.title.as_deref() {
        info["title"] = json!(marker("session-title", id, t));
    }
    info["directory"] = json!(format!(
        "/{}",
        marker("session-directory", id, &e.info.directory)
    ));
    let entries: Vec<Value> = e
        .entries
        .iter()
        .map(|en| {
            let mut v = serde_json::to_value(en).unwrap_or(Value::Null);
            let seq = en.seq.to_string();
            if let Some(r) = v.get_mut("record") {
                sanitize_value(r, "record", &seq, false);
            }
            v
        })
        .collect();
    json!({"info": info, "entries": entries})
}

/// Replace the content strings under `v` (at field `key` of record `seq`).
/// `tool` says `v`'s object is a tool call, result or record, whose `name`
/// is kept.
fn sanitize_value(v: &mut Value, key: &str, seq: &str, tool: bool) {
    match v {
        Value::String(s) => {
            let keep = KEEP.contains(&key) || (tool && key == "name");
            if !keep {
                *s = marker(key, seq, s);
            }
        }
        Value::Array(a) => a
            .iter_mut()
            .for_each(|x| sanitize_value(x, key, seq, false)),
        Value::Object(o) => {
            let is_tool = ["input", "is_error", "ms"]
                .iter()
                .any(|k| o.contains_key(*k));
            // Free-form maps (instruction values, metadata, tool input)
            // keep no keys of their own: their keys may be paths or data.
            if matches!(key, "changed" | "metadata" | "input") {
                let m = marker(key, seq, "x");
                *o = Map::from_iter([("redacted".to_string(), json!(m))]);
                return;
            }
            for (k, x) in o.iter_mut() {
                sanitize_value(x, k, seq, is_tool);
            }
        }
        _ => {}
    }
}

/// Strip control characters but newlines and tabs, and Unicode format
/// characters ([`crate::unicode::format_char`]: bidi controls, zero-width
/// characters), so a transcript is safe to print to a terminal.
pub(crate) fn printable(s: &str) -> String {
    s.chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\n' | '\t')) && !crate::unicode::format_char(*c)
        })
        .collect()
}

/// A code fence longer than any run of backticks in `body`.
fn fence(body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

fn local_time(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| ms.to_string())
}

fn media_name(m: &telchar_ai::Media) -> String {
    m.filename.clone().unwrap_or_else(|| m.mime.clone())
}

/// The Markdown transcript of the visible conversation (OpenCode's
/// `formatSessionTranscript`): a header, then each prompt and reply under
/// `## User` and `## Assistant`, with thinking and tool calls as asked.
/// Credentials in `secrets` are scrubbed.
pub fn markdown(e: &Export, opts: Transcript, secrets: &[String]) -> String {
    let visible = crate::fork::messages(&e.entries);
    // Imported context, by sequence number, shown in its place.
    let hidden = crate::store::hidden_ranges(&e.entries);
    let imports: Vec<(i64, &Record)> = e
        .entries
        .iter()
        .filter(|en| matches!(en.record, Record::Import { .. }))
        .filter(|en| !hidden.iter().any(|(f, t)| en.seq >= *f && en.seq < *t))
        .map(|en| (en.seq, &en.record))
        .collect();
    // Each tool call's result, by call id.
    let results: HashMap<&str, (&str, bool)> = visible
        .iter()
        .flat_map(|(_, m)| &m.parts)
        .filter_map(|p| match p {
            Part::ToolResult {
                id,
                content,
                is_error,
                ..
            } => Some((id.as_str(), (content.as_str(), *is_error))),
            _ => None,
        })
        .collect();
    let clean = |s: &str| printable(&redact_text(s, secrets));
    let tool_text = |s: &str| clean(&telchar_ai::redact_urls(s));
    let mut body: Vec<String> = Vec::new();
    let mut imports = imports.into_iter().peekable();
    for (seq, m) in &visible {
        while let Some((_, r)) = imports.next_if(|(s, _)| s < seq) {
            body.push(import_block(r, &clean));
        }
        if crate::runner::is_engine(m) {
            continue;
        }
        match m.role {
            Role::System => {}
            Role::User => {
                let parts: Vec<String> = m
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text(t) => Some(clean(&t.text)),
                        Part::Media(md) => {
                            Some(format!("[Attachment: {}]", clean(&media_name(md))))
                        }
                        _ => None,
                    })
                    .collect();
                if !parts.is_empty() {
                    body.push(format!("## User\n\n{}", parts.join("\n\n")));
                }
            }
            Role::Assistant => {
                let parts = assistant_parts(m, opts, &results, &clean, &tool_text);
                if !parts.is_empty() {
                    body.push(format!("## Assistant\n\n{}", parts.join("\n\n")));
                }
            }
        }
    }
    for (_, r) in imports {
        body.push(import_block(r, &clean));
    }
    let title = e
        .info
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| clean(t).replace('\n', " "))
        .unwrap_or_else(|| format!("Session {}", e.info.id));
    format!(
        "# {title}\n\n**Session ID:** {}\n**Created:** {}\n**Updated:** {}\n\n---\n\n{}\n",
        e.info.id,
        local_time(e.info.created),
        local_time(e.info.updated),
        body.join("\n\n---\n\n")
    )
}

/// An import record in the Markdown transcript: its one-line description,
/// then exactly the text the model was given, fenced.
fn import_block(r: &Record, clean: &dyn Fn(&str) -> String) -> String {
    let Record::Import { text, .. } = r else {
        return String::new();
    };
    let line = crate::context::describe_record(r).unwrap_or_default();
    let text = clean(text);
    let f = fence(&text);
    format!(
        "## Imported context\n\n_{}_\n\n{f}\n{text}\n{f}",
        clean(&line)
    )
}

fn assistant_parts(
    m: &Message,
    opts: Transcript,
    results: &HashMap<&str, (&str, bool)>,
    clean: &dyn Fn(&str) -> String,
    tool_text: &dyn Fn(&str) -> String,
) -> Vec<String> {
    m.parts
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) if !t.text.trim().is_empty() => Some(clean(&t.text)),
            Part::Reasoning(r) if opts.thinking && !r.text.trim().is_empty() => {
                Some(format!("_Thinking:_\n\n{}", clean(&r.text)))
            }
            Part::ToolCall {
                id, name, input, ..
            } if opts.tools => {
                let input = tool_text(&serde_json::to_string_pretty(input).unwrap_or_default());
                let f = fence(&input);
                let output = match results.get(id.as_str()) {
                    Some((text, true)) => format!("Error: {}", tool_text(text)),
                    Some((text, false)) => tool_text(text),
                    None => String::new(),
                };
                Some(format!(
                    "**Tool: {}**\n\n**Input:**\n{f}json\n{input}\n{f}\n\n{output}",
                    clean(name)
                ))
            }
            Part::Media(md) => Some(format!("[Attachment: {}]", clean(&media_name(md)))),
            _ => None,
        })
        .collect()
}

/// The file name an export is offered under: `session-<id>.md` or `.json`.
pub fn default_name(id: &str, json: bool) -> String {
    let id: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("session-{id}.{}", if json { "json" } else { "md" })
}

/// Save `content` at `path`, owner-only (0600). A new file is created
/// exclusively, so nothing there is ever replaced; with `overwrite` an
/// existing file is replaced atomically (a fresh private file renamed over
/// it). Fails with `AlreadyExists` when the file is there and `overwrite`
/// is off, and for a folder or a missing parent folder (none is created).
pub fn save(path: &Path, content: &str, overwrite: bool) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    if path.as_os_str().is_empty() {
        return Err(Error::new(ErrorKind::InvalidInput, "no file name"));
    }
    if path.is_dir() {
        return Err(Error::new(ErrorKind::InvalidInput, "that is a folder"));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!("no folder {}", parent.display()),
        ));
    }
    // A symlink there (even a dangling one) counts as a file: it is never
    // followed, and replaced only on confirmation.
    let exists = std::fs::symlink_metadata(path).is_ok();
    if exists && !overwrite {
        return Err(Error::new(ErrorKind::AlreadyExists, "the file exists"));
    }
    if exists {
        return crate::paths::write_private(path, content.as_bytes());
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()
}
