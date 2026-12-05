//! A session's bucket from the phone (D106): its records, its content
//! and saving an item into the session's folder.
//!
//! - `GET /v1/sessions/{id}/artifacts`: the bucket, newest first.
//! - `GET /v1/sessions/{id}/artifacts/{aid}`: one record, with `history`
//!   (its versions) for a tool artifact. A gone item is still readable,
//!   with `gone: true`.
//! - `HEAD` and `GET /v1/sessions/{id}/artifacts/{aid}/content[?version=N]`:
//!   its bytes, with D105's rules ([`super::session_files::plan`]): the
//!   100 MiB cap, `confirmed=1` over 10 MiB, ranges and `etag`, the stall
//!   reset, `detail=low` refused. The type is the record's `mime`, with
//!   `nosniff`; HTML and SVG get [`crate::artifact::SANDBOX_CSP`]. Every
//!   item is checked as D105 checks a file ([`super::session_files::check`]):
//!   a `file` item that's now secret, protected or gone gets D105's
//!   refusals.
//! - `POST /v1/sessions/{id}/artifacts/{aid}/save`: a copy into the
//!   session's folder, `artifacts/NAME` by default, never over a file
//!   (409 `exists`), never outside the folder, never a secret or protected
//!   path; recorded in the item's `saved`. Saving is a use of the session.
//!
//! A device needs a grant on the session, checked again for each request;
//! another session's bucket is 404, as everywhere. A subagent's session
//! reads its root session's bucket.

use super::http::{Request, Response};
use super::routes::{
    bad, blocking, data_dirs, not_found, send_found, session_folder, sessions, share_session, Ctx,
    Reply, Sent,
};
use super::session_files as sf;
use crate::artifact::{self, SaveError};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

fn no_item() -> Response {
    Response::error(404, "not_found", "no such artifact in this session")
}

fn unavailable() -> Response {
    Response::error(
        500,
        "internal",
        "the machine couldn't read the session's artifacts",
    )
}

/// `GET /v1/sessions/{id}/artifacts`.
pub async fn list(ctx: Arc<Ctx>, id: &str) -> Reply {
    let Some(owner) = share_session(&ctx, id).await else {
        return not_found();
    };
    let (c, sid) = (ctx.clone(), id.to_string());
    let got = blocking(move || {
        let db = sessions(&c)?;
        announce(&c.owners, &db, &c.buckets, &sid, &owner);
        Some(artifact::list(&db, &c.buckets, &owner))
    })
    .await
    .flatten()
    .unwrap_or_default();
    (ctx.audit)("artifacts_listed", Some(id), None);
    Reply::Json(Response::ok(Value::Array(
        got.iter().map(artifact::Record::json).collect(),
    )))
}

/// `GET /v1/sessions/{id}/artifacts/{aid}`.
pub async fn show(ctx: Arc<Ctx>, id: &str, aid: &str) -> Reply {
    if !artifact::valid_id(aid) {
        return Reply::Json(no_item());
    }
    let Some(owner) = share_session(&ctx, id).await else {
        return not_found();
    };
    let (c, a, sid) = (ctx.clone(), aid.to_string(), id.to_string());
    let got = blocking(move || {
        let db = sessions(&c)?;
        let got = artifact::get(&db, &c.buckets, &owner, &a);
        announce(&c.owners, &db, &c.buckets, &sid, &owner);
        got
    })
    .await
    .flatten();
    let Some((rec, versions)) = got else {
        return Reply::Json(no_item());
    };
    let mut v = rec.json();
    if rec.source() == artifact::Source::Tool {
        v["history"] = json!(versions);
    }
    Reply::Json(Response::ok(v))
}

/// `version`: a positive number, or left out (the latest).
fn version_param(req: &Request) -> Result<Option<u32>, Response> {
    match req.param("version") {
        None => Ok(None),
        Some(v) => {
            let plain = !v.is_empty() && v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit());
            match plain.then(|| v.parse::<u32>().ok()).flatten() {
                Some(n) if n > 0 && !v.starts_with('0') => Ok(Some(n)),
                _ => Err(bad("version is a version's number, from 1")),
            }
        }
    }
}

