//! A paired device's routes on `telchar/remote/1` (Phase A, S1–S3,
//! S12–S16, S18, S20, S23): the machine, its sessions, one session's
//! snapshot and messages, and the event streams. Every route checks the
//! device's grants: a session it has none for answers 404, never 403, and
//! the lists show only granted sessions (S2). Errors are `{"error":
//! {"code", "message"}}` (E1).
//!
//! A session a process holds is read from that process (through
//! [`Owners`]) and the session store; one no process holds is `closed`,
//! read-only, from the store (S3).
//!
//! # Control (Phase B, C1–C10)
//!
//! A device with a grant on a held session drives it through the process
//! holding it: messages and slash commands, abort, prompt answers, and the
//! agent, model and effort. Every grant is control (D62); there's no
//! watch-only grant. The device's grants are read again just before the
//! request goes to the owner, so a revoke that lands meanwhile wins (404). Every action is audited,
//! never its content (U1). Nothing outside a turn's own permission checks
//! is offered (C9): no shell, fork, delete, archive, environment or saved
//! rules.

use super::http::{Request, Response};
use super::owners::{Granted, Item, Owners, CLOSED_EPOCH};
use super::store::Grant;
use super::tap::{Answer, Command, Photo};
use super::uploads::{self, Ticket, Uploads};
use crate::permission::Reply as PermissionReply;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

/// What a device may use, as this machine supports it (S16): watching,
/// control, sending messages, photos with them, undo, changes, commands,
/// read state, light loading (`?media=meta` and the media route, D61),
/// low data mode's parts (`?detail=low`, a tool's output on demand, and
/// `?limit=` on the snapshot, D63), compression (framed event streams
/// and coded output pages, D64), and Claude Code's background agents
/// (`agents`, D109), the permission mode on `session_status`
/// (`permission_mode`, D113), changing it with the selection
/// (`permission_mode_change`, D113) and auto mode's blocks as
/// `auto_blocked` notices (`auto_blocked`, D113) and the step limit ask
/// (`step_limit_ask`, D120), and `origin` on a user message a message
/// from another agent started, live and in history (`history_origin`,
/// D123); no `terminal` or `push` yet.
pub const FEATURES: &[&str] = &[
    "watch",
    "control",
    "session_reply",
    "attachments",
    "undo",
    "diff",
    "jobs",
    "read_state",
    "media_meta",
    "detail_low",
    "tool_output",
    "snapshot_limit",
    "compression",
    "session_files",
    "share_upload",
    "artifacts",
    "claude_always",
    "agents",
    "ask_comment",
    "permission_mode",
    "permission_mode_change",
    "auto_blocked",
    "step_limit_ask",
    "history_origin",
];

/// The most photos one message may carry.
pub const MAX_PHOTOS: usize = 3;

/// The longest `message` a permission's `reject` may carry.
pub const MAX_REJECT_MESSAGE: usize = 4096;

/// The most closed sessions `GET /v1/sessions` lists from the store (the
/// held ones are always listed).
pub const LIST_CLOSED: usize = 200;

/// A page of `GET /v1/sessions/{id}/messages`: the default and the most.
pub const PAGE: usize = 50;
pub const MAX_PAGE: usize = 500;

/// Records a device action (no content): `(action, session, detail)`.
pub type Audit = Arc<dyn Fn(&str, Option<&str>, Option<&str>) + Send + Sync>;

/// What a route needs to know.
pub struct Ctx {
    pub node_id: String,
    pub machine: String,
    pub version: String,
    /// Where the machine can be reached now (D85), read when asked.
    pub here: Here,
    /// The device's grants.
    pub grants: Vec<Grant>,
    pub owners: Arc<Owners>,
    /// The session store, when there is one.
    pub sessions_db: Option<PathBuf>,
    /// The device: its id and name.
    pub device: String,
    pub device_name: String,
    /// The device's grants as they are now, read again; `None` once it's
    /// revoked or gone.
    pub recheck: Arc<dyn Fn() -> Option<Vec<Grant>> + Send + Sync>,
    /// Record a device action (no content): `(action, session, detail)`.
    pub audit: Audit,
    /// A control request's deadline at its owner, and how long past it
    /// the gateway waits for the answer.
    pub deadline: std::time::Duration,
    pub grace: std::time::Duration,
    /// The photos devices uploaded and haven't sent yet.
    pub uploads: Arc<Uploads>,
    /// Files devices are sharing with sessions (D105).
    pub shares: Arc<super::shares::Shares>,
    /// The gateway's places to send media from.
    pub places: super::light::Places,
    /// Where the turns' file checkpoints are (`<data>/file-history`).
    pub snapshots: PathBuf,
    /// Mark the device's read state of a session (D53): the mark kept.
    pub mark_read: MarkRead,
    /// The device's read marks, by session.
    pub read_marks: ReadMarks,
    /// The host of background sessions (D92), when this Telchar has one.
    pub hosting: Option<Arc<dyn super::hosting::Hosting>>,
    /// Grant this device a session it started (D81 amended).
    pub grant: super::hosting::GrantFn,
    /// How long a started or reopened session may take to come up.
    pub start_wait: std::time::Duration,
    /// The sessions' buckets (D105): their shared folders and last-used
    /// clocks.
    pub buckets: crate::session_bucket::Buckets,
    /// How long a file's transfer may send nothing before it's reset.
    pub stall: std::time::Duration,
}

/// The machine's home relay (`None` until it has one) and every direct
/// address, as the claim's `machine.addrs` lists them (D85).
pub type Reach = (Option<String>, Vec<String>);
/// Reads [`Reach`] now.
pub type Here = Arc<dyn Fn() -> Reach + Send + Sync>;

/// Keeps a device's read mark of a session: the mark kept.
pub type MarkRead = Arc<dyn Fn(&str, i64) -> Option<i64> + Send + Sync>;
/// A device's read marks, by session.
pub type ReadMarks = Arc<dyn Fn() -> std::collections::HashMap<String, i64> + Send + Sync>;

/// Whether a request is a photo's upload, whose body may be up to
/// [`super::http::MAX_UPLOAD`] (every other's is at most 64 KiB).
pub fn is_upload(method: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    method == "POST" && matches!(parts.as_slice(), ["", "v1", "sessions", _, "attachments"])
}

/// Whether a request is a piece of a shared file
/// (`PUT /v1/sessions/{id}/uploads/{uid}`), whose body may be up to
/// [`super::shares::CHUNK`].
pub fn is_share_piece(method: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    method == "PUT" && matches!(parts.as_slice(), ["", "v1", "sessions", _, "uploads", _])
}

pub enum Reply {
    Json(Response),
    /// An event stream: frames until it ends.
    Stream(mpsc::Receiver<Item>),
    /// One media item's bytes (`GET /v1/sessions/{id}/media/{ref}`).
    Media(super::light::Sending),
    /// An event stream as frames, each event compressed on its own (D64).
    Frames(mpsc::Receiver<Item>),
    /// One tool call's output, compressed whole (D64).
    Encoded(super::frames::Encoded),
    /// One of a session's files (D105), or its head alone.
    File(super::session_files::Sending),
    /// A response's bytes as they are: an error's head without its body,
    /// answering a `HEAD`.
    Raw(Vec<u8>),
}

pub(super) fn not_found() -> Reply {
    Reply::Json(Response::error(
        404,
        "not_found",
        "no such session or route",
    ))
}

/// Whether the device has a grant on `session`. A grant is control of
/// the session (D62), and always on one session (D81: there's no
/// all-sessions grant, and a `*` is no session's id).
pub fn has_grant(grants: &[Grant], session: &str) -> bool {
    grants.iter().any(|g| g.session == session)
}

fn granted(grants: &[Grant]) -> Granted {
    grants.iter().map(|g| g.session.clone()).collect()
}

/// The session store, read-only use; `None` when it doesn't exist (the
/// gateway never makes one).
pub(super) fn sessions(ctx: &Ctx) -> Option<crate::store::Store> {
    let p = ctx.sessions_db.as_ref().filter(|p| p.exists())?;
    crate::store::Store::open(p).ok()
}

pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok()
}

pub async fn route(ctx: Arc<Ctx>, req: &Request) -> Reply {
    route_with(ctx, req, None).await
}

