//! A phone follows a terminal tab (D127, `docs/decisions/d127.md`;
//! #448). Once `/mobile` (or `/mobile pair`) has shown a tab's session on
//! a phone, the phone follows that tab: whatever session the tab shows
//! next is granted to it at once, through the gateway's grant, and the
//! terminal says so (`📱 now on iPhone`). The sessions it showed before
//! stay granted.
//!
//! Who follows is the tab's own state, in memory: it ends with the tab
//! (closing it, or Telchar exiting), and a new tab or a new Telchar starts
//! with no one following until `/mobile` runs in it, except a tab opened
//! from a followed one (`/new`, `/fork`, `/sessions` with tabs on), which
//! takes its followers. A revoked device
//! stops following; one paired again after a revoke doesn't follow until
//! `/mobile` shows it the tab again.

#![cfg_attr(not(all(unix, feature = "remote")), allow(dead_code))]

use super::bridge::Ev;
use telchar_core::remote::tap::Hub;
use tokio::sync::mpsc::UnboundedSender;

/// A device following a tab: its id, the name it paired with, and when it
/// was paired (a device paired again after a revoke is a new pairing,
/// which doesn't follow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Follower {
    pub id: String,
    pub name: String,
    pub paired: i64,
}

/// What `/mobile` is about to run on: its session, whether it's `/mobile
/// pair`, and each device's grant on the session before it ran (the device
/// and when it was granted).
#[derive(Debug, Clone, Default)]
pub(super) struct Before {
    pub session: String,
    pub pair: bool,
    pub grants: Vec<(String, i64)>,
}

/// One paired device as remote.db has it: id, name, when it was paired,
/// whether it's revoked, and when it was granted `session` (if it was).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Seen {
    pub id: String,
    pub name: String,
    pub paired: i64,
    pub revoked: bool,
    pub granted: Option<i64>,
}

/// The devices a `/mobile` that ran from `before` showed its session on,
/// by what remote.db says now (`now`): with plain `/mobile`, every paired
/// device holding the session (it shows the session on all of them); with
/// `/mobile pair`, only the one it paired (a grant new, or made again,
/// since `before`).
pub(super) fn shown_on(before: &Before, now: &[Seen]) -> Vec<Follower> {
    now.iter()
        .filter(|d| !d.revoked)
        .filter(|d| {
            d.granted.is_some_and(|g| {
                !before.pair
                    || !before
                        .grants
                        .iter()
                        .any(|(id, was)| id == &d.id && *was == g)
            })
        })
        .map(|d| Follower {
            id: d.id.clone(),
            name: d.name.clone(),
            paired: d.paired,
        })
        .collect()
}

/// `followers` with `more` added: a device already there takes its new
/// name and pairing.
pub(super) fn merged(followers: &[Follower], more: Vec<Follower>) -> Vec<Follower> {
    let mut out: Vec<Follower> = followers
        .iter()
        .filter(|f| !more.iter().any(|m| m.id == f.id))
        .cloned()
        .collect();
    out.extend(more);
    out
}

/// The `followers` still paired as they were when they started following
/// (`now` is remote.db's devices): a revoked one is dropped, and so is one
/// paired again since.
pub(super) fn still_paired(followers: &[Follower], now: &[Seen]) -> Vec<Follower> {
    followers
        .iter()
        .filter(|f| {
            now.iter()
                .any(|d| d.id == f.id && !d.revoked && d.paired == f.paired)
        })
        .cloned()
        .collect()
}

