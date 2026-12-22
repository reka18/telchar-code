//! The gateway's side of the owners (I9): the processes holding sessions,
//! connected over the control socket, and the devices following those
//! sessions' events.
//!
//! An owner's lines come in order, and the gateway handles them one at a
//! time, so a resume's replay (which the owner made under the lock that
//! numbers events) is followed exactly by the events after it: the
//! subscriber joins the live stream at the replay's line.
//!
//! Lines from an owner: `hold`, `info`, `event`, `release` (see
//! [`super::tap`]), and the answers `snapshot`, `replay`, `controlled`
//! and `sync`. Lines to it: `snapshot`, `subscribe`, `control` (a
//! device's request, Phase B), `control_grants` (which sessions devices
//! have control of) and `synced`.
//!
//! A `hold`'s and an `info`'s `info`, and a `release`, may carry `stored`:
//! whether the session is in the owner's own session store (#448). A
//! `release` with `stored: false` is the only thing that takes grants on
//! a session away.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// The most frames waiting for one subscriber: one that falls this far
/// behind is dropped, and resumes from its cursor.
pub const QUEUE: usize = 4096;

/// What an event stream sends next.
#[derive(Debug, Clone)]
pub enum Item {
    /// An SSE frame, ready to write.
    Frame(Arc<String>),
    /// The stream ends.
    End,
}

/// An SSE frame for `data`, with the SSE id `<epoch>:<seq>` when given.
pub fn frame(id: Option<&str>, data: &Value) -> Arc<String> {
    let kind = data["type"].as_str().unwrap_or("message");
    let mut s = String::new();
    if let Some(id) = id {
        s.push_str("id: ");
        s.push_str(id);
        s.push('\n');
    }
    s.push_str("event: ");
    s.push_str(kind);
    s.push_str("\ndata: ");
    s.push_str(&data.to_string());
    s.push_str("\n\n");
    Arc::new(s)
}

/// The frame for an enveloped event: its SSE id is `<epoch>:<seq>`.
pub fn event_frame(ev: &Value) -> Arc<String> {
    let id = match (ev["epoch"].as_str(), ev["seq"].as_u64()) {
        (Some(e), Some(s)) => Some(format!("{e}:{s}")),
        _ => None,
    };
    frame(id.as_deref(), ev)
}

/// The event in a frame [`event_frame`] made, when the frame has an SSE
/// id: the frames a stream's position moves on. `None` for one without
/// (a `reset`, a prompt sent again when a stream opens).
pub fn parse_frame(frame: &str) -> Option<Value> {
    let data = frame.strip_prefix("id: ")?.split_once("\ndata: ")?.1;
    serde_json::from_str(data.trim_end_matches('\n')).ok()
}

/// A `reset` (S5, S23): reload the session; the stream ends after it.
pub fn reset_frame(session: &str, reason: &str) -> Arc<String> {
    frame(
        None,
        &json!({"v": super::mirror::VERSION, "session": session, "type": "reset", "reason": reason}),
    )
}

/// A `session_granted` (D81): the device now has `session`; load it.
pub fn granted_frame(session: &str) -> Arc<String> {
    frame(
        None,
        &json!({"v": super::mirror::VERSION, "session": session, "type": "session_granted"}),
    )
}

/// How a control request to an owner ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Controlled {
    /// The owner's `controlled` line.
    Answered(Value),
    /// It never reached an owner: nothing was done.
    NotDone(String),
    /// It reached the owner, which may have acted on it before going
    /// quiet or away.
    Unknown(String),
}

/// The epoch a session no process holds has (S3).
pub const CLOSED_EPOCH: &str = "closed";

#[derive(Debug, Clone)]
pub struct Held {
    pub owner: u64,
    /// `tui`, `serve` or `acp`.
    pub kind: String,
    pub info: Value,
    pub busy: bool,
}

/// The sessions a device may follow: those it has grants on (D81: there's
/// no all-sessions grant).
pub type Granted = HashSet<String>;

struct Sub {
    tx: mpsc::Sender<Item>,
}

struct MachineSub {
    tx: mpsc::Sender<Item>,
    /// The device following.
    device: String,
    granted: Granted,
}

enum Waiting {
    Snapshot(oneshot::Sender<Result<Value, String>>),
    Subscribe {
        session: String,
        sub: Sub,
    },
    /// A control request's answer: the owner's whole `controlled` line.
    Control(oneshot::Sender<Value>),
}