/// [`route`], with the room the gateway took for a photo's upload before
/// its body was read ([`is_upload`]).
pub async fn route_with(ctx: Arc<Ctx>, req: &Request, ticket: Option<Ticket>) -> Reply {
    let parts: Vec<&str> = req.path.trim_end_matches('/').split('/').collect();
    let get = req.method == "GET";
    match parts.as_slice() {
        ["", "v1", "machine"] if get => {
            let (relay, addrs) = (ctx.here)();
            let hosting = super::hosting::machine(&ctx).await;
            let mut features: Vec<&str> = FEATURES.to_vec();
            if hosting.is_some() {
                features.push(super::hosting::FEATURE);
            }
            let mut body = json!({
                "id": ctx.node_id,
                "name": ctx.machine,
                "version": ctx.version,
                "protocol": 1,
                "features": features,
                // Where to reach the machine now (D85): a phone refreshes what
                // it kept from pairing, since the ports change on every start.
                "relay": relay.filter(|u| !u.trim().is_empty()),
                "addrs": addrs,
            });
            // Background sessions the phone can start (D92).
            if let Some(h) = hosting {
                body["hosting"] = h;
            }
            Reply::Json(Response::ok(body))
        }
        ["", "v1", "hosting", "folders"] if get => super::hosting::folders(ctx, req).await,
        ["", "v1", "sessions"] if req.method == "POST" => {
            super::hosting::start(ctx, &req.body).await
        }
        ["", "v1", "sessions"] if get => Reply::Json(list(ctx).await),
        ["", "v1", "events"] if get => {
            let low = match super::low::wants_low(req) {
                Ok(l) => l,
                Err(e) => return Reply::Json(e),
            };
            let (tx, rx) = mpsc::channel(super::owners::QUEUE);
            ctx.owners
                .subscribe_all(&ctx.device, granted(&ctx.grants), tx);
            events_reply(detail(rx, low), req)
        }
        ["", "v1", "sessions", id, rest @ ..] => {
            if !has_grant(&ctx.grants, id) {
                return not_found();
            }
            let id = id.to_string();
            match (get, rest) {
                (_, ["files", "open"]) if get || req.method == "HEAD" => {
                    open_file(ctx, &id, req).await
                }
                (_, ["artifacts", aid, "content"]) if get || req.method == "HEAD" => {
                    super::artifacts::content(ctx, &id, aid, req).await
                }
                (true, ["artifacts"]) => super::artifacts::list(ctx, &id).await,
                (true, ["artifacts", aid]) => super::artifacts::show(ctx, &id, aid).await,
                (false, ["artifacts", aid, "save"]) if req.method == "POST" => {
                    super::artifacts::save(ctx, &id, aid, req).await
                }
                (true, []) => show(ctx, &id, req).await,
                (true, ["messages"]) => messages(ctx, &id, req).await,
                (true, ["media", r @ ..]) => media(ctx, &id, r).await,
                (true, ["tools", call, "output"]) => {
                    coded(tool_output(ctx, &id, call, req).await, req)
                }
                (true, ["events"]) => events(ctx, &id, req).await,
                (true, ["config"]) => drive(ctx, &id, Drive::Read(Command::GetConfig)).await,
                (true, ["commands"]) => drive(ctx, &id, Drive::Read(Command::Commands)).await,
                // The device's own read state (D53).
                (false, ["read"]) if req.method == "PUT" => mark_read(ctx, &id, &req.body).await,
                (true, ["diff"]) => diff(ctx, &id, req).await,
                (true, ["jobs"]) => drive(ctx, &id, Drive::Read(Command::Jobs)).await,
                (true, ["agents"]) => drive(ctx, &id, Drive::Read(Command::Agents)).await,
                (true, ["jobs", jid, "output"]) => {
                    let offset = match req.param("offset").map(str::parse::<u64>) {
                        None => 0,
                        Some(Ok(n)) => n,
                        Some(Err(_)) => return Reply::Json(bad("offset is a non-negative number")),
                    };
                    let c = Command::JobOutput {
                        id: jid.to_string(),
                        offset,
                    };
                    coded(drive(ctx, &id, Drive::Read(c)).await, req)
                }
                (false, ["attachments"]) if req.method == "POST" => {
                    upload(ctx, &id, req, ticket).await
                }
                (false, ["attachments", aid]) if req.method == "DELETE" => {
                    delete_upload(ctx, &id, aid).await
                }
                (false, ["uploads"]) if req.method == "POST" => share_begin(ctx, &id, req).await,
                (true, ["uploads", uid]) => share_status(ctx, &id, uid).await,
                (false, ["uploads", uid]) if req.method == "PUT" => {
                    share_put(ctx, &id, uid, req).await
                }
                (false, ["uploads", uid]) if req.method == "DELETE" => {
                    share_delete(ctx, &id, uid).await
                }
                (false, ["open"]) if req.method == "POST" => super::hosting::open(ctx, &id).await,
                (false, ["stop"]) if req.method == "POST" => super::hosting::stop(ctx, &id).await,
                (false, rest) => match control_request(&req.method, rest, &req.body) {
                    Ok(Some(d)) => drive(ctx, &id, d).await,
                    Ok(None) => not_found(),
                    Err(e) => Reply::Json(e),
                },
                _ => not_found(),
            }
        }
        _ => not_found(),
    }
}

/// What a control route asks of the owner.
enum Drive {
    /// A read (the config, the commands, the jobs): not audited.
    Read(Command),
    /// A command, with its audit action and detail.
    Do(Command, &'static str, Option<String>),
    /// An answer to prompt `id`.
    Answer(String, Answer),
    /// A message, with the ids of the photos uploaded for it, and its
    /// audit detail.
    Message {
        text: String,
        client_id: Option<String>,
        photos: Vec<String>,
        /// The ids of finished uploads the message names (D105).
        shared: Vec<String>,
        detail: Option<String>,
    },
}

pub(super) fn bad(m: &str) -> Response {
    Response::error(400, "bad_request", m)
}

/// The body as a JSON object.
fn object(body: &[u8]) -> Result<serde_json::Map<String, Value>, Response> {
    if body.is_empty() {
        return Ok(Default::default());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err(bad("the body must be a JSON object")),
    }
}

/// A `client_id` (S26): 1 to 64 of `A-Z a-z 0-9 - _ .`.
fn valid_client_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// A control route's request (`rest` after the session id), checked;
/// `None` for no such route.
fn control_request(method: &str, rest: &[&str], body: &[u8]) -> Result<Option<Drive>, Response> {
    let o = || object(body);
    Ok(Some(match (method, rest) {
        ("POST", ["messages"]) => {
            let o = o()?;
            let photos = match o.get("attachments") {
                None | Some(Value::Null) => vec![],
                Some(Value::Array(a)) if a.len() <= MAX_PHOTOS => {
                    let mut ids: Vec<String> = Vec::new();
                    for p in a {
                        match p.get("id").and_then(Value::as_str) {
                            Some(id) if valid_upload_id(id) && !ids.iter().any(|i| i == id) => {
                                ids.push(id.to_string())
                            }
                            _ => {
                                return Err(bad(
                                    "attachments are up to 3 different uploads, as [{\"id\": \"att_…\"}]",
                                ))
                            }
                        }
                    }
                    ids
                }
                _ => {
                    return Err(bad(
                        "attachments are up to 3 different uploads, as [{\"id\": \"att_…\"}]",
                    ))
                }
            };
            let shared_bad = || {
                bad(&format!(
                    "shared is up to {} different finished uploads, as [{{\"id\": \"upl_…\"}}]",
                    super::shares::MAX_PER_MESSAGE
                ))
            };
            let shared = match o.get("shared") {
                None | Some(Value::Null) => vec![],
                Some(Value::Array(a)) if a.len() <= super::shares::MAX_PER_MESSAGE => {
                    let mut ids: Vec<String> = Vec::new();
                    for p in a {
                        match p.get("id").and_then(Value::as_str) {
                            Some(id)
                                if super::shares::valid_id(id) && !ids.iter().any(|i| i == id) =>
                            {
                                ids.push(id.to_string())
                            }
                            _ => return Err(shared_bad()),
                        }
                    }
                    ids
                }
                _ => return Err(shared_bad()),
            };
            // Photos and shared files may go without text (D61, D105):
            // it's then "", never anything made up.
            let carries = !photos.is_empty() || !shared.is_empty();
            let text = match o.get("text") {
                Some(Value::String(t)) if !t.trim().is_empty() => t.clone(),
                None | Some(Value::Null) if carries => String::new(),
                Some(Value::String(_)) if carries => String::new(),
                _ => {
                    return Err(bad(
                        "\"text\" is required, and not blank, unless photos or shared files are attached",
                    ))
                }
            };
            let client_id = match o.get("client_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(c)) if valid_client_id(c) => Some(c.clone()),
                _ => return Err(bad("client_id is 1 to 64 of A-Z a-z 0-9 - _ .")),
            };
            let slash = text.trim_start().starts_with('/');
            if slash && !shared.is_empty() {
                return Err(bad("shared files go with a prompt, not a slash command"));
            }
            let detail = [
                slash.then(|| "command".to_string()),
                (!photos.is_empty()).then(|| format!("photos={}", photos.len())),
                (!shared.is_empty()).then(|| format!("shared={}", shared.len())),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(",");
            Drive::Message {
                text,
                client_id,
                photos,
                shared,
                detail: (!detail.is_empty()).then_some(detail),
            }
        }
        ("POST", ["abort"]) => Drive::Do(Command::Abort, "abort", None),
        ("POST", ["undo"]) => Drive::Do(Command::Undo(true), "undo", None),
        ("POST", ["redo"]) => Drive::Do(Command::Undo(false), "redo", None),
        ("POST", ["background"]) => Drive::Do(Command::Background, "backgrounded", None),
        ("POST", ["jobs", jid, "cancel"]) => {
            Drive::Do(Command::CancelJob(jid.to_string()), "job_cancelled", None)
        }
        ("POST", ["agents", aid, "stop"]) => {
            // The agent's id as the detail, bounded (it's the device's).
            let detail: String = aid.chars().filter(|c| !c.is_control()).take(64).collect();
            Drive::Do(
                Command::StopAgent(aid.to_string()),
                "agent_stopped",
                Some(detail),
            )
        }
        ("POST", ["permissions", pid]) => {
            let o = o()?;
            let text = |k: &str| match o.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(m)) if m.len() <= MAX_REJECT_MESSAGE => {
                    Ok(Some(m.clone()).filter(|m| !m.trim().is_empty()))
                }
                _ => Err(bad(&format!("{k} is a string of at most 4 KiB"))),
            };
            let message = text("message")?;
            // What the person said with the answer (D112, `ask_comment`):
            // on a reject it is the reason, as `message` is.
            let comment = text("comment")?;
            let reply = match o.get("reply").and_then(Value::as_str) {
                Some("once") => PermissionReply::Once(comment),
                Some("session") => PermissionReply::Session(comment),
                Some("reject") => PermissionReply::Reject(message.or(comment)),
                // Only for a prompt Claude Code asks (D108): the session
                // that holds the prompt refuses it for any other.
                Some("always") => PermissionReply::Always(comment),
                _ => return Err(bad("reply must be once, session, always or reject")),
            };
            Drive::Answer(pid.to_string(), Answer::Permission(reply))
        }
        ("POST", ["questions", qid]) => {
            let o = o()?;
            let answers = if o.get("dismiss") == Some(&Value::Bool(true)) {
                None
            } else {
                match o
                    .get("answers")
                    .map(|a| serde_json::from_value::<Vec<Vec<String>>>(a.clone()))
                {
                    Some(Ok(a)) => Some(a),
                    _ => {
                        return Err(bad(
                            "answers must be a list of lists of strings, or dismiss: true",
                        ))
                    }
                }
            };
            Drive::Answer(qid.to_string(), Answer::Question(answers))
        }
        ("PUT", ["config"]) => {
            let o = o()?;
            let field = |k: &str| -> Result<Option<String>, Response> {
                match o.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(v)) if !v.trim().is_empty() && v.len() <= 256 => {
                        Ok(Some(v.trim().to_string()))
                    }
                    _ => Err(bad(&format!("{k} must be a string"))),
                }
            };
            let change = crate::selection::Change {
                agent: field("agent")?,
                model: field("model")?,
                effort: field("effort")?,
                permission_mode: field("permission_mode")?,
            };
            if change.is_empty() {
                return Err(bad("give agent, model, effort or permission_mode"));
            }
            // A mode Telchar never sets, or none at all, is refused here
            // (D113); whether it is available is the owner's to say.
            if let Some(m) = &change.permission_mode {
                crate::selection::permission_mode(m).map_err(|e| bad(&e))?;
            }
            let detail = [
                ("agent", &change.agent),
                ("model", &change.model),
                ("effort", &change.effort),
                ("permission_mode", &change.permission_mode),
            ]
            .iter()
            .filter(|(_, v)| v.is_some())
            .map(|(k, _)| *k)
            .collect::<Vec<_>>()
            .join(",");
            Drive::Do(Command::Config(change), "config_changed", Some(detail))
        }
        _ => return Ok(None),
    }))
}