/// `HEAD` and `GET /v1/sessions/{id}/artifacts/{aid}/content`.
pub async fn content(ctx: Arc<Ctx>, id: &str, aid: &str, req: &Request) -> Reply {
    let head = req.method == "HEAD";
    let fail = |r: Response| {
        if head {
            Reply::Raw(r.head_bytes())
        } else {
            Reply::Json(r)
        }
    };
    let version = match version_param(req) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let confirmed = match sf::confirmed(req) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let low = match super::low::wants_low(req) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    if !artifact::valid_id(aid) {
        return fail(no_item());
    }
    let Some(owner) = share_session(&ctx, id).await else {
        return fail(super::routes::not_found_response());
    };
    let (c, a, sid) = (ctx.clone(), aid.to_string(), id.to_string());
    let checked = blocking(move || {
        let db = sessions(&c).ok_or(None)?;
        let found = artifact::content_path(&db, &c.buckets, &owner, &a, version);
        announce(&c.owners, &db, &c.buckets, &sid, &owner);
        let (rec, path) = found.ok_or(Some(sf::Refused::NotFound))?;
        // In scope exactly: this item's file, at the path it was indexed
        // under (a file item whose folder became a link isn't it).
        let real = path
            .canonicalize()
            .map_err(|_| Some(sf::Refused::NotFound))?;
        if rec.source() == artifact::Source::File && real != path {
            return Err(Some(sf::Refused::NotFound));
        }
        let scope = sf::Scope {
            named: HashSet::from([real]),
            ..Default::default()
        };
        let guards = sf::Guards::new(&owner, &c.buckets, &data_dirs(&c));
        let mut found = sf::check(&path, &scope, &guards).map_err(Some)?;
        found.name = rec.name.clone();
        Ok((rec, found))
    })
    .await;
    let shown = format!(
        "{aid}{}",
        version.map_or(String::new(), |v| format!("@{v}"))
    );
    let (rec, found) = match checked {
        Some(Ok(x)) => x,
        Some(Err(Some(r))) => {
            if matches!(r, sf::Refused::Secret(_) | sf::Refused::Protected(_)) {
                (ctx.audit)("artifact_refused", Some(id), Some(&shown));
            }
            return fail(match r {
                sf::Refused::NotFound => no_item(),
                r => r.response(),
            });
        }
        _ => return fail(unavailable()),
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
            audit: ("artifact_checked", "artifact_opened"),
            mime: Some(rec.mime),
        },
    )
    .await
}