struct Owner {
    tx: mpsc::UnboundedSender<String>,
    kind: String,
}

#[derive(Default)]
struct Inner {
    owners: HashMap<u64, Owner>,
    held: HashMap<String, Held>,
    waiting: HashMap<u64, (u64, Waiting)>,
    subs: HashMap<String, Vec<Sub>>,
    machine: Vec<MachineSub>,
    /// The sessions devices have control of, as owners are told.
    grants: Value,
}

/// Told the id of each session no process holds any more, and how it
/// went ([`Released`]).
pub type OnRelease = Box<dyn Fn(&str, Released) + Send + Sync>;

/// How a session stopped being held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    /// Its owner let it go with a `release` line, saying whether the
    /// session is in its own session store (`None` when it didn't say).
    ByOwner { stored: Option<bool> },
    /// Its owner's connection ended (the process exited, or the link or
    /// the gateway went): nothing is known about the session.
    Disconnected,
}

pub struct Owners {
    inner: Mutex<Inner>,
    next: AtomicU64,
    /// Set when the gateway stops: owner connections close.
    closing: tokio::sync::watch::Sender<bool>,
    released: Mutex<Option<OnRelease>>,
}

impl Default for Owners {
    fn default() -> Self {
        Owners {
            inner: Default::default(),
            next: AtomicU64::new(0),
            closing: tokio::sync::watch::channel(false).0,
            released: Mutex::new(None),
        }
    }
}

fn line(v: Value) -> String {
    let mut s = v.to_string();
    s.push('\n');
    s
}

/// Send to a subscriber; false when it's gone or too far behind.
fn give(tx: &mpsc::Sender<Item>, f: &Arc<String>) -> bool {
    tx.try_send(Item::Frame(f.clone())).is_ok()
}

impl Owners {
    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A new owner connection of `kind` (`tui`, `serve`, `acp`); its
    /// lines to send go to `tx`.
    pub fn connect(&self, kind: &str, tx: mpsc::UnboundedSender<String>) -> u64 {
        let id = self.id();
        let kind: String = kind
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(16)
            .collect();
        let mut g = self.inner.lock().unwrap();
        if !g.grants.is_null() {
            let _ = tx.send(line(g.grants.clone()));
        }
        g.owners.insert(id, Owner { tx, kind });
        id
    }

    /// Tell every owner which sessions devices have control of (C7): all
    /// of them, or these.
    pub fn set_control_grants(&self, all: bool, sessions: &[String]) {
        let v = json!({"op": "control_grants", "all": all, "sessions": sessions});
        let mut g = self.inner.lock().unwrap();
        g.grants = v.clone();
        for o in g.owners.values() {
            let _ = o.tx.send(line(v.clone()));
        }
    }

    /// Send a device's control request (`body`: `device`, and `command`
    /// or `id` and `answer`) to the owner holding `session`, with a
    /// deadline `deadline` from now, and wait for its `controlled` answer
    /// up to `grace` past the deadline. The owner never acts on a request
    /// it takes after the deadline, so [`Controlled::NotDone`] is
    /// definite; only an owner that took it in time and then neither
    /// answered nor went away within the grace leaves it
    /// [`Controlled::Unknown`].
    pub async fn control(
        &self,
        session: &str,
        body: Value,
        deadline: Duration,
        grace: Duration,
    ) -> Controlled {
        let (tx, rx) = oneshot::channel();
        {
            let mut g = self.inner.lock().unwrap();
            let Some(h) = g.held.get(session).cloned() else {
                return Controlled::NotDone("no process holds it now".into());
            };
            let req = self.id();
            let mut msg = body;
            msg["op"] = json!("control");
            msg["req"] = json!(req);
            msg["session"] = json!(session);
            msg["deadline_ms"] = json!(super::mirror::now_ms() + deadline.as_millis() as i64);
            g.waiting.insert(req, (h.owner, Waiting::Control(tx)));
            let sent = g
                .owners
                .get(&h.owner)
                .is_some_and(|o| o.tx.send(line(msg)).is_ok());
            if !sent {
                g.waiting.remove(&req);
                return Controlled::NotDone("the process holding it went".into());
            }
        }
        match tokio::time::timeout(deadline + grace, rx).await {
            Ok(Ok(v)) => Controlled::Answered(v),
            // Its connection ended with the request on it: it may have
            // acted before it went.
            Ok(Err(_)) => Controlled::Unknown("the process holding it went".into()),
            Err(_) => Controlled::Unknown("the process holding it didn't answer".into()),
        }
    }

