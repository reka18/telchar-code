//! `/shared` (D105): the files phones shared with this session, the
//! bucket's `shared` items (D106), each with its size, id and the day it's
//! kept until, and `/shared save NAME [PATH]` (or its id) to copy one out
//! (into the project's `artifacts/` unless told where), never over a file
//! without asking; the copy is recorded on the item, so it's no longer
//! counted as unsaved.

use super::app::{Modal, Pick, PickItem, Picker};
use super::Runner;
use std::path::{Path, PathBuf};
use telchar_core::artifact::{self, Record, Source};
use telchar_core::session_bucket::{Buckets, SaveError, SharedFile};
use telchar_core::store::Store;

/// A size for people: bytes, then KB and MB (powers of 1000, one
/// decimal), as the phone's warnings say it.
pub(crate) fn size_text(n: u64) -> String {
    match n {
        0..=999 => format!("{n} bytes"),
        1_000..=999_999 => format!("{:.1} KB", n as f64 / 1e3),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

/// A date for people, in local time: `2027-01-04`.
pub(crate) fn date_text(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "?".into())
}

/// The bucket's shared items of session `id` (D106), by name.
pub(crate) fn shared_items(store: &Store, buckets: &Buckets, id: &str) -> Vec<Record> {
    let mut items: Vec<Record> = artifact::list(store, buckets, id)
        .into_iter()
        .filter(|r| r.source() == Source::Shared)
        .collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

/// What `/shared` shows for session `id`: each shared item with its size,
/// id and when it goes.
pub(crate) fn listing(store: &Store, buckets: &Buckets, id: &str) -> String {
    let items = shared_items(store, buckets, id);
    if items.is_empty() {
        return "No files were shared with this session. Share one from the phone's file picker."
            .into();
    }
    let mut out = format!(
        "Shared with this session ({}):",
        buckets
            .shared_dir(id)
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    );
    for r in &items {
        out.push_str(&format!(
            "\n  {}  {}  {}\n    {}",
            super::view::escape_controls(&r.name),
            size_text(r.size),
            r.id,
            super::artifacts::kept_text(r)
        ));
    }
    out.push_str("\n/shared save NAME [PATH] copies one out (into artifacts/ by default).");
    out
}

/// `/shared save ID [PATH]`: the arguments with the shared item's id
/// turned into its name, for [`parse_save`].
pub(crate) fn by_id(args: &str, items: &[Record]) -> Option<String> {
    let args = args.trim();
    let (first, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    items
        .iter()
        .find(|r| r.id == first)
        .map(|r| format!("{} {}", r.name, rest.trim()).trim_end().to_string())
}

/// `/shared save` arguments: the shared file they name (the longest name
/// that starts them, so names may have spaces), and the rest, the path.
pub(crate) fn parse_save<'a>(args: &'a str, files: &[SharedFile]) -> Option<(String, &'a str)> {
    let args = args.trim();
    files
        .iter()
        .filter(|f| {
            args == f.name
                || args
                    .strip_prefix(f.name.as_str())
                    .is_some_and(|r| r.starts_with(char::is_whitespace))
        })
        .max_by_key(|f| f.name.len())
        .map(|f| (f.name.clone(), args[f.name.len()..].trim()))
}

/// Where `/shared save NAME [PATH]` copies to: `PATH` (from the session's
/// folder `cwd`; into it, as `NAME`, when it's a folder or ends in `/`),
/// else `artifacts/NAME` in project `root`.
pub(crate) fn save_target(name: &str, path: &str, cwd: &Path, root: &Path) -> PathBuf {
    if path.is_empty() {
        return root.join("artifacts").join(name);
    }
    let expanded = match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest)),
        None => None,
    }
    .unwrap_or_else(|| PathBuf::from(path));
    let p = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    if path.ends_with('/') || p.is_dir() {
        p.join(name)
    } else {
        p
    }
}

/// Record a copy of shared file `name` of session `owner`, saved at
/// `path`, on its bucket item (D106).
pub(crate) fn record_shared_save(
    db: &Store,
    buckets: &Buckets,
    owner: &str,
    name: &str,
    path: &Path,
) {
    if let Some(r) = shared_items(db, buckets, owner)
        .into_iter()
        .find(|r| r.name == name)
    {
        let _ = artifact::record_save(
            db,
            owner,
            &r.id,
            artifact::Saved {
                path: path.display().to_string(),
                version: r.version,
                at: telchar_core::store::now(),
            },
        );
    }
}

