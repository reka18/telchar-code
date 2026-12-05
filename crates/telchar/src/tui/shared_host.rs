//! `/shared` (D105): the files phones shared with this session, each with
//! its size and the date its bucket goes if the session isn't used again,
//! and `/shared save NAME [PATH]` to copy one out (into the project's
//! `artifacts/` unless told where), never over a file without asking.

use super::app::{Modal, Pick, PickItem, Picker};
use super::Runner;
use std::path::{Path, PathBuf};
use telchar_core::session_bucket::{Buckets, SaveError, SharedFile};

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

/// What `/shared` shows for session `id`.
pub(crate) fn listing(buckets: &Buckets, id: &str) -> String {
    let files = buckets.shared(id);
    if files.is_empty() {
        return "No files were shared with this session. Share one from the phone's file picker."
            .into();
    }
    let until = buckets
        .expires_at(id)
        .map(date_text)
        .unwrap_or_else(|| "?".into());
    let mut out = format!(
        "Shared with this session ({}), kept until {until} unless the session is used again:",
        buckets
            .shared_dir(id)
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    );
    for f in &files {
        out.push_str(&format!("\n  {}  {}", f.name, size_text(f.bytes)));
    }
    out.push_str("\n/shared save NAME [PATH] copies one out (into artifacts/ by default).");
    out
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

/// A save waiting for the user to say whether it may replace a file.
pub(crate) struct Pending {
    pub name: String,
    pub dest: PathBuf,
}

impl Runner {
    /// The session whose bucket this tab's session uses.
    fn bucket_owner(&self) -> String {
        self.session
            .as_ref()
            .and_then(|s| s.bucket_owner().map(str::to_string))
            .unwrap_or_else(|| self.session_id.clone())
    }

    /// `/shared` and `/shared save NAME [PATH]`.
    pub(super) fn shared_command(&mut self, args: &str) {
        let buckets = Buckets::here();
        let owner = self.bucket_owner();
        let args = args.trim();
        if args.is_empty() || args == "list" {
            let text = listing(&buckets, &owner);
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
