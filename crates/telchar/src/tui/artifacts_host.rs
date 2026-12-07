//! The runner's side of the session's bucket (D106): `/artifacts` lists it
//! and opens an item, `/artifacts save ID [PATH]` copies one into the
//! project (never over a file without asking: Keep or Replace, as `/shared
//! save` asks), the cards of a session opened from history, and the start
//! screen's daily list.

use super::app::{Modal, Pick, PickItem, Picker};
use super::artifacts::{self, ArtifactView, Shown};
use super::{open_store, Runner};
use std::io::Read;
use std::path::{Path, PathBuf};
use telchar_core::artifact::{self as core_artifact, Record, SaveError, Source};
use telchar_core::session_bucket::Buckets;
use telchar_core::store::Store;

/// A save waiting for the user to say whether it may replace a file.
pub(crate) struct Pending {
    pub id: String,
    pub dest: PathBuf,
    /// The project it saves into.
    pub root: PathBuf,
}

/// Open `path` in the system's viewer (the browser for HTML and SVG): the
/// Mac's `open`, `xdg-open` elsewhere. Best effort. In tests nothing is
/// ever launched: the path is noted in [`LAUNCHED`] instead.
pub(crate) fn open_in_viewer(path: &Path) {
    #[cfg(test)]
    {
        LAUNCHED.with(|l| l.borrow_mut().push(path.to_path_buf()));
    }
    #[cfg(not(test))]
    {
        let cmd = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(cmd)
            .env_remove(telchar_core::SERVER_TOKEN_VAR)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
thread_local! {
    /// What [`open_in_viewer`] would have launched, in tests.
    pub(crate) static LAUNCHED: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// How long a copy for the system's viewer stays after it's launched: the
/// viewer may still be reading it.
pub(crate) const COPY_KEEP: std::time::Duration = std::time::Duration::from_secs(60);

/// Launch the system's viewer on copy `file` of session `owner`'s item
/// (from [`core_artifact::viewer_copy`]), through `launch`, only while it's
/// still the copy as made: checked right before launching. A copy that
/// changed is deleted and nothing is launched.
pub(crate) fn launch_copy(
    buckets: &Buckets,
    owner: &str,
    file: &Path,
    launch: &mut dyn FnMut(&Path),
) -> Result<(), String> {
    if !buckets.viewer_copy_intact(owner, file) {
        remove_copy(buckets, owner, file);
        return Err("its copy changed before it could be opened; nothing was opened".into());
    }
    launch(file);
    Ok(())
}

/// Delete copy `file`'s folder, when it's one of session `owner`'s copy
/// folders (a link there is removed, never followed).
pub(crate) fn remove_copy(buckets: &Buckets, owner: &str, file: &Path) {
    let Some(folder) = file.parent() else {
        return;
    };
    if buckets.viewer_dir(owner).as_deref() != folder.parent() {
        return;
    }
    if std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(folder);
    } else {
        let _ = std::fs::remove_file(folder);
    }
}

/// Make item `aid`'s copy now and launch the system's viewer on it
/// ([`core_artifact::viewer_copy`], [`launch_copy`]): the copy's path.
pub(crate) fn open_item(
    db: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
    launch: &mut dyn FnMut(&Path),
) -> Result<PathBuf, String> {
    let file = core_artifact::viewer_copy(db, buckets, owner, aid)?;
    launch_copy(buckets, owner, &file, launch)?;
    Ok(file)
}

/// Item `aid`'s content in `db`'s bucket of `owner`, to show: the record,
/// its first [`artifacts::VIEW_MAX`] bytes, whether there was more, and the
/// path it's read from. A written file is read only while it's still the
/// file that was indexed. `None` when it's gone or unknown.
pub(crate) fn read_item(
    db: &Store,
    buckets: &Buckets,
    owner: &str,
    aid: &str,
) -> Option<(Record, Vec<u8>, bool, PathBuf)> {
    let (rec, src) = core_artifact::content_path(db, buckets, owner, aid, None)?;
    let f = match rec.source() {
        Source::File => core_artifact::open_item_file(&src)?,
        _ => telchar_core::session_bucket::open_regular(&src).ok()?,
    };
    let mut bytes = Vec::new();
    f.take(artifacts::VIEW_MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let cut = bytes.len() as u64 > artifacts::VIEW_MAX;
    bytes.truncate(artifacts::VIEW_MAX as usize);
    Some((rec, bytes, cut, src))
}

/// The picker `/artifacts` opens: each item with its facts and when it
/// goes.
pub(crate) fn picker(items: &[Record]) -> Picker {
    let rows = items
        .iter()
        .map(|r| PickItem {
            id: r.id.clone(),
            label: artifacts::title(r),
            detail: format!("{} · {}", artifacts::facts(r), artifacts::kept_text(r)),
            current: false,
        })
        .collect();
    let mut p = Picker::new(Pick::Artifact, "Artifacts", rows);
    p.footer = Some(
        "Enter opens one · /artifacts save ID [PATH] copies one into the project, where it never expires"
            .into(),
    );
    p
}

/// `/artifacts`' list: a picker to open one, or a notice when there are
/// none. A person asked for it, so it opens over an open prompt, which
/// shows again once it closes (#204).
pub(super) fn show_list(app: &mut super::app::App, items: &[Record]) {
    if items.is_empty() {
        app.notice(artifacts::listing(items));
    } else {
        app.open(Modal::Picker(picker(items)));
    }
}

impl Runner {
    /// The session whose bucket this tab's session uses, by `db`: its root
    /// session's (a subagent's session shares it), also while a turn runs.
    fn artifact_owner(&self, db: &Store) -> String {
        match self.session.as_ref().and_then(|s| s.bucket_owner()) {
            Some(o) => o.to_string(),
            None => telchar_core::session_bucket::owner_of(Some(db), &self.session_id),
        }
    }

    /// The session's folder.
    fn artifact_cwd(&self) -> PathBuf {
        self.session
            .as_ref()
            .map(|s| s.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// `/artifacts`, `/artifacts list`, `/artifacts open ID` and
    /// `/artifacts save ID [PATH]`.
    pub(super) fn artifacts_command(&mut self, args: &str) {
        let Some(db) = open_store() else {
            self.app.error("the session store is unavailable");
            return;
        };
        let buckets = Buckets::here();
        let owner = self.artifact_owner(&db);
        let args = args.trim();
        let (sub, rest) = args.split_once(' ').unwrap_or((args, ""));
        match sub {
            "" => {
                let items = core_artifact::list(&db, &buckets, &owner);
                show_list(&mut self.app, &items);
            }
            "list" => {
                let items = core_artifact::list(&db, &buckets, &owner);
                self.app.notice(artifacts::listing(&items));
            }
            "open" => self.artifact_open(rest.trim()),
            "save" => self.artifact_save_command(&db, &buckets, &owner, rest),
            _ => self.app.notice(
                "/artifacts lists this session's artifacts to open one; /artifacts save ID [PATH] copies one into the project",
            ),
        }
    }

    /// Open item `aid`: Markdown, tables, text and code in the viewer;
    /// anything else in the system's viewer, from a file. Opening an item
    /// is a use of the session.
    pub(super) fn artifact_open(&mut self, aid: &str) {
        let Some(db) = open_store() else {
            self.app.error("the session store is unavailable");
            return;
        };
        let buckets = Buckets::here();
        let owner = self.artifact_owner(&db);
        let Some((rec, bytes, cut, _)) = read_item(&db, &buckets, &owner, aid) else {
            self.app.notice(format!(
                "There's no artifact {} in this session any more; /artifacts lists them.",
                super::view::escape_controls(aid)
            ));
            return;
        };
        buckets.touch(&owner);
        if artifacts::shown_as(&rec) == Shown::External {
            self.artifact_launch(aid);
            return;
        }
        let openable = artifacts::offers_browser(&rec);
        self.app.open(Modal::Artifact(Box::new(ArtifactView::new(
            rec, &bytes, cut, openable,
        ))));
    }

    /// Open item `aid` in the system's viewer: its copy is made now, in
    /// the protected viewer folder, checked again right before the launch,
    /// and deleted a minute later.
    pub(super) fn artifact_launch(&mut self, aid: &str) {
        let Some(db) = open_store() else {
            self.app.error("the session store is unavailable");
            return;
        };
        let buckets = Buckets::here();
        let owner = self.artifact_owner(&db);
        match open_item(&db, &buckets, &owner, aid, &mut |p| open_in_viewer(p)) {
            Ok(file) => {
                self.app.notice(format!(
                    "Opened {} in the system's viewer.",
                    file.file_name()
                        .map(|n| super::view::escape_controls(&n.to_string_lossy()))
                        .unwrap_or_default()
                ));
                std::thread::spawn(move || {
                    std::thread::sleep(COPY_KEEP);
                    remove_copy(&buckets, &owner, &file);
                });
            }
            Err(e) => self.app.notice(format!("Nothing opened: {e}.")),
        }
    }

    fn artifact_save_command(&mut self, db: &Store, buckets: &Buckets, owner: &str, args: &str) {
        let Some((aid, path)) = artifacts::parse_save(args) else {
            self.app.notice(
                "/artifacts save ID [PATH] copies an artifact into the project: its ID is on its card and in /artifacts list",
            );
            return;
        };
        let rec = core_artifact::get(db, buckets, owner, aid)
            .map(|(r, _)| r)
            .filter(|r| !r.gone);
        let Some(rec) = rec else {
            self.app.notice(format!(
                "There's no artifact {aid} in this session any more; /artifacts lists them."
            ));
            return;
        };
        let cwd = self.artifact_cwd();
        let root = telchar_core::config::project_root(&cwd);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let asked = artifacts::requested(path, &cwd, home.as_deref());
        match core_artifact::save_target(&root, asked.as_deref(), &rec.name) {
            Ok(dest) => self.artifact_save(&rec.id, dest, root, false),
            Err(SaveError::Outside) => self.app.notice(format!(
                "Nothing saved: the path must be inside the project, {}.",
                root.display()
            )),
            Err(e) => self.app.error(format!("couldn't save {aid}: {e}")),
        }
    }

    /// Copy item `aid` to `dest` in project `root`: over a file there only
    /// when `replace` (the user chose it); a file in the way asks first.
    fn artifact_save(&mut self, aid: &str, dest: PathBuf, root: PathBuf, replace: bool) {
        let Some(db) = open_store() else {
            self.app.error("the session store is unavailable");
            return;
        };
        let buckets = Buckets::here();
        let owner = self.artifact_owner(&db);
        let r = if replace {
            core_artifact::replace(&db, &buckets, &owner, aid, None, &root, &dest)
        } else {
            core_artifact::save(&db, &buckets, &owner, aid, None, &root, &dest)
        };
        match r {
            Ok(saved) => {
                // Its title, as its card shows it.
                let title = core_artifact::get(&db, &buckets, &owner, aid)
                    .map(|(r, _)| artifacts::title(&r))
                    .unwrap_or_else(|| aid.to_string());
                self.app.notice(format!(
                    "Saved {title} to {}. A saved copy never expires.",
                    saved.path
                ));
            }
            Err(SaveError::Exists(p)) if !replace || !p.is_dir() => {
                if p.is_dir() {
                    self.app
                        .notice(format!("Nothing saved: {} is a folder.", p.display()));
                    return;
                }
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
                        detail: format!("with artifact {aid}"),
                        current: false,
                    },
                ];
                let mut picker = Picker::new(
                    Pick::ArtifactOverwrite,
                    &format!("{} exists. Replace it?", p.display()),
                    items,
                );
                picker.filterable = false;
                self.artifact_pending = Some(Pending {
                    id: aid.to_string(),
                    dest: p,
                    root,
                });
                self.app.open(Modal::Picker(picker));
            }
            Err(SaveError::Exists(p)) => self
                .app
                .notice(format!("Nothing saved: {} is a folder.", p.display())),
            Err(SaveError::NotFound) => self.app.notice(format!(
                "There's no artifact {aid} in this session any more; /artifacts lists them."
            )),
            Err(SaveError::Outside) => self.app.notice(format!(
                "Nothing saved: the path must be inside the project, {}.",
                root.display()
            )),
            Err(SaveError::Io(e)) => self.app.error(format!("couldn't save {aid}: {e}")),
        }
    }

    /// The user chose whether a save replaces the file in its way.
    pub(super) fn artifact_overwrite_picked(&mut self, choice: &str) {
        let Some(p) = self.artifact_pending.take() else {
            return;
        };
        if choice != "replace" {
            self.app
                .notice(format!("Nothing saved; {} is unchanged.", p.dest.display()));
            return;
        }
        self.artifact_save(&p.id, p.dest, p.root, true);
    }
}