/// Send a control route's request to the owner holding `id`, after
/// checking the device's grant again (a revoke that landed since the
/// request began wins), and answer as it does.
/// Send `body` (as `POST /v1/sessions/{id}/messages` takes it) to the
/// session (a phone-started session's first message, D92).
pub(super) async fn send_message(ctx: Arc<Ctx>, id: &str, body: &[u8]) -> Reply {
    match control_request("POST", &["messages"], body) {
        Ok(Some(d)) => drive(ctx, id, d).await,
        Ok(None) => not_found(),
        Err(e) => Reply::Json(e),
    }
}

async fn drive(ctx: Arc<Ctx>, id: &str, d: Drive) -> Reply {
    if ctx.owners.held(id).is_none() {
        return Reply::Json(Response::error(
            409,
            "closed",
            "no process holds this session; open it on the machine first",
        ));
    }
    // Checked again now, not as the request found it.
    let Some(grants) = (ctx.recheck)() else {
        return not_found();
    };
    if !has_grant(&grants, id) {
        return not_found();
    }
    let device = json!({"id": ctx.device, "name": ctx.device_name});
    // The photos a message takes, held for it until the owner answers.
    let mut claimed: Vec<String> = Vec::new();
    let is_message = matches!(d, Drive::Message { .. });
    let body = match d {
        Drive::Message {
            text,
            client_id,
            photos,
            shared,
            detail,
        } => {
            // The files it names: finished uploads of this device and
            // session, their files still there.
            let shared = if shared.is_empty() {
                vec![]
            } else {
                let (s, dev, sid) = (ctx.shares.clone(), ctx.device.clone(), id.to_string());
                match blocking(move || s.claim(&dev, &sid, &shared)).await {
                    Some(Ok(files)) => files
                        .into_iter()
                        .map(|f| super::tap::SharedFile {
                            id: f.id,
                            name: f.name,
                            path: f.path.display().to_string(),
                            bytes: f.bytes,
                        })
                        .collect(),
                    Some(Err(e)) => return Reply::Json(e),
                    None => {
                        return Reply::Json(Response::error(
                            500,
                            "internal",
                            "the machine couldn't read the shared files",
                        ))
                    }
                }
            };
            let attachments = if photos.is_empty() {
                vec![]
            } else {
                let (u, dev, sid, ids) = (
                    ctx.uploads.clone(),
                    ctx.device.clone(),
                    id.to_string(),
                    photos.clone(),
                );
                let got = blocking(move || u.claim(&dev, &sid, &ids)).await;
                match got {
                    Some(Ok(l)) => {
                        claimed = photos;
                        l.into_iter().map(photo).collect()
                    }
                    Some(Err(uploads::Refusal::InUse)) => {
                        return Reply::Json(Response::error(
                            409,
                            "busy",
                            "a photo is being sent with another message",
                        ))
                    }
                    Some(Err(uploads::Refusal::NotFound)) => return no_upload(),
                    _ => {
                        return Reply::Json(Response::error(
                            500,
                            "internal",
                            "the machine couldn't read the photo",
                        ))
                    }
                }
            };
            (ctx.audit)("prompt_sent", Some(id), detail.as_deref());
            let c = Command::Message {
                text,
                client_id,
                attachments,
                shared,
            };
            json!({"device": device, "command": c.json()})
        }
        Drive::Read(c) => json!({"device": device, "command": c.json()}),
        Drive::Do(c, action, detail) => {
            (ctx.audit)(action, Some(id), detail.as_deref());
            json!({"device": device, "command": c.json()})
        }
        Drive::Answer(pid, a) => {
            let detail = match &a {
                Answer::Permission(r) => match r {
                    PermissionReply::Once(_) => "once",
                    PermissionReply::Session(_) => "session",
                    PermissionReply::Always(_) => "always",
                    PermissionReply::Reject(_) => "reject",
                },
                Answer::Question(None) => "dismiss",
                Answer::Question(Some(_)) => "answers",
            };
            let action = match a {
                Answer::Permission(_) => "permission_reply",
                Answer::Question(_) => "question_reply",
            };
            (ctx.audit)(action, Some(id), Some(detail));
            json!({"device": device, "id": pid, "answer": a.json()})
        }
    };
    use super::owners::Controlled;
    // A permission mode only an owner that knows the field answers about
    // (D113): an older one ignores it.
    let wants_mode =
        body["command"]["kind"] == "config" && body["command"]["permission_mode"].is_string();
    let outcome = ctx.owners.control(id, body, ctx.deadline, ctx.grace).await;
    if !claimed.is_empty() {
        // Used when its turn started (202), and when nobody can tell
        // (504): never sent twice. Anything else leaves them to send again.
        let used = match &outcome {
            Controlled::Answered(l) => l["status"].as_u64() == Some(202),
            Controlled::Unknown(_) => true,
            Controlled::NotDone(_) => false,
        };
        ctx.uploads.finish(&claimed, used);
    }
    // A prompt from the phone is a use of the session (D105, D106).
    if is_message
        && matches!(&outcome, Controlled::Answered(l) if l["status"].as_u64() == Some(202))
    {
        touch_session(&ctx, id).await;
    }
    match outcome {
        Controlled::NotDone(e) => Reply::Json(Response::error(
            503,
            "unavailable",
            &format!("{e}; nothing was done"),
        )),
        Controlled::Unknown(e) => Reply::Json(Response::error(
            504,
            "outcome_unknown",
            &format!(
                "{e}; it may have been done: a message shows as its user_message (match client_id), an answer as prompt_resolved"
            ),
        )),
        Controlled::Answered(line) => {
            let status = line["status"].as_u64().unwrap_or(500) as u16;
            Reply::Json(match line.get("error").filter(|e| e.is_object()) {
                Some(e) => Response::error(
                    status,
                    e["code"].as_str().unwrap_or("internal"),
                    e["message"].as_str().unwrap_or(""),
                ),
                None if wants_mode && (200..300).contains(&status) && !knows_mode(&line["body"]) => {
                    Response::error(409, "unsupported", OLDER_OWNER)
                }
                None => super::http::Response {
                    status,
                    body: line["body"].clone(),
                },
            })
        }
    }
}

/// Why a permission mode change is refused when the owner's answer says
/// nothing of the mode: an older Telchar, which ignores the field.
pub const OLDER_OWNER: &str = "the session's owner doesn't know permission_mode (an older Telchar): the mode didn't change, though an agent, model or effort given with it may have; GET the config to see";

/// Whether an owner's answer to a config change speaks of the permission
/// mode: the mode now, or one waiting for the turn.
fn knows_mode(body: &Value) -> bool {
    body["permission_mode"].is_string() || body["pending"]["permission_mode"].is_string()
}

/// `PUT /v1/sessions/{id}/read {"seq"}`: the device has read up to that
/// record seq (D53); a mark only goes forward.
async fn mark_read(ctx: Arc<Ctx>, id: &str, body: &[u8]) -> Reply {
    let o = match object(body) {
        Ok(o) => o,
        Err(e) => return Reply::Json(e),
    };
    let Some(seq) = o.get("seq").and_then(Value::as_i64).filter(|n| *n >= 0) else {
        return Reply::Json(bad("seq is a non-negative integer: a message's record seq"));
    };
    let (f, sid) = (ctx.mark_read.clone(), id.to_string());
    match blocking(move || f(&sid, seq)).await.flatten() {
        Some(kept) => Reply::Json(Response::ok(json!({"read_seq": kept}))),
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't keep it",
        )),
    }
}

/// `GET /v1/sessions/{id}/diff?scope=turn|session` (D52): read from the
/// store and the snapshots, held or closed, after checking the grant
/// again.
async fn diff(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    let Some(scope) = super::changes::Scope::parse(req.param("scope")) else {
        return Reply::Json(bad("scope is turn or session"));
    };
    let Some(grants) = (ctx.recheck)() else {
        return not_found();
    };
    if !has_grant(&grants, id) {
        return not_found();
    }
    let held_dir = ctx
        .owners
        .held(id)
        .and_then(|h| h.info["directory"].as_str().map(str::to_string));
    let (c, sid) = (ctx.clone(), id.to_string());
    let got = blocking(move || -> Option<anyhow::Result<Value>> {
        let db = sessions(&c)?;
        let stored = db.get(&sid).ok().flatten();
        let dir = held_dir.or_else(|| stored.as_ref().map(|i| i.directory.clone()))?;
        let entries = db.entries(&sid).unwrap_or_default();
        let root = crate::config::project_root(std::path::Path::new(&dir));
        let Some(snaps) = crate::snapshot::Snapshots::new(&root, &c.snapshots) else {
            return Some(Ok(
                json!({"scope": "turn", "files": [], "diff": "", "truncated": false}),
            ));
        };
        let chain = crate::snapshot::session_chain(&db, &sid, &entries);
        Some(super::changes::answer(
            &entries, &chain, scope, &snaps, &root,
        ))
    })
    .await
    .flatten();
    match got {
        Some(Ok(v)) => Reply::Json(Response::ok(v)),
        Some(Err(_)) => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't read the session's snapshots",
        )),
        None => not_found(),
    }
}