    /// Call `f` with each session no process holds any more (released,
    /// or its owner gone), after the fact.
    pub fn on_release(&self, f: OnRelease) {
        *self.released.lock().unwrap() = Some(f);
    }

    fn tell_released(&self, sessions: &[String], how: Released) {
        if let Some(f) = &*self.released.lock().unwrap() {
            for s in sessions {
                f(s, how);
            }
        }
    }

    /// The owner's connection ended: its sessions are closed now, and
    /// their streams end (a client resuming gets `reset` `epoch`).
    pub fn disconnect(&self, owner: u64) {
        let gone = self.disconnect_locked(owner);
        self.tell_released(&gone, Released::Disconnected);
    }

    fn disconnect_locked(&self, owner: u64) -> Vec<String> {
        let mut g = self.inner.lock().unwrap();
        g.owners.remove(&owner);
        let gone: Vec<String> = g
            .held
            .iter()
            .filter(|(_, h)| h.owner == owner)
            .map(|(s, _)| s.clone())
            .collect();
        for s in &gone {
            g.held.remove(s);
            for sub in g.subs.remove(s).unwrap_or_default() {
                let _ = sub.tx.try_send(Item::End);
            }
        }
        g.waiting.retain(|_, (o, _)| *o != owner);
        gone
    }

    /// The gateway is stopping: every owner connection and event stream
    /// ends.
    pub fn close(&self) {
        // Nothing is held from here on, before any owner connection learns
        // the gateway is closing.
        let mut g = self.inner.lock().unwrap();
        g.held.clear();
        self.closing.send_replace(true);
        for (_, subs) in g.subs.drain() {
            for s in subs {
                let _ = s.tx.try_send(Item::End);
            }
        }
        for m in g.machine.drain(..) {
            let _ = m.tx.try_send(Item::End);
        }
        g.held.clear();
        g.waiting.clear();
    }

    /// Resolves once the gateway is stopping.
    pub async fn closed(&self) {
        let mut rx = self.closing.subscribe();
        let _ = rx.wait_for(|c| *c).await;
    }

    /// How many owners are connected.
    pub fn count(&self) -> usize {
        self.inner.lock().unwrap().owners.len()
    }

    /// One line from `owner`.
    pub fn handle(&self, owner: u64, v: &Value) {
        if self.handle_locked(owner, v) {
            let s = v["session"].as_str().unwrap_or("").to_string();
            let stored = v["stored"].as_bool();
            self.tell_released(&[s], Released::ByOwner { stored });
        }
    }