/// What the terminal says once the tab's session shows on `names`:
/// `📱 now on iPhone`, `📱 now on iPhone and iPad`.
pub(super) fn now_on(names: &[String]) -> Option<String> {
    let names: Vec<String> = names.iter().map(|n| printable(n)).collect();
    let list = match names.as_slice() {
        [] => return None,
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Some(format!("📱 now on {list}"))
}

/// What the terminal says once `/mobile` made `followers` follow the tab.
pub(super) fn following(followers: &[Follower]) -> Option<String> {
    let names: Vec<String> = followers.iter().map(|f| printable(&f.name)).collect();
    let list = match names.as_slice() {
        [] => return None,
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Some(format!(
        "📱 {list} now follows this tab: the sessions it shows next show there too, until the tab closes."
    ))
}

#[cfg(all(unix, feature = "remote"))]
fn printable(s: &str) -> String {
    telchar_core::remote::link::printable(s)
}

#[cfg(not(all(unix, feature = "remote")))]
fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(all(unix, feature = "remote"))]
mod io {
    use super::{Before, Follower, Seen};
    use telchar_core::remote::{self, store::Store};

    /// remote.db's paired devices (revoked ones too) and each one's grant
    /// on `session`; none when there's no remote.db (it's never created
    /// here).
    pub fn seen(session: &str) -> Vec<Seen> {
        let p = remote::db_path();
        if !p.exists() {
            return vec![];
        }
        let Ok(devices) = Store::open_unpruned(&p).and_then(|s| s.devices(true)) else {
            return vec![];
        };
        devices
            .into_iter()
            .map(|d| Seen {
                granted: d
                    .grants
                    .iter()
                    .find(|g| g.session == session)
                    .map(|g| g.granted),
                id: d.id,
                name: d.name,
                paired: d.paired,
                revoked: d.revoked.is_some(),
            })
            .collect()
    }

    /// Before `/mobile` runs in `session`.
    pub fn before(session: &str, pair: bool) -> Before {
        Before {
            session: session.to_string(),
            pair,
            grants: seen(session)
                .into_iter()
                .filter_map(|d| d.granted.map(|g| (d.id, g)))
                .collect(),
        }
    }

    /// Grant `session` to `followers` through the gateway, as `/mobile`
    /// does. The names of the devices it shows on.
    ///
    /// With no gateway to ask (stopped on purpose, or not answering for a
    /// moment), or an older one that doesn't know `follow`, the grant goes
    /// in remote.db itself, as the gateway would write it: a gateway reads
    /// grants from there on every request, so the phones have it once one
    /// answers; only the live `session_granted` is missed.
    pub async fn grant(session: String, followers: Vec<Follower>) -> Result<Vec<String>, String> {
        use remote::control::{self, Frame, Request};
        let devices: Vec<control::Follower> = followers
            .iter()
            .map(|f| control::Follower {
                id: f.id.clone(),
                paired: f.paired,
            })
            .collect();
        let asked = match remote::dir_path() {
            Ok(dir) => Some(
                control::call(
                    &dir,
                    Request::Follow {
                        session: session.clone(),
                        devices,
                    },
                )
                .await,
            ),
            Err(_) => None,
        };
        match asked {
            Some(Ok(Frame::Shared { devices })) => Ok(devices),
            Some(Ok(Frame::Error { message })) if message != OLDER_GATEWAY => Err(message),
            Some(Ok(Frame::Error { .. })) | Some(Err(_)) | None => {
                tokio::task::spawn_blocking(move || stored(&session, &followers))
                    .await
                    .map_err(|e| e.to_string())?
            }
            Some(Ok(f)) => Err(format!("the gateway said {f:?}")),
        }
    }

    /// What a gateway that can't read a request (one older than `follow`)
    /// answers.
    const OLDER_GATEWAY: &str = "bad request";

    /// [`grant`] in remote.db itself: only to a follower still paired as it
    /// was when it started following.
    pub(super) fn stored(session: &str, followers: &[Follower]) -> Result<Vec<String>, String> {
        use remote::store::{Control, GrantResult};
        let p = remote::db_path();
        if !p.exists() {
            return Ok(vec![]);
        }
        let s = Store::open_unpruned(&p).map_err(|e| e.to_string())?;
        let mut names = Vec::new();
        for f in followers {
            let same = s
                .device(&f.id)
                .ok()
                .flatten()
                .is_some_and(|d| d.revoked.is_none() && d.paired == f.paired);
            if !same {
                continue;
            }
            match s.grant(&f.id, session).map_err(|e| e.to_string())? {
                GrantResult::NotPaired => continue,
                GrantResult::Already => {}
                GrantResult::Added => {
                    let detail = format!("{} {session}", Control::NAME);
                    let _ = s.audit(Some(&f.id), "grant_followed", Some(session), Some(&detail));
                }
            }
            names.push(f.name.clone());
        }
        Ok(names)
    }
}

/// Before `/mobile` runs in `session`: each device's grant on it.
pub(super) fn before(session: &str, pair: bool) -> Before {
    #[cfg(all(unix, feature = "remote"))]
    return io::before(session, pair);
    #[cfg(not(all(unix, feature = "remote")))]
    Before {
        session: session.to_string(),
        pair,
        grants: vec![],
    }
}

/// After `/mobile` ran from `before` and ended well: the devices it showed
/// the session on, which follow the tab from now on.
pub(super) fn after(before: &Before) -> Vec<Follower> {
    #[cfg(all(unix, feature = "remote"))]
    return shown_on(before, &io::seen(&before.session));
    #[cfg(not(all(unix, feature = "remote")))]
    {
        let _ = before;
        vec![]
    }
}

/// `followers`, less those revoked or paired again since they started
/// following.
pub(super) fn current(followers: &[Follower]) -> Vec<Follower> {
    if followers.is_empty() {
        return vec![];
    }
    #[cfg(all(unix, feature = "remote"))]
    return still_paired(followers, &io::seen(""));
    #[cfg(not(all(unix, feature = "remote")))]
    vec![]
}

/// The tab now shows `session`: grant it to `followers` in the background,
/// once `hub` has told the gateway it holds the session (so a phone that
/// opens it at once finds it), and tell the tab (on `tx`) where it shows.
pub(super) fn follow(session: &str, followers: Vec<Follower>, hub: &Hub, tx: &UnboundedSender<Ev>) {
    if followers.is_empty() {
        return;
    }
    #[cfg(all(unix, feature = "remote"))]
    {
        let tx = tx.clone();
        let session = session.to_string();
        let hub = hub.clone();
        tokio::spawn(async move {
            // Not connected (no gateway): granted in remote.db at once.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), hub.sync()).await;
            match io::grant(session, followers).await {
                Ok(names) => {
                    if let Some(n) = now_on(&names) {
                        let _ = tx.send(Ev::Notice(n));
                    }
                }
                Err(e) => {
                    let _ = tx.send(Ev::Notice(format!(
                        "📱 couldn't show this session on the phones following this tab: {e}"
                    )));
                }
            }
        });
    }
    #[cfg(not(all(unix, feature = "remote")))]
    let _ = (session, hub, tx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: &str, granted: Option<i64>) -> Seen {
        Seen {
            id: id.into(),
            name: format!("Phone {id}"),
            paired: 1,
            revoked: false,
            granted,
        }
    }

    fn ids(f: &[Follower]) -> Vec<&str> {
        f.iter().map(|f| f.id.as_str()).collect()
    }

    // `/mobile`: every paired device holding the session follows, one
    // that had it already included; a revoked one, or one without it,
    // doesn't.
    #[test]
    fn plain_mobile_makes_every_device_showing_it_follow() {
        let before = Before {
            session: "ses_1".into(),
            pair: false,
            grants: vec![("a".into(), 5)],
        };
        let mut gone = seen("c", Some(9));
        gone.revoked = true;
        let now = [
            seen("a", Some(5)),
            seen("b", Some(9)),
            gone,
            seen("d", None),
        ];
        assert_eq!(ids(&shown_on(&before, &now)), ["a", "b"]);
    }

    // `/mobile pair`: only the device it paired (a grant new, or made
    // again), never one that already had the session.
    #[test]
    fn mobile_pair_makes_only_the_paired_device_follow() {
        let before = Before {
            session: "ses_1".into(),
            pair: true,
            grants: vec![("a".into(), 5), ("b".into(), 6)],
        };
        let now = [seen("a", Some(5)), seen("b", Some(8)), seen("c", Some(9))];
        assert_eq!(ids(&shown_on(&before, &now)), ["b", "c"]);
        // A pairing closed: nobody new.
        let now = [seen("a", Some(5)), seen("b", Some(6))];
        assert!(shown_on(&before, &now).is_empty());
    }

    #[test]
    fn a_revoked_or_paired_again_follower_stops() {
        let f = |id: &str, paired| Follower {
            id: id.into(),
            name: id.into(),
            paired,
        };
        let followers = [f("a", 1), f("b", 1), f("c", 1), f("d", 1)];
        let mut revoked = seen("b", None);
        revoked.revoked = true;
        let mut again = seen("c", None);
        again.paired = 2;
        let now = [seen("a", None), revoked, again];
        assert_eq!(ids(&still_paired(&followers, &now)), ["a"]);
    }

    #[test]
    fn merging_keeps_one_entry_per_device() {
        let f = |id: &str, name: &str| Follower {
            id: id.into(),
            name: name.into(),
            paired: 1,
        };
        let m = merged(
            &[f("a", "old"), f("b", "B")],
            vec![f("a", "new"), f("c", "C")],
        );
        let names: Vec<&str> = m.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["B", "new", "C"]);
    }

    #[test]
    fn the_notice_names_each_device() {
        assert_eq!(now_on(&[]), None);
        assert_eq!(now_on(&["iPhone".into()]).unwrap(), "📱 now on iPhone");
        assert_eq!(
            now_on(&["iPhone".into(), "iPad".into(), "Pixel".into()]).unwrap(),
            "📱 now on iPhone, iPad and Pixel"
        );
        // A name is the phone's to choose: no escapes reach the terminal.
        assert!(!now_on(&["a\x1b[2Jb".into()]).unwrap().contains('\x1b'));
    }
}