/// An upload id as the gateway makes them: `att_` and 32 hex digits.
fn valid_upload_id(s: &str) -> bool {
    s.len() == 36 && s.starts_with("att_") && s[4..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn no_upload() -> Reply {
    Reply::Json(Response::error(
        404,
        "not_found",
        "no such photo: it isn't this device's in this session, it expired after an hour, or it was sent already; upload it again",
    ))
}

/// A photo read back for a message, for the owner.
fn photo(l: uploads::Loaded) -> Photo {
    Photo {
        bytes: l.bytes.len(),
        data: crate::media::base64(&l.bytes),
        id: l.id,
        mime: l.mime,
        name: l.name,
        width: l.width,
        height: l.height,
    }
}

/// `POST /v1/sessions/{id}/attachments`: a photo for a message to come
/// It's checked and cleaned ([`super::photo`]) before
/// it's kept, under the device's quota ([`Uploads::begin`]).
async fn upload(ctx: Arc<Ctx>, id: &str, req: &Request, ticket: Option<Ticket>) -> Reply {
    if ctx.owners.held(id).is_none() {
        return Reply::Json(Response::error(
            409,
            "closed",
            "no process holds this session; open it on the machine first",
        ));
    }
    let recheck = |ctx: &Ctx| -> Option<Reply> {
        let Some(grants) = (ctx.recheck)() else {
            return Some(not_found());
        };
        (!has_grant(&grants, id)).then(not_found)
    };
    if let Some(r) = recheck(&ctx) {
        return r;
    }
    let ticket = match ticket {
        Some(t) => t,
        None => match ctx.uploads.begin(&ctx.device, req.body.len()) {
            Ok(t) => t,
            Err(e) => return upload_refused(e),
        },
    };
    let cleaned = {
        let Ok(_one) = ctx.uploads.decoding.acquire().await else {
            return Reply::Json(Response::error(
                503,
                "unavailable",
                "the gateway is stopping",
            ));
        };
        let body = req.body.clone();
        blocking(move || super::photo::clean(&body)).await
    };
    let photo = match cleaned {
        Some(Ok(p)) => p,
        Some(Err(e)) => return Reply::Json(Response::error(e.status(), e.code(), e.message())),
        None => {
            return Reply::Json(Response::error(
                500,
                "internal",
                "the photo couldn't be read",
            ))
        }
    };
    // Revoked, or the session let go, while it was being cleaned.
    if let Some(r) = recheck(&ctx) {
        return r;
    }
    if ctx.owners.held(id).is_none() {
        return Reply::Json(Response::error(
            409,
            "closed",
            "no process holds this session; open it on the machine first",
        ));
    }
    let name = url::form_urlencoded::parse(req.query.as_bytes())
        .find(|(k, _)| k == "name")
        .map(|(_, v)| v.into_owned());
    let name = uploads::clean_name(name.as_deref(), photo.mime);
    let mime = photo.mime;
    let (u, sid) = (ctx.uploads.clone(), id.to_string());
    let kept = blocking(move || u.commit(ticket, &sid, photo, &name)).await;
    match kept {
        Some(Ok((_, mut info))) => {
            info["expires_in"] = json!(ctx.uploads.limits().ttl.as_secs());
            (ctx.audit)("photo_uploaded", Some(id), Some(mime));
            Reply::Json(Response::ok(info))
        }
        Some(Err(e)) => upload_refused(e),
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the photo couldn't be kept",
        )),
    }
}

fn upload_refused(e: uploads::Refusal) -> Reply {
    Reply::Json(match e {
        uploads::Refusal::Full(m) => Response::error(429, "too_many_uploads", &m),
        uploads::Refusal::NotFound => return no_upload(),
        uploads::Refusal::InUse => {
            Response::error(409, "busy", "a photo is being sent with another message")
        }
        uploads::Refusal::Io(_) => {
            Response::error(500, "internal", "the machine couldn't keep the photo")
        }
    })
}

/// `DELETE /v1/sessions/{id}/attachments/{aid}`: throw away a photo not
/// sent yet.
async fn delete_upload(ctx: Arc<Ctx>, id: &str, aid: &str) -> Reply {
    let (u, dev, sid, aid) = (
        ctx.uploads.clone(),
        ctx.device.clone(),
        id.to_string(),
        aid.to_string(),
    );
    match blocking(move || u.delete(&dev, &sid, &aid)).await {
        Some(true) => Reply::Json(Response::ok(json!({"deleted": true}))),
        _ => no_upload(),
    }
}

/// A session as the lists and snapshots show it. `scope` is always
/// `control` (D62): kept so the apps that read it needn't change.
pub(super) fn item(id: &str, info: &Value, busy: bool, owner: &str) -> Value {
    let mut v = json!({"id": id, "title": info["title"], "agent": info["agent"], "model": info["model"],
           "directory": info["directory"], "busy": busy, "owner": owner,
           "scope": super::store::Control,
           "agents": info["agents"].as_u64().unwrap_or(0)});
    // A held session's permission mode (D113), once its owner said.
    if let Some(m) = info["permission_mode"].as_str() {
        v["permission_mode"] = json!(m);
    }
    v
}

fn stored_info(i: &crate::store::Info) -> Value {
    json!({"title": i.title, "agent": i.agent, "model": i.model, "directory": i.directory})
}