    /// [`Owners::handle`]; true when it let a session go.
    fn handle_locked(&self, owner: u64, v: &Value) -> bool {
        let session = v["session"].as_str().unwrap_or("").to_string();
        let mut guard = self.inner.lock().unwrap();
        let g = &mut *guard;
        let ours = |g: &Inner| g.held.get(&session).is_some_and(|h| h.owner == owner);
        match v["op"].as_str().unwrap_or("") {
            "hold" => {
                if !valid_id(&session) {
                    return false;
                }
                if g.held.get(&session).is_some_and(|h| h.owner != owner) {
                    // Another process holds it: the first keeps it.
                    return false;
                }
                let kind = g
                    .owners
                    .get(&owner)
                    .map(|o| o.kind.clone())
                    .unwrap_or_default();
                g.held.insert(
                    session.clone(),
                    Held {
                        owner,
                        kind,
                        info: v["info"].clone(),
                        busy: v["busy"].as_bool().unwrap_or(false),
                    },
                );
                // Followers of it while it was closed reload.
                for sub in g.subs.remove(&session).unwrap_or_default() {
                    give(
                        &sub.tx,
                        &reset_frame(&session, super::mirror::reason::EPOCH),
                    );
                    let _ = sub.tx.try_send(Item::End);
                }
            }
            "info" if ours(g) => {
                let h = g.held.get_mut(&session).unwrap();
                h.info = v["info"].clone();
                h.busy = v["busy"].as_bool().unwrap_or(h.busy);
            }
            "release" if ours(g) => {
                g.held.remove(&session);
                for sub in g.subs.remove(&session).unwrap_or_default() {
                    let _ = sub.tx.try_send(Item::End);
                }
                return true;
            }
            "event" if ours(g) => {
                let f = event_frame(&v["event"]);
                if let Some(subs) = g.subs.get_mut(&session) {
                    subs.retain(|s| give(&s.tx, &f));
                }
                g.machine
                    .retain(|m| !m.granted.contains(&session) || give(&m.tx, &f));
            }
            "sync" => {
                if let Some(o) = g.owners.get(&owner) {
                    let _ = o.tx.send(line(json!({"op": "synced", "req": v["req"]})));
                }
            }
            "controlled" => {
                let Some(req) = v["req"].as_u64() else {
                    return false;
                };
                if let Some((from, Waiting::Control(tx))) = g.waiting.remove(&req) {
                    if from == owner {
                        let _ = tx.send(v.clone());
                    }
                }
            }
            "snapshot" | "replay" => {
                let Some(req) = v["req"].as_u64() else {
                    return false;
                };
                let Some((from, w)) = g.waiting.remove(&req) else {
                    return false;
                };
                if from != owner {
                    return false;
                }
                match w {
                    Waiting::Control(_) => {}
                    Waiting::Snapshot(tx) => {
                        let _ = tx.send(match v["error"].as_str() {
                            Some(e) => Err(e.to_string()),
                            None => Ok(v["snapshot"].clone()),
                        });
                    }
                    Waiting::Subscribe { session, sub } => {
                        let held = g.held.get(&session).is_some_and(|h| h.owner == owner);
                        if !held || v["error"].is_string() {
                            let _ = sub.tx.try_send(Item::End);
                            return false;
                        }
                        if let Some(r) = v["reset"].as_str() {
                            give(&sub.tx, &reset_frame(&session, r));
                            let _ = sub.tx.try_send(Item::End);
                            return false;
                        }
                        let mut ok = true;
                        for e in v["events"].as_array().into_iter().flatten() {
                            ok &= give(&sub.tx, &event_frame(e));
                        }
                        // The open prompts it hasn't had (S6): no SSE id,
                        // so the client's position stays.
                        for e in v["resend"].as_array().into_iter().flatten() {
                            ok &= give(&sub.tx, &frame(None, e));
                        }
                        if ok {
                            g.subs.entry(session).or_default().push(sub);
                        } else {
                            let _ = sub.tx.try_send(Item::End);
                        }
                    }
                }
            }
            _ => {}
        }
        false
    }

    pub fn held(&self, session: &str) -> Option<Held> {
        self.inner.lock().unwrap().held.get(session).cloned()
    }