/// `POST /v1/sessions/{id}/artifacts/{aid}/save`: `{"version": N?,
/// "path": "…"?}`, answered `{"path"}`.
pub async fn save(ctx: Arc<Ctx>, id: &str, aid: &str, req: &Request) -> Reply {
    let body: Value =
        if req.body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(&req.body) {
                Ok(v @ Value::Object(_)) => v,
                _ => return Reply::Json(bad(
                    "the body is a JSON object: {\"version\": N, \"path\": \"…\"}, both optional",
                )),
            }
        };
    let version = match &body["version"] {
        Value::Null => None,
        v => match v.as_u64().filter(|n| *n > 0 && *n <= u32::MAX as u64) {
            Some(n) => Some(n as u32),
            None => return Reply::Json(bad("version is a version's number, from 1")),
        },
    };
    let path = match &body["path"] {
        Value::Null => None,
        Value::String(p)
            if !p.trim().is_empty() && p.len() <= sf::MAX_PATH && !p.contains('\0') =>
        {
            Some(p.clone())
        }
        _ => {
            return Reply::Json(bad(
                "path is a path inside the session's folder (at most 4 KiB), or left out",
            ))
        }
    };
    if !artifact::valid_id(aid) {
        return Reply::Json(no_item());
    }
    let Some(owner) = share_session(&ctx, id).await else {
        return not_found();
    };
    let held_dir = ctx
        .owners
        .held(id)
        .and_then(|h| h.info["directory"].as_str().map(PathBuf::from));
    let (c, sid, a) = (ctx.clone(), id.to_string(), aid.to_string());
    let done = blocking(move || -> Result<artifact::Saved, Response> {
        let db = sessions(&c).ok_or_else(unavailable)?;
        let folder = session_folder(held_dir, Some(&db), &sid)
            .ok_or_else(super::routes::not_found_response)?;
        let (rec, src) =
            artifact::content_path(&db, &c.buckets, &owner, &a, version).ok_or_else(no_item)?;
        let guards = sf::Guards::new(&owner, &c.buckets, &data_dirs(&c));
        // The source is checked as an open is: a file item that's now a
        // secret or one of Telchar's own is refused, never copied.
        let real = src.canonicalize().map_err(|_| no_item())?;
        if rec.source() == artifact::Source::File && real != src {
            return Err(no_item());
        }
        let scope = sf::Scope {
            named: HashSet::from([real]),
            ..Default::default()
        };
        sf::check(&src, &scope, &guards).map_err(|r| match r {
            sf::Refused::NotFound => no_item(),
            r => r.response(),
        })?;
        let dest =
            artifact::save_target(&folder, path.as_deref(), &rec.name).map_err(|e| match e {
                SaveError::Outside => Response::error(
                    400,
                    "bad_request",
                    "the path must be inside the session's folder",
                ),
                _ => no_item(),
            })?;
        if let Some(r) = guards.refuses(&dest, None) {
            return Err(r.response());
        }
        artifact::save(&db, &c.buckets, &owner, &a, version, &folder, &dest).map_err(|e| match e {
            SaveError::NotFound => no_item(),
            SaveError::Outside => Response::error(
                400,
                "bad_request",
                "the path must be inside the session's folder",
            ),
            SaveError::Exists(p) => {
                let mut r = Response::error(
                    409,
                    "exists",
                    &format!("{} already exists; it's never overwritten", p.display()),
                );
                r.body["error"]["path"] = json!(p.display().to_string());
                r
            }
            SaveError::Io(e) => Response::error(500, "internal", &format!("the copy failed: {e}")),
        })
    })
    .await;
    match done {
        Some(Ok(saved)) => {
            (ctx.audit)(
                "artifact_saved",
                Some(id),
                Some(&format!("{aid} {}", saved.path)),
            );
            Reply::Json(Response::ok(
                json!({"path": saved.path, "version": saved.version, "at": saved.at}),
            ))
        }
        Some(Err(e)) => {
            if matches!(e.status, 403) {
                (ctx.audit)("artifact_refused", Some(id), Some(aid));
            }
            Reply::Json(e)
        }
        None => Reply::Json(unavailable()),
    }
}

/// Tell the stream of session `id` (or of its root session `owner`) the
/// bucket's items that went unannounced (D106), when a process holds one
/// of them; otherwise they wait for whoever holds it next (the records
/// say gone meanwhile).
pub fn announce(
    owners: &super::owners::Owners,
    db: &crate::store::Store,
    buckets: &crate::session_bucket::Buckets,
    id: &str,
    owner: &str,
) {
    let Some(to) = [owner, id].into_iter().find(|s| owners.held(s).is_some()) else {
        artifact::list(db, buckets, owner);
        return;
    };
    let events: Vec<Value> = artifact::take_removed(db, buckets, owner)
        .iter()
        .map(|c| {
            let mut e = c.event();
            e["type"] = json!("artifact");
            e
        })
        .collect();
    if !events.is_empty() {
        owners.push_artifacts(to, &events);
    }
}

/// The bucket of session `id` as a session list shows it (D106):
/// `{items, expires_at, unsaved}`, or `None` with no items.
pub fn bucket_of(
    owners: &super::owners::Owners,
    db: &crate::store::Store,
    buckets: &crate::session_bucket::Buckets,
    id: &str,
) -> Option<Value> {
    let owner = crate::session_bucket::owner_of(Some(db), id);
    announce(owners, db, buckets, id, &owner);
    artifact::summary(db, buckets, &owner).map(|s| s.json())
}

/// The bucket's records, for a snapshot's `artifacts`.
pub fn records_of(
    owners: &super::owners::Owners,
    db: &crate::store::Store,
    buckets: &crate::session_bucket::Buckets,
    id: &str,
) -> Value {
    let owner = crate::session_bucket::owner_of(Some(db), id);
    announce(owners, db, buckets, id, &owner);
    Value::Array(
        artifact::list(db, buckets, &owner)
            .iter()
            .map(artifact::Record::json)
            .collect(),
    )
}