/// `GET /v1/sessions`: the sessions the device has grants on, held ones
/// first (S12).
async fn list(ctx: Arc<Ctx>) -> Response {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let f = ctx.read_marks.clone();
    let marks = blocking(move || f()).await.unwrap_or_default();
    for (id, h) in ctx.owners.all_held() {
        if has_grant(&ctx.grants, &id) {
            seen.insert(id.clone());
            let mut v = item(&id, &h.info, h.busy, &h.kind);
            v["last_seq"] = h.info["history_seq"].as_i64().filter(|n| *n > 0).into();
            out.push(v);
        }
    }
    let c = ctx.clone();
    let closed = blocking(move || {
        let Some(db) = sessions(&c) else {
            return vec![];
        };
        let mut infos: Vec<crate::store::Info> = c
            .grants
            .iter()
            .filter_map(|g| db.get(&g.session).ok().flatten())
            .collect();
        infos.retain(|i| !seen.contains(&i.id));
        infos.truncate(LIST_CLOSED);
        infos
            .iter()
            .filter(|i| has_grant(&c.grants, &i.id))
            .map(|i| {
                let mut v = item(&i.id, &stored_info(i), false, "closed");
                v["last_seq"] = db.last_seq(&i.id).ok().filter(|n| *n > 0).into();
                v
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    out.extend(closed);
    for v in &mut out {
        let id = v["id"].as_str().unwrap_or("").to_string();
        v["read_seq"] = marks.get(&id).map_or(Value::Null, |n| json!(n));
    }
    // Each session's bucket, when it has items (D106), so the app can flag
    // one that expires soon.
    let (c, ids): (_, Vec<String>) = (
        ctx.clone(),
        out.iter()
            .map(|v| v["id"].as_str().unwrap_or("").to_string())
            .collect(),
    );
    let buckets = blocking(move || {
        let Some(db) = sessions(&c) else {
            return vec![None; ids.len()];
        };
        ids.iter()
            .map(|id| super::artifacts::bucket_of(&c.owners, &db, &c.buckets, id))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    for (v, b) in out.iter_mut().zip(buckets) {
        if let Some(b) = b {
            v["bucket"] = b;
        }
    }
    Response::ok(Value::Array(out))
}

/// `GET /v1/sessions/{id}`: a snapshot (S12, S18, S20, S23). Its messages
/// are the store's up to the history the owner's cursor covers; the
/// running turn's events all come after `events_seq`.
async fn show(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    let meta = match super::light::wants_meta(req) {
        Ok(m) => m,
        Err(e) => return Reply::Json(e),
    };
    let low = match super::low::wants_low(req) {
        Ok(l) => l,
        Err(e) => return Reply::Json(e),
    };
    let limit = match snapshot_limit(req) {
        Ok(l) => l,
        Err(e) => return Reply::Json(e),
    };
    // Opening the session on the phone is a use of it (D105, D106).
    touch_session(&ctx, id).await;
    if let Some(h) = ctx.owners.held(id) {
        let snap = match ctx.owners.snapshot(id).await {
            Ok(s) => s,
            Err(e) => {
                return Reply::Json(Response::error(
                    503,
                    "unavailable",
                    &format!("the session's owner didn't answer: {e}"),
                ))
            }
        };
        let upto = snap["history_seq"].as_i64().unwrap_or(0);
        let (c, sid) = (ctx.clone(), id.to_string());
        let ((messages, seqs, more), changed, artifacts) = blocking(move || {
            let (m, s, changed, a) = sessions(&c).map_or((vec![], vec![], 0, json!([])), |db| {
                let (m, s) = super::light::stored(&db, &sid, upto, meta);
                (
                    m,
                    s,
                    db.history_changed_seq(&sid, upto).unwrap_or(0),
                    super::artifacts::records_of(&c.owners, &db, &c.buckets, &sid),
                )
            });
            (newest(m, s, limit, low), changed, a)
        })
        .await
        .unwrap_or_else(|| (Default::default(), 0, json!([])));
        let info = &snap["info"];
        let mut v = item(id, info, snap["busy"].as_bool().unwrap_or(h.busy), &h.kind);
        v["effort"] = info["effort"].clone();
        v["epoch"] = snap["epoch"].clone();
        v["events_seq"] = snap["events_seq"].clone();
        v["last_seq"] = Some(upto).filter(|n| *n > 0).into();
        v["history_changed_seq"] = json!(changed);
        v["turn"] = snap["turn"].clone();
        if low {
            if let Some(partial) = v["turn"].get_mut("partial") {
                super::low::trim_messages(partial);
            }
        }
        v["messages"] = json!(messages);
        v["seqs"] = json!(seqs);
        if limit.is_some() {
            v["more"] = json!(more);
        }
        // The session's bucket (D106).
        v["artifacts"] = artifacts;
        return Reply::Json(Response::ok(v));
    }
    let (c, sid) = (ctx.clone(), id.to_string());
    let found = blocking(move || {
        let db = sessions(&c)?;
        let info = db.get(&sid).ok().flatten()?;
        let last = db.last_seq(&sid).unwrap_or(0);
        let changed = db.history_changed_seq(&sid, i64::MAX).unwrap_or(0);
        let (m, s) = super::light::stored(&db, &sid, i64::MAX, meta);
        let artifacts = super::artifacts::records_of(&c.owners, &db, &c.buckets, &sid);
        Some((
            info.clone(),
            newest(m, s, limit, low),
            last,
            changed,
            artifacts,
        ))
    })
    .await
    .flatten();
    let Some((info, (messages, seqs, more), last, changed, artifacts)) = found else {
        return not_found();
    };
    let mut v = item(id, &stored_info(&info), false, "closed");
    v["epoch"] = json!(CLOSED_EPOCH);
    v["events_seq"] = json!(0);
    v["last_seq"] = Some(last).filter(|n| *n > 0).into();
    v["history_changed_seq"] = json!(changed);
    v["turn"] = Value::Null;
    v["messages"] = json!(messages);
    v["seqs"] = json!(seqs);
    if limit.is_some() {
        v["more"] = json!(more);
    }
    v["usage"] = json!(info.usage);
    // The session's bucket (D106).
    v["artifacts"] = artifacts;
    Reply::Json(Response::ok(v))
}

/// A snapshot's `?limit=N` (D63): how many of the newest messages it
/// carries, 0 to [`MAX_PAGE`]. Without it, all of them; anything else is
/// 400.
fn snapshot_limit(req: &Request) -> Result<Option<usize>, Response> {
    let Some(v) = req.param("limit") else {
        return Ok(None);
    };
    let plain = !v.is_empty() && v.len() <= 3 && v.bytes().all(|b| b.is_ascii_digit());
    match v.parse::<usize>() {
        Ok(n) if plain && n <= MAX_PAGE => Ok(Some(n)),
        _ => Err(bad("limit is a number from 0 to 500")),
    }
}

/// The newest `limit` of a snapshot's messages (all of them without one),
/// with their seqs and whether older ones were left out; trimmed for low
/// detail when `low`. Paged as [`page`] pages `/messages`.
fn newest(
    mut messages: Vec<Value>,
    mut seqs: Vec<Option<i64>>,
    limit: Option<usize>,
    low: bool,
) -> (Vec<Value>, Vec<Option<i64>>, bool) {
    let (range, more) = match limit {
        Some(n) => page(&seqs, None, n),
        None => (0..seqs.len(), false),
    };
    messages.truncate(range.end);
    seqs.truncate(range.end);
    messages.drain(..range.start);
    seqs.drain(..range.start);
    if low {
        messages.iter_mut().for_each(super::low::trim_message);
    }
    (messages, seqs, more)
}

/// Which of a history's messages (by their `seqs`) a page carries: the
/// newest `limit` whose seq is below `before` (all, without `before`), as
/// a range, and whether older ones remain (D75).
///
/// A history opens with the messages that have no seq (a summary
/// checkpoint, or a provider's compacted window), and the numbered ones
/// follow in order ([`crate::store::history_with_seqs`]). Those leading
/// ones belong to every `before`: the page that reaches the start of the
/// history carries them, so the pages joined are the full history. They
/// come whole or not at all, since a page's first seq is where the next
/// one starts: a page that would cut them leaves them all for the next
/// page, and a page with nothing else carries them all even past `limit`.
pub(super) fn page(
    seqs: &[Option<i64>],
    before: Option<i64>,
    limit: usize,
) -> (std::ops::Range<usize>, bool) {
    let end = before.map_or(seqs.len(), |b| {
        seqs.iter()
            .position(|s| s.is_some_and(|x| x >= b))
            .unwrap_or(seqs.len())
    });
    let lead = seqs[..end].iter().take_while(|s| s.is_none()).count();
    let mut from = end.saturating_sub(limit);
    if 0 < from && from < lead {
        from = if lead < end { lead } else { 0 };
    }
    (from..end, from > 0)
}

/// An event stream's answer: frames when the request's `Accept` asks for
/// them (D64), else SSE.
fn events_reply(rx: mpsc::Receiver<Item>, req: &Request) -> Reply {
    if super::frames::wants_frames(req) {
        Reply::Frames(rx)
    } else {
        Reply::Stream(rx)
    }
}

/// A 200 answer that is one tool call's output, compressed whole when the
/// request's `Accept-Encoding` takes that (D64). Only those: an answer
/// that mixes sources is never compressed.
fn coded(reply: Reply, req: &Request) -> Reply {
    match reply {
        Reply::Json(r) if r.status == 200 => {
            let json = serde_json::to_vec(&r.body).unwrap_or_default();
            match super::frames::body(req, &json) {
                Some(e) => Reply::Encoded(e),
                None => Reply::Json(r),
            }
        }
        other => other,
    }
}

/// An event stream as the request asked for it: trimmed for low detail
/// (D63), or as it is.
fn detail(rx: mpsc::Receiver<Item>, low: bool) -> mpsc::Receiver<Item> {
    if low {
        super::low::stream(rx)
    } else {
        rx
    }
}

/// `GET /v1/sessions/{id}/tools/{call_id}/output?offset=N[&child=ID]`:
/// one page of a tool call's whole output (D63). A call of the running
/// turn is the newest with its id, so the process holding the session is
/// asked first, for what it has streamed or its result; any other comes
/// from the stored history. A subagent's call names its session in
/// `child`, which must be a session under this one.
async fn tool_output(ctx: Arc<Ctx>, id: &str, call: &str, req: &Request) -> Reply {
    let offset = match req.param("offset").map(str::parse::<u64>) {
        None => 0,
        Some(Ok(n)) => n,
        Some(Err(_)) => return Reply::Json(bad("offset is a non-negative number")),
    };
    let no_call = || {
        Reply::Json(Response::error(
            404,
            "not_found",
            "no such call in this session's history or its running turn",
        ))
    };
    let Some(call) = super::output::call_id(call) else {
        return no_call();
    };
    let child = match req.param("child") {
        None => None,
        Some(c) if super::owners::valid_id(c) && c != id => Some(c.to_string()),
        Some(_) => return no_call(),
    };
    let mut refused = None;
    if ctx.owners.held(id).is_some() {
        let c = Command::ToolOutput {
            id: call.clone(),
            child: child.clone(),
            offset,
        };
        match drive(ctx.clone(), id, Drive::Read(c)).await {
            Reply::Json(r) if r.status == 200 => return Reply::Json(r),
            // It couldn't say (503, 504): the history may still have it.
            Reply::Json(r) if r.status >= 500 => refused = Some(r),
            // Not in its running turn, or it let the session go meanwhile.
            _ => {}
        }
    }
    let (c, sid) = (ctx.clone(), id.to_string());
    let found = blocking(move || {
        let db = sessions(&c)?;
        let session = match child {
            Some(ch) if super::output::descends(&db, &ch, &sid) => ch,
            Some(_) => return None,
            None => sid,
        };
        super::output::stored(&db, &session, &call)
    })
    .await
    .flatten();
    match (found, refused) {
        (Some((text, error)), _) => Reply::Json(Response::ok(super::tap::text_page(
            &text,
            0,
            offset,
            false,
            Some(error),
        ))),
        // The owner couldn't say, and the history doesn't have it.
        (None, Some(r)) => Reply::Json(r),
        (None, None) => no_call(),
    }
}

/// `GET /v1/sessions/{id}/messages?limit=N&before=SEQ`: the newest `limit`
/// messages (50 by default, at most 500) whose record seq is below
/// `before`, oldest first, with `more` saying whether older ones remain.
/// The page that reaches the start has the history's leading messages
/// without a seq too ([`page`]), as a full snapshot has them.
async fn messages(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    let num = |k: &str| -> Result<Option<i64>, ()> {
        match req.param(k) {
            None => Ok(None),
            Some(v) => v
                .parse::<i64>()
                .ok()
                .filter(|n| *n >= 0)
                .map(Some)
                .ok_or(()),
        }
    };
    let meta = match super::light::wants_meta(req) {
        Ok(m) => m,
        Err(e) => return Reply::Json(e),
    };
    let low = match super::low::wants_low(req) {
        Ok(l) => l,
        Err(e) => return Reply::Json(e),
    };
    let (Ok(limit), Ok(before)) = (num("limit"), num("before")) else {
        return Reply::Json(Response::error(
            400,
            "bad_request",
            "limit and before are non-negative numbers",
        ));
    };
    let limit = (limit.unwrap_or(PAGE as i64) as usize).clamp(1, MAX_PAGE);
    let upto = match ctx.owners.held(id) {
        Some(h) => h.info["history_seq"].as_i64().unwrap_or(0),
        None => i64::MAX,
    };
    let held = ctx.owners.held(id).is_some();
    let (c, sid) = (ctx.clone(), id.to_string());
    let got = blocking(move || {
        let db = sessions(&c)?;
        if !held && db.get(&sid).ok().flatten().is_none() {
            return None;
        }
        let (m, s) = super::light::stored(&db, &sid, upto, meta);
        let (range, more) = page(&s, before, limit);
        let mut messages = m[range.clone()].to_vec();
        if low {
            messages.iter_mut().for_each(super::low::trim_message);
        }
        Some((messages, s[range].to_vec(), more))
    })
    .await
    .flatten();
    match got {
        Some((messages, seqs, more)) => Reply::Json(Response::ok(
            json!({"messages": messages, "seqs": seqs, "more": more}),
        )),
        None if held => Reply::Json(Response::ok(
            json!({"messages": [], "seqs": [], "more": false}),
        )),
        None => not_found(),
    }
}

/// `GET /v1/sessions/{id}/media/{seq}/{part}[/{n}]`: one media item of
/// the session's stored history, as its bytes (D61). A grant may read
/// it; a reference to nothing, or to a part that isn't media, is 404.
async fn media(ctx: Arc<Ctx>, id: &str, r: &[&str]) -> Reply {
    use super::light::Fetched;
    if super::light::parse_ref(r).is_none() {
        return not_found();
    }
    // A place to hold the bytes in, before they're read.
    let Some(place) = ctx.places.take().await else {
        return Reply::Json(Response::error(
            503,
            "unavailable",
            "the gateway is stopping",
        ));
    };
    let (c, sid) = (ctx.clone(), id.to_string());
    let r: Vec<String> = r.iter().map(|s| s.to_string()).collect();
    let got = blocking(move || {
        let db = sessions(&c)?;
        let r: Vec<&str> = r.iter().map(String::as_str).collect();
        Some(super::light::fetch(&db, &sid, &r))
    })
    .await
    .flatten();
    match got {
        Some(Fetched::Found(t, bytes)) => {
            Reply::Media(super::light::Sending::new(t, bytes, place))
        }
        Some(Fetched::TooLarge) => Reply::Json(Response::error(
            413,
            "too_large",
            "this item is over the most the machine sends",
        )),
        _ => Reply::Json(Response::error(
            404,
            "not_found",
            "no such media: the reference names nothing in this session's history, or a part that isn't media",
        )),
    }
}

/// `HEAD` or `GET /v1/sessions/{id}/files/open?path=PATH` (D105): one of
/// the session's files, checked by [`super::session_files`], after the
/// device's grant is checked again.
async fn open_file(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    use super::session_files as sf;
    let head = req.method == "HEAD";
    // A `HEAD` gets an error's head alone.
    let fail = |r: Response| {
        if head {
            Reply::Raw(r.head_bytes())
        } else {
            Reply::Json(r)
        }
    };
    let path = match sf::decode_path(&req.query) {
        Ok(p) => p,
        Err(m) => return fail(bad(m)),
    };
    let confirmed = match sf::confirmed(req) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let low = match super::low::wants_low(req) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    let Some(grants) = (ctx.recheck)() else {
        return fail(not_found_response());
    };
    if !has_grant(&grants, id) {
        return fail(not_found_response());
    }
    let held_dir = ctx
        .owners
        .held(id)
        .and_then(|h| h.info["directory"].as_str().map(PathBuf::from));
    let (c, sid, p) = (ctx.clone(), id.to_string(), path.clone());
    let checked = blocking(move || {
        let db = sessions(&c);
        let stored = db.as_ref().and_then(|d| d.get(&sid).ok().flatten());
        let folder = held_dir.or_else(|| stored.as_ref().map(|i| PathBuf::from(&i.directory)));
        // No such session at all.
        if folder.is_none() && stored.is_none() {
            return Err(sf::Refused::NotFound);
        }
        let scope = sf::scope(db.as_ref(), &sid, folder.as_deref(), &c.buckets);
        let data = data_dirs(&c);
        let owner = crate::session_bucket::owner_of(db.as_ref(), &sid);
        let guards = sf::Guards::new(&owner, &c.buckets, &data);
        sf::check(&p, &scope, &guards)
    })
    .await;
    let shown = path.display().to_string();
    let found = match checked {
        Some(Ok(f)) => f,
        Some(Err(r)) => {
            if matches!(r, sf::Refused::Secret(_) | sf::Refused::Protected(_)) {
                (ctx.audit)("file_refused", Some(id), Some(&shown));
            }
            return fail(r.response());
        }
        None => {
            return fail(Response::error(
                500,
                "internal",
                "the machine couldn't check the file",
            ))
        }
    };
    send_found(
        ctx,
        id,
        req,
        found,
        Sent {
            confirmed,
            low,
            shown,
            audit: ("file_checked", "file_opened"),
            mime: None,
        },
    )
    .await
}

/// The gateway's own data folders, protected from devices: the session
/// store's and the snapshots' parents.
pub(super) fn data_dirs(c: &Ctx) -> Vec<PathBuf> {
    let mut data: Vec<PathBuf> = c
        .sessions_db
        .iter()
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    data.extend(c.snapshots.parent().map(Path::to_path_buf));
    data
}

/// The folder session `id` works in: where the process holding it has
/// it, else the store's. `None` when there's no such session.
pub(super) fn session_folder(
    held: Option<PathBuf>,
    db: Option<&crate::store::Store>,
    id: &str,
) -> Option<PathBuf> {
    let stored = db.and_then(|d| d.get(id).ok().flatten());
    held.or_else(|| stored.map(|i| PathBuf::from(i.directory)))
}

/// How [`send_found`] sends a file.
pub(super) struct Sent {
    pub confirmed: bool,
    pub low: bool,
    /// What the audit log names.
    pub shown: String,
    /// The audit actions for a `HEAD` and a `GET`.
    pub audit: (&'static str, &'static str),
    /// The type to send in place of the one from the name (D106), sandboxed
    /// when it's HTML or SVG.
    pub mime: Option<String>,
}

/// Send `found` (checked) for `req` with D105's rules ([`super::session_files::plan`]):
/// held under one of the gateway's places, opened only as checked, audited,
/// and a `GET` is a use of session `id`.
pub(super) async fn send_found(
    ctx: Arc<Ctx>,
    id: &str,
    req: &Request,
    found: super::session_files::Found,
    sent: Sent,
) -> Reply {
    use super::session_files as sf;
    let head = req.method == "HEAD";
    let fail = |r: Response| {
        if head {
            Reply::Raw(r.head_bytes())
        } else {
            Reply::Json(r)
        }
    };
    let (status, mut headers, body) = match sf::plan(&found, req, head, sent.confirmed, sent.low) {
        sf::Plan::Error(r) => return fail(r),
        sf::Plan::Send {
            status,
            headers,
            body,
        } => (status, headers, body),
    };
    if let Some(mime) = &sent.mime {
        let mut typed = false;
        for (k, v) in headers.iter_mut() {
            if k == "content-type" {
                *v = mime.clone();
                typed = true;
            }
        }
        // HTML and SVG are drawn in a sandbox (D106).
        if typed && crate::artifact::sandboxed(mime) {
            headers.push((
                "content-security-policy".to_string(),
                crate::artifact::SANDBOX_CSP.to_string(),
            ));
        }
    }
    let shown = sent.shown;
    // A place to send from, held until the last byte goes.
    let place = match body {
        Some(_) => match ctx.places.take().await {
            Some(p) => Some(p),
            None => {
                return fail(Response::error(
                    503,
                    "unavailable",
                    "the gateway is stopping",
                ))
            }
        },
        None => None,
    };
    let body = match body {
        Some((start, len)) => {
            let f = found.clone();
            match blocking(move || sf::open(&f)).await {
                Some(Ok(file)) => Some((file, start, len)),
                // Replaced or changed since it was checked: as if missing.
                _ => return fail(sf::Refused::NotFound.response()),
            }
        }
        None => None,
    };
    (ctx.audit)(
        if head { sent.audit.0 } else { sent.audit.1 },
        Some(id),
        Some(&shown),
    );
    // Opening a file is a use of the session (D105, D106).
    if !head {
        touch_session(&ctx, id).await;
    }
    Reply::File(sf::Sending {
        head: sf::head_text(status, &headers),
        body,
        stall: ctx.stall,
        _place: place,
    })
}

/// The user used session `id` from the phone (D105, D106): its bucket's
/// clock (its root session's, for a subagent's) moves on.
pub(super) async fn touch_session(ctx: &Arc<Ctx>, id: &str) {
    let (c, sid) = (ctx.clone(), id.to_string());
    let _ = blocking(move || {
        let db = sessions(&c);
        c.buckets
            .touch(&crate::session_bucket::owner_of(db.as_ref(), &sid))
    })
    .await;
}

pub(super) fn not_found_response() -> Response {
    Response::error(404, "not_found", "no such session or route")
}

/// A device's request about session `id`'s shared files (D105), its
/// grant checked again; `None` when it's gone or the session doesn't
/// exist (404). The session's bucket: its own, or its root session's.
pub(super) async fn share_session(ctx: &Arc<Ctx>, id: &str) -> Option<String> {
    let grants = (ctx.recheck)()?;
    if !has_grant(&grants, id) {
        return None;
    }
    let held = ctx.owners.held(id).is_some();
    let (c, sid) = (ctx.clone(), id.to_string());
    blocking(move || {
        let db = sessions(&c);
        let stored = db
            .as_ref()
            .is_some_and(|d| d.get(&sid).ok().flatten().is_some());
        (held || stored).then(|| crate::session_bucket::owner_of(db.as_ref(), &sid))
    })
    .await
    .flatten()
}

/// `POST /v1/sessions/{id}/uploads`: start sharing a file (D105).
async fn share_begin(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    let b = match super::shares::Begin::parse(&req.body) {
        Ok(b) => b,
        Err(e) => return Reply::Json(e),
    };
    if share_session(&ctx, id).await.is_none() {
        return not_found();
    }
    let (s, dev, sid, b2) = (
        ctx.shares.clone(),
        ctx.device.clone(),
        id.to_string(),
        b.clone(),
    );
    match blocking(move || s.begin(&dev, &sid, &b2)).await {
        Some(Ok(v)) => {
            let detail = format!(
                "{} {}",
                v["id"].as_str().unwrap_or(""),
                v["name"].as_str().unwrap_or("")
            );
            (ctx.audit)("share_started", Some(id), Some(&detail));
            Reply::Json(Response {
                status: 201,
                body: v,
            })
        }
        Some(Err(e)) => Reply::Json(e),
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't start the upload",
        )),
    }
}

/// `GET /v1/sessions/{id}/uploads/{uid}`: where an upload stands.
async fn share_status(ctx: Arc<Ctx>, id: &str, uid: &str) -> Reply {
    if share_session(&ctx, id).await.is_none() {
        return not_found();
    }
    let (s, dev, sid, u, b) = (
        ctx.shares.clone(),
        ctx.device.clone(),
        id.to_string(),
        uid.to_string(),
        ctx.buckets.clone(),
    );
    match blocking(move || s.status(&dev, &sid, &u, &b)).await {
        Some(Ok(v)) => Reply::Json(Response::ok(v)),
        Some(Err(e)) => Reply::Json(e),
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't read the upload",
        )),
    }
}

/// `PUT /v1/sessions/{id}/uploads/{uid}?offset=N`: a piece.
async fn share_put(ctx: Arc<Ctx>, id: &str, uid: &str, req: &Request) -> Reply {
    use super::shares::Put;
    let offset = match req.param("offset").map(str::parse::<u64>) {
        Some(Ok(n)) => n,
        _ => return Reply::Json(bad("offset is where the piece starts, in bytes")),
    };
    let Some(bucket) = share_session(&ctx, id).await else {
        return not_found();
    };
    let (s, dev, sid, u, b, body) = (
        ctx.shares.clone(),
        ctx.device.clone(),
        id.to_string(),
        uid.to_string(),
        ctx.buckets.clone(),
        req.body.clone(),
    );
    let put = blocking(move || s.put(&dev, &sid, &u, offset, &body, &b, &bucket)).await;
    match put {
        Some(Put::Moved(v)) => Reply::Json(Response::ok(v)),
        Some(Put::Finished(v)) => {
            let detail = format!("{uid} {}", v["name"].as_str().unwrap_or(""));
            (ctx.audit)("share_finished", Some(id), Some(&detail));
            Reply::Json(Response::ok(v))
        }
        Some(Put::Again(v)) => Reply::Json(Response::ok(v)),
        Some(Put::Refused(e)) => Reply::Json(e),
        Some(Put::Failed(e)) => {
            let detail = format!("{uid} {}", e.body["error"]["code"].as_str().unwrap_or(""));
            (ctx.audit)("share_failed", Some(id), Some(&detail));
            Reply::Json(e)
        }
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't write the piece",
        )),
    }
}