    pub fn all_held(&self) -> Vec<(String, Held)> {
        let g = self.inner.lock().unwrap();
        let mut v: Vec<_> = g.held.iter().map(|(k, h)| (k.clone(), h.clone())).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// Give the owner holding `session` artifact events the gateway
    /// noticed (D106: an item gone, found by a phone's request), for its
    /// stream. False when no process holds it.
    pub fn push_artifacts(&self, session: &str, events: &[Value]) -> bool {
        let g = self.inner.lock().unwrap();
        let Some(h) = g.held.get(session) else {
            return false;
        };
        g.owners.get(&h.owner).is_some_and(|o| {
            o.tx.send(line(
                json!({"op": "artifacts", "session": session, "events": events}),
            ))
            .is_ok()
        })
    }

    /// Ask the owner holding `session` for a snapshot.
    pub async fn snapshot(&self, session: &str) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut g = self.inner.lock().unwrap();
            let Some(h) = g.held.get(session).cloned() else {
                return Err("not held".into());
            };
            let req = self.id();
            g.waiting.insert(req, (h.owner, Waiting::Snapshot(tx)));
            let sent = g.owners.get(&h.owner).is_some_and(|o| {
                o.tx.send(line(
                    json!({"op": "snapshot", "req": req, "session": session}),
                ))
                .is_ok()
            });
            if !sent {
                g.waiting.remove(&req);
                return Err("the owner went".into());
            }
        }
        match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(Ok(r)) => r,
            _ => Err("the owner didn't answer".into()),
        }
    }

    /// Follow `session` after `cursor` (`<epoch>:<seq>`, or none for from
    /// now). Its replay, then its live events, go to `tx`. For a session
    /// no process holds: from the closed epoch, the stream waits (and
    /// gets `reset` when an owner takes it); from any other, `reset`.
    pub fn subscribe(&self, session: &str, cursor: Option<&str>, tx: mpsc::Sender<Item>) {
        let mut g = self.inner.lock().unwrap();
        let Some(h) = g.held.get(session).cloned() else {
            let epoch = cursor.and_then(|c| c.rsplit_once(':')).map(|(e, _)| e);
            if epoch.is_some_and(|e| e != CLOSED_EPOCH) {
                give(&tx, &reset_frame(session, super::mirror::reason::EPOCH));
                let _ = tx.try_send(Item::End);
            } else {
                g.subs
                    .entry(session.to_string())
                    .or_default()
                    .push(Sub { tx });
            }
            return;
        };
        let req = self.id();
        let sent = g.owners.get(&h.owner).is_some_and(|o| {
            o.tx.send(line(
                json!({"op": "subscribe", "req": req, "session": session, "cursor": cursor}),
            ))
            .is_ok()
        });
        if sent {
            g.waiting.insert(
                req,
                (
                    h.owner,
                    Waiting::Subscribe {
                        session: session.to_string(),
                        sub: Sub { tx },
                    },
                ),
            );
        } else {
            let _ = tx.try_send(Item::End);
        }
    }

    /// Follow, for `device`, every session in `granted`, from now on, and
    /// each one [`Owners::granted`] adds.
    pub fn subscribe_all(&self, device: &str, granted: Granted, tx: mpsc::Sender<Item>) {
        self.inner.lock().unwrap().machine.push(MachineSub {
            tx,
            device: device.to_string(),
            granted,
        });
    }

    /// `device` was just granted `session` (`/mobile` shared it, D81): its
    /// `GET /v1/events` streams follow it from now on, and each gets a
    /// `session_granted` event (no SSE id) to load it.
    pub fn granted(&self, device: &str, session: &str) {
        let f = granted_frame(session);
        let mut g = self.inner.lock().unwrap();
        g.machine.retain_mut(|m| {
            if m.device != device {
                return true;
            }
            m.granted.insert(session.to_string());
            give(&m.tx, &f)
        });
    }
}

/// A session id an owner may register: what the stores use.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(rx: &mut mpsc::Receiver<Item>) -> Vec<String> {
        let mut out = vec![];
        while let Ok(i) = rx.try_recv() {
            if let Item::Frame(f) = i {
                out.push(f.to_string());
            }
        }
        out
    }

    /// D81: a grant reaches only the device it's for. That device's
    /// machine streams (each of them) get one `session_granted` without an
    /// SSE id and then the session's events; another device's stream gets
    /// neither.
    #[test]
    fn a_grant_reaches_only_its_device() {
        let o = Owners::default();
        let (t1, mut r1) = mpsc::channel(16);
        let (t1b, mut r1b) = mpsc::channel(16);
        let (t2, mut r2) = mpsc::channel(16);
        o.subscribe_all("d1", Granted::new(), t1);
        o.subscribe_all("d1", Granted::new(), t1b);
        o.subscribe_all("d2", ["ses_b".to_string()].into(), t2);
        let (otx, _orx) = mpsc::unbounded_channel();
        let owner = o.connect("tui", otx);
        o.handle(
            owner,
            &json!({"op": "hold", "session": "ses_x", "info": {}}),
        );
        let ev = json!({"op": "event", "session": "ses_x",
                        "event": {"v": 1, "epoch": "e", "seq": 1, "session": "ses_x", "type": "notice"}});
        o.handle(owner, &ev);
        assert!(frames(&mut r1).is_empty(), "not granted yet");
        o.granted("d1", "ses_x");
        o.handle(owner, &ev);
        for r in [&mut r1, &mut r1b] {
            let f = frames(r);
            assert_eq!(f.len(), 2, "{f:?}");
            assert!(f[0].starts_with("event: session_granted\n"), "{}", f[0]);
            assert!(f[0].contains("\"session\":\"ses_x\""), "{}", f[0]);
            assert!(f[1].starts_with("id: e:1\n"), "{}", f[1]);
        }
        assert!(frames(&mut r2).is_empty(), "another device is told nothing");
    }
}