/// A save waiting for the user to say whether it may replace a file.
pub(crate) struct Pending {
    pub name: String,
    pub dest: PathBuf,
}

impl Runner {
    /// The session whose bucket this tab's session uses.
    fn bucket_owner(&self) -> String {
        match (
            self.session.as_ref().and_then(|s| s.bucket_owner()),
            super::open_store(),
        ) {
            (Some(o), _) => o.to_string(),
            (None, db) => telchar_core::session_bucket::owner_of(db.as_ref(), &self.session_id),
        }
    }

    /// `/shared` and `/shared save NAME [PATH]`.
    pub(super) fn shared_command(&mut self, args: &str) {
        let buckets = Buckets::here();
        let owner = self.bucket_owner();
        let args = args.trim();
        if args.is_empty() || args == "list" {
            let Some(db) = super::open_store() else {
                self.app.error("the session store is unavailable");
                return;
            };
            let text = listing(&db, &buckets, &owner);
            self.app.notice(text);
            return;
        }
        let Some(rest) = args
            .strip_prefix("save")
            .filter(|r| r.is_empty() || r.starts_with(' '))
        else {
            self.app
                .notice("/shared lists the files shared with this session; /shared save NAME [PATH] copies one out");
            return;
        };
        let files = buckets.shared(&owner);
        // Its id names it too (D106).
        let named =
            super::open_store().and_then(|db| by_id(rest, &shared_items(&db, &buckets, &owner)));
        let rest = named.as_deref().unwrap_or(rest);
        let Some((name, path)) = parse_save(rest, &files) else {
            self.app.notice(if files.is_empty() {
                "No files were shared with this session.".to_string()
            } else {
                format!(
                    "No shared file is called that; /shared lists them ({}).",
                    files
                        .iter()
                        .map(|f| f.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
            return;
        };
        let cwd = self
            .session
            .as_ref()
            .map(|s| s.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone());
        let root = telchar_core::config::project_root(&cwd);
        let dest = save_target(&name, path, &cwd, &root);
        self.shared_save(&buckets, &owner, name, dest, false);
    }

    fn shared_save(
        &mut self,
        buckets: &Buckets,
        owner: &str,
        name: String,
        dest: PathBuf,
        overwrite: bool,
    ) {
        match buckets.save(owner, &name, &dest, overwrite) {
            Ok(p) => {
                // Recorded on its item: no longer unsaved (D106).
                if let Some(db) = super::open_store() {
                    record_shared_save(&db, buckets, owner, &name, &p);
                }
                let until = buckets.expires_at(owner).map(date_text).unwrap_or_default();
                self.app.notice(format!(
                    "Saved {name} to {}; the shared files are now kept until {until}.",
                    p.display()
                ));
            }
            Err(SaveError::Exists(p)) => {
                let items = vec![
                    PickItem {
                        id: "keep".into(),
                        label: "Keep it".into(),
                        detail: "nothing is saved".into(),
                        current: true,
                    },
                    PickItem {
                        id: "replace".into(),
                        label: "Replace it".into(),
                        detail: format!("with the shared {name}"),
                        current: false,
                    },
                ];
                let mut picker = Picker::new(
                    Pick::SharedOverwrite,
                    &format!("{} exists. Replace it?", p.display()),
                    items,
                );
                picker.filterable = false;
                self.shared_pending = Some(Pending { name, dest: p });
                self.app.modal = Some(Modal::Picker(picker));
            }
            Err(SaveError::NotFound) => self
                .app
                .notice(format!("{name} is no longer in the shared folder.")),
            Err(SaveError::Io(e)) => self.app.error(format!("couldn't save {name}: {e}")),
        }
    }

    /// The user chose whether a save replaces the file in its way.
    pub(super) fn shared_overwrite_picked(&mut self, id: &str) {
        let Some(p) = self.shared_pending.take() else {
            return;
        };
        if id != "replace" {
            self.app
                .notice(format!("Nothing saved; {} is unchanged.", p.dest.display()));
            return;
        }
        let owner = self.bucket_owner();
        self.shared_save(&Buckets::here(), &owner, p.name, p.dest, true);
    }
}

#[cfg(test)]
#[path = "shared_tests.rs"]
mod tests;