/// `DELETE /v1/sessions/{id}/uploads/{uid}`: throw an upload away.
async fn share_delete(ctx: Arc<Ctx>, id: &str, uid: &str) -> Reply {
    if share_session(&ctx, id).await.is_none() {
        return not_found();
    }
    let (s, dev, sid, u) = (
        ctx.shares.clone(),
        ctx.device.clone(),
        id.to_string(),
        uid.to_string(),
    );
    match blocking(move || s.delete(&dev, &sid, &u)).await {
        Some(Ok(())) => {
            (ctx.audit)("share_deleted", Some(id), Some(uid));
            Reply::Json(Response::ok(json!({"deleted": true})))
        }
        Some(Err(e)) => Reply::Json(e),
        None => Reply::Json(Response::error(
            500,
            "internal",
            "the machine couldn't delete the upload",
        )),
    }
}

/// `GET /v1/sessions/{id}/events`, resuming after `Last-Event-ID` (S5).
async fn events(ctx: Arc<Ctx>, id: &str, req: &Request) -> Reply {
    let low = match super::low::wants_low(req) {
        Ok(l) => l,
        Err(e) => return Reply::Json(e),
    };
    let cursor = req
        .header("last-event-id")
        .filter(|c| super::client::Cursor::parse(c).is_some())
        .map(str::to_string);
    if ctx.owners.held(id).is_none() {
        let (c, sid) = (ctx.clone(), id.to_string());
        let exists =
            blocking(move || sessions(&c).is_some_and(|db| db.get(&sid).ok().flatten().is_some()))
                .await
                .unwrap_or(false);
        if !exists {
            return not_found();
        }
    }
    let (tx, rx) = mpsc::channel(super::owners::QUEUE);
    ctx.owners.subscribe(id, cursor.as_deref(), tx);
    events_reply(detail(rx, low), req)
}

#[cfg(test)]
mod tests {
    use super::super::store::Control;
    use super::*;
    use std::sync::Mutex;

    /// A session held by a fake owner, and what that owner was sent.
    fn held() -> (Arc<Owners>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let owners = Arc::new(Owners::default());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let id = owners.connect("tui", tx);
        owners.handle(id, &json!({"op": "hold", "session": "ses_a", "info": {}}));
        (owners, rx)
    }

    fn ctx(
        owners: Arc<Owners>,
        now: Option<Vec<Grant>>,
        audited: Arc<Mutex<Vec<String>>>,
        tmp: &tempfile::TempDir,
    ) -> Arc<Ctx> {
        Arc::new(Ctx {
            snapshots: tmp.path().join("snapshot"),
            mark_read: Arc::new(|_, s| Some(s)),
            read_marks: Arc::new(Default::default),
            hosting: None,
            grant: Arc::new(|_| false),
            start_wait: std::time::Duration::from_secs(1),
            buckets: crate::session_bucket::Buckets::new(tmp.path().join("sessions")),
            stall: super::super::session_files::STALL,
            uploads: Arc::new(
                Uploads::open(&tmp.path().join(uploads::DIR), Default::default()).unwrap(),
            ),
            shares: Arc::new(
                super::super::shares::Shares::open(
                    &tmp.path().join(super::super::shares::DIR),
                    Default::default(),
                )
                .unwrap(),
            ),
            places: Default::default(),
            node_id: "n".into(),
            machine: "m".into(),
            version: "v".into(),
            here: Arc::new(|| (None, vec![])),
            grants: vec![Grant {
                session: "ses_a".into(),
                scope: Control,
                granted: 0,
            }],
            owners,
            sessions_db: None,
            device: "d".into(),
            device_name: "Phone".into(),
            recheck: Arc::new(move || now.clone()),
            audit: Arc::new(move |a, _, _| audited.lock().unwrap().push(a.to_string())),
            deadline: super::super::tap::CONTROL_DEADLINE,
            grace: std::time::Duration::from_secs(20),
        })
    }

    fn post(path: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            path: path.into(),
            query: String::new(),
            headers: vec![],
            body: body.as_bytes().to_vec(),
        }
    }

    async fn status(r: Reply) -> (u16, Value) {
        match r {
            Reply::Json(r) => (r.status, r.body),
            _ => panic!("not JSON"),
        }
    }

    // D85: `GET /v1/machine` reads where the machine is at each request,
    // sends a blank relay as null, never "", and the addresses as given.
    #[tokio::test]
    async fn the_machine_says_where_it_is_at_each_request() {
        let tmp = tempfile::tempdir().unwrap();
        let (owners, _sent) = held();
        let base = ctx(owners, None, Arc::default(), &tmp);
        let addrs = vec!["192.168.1.20:61823".to_string(), "100.64.0.7:61823".into()];
        for (relay, want) in [
            (None, Value::Null),
            (Some(""), Value::Null),
            (Some("  "), Value::Null),
            (
                Some("https://relay.example.com/"),
                json!("https://relay.example.com/"),
            ),
        ] {
            let calls = Arc::new(Mutex::new(0));
            let (r, a, n) = (relay.map(String::from), addrs.clone(), calls.clone());
            let c = Arc::new(Ctx {
                here: Arc::new(move || {
                    *n.lock().unwrap() += 1;
                    (r.clone(), a.clone())
                }),
                snapshots: base.snapshots.clone(),
                mark_read: base.mark_read.clone(),
                read_marks: base.read_marks.clone(),
                hosting: None,
                grant: Arc::new(|_| false),
                start_wait: base.start_wait,
                buckets: base.buckets.clone(),
                stall: base.stall,
                uploads: base.uploads.clone(),
                shares: base.shares.clone(),
                places: base.places.clone(),
                node_id: base.node_id.clone(),
                machine: base.machine.clone(),
                version: base.version.clone(),
                grants: base.grants.clone(),
                owners: base.owners.clone(),
                sessions_db: None,
                device: base.device.clone(),
                device_name: base.device_name.clone(),
                recheck: base.recheck.clone(),
                audit: base.audit.clone(),
                deadline: base.deadline,
                grace: base.grace,
            });
            let mut get = post("/v1/machine", "");
            get.method = "GET".into();
            let (s, b) = status(route(c.clone(), &get).await).await;
            assert_eq!(s, 200, "{b}");
            assert_eq!(b["relay"], want, "{relay:?}");
            assert!(b.get("relay").is_some());
            assert_eq!(b["addrs"], json!(addrs));
            // Read for the machine only, not for other routes.
            let _ = route(c.clone(), &post("/v1/sessions/ses_a/abort", "")).await;
            assert_eq!(*calls.lock().unwrap(), 1);
        }
    }

    // The grant the request began with isn't trusted: it's read again
    // just before the owner is asked, and a revoke (none left), or a grant
    // on another session only, that landed meanwhile wins: 404, never 403
    // (D62: there's no watch grant to narrow to). Nothing reaches the
    // owner, and nothing is audited as done.
    #[tokio::test]
    async fn a_grant_that_changed_since_the_request_began_wins() {
        for (now, want) in [
            (None, 404),
            (Some(vec![]), 404),
            (
                Some(vec![Grant {
                    session: "ses_other".into(),
                    scope: Control,
                    granted: 0,
                }]),
                404,
            ),
        ] {
            let (owners, mut sent) = held();
            let audited = Arc::new(Mutex::new(vec![]));
            let tmp = tempfile::tempdir().unwrap();
            let c = ctx(owners, now.clone(), audited.clone(), &tmp);
            for (path, body) in [
                ("/v1/sessions/ses_a/messages", r#"{"text": "x"}"#),
                ("/v1/sessions/ses_a/abort", ""),
                ("/v1/sessions/ses_a/permissions/p", r#"{"reply": "once"}"#),
                ("/v1/sessions/ses_a/attachments", "\u{ff}\u{d8}"),
                (
                    "/v1/sessions/ses_a/messages",
                    r#"{"text": "x", "attachments": [{"id": "att_00000000000000000000000000000000"}]}"#,
                ),
            ] {
                let (s, b) = status(route(c.clone(), &post(path, body)).await).await;
                assert_eq!(s, want, "{now:?} {path} {b}");
            }
            assert!(sent.try_recv().is_err(), "the owner was asked nothing");
            assert!(audited.lock().unwrap().is_empty());
        }
    }

    // Bounded property: no body, however odd, panics a control route or
    // reaches the owner unchecked; each is answered 4xx or forwarded.
    #[test]
    fn control_bodies_never_panic() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(11);
        let pieces = [
            "{",
            "}",
            "[",
            "]",
            "\"text\"",
            ":",
            ",",
            "\"x\"",
            "null",
            "true",
            "1",
            "\"reply\"",
            "\"once\"",
            "\"always\"",
            "\"answers\"",
            "[[\"a\"]]",
            "\"dismiss\"",
            "\"agent\"",
            "\"client_id\"",
            "\"attachments\"",
            "\u{0}",
            "é",
            " ",
        ];
        let routes: [(&str, &[&str]); 5] = [
            ("POST", &["messages"]),
            ("POST", &["abort"]),
            ("POST", &["permissions", "p"]),
            ("POST", &["questions", "q"]),
            ("PUT", &["config"]),
        ];
        for _ in 0..2000 {
            let n = rng.gen_range(0..12);
            let body: String = (0..n)
                .map(|_| pieces[rng.gen_range(0..pieces.len())])
                .collect();
            let (m, rest) = routes[rng.gen_range(0..routes.len())];
            match control_request(m, rest, body.as_bytes()) {
                Ok(Some(_)) => {}
                Ok(None) => panic!("a route"),
                Err(r) => assert_eq!(r.status, 400, "{body}"),
            }
        }
    }
    // D64: an answer is compressed whole only where it's one command's
    // output. The jobs output route's is, when the request takes a
    // coding; the jobs list, from the same owner, never is.
    #[tokio::test]
    async fn a_commands_output_is_coded_and_the_list_of_commands_is_not() {
        let owners = Arc::new(Owners::default());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let id = owners.connect("tui", tx);
        owners.handle(id, &json!({"op": "hold", "session": "ses_a", "info": {}}));
        let page = json!({"output": "building target\n".repeat(4000), "offset": 0, "next": 64000,
                          "more": false, "running": true});
        let list = json!([{"id": "job_1", "command": "make all ".repeat(400), "background": true,
                           "running": true, "pid": 7}]);
        let (o, p, l) = (owners.clone(), page.clone(), list.clone());
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                let v: Value = serde_json::from_str(&line).unwrap();
                if v["op"] != "control" {
                    continue;
                }
                let body = match v["command"]["kind"].as_str() {
                    Some("job_output") => p.clone(),
                    _ => l.clone(),
                };
                o.handle(
                    id,
                    &json!({"op": "controlled", "req": v["req"], "status": 200, "body": body}),
                );
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let now = vec![Grant {
            session: "ses_a".into(),
            scope: Control,
            granted: 0,
        }];
        let c = ctx(owners, Some(now), Arc::default(), &tmp);
        let get = |path: &str, coding: Option<&str>| Request {
            method: "GET".into(),
            path: path.into(),
            query: String::new(),
            headers: coding
                .map(|c| vec![("accept-encoding".to_string(), c.to_string())])
                .unwrap_or_default(),
            body: vec![],
        };
        let out = "/v1/sessions/ses_a/jobs/job_1/output";
        for coding in ["zstd", "gzip"] {
            match route(c.clone(), &get(out, Some(coding))).await {
                Reply::Encoded(e) => {
                    assert_eq!((e.status, e.encoding.name()), (200, coding));
                    let plain = super::super::frames::decode(&e.body, coding, 1 << 20).unwrap();
                    assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap(), page);
                    assert!(e.body.len() * 20 < plain.len());
                }
                _ => panic!("{coding}: not coded"),
            }
        }
        assert_eq!(
            status(route(c.clone(), &get(out, None)).await).await,
            (200, page)
        );
        assert_eq!(
            status(route(c.clone(), &get(out, Some("br"))).await)
                .await
                .0,
            200
        );
        let jobs = "/v1/sessions/ses_a/jobs";
        assert_eq!(
            status(route(c.clone(), &get(jobs, Some("zstd, gzip"))).await).await,
            (200, list)
        );
    }

    /// A history of `lead` messages without a seq, then `n` numbered from
    /// `start` in steps of `step`.
    fn history(lead: usize, n: usize, start: i64, step: i64) -> Vec<Option<i64>> {
        std::iter::repeat_n(None, lead)
            .chain((0..n as i64).map(|i| Some(start + i * step)))
            .collect()
    }

    /// Pages `seqs` back from the newest as a phone does, checking each
    /// page's rules; returns the pages joined.
    fn walk(seqs: &[Option<i64>], first: usize, limit: usize) -> Vec<Option<i64>> {
        let (mut range, mut more) = page(seqs, None, first);
        let mut out: Vec<Option<i64>> = vec![];
        for _ in 0..=seqs.len() + 1 {
            let got = &seqs[range.clone()];
            let lead = got.iter().take_while(|s| s.is_none()).count();
            assert!(got[lead..].iter().all(Option::is_some), "{seqs:?}");
            assert!(!more || lead == 0, "{seqs:?} {first}/{limit}: {got:?}");
            let cap = if out.is_empty() { first } else { limit };
            assert!(got.len() <= cap || lead == got.len(), "{seqs:?}: {got:?}");
            out.splice(0..0, got.iter().copied());
            if !more {
                return out;
            }
            // The phone's next `before`: the page's first seq, or (after
            // an empty `limit=0` snapshot) none.
            let before = got.first().map(|s| s.unwrap());
            (range, more) = page(seqs, before, limit);
            if before.is_none() && got.is_empty() {
                assert!(!range.is_empty() || seqs.is_empty());
            }
        }
        panic!("{seqs:?}: paging never ended");
    }

    #[test]
    fn a_page_carries_the_leading_messages_only_when_it_reaches_them() {
        let h = history(1, 3, 10, 1); // [-, 10, 11, 12]
        assert_eq!(page(&h, None, 40), (0..4, false));
        assert_eq!(page(&h, None, 3), (1..4, true));
        assert_eq!(page(&h, Some(12), 2), (1..3, true));
        assert_eq!(page(&h, Some(12), 3), (0..3, false));
        assert_eq!(page(&h, Some(11), 1), (1..2, true));
        // The regression: the page that reaches the start has the summary.
        assert_eq!(page(&h, Some(10), 1), (0..1, false));
        assert_eq!(page(&h, Some(10), 40), (0..1, false));
        // Below every seq, and before seqs the history doesn't have.
        assert_eq!(page(&h, Some(0), 40), (0..1, false));
        assert_eq!(page(&h, Some(5), 1), (0..1, false));
        assert_eq!(page(&h, Some(99), 40), (0..4, false));
        // Nothing but the summary.
        let only = history(1, 0, 0, 1);
        assert_eq!(page(&only, None, 1), (0..1, false));
        assert_eq!(page(&only, None, 0), (1..1, true));
        assert_eq!(page(&only, Some(1), 1), (0..1, false));
        // No history at all.
        assert_eq!(page(&[], None, 1), (0..0, false));
        assert_eq!(page(&[], Some(3), 1), (0..0, false));
        // No summary: as before.
        let plain = history(0, 3, 1, 1);
        assert_eq!(page(&plain, Some(3), 1), (1..2, true));
        assert_eq!(page(&plain, Some(2), 1), (0..1, false));
        assert_eq!(page(&plain, Some(1), 1), (0..0, false));
    }

    #[test]
    fn a_window_without_seqs_is_never_split() {
        let h = history(3, 2, 7, 1); // [-, -, -, 7, 8]
        assert_eq!(page(&h, None, 1), (4..5, true));
        assert_eq!(page(&h, None, 2), (3..5, true));
        assert_eq!(page(&h, None, 3), (3..5, true), "would cut the window");
        assert_eq!(page(&h, None, 4), (3..5, true), "would cut the window");
        assert_eq!(page(&h, None, 5), (0..5, false));
        assert_eq!(page(&h, None, 0), (5..5, true));
        // Alone, it comes whole, past the limit.
        assert_eq!(page(&h, Some(7), 1), (0..3, false));
        assert_eq!(page(&h, Some(8), 2), (3..4, true));
        assert_eq!(page(&h, Some(8), 4), (0..4, false));
    }

    /// Bounded property: any history shape, any first limit (the
    /// snapshot's, 0 included) and page limit, paged back to the start,
    /// is the whole history, with every page within the rules.
    #[test]
    fn pages_joined_are_the_history() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(75);
        for _ in 0..20_000 {
            let h = history(
                rng.gen_range(0..5),
                rng.gen_range(0..30),
                rng.gen_range(1..5),
                rng.gen_range(1..4),
            );
            let (first, limit) = (rng.gen_range(0..12), rng.gen_range(1..12));
            if first == 0 && h.is_empty() {
                continue;
            }
            assert_eq!(walk(&h, first.max(1), limit), h, "{first}/{limit}");
            // A random `before` never gives anything at or above it, and
            // gives the leading ones exactly when it reaches the start.
            let b = rng.gen_range(0..140);
            let (r, more) = page(&h, Some(b), limit);
            assert!(h[r.clone()].iter().flatten().all(|s| *s < b));
            let lead = h.iter().take_while(|s| s.is_none()).count();
            assert_eq!(more, r.start > 0);
            assert!(r.start == 0 || r.start >= lead);
        }
    }
}
