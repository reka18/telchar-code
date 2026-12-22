//! The wizard's draft (#404): the answers given so far, kept in the
//! agent's folder (`wizard-draft.json`, 0600) so a slip never loses them.
//! It holds the answers alone, as `agent.json` does: never a key, token or
//! sign-in, which the wizard keeps only in memory, and a gateway URL
//! without any user, password or query in it. The next `telchar headless NAME`
//! offers to resume it; saving the agent, or removing it, deletes it.
//!
//! Also the answers file of `telchar headless NAME --answers FILE`: an
//! `agent.json`'s answers, never a key.

use std::path::Path;
use telchar_core::agents::{self, Answers};

/// The draft's own format.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub version: u32,
    /// A draft of changes to an agent that's saved already, not of a new
    /// one.
    pub update: bool,
    /// The step it had reached, of eight, and that screen's title.
    pub step: usize,
    pub screen: String,
    pub answers: Answers,
    /// Read from a draft older than the agent's last save (its
    /// `agent.json`): resuming it may undo what was saved since.
    pub stale: bool,
    /// The model id that couldn't be checked, and why (#451): resumed,
    /// the review still says so.
    pub unchecked: Option<(String, String)>,
}

impl Draft {
    /// The draft of `answers` (cleaned of anything secret, [`clean`]).
    pub fn new(update: bool, step: usize, screen: &str, answers: &Answers) -> Draft {
        Draft {
            version: VERSION,
            update,
            step,
            screen: screen.to_string(),
            answers: clean(answers.clone()),
            stale: false,
            unchecked: None,
        }
    }
}

/// `a` without anything secret a draft mustn't hold: a user, password or
/// query in the gateway's URL. (The answers hold no key: sign-ins live in the
/// agent's auth store, written only when it's saved.)
pub fn clean(mut a: Answers) -> Answers {
    if let Some(u) = &a.base_url {
        if let Ok(mut url) = reqwest::Url::parse(u) {
            if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
                // A query may carry a token too.
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.set_query(None);
                a.base_url = Some(url.to_string().trim_end_matches('/').to_string());
            }
        }
    }
    a
}

/// Write `d` as its agent's draft in `root`.
pub fn write(root: &Path, d: &Draft) -> Result<(), String> {
    let v = serde_json::json!({
        "version": d.version,
        "update": d.update,
        "step": d.step,
        "screen": d.screen,
        "answers": serde_json::to_value(&d.answers).map_err(|e| e.to_string())?,
        "uncheckedModel": d.unchecked.as_ref().map(|(id, why)| serde_json::json!({"id": id, "why": why})),
    });
    let bytes = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    agents::write_draft(root, &d.answers.name, &bytes)
}

/// Agent `name`'s draft in `root`: none when there's none, or it can't be
/// read, or it's of another agent or format.
pub fn read(root: &Path, name: &str) -> Option<Draft> {
    let bytes = agents::read_draft(root, name)?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let d = Draft {
        version: u32::try_from(v["version"].as_u64()?).ok()?,
        update: v["update"].as_bool()?,
        step: usize::try_from(v["step"].as_u64()?).ok()?,
        screen: v["screen"].as_str()?.to_string(),
        answers: serde_json::from_value(v["answers"].clone()).ok()?,
        stale: false,
        unchecked: v["uncheckedModel"]["id"]
            .as_str()
            .zip(v["uncheckedModel"]["why"].as_str())
            .map(|(id, why)| (id.to_string(), why.to_string())),
    };
    let dir = root.join(name);
    let when = |f: &str| {
        std::fs::symlink_metadata(dir.join(f))
            .and_then(|m| m.modified())
            .ok()
    };
    let d = Draft {
        stale: matches!((when(agents::FILE), when(agents::DRAFT)), (Some(saved), Some(drafted)) if saved > drafted),
        ..d
    };
    (d.version == VERSION && d.answers.name == name).then_some(d)
}

/// Remove agent `name`'s draft in `root` (and its folder, when the draft
/// was all it held).
pub fn remove(root: &Path, name: &str) {
    agents::remove_draft(root, name)
}

/// The answers in `file`, for agent `name` (`--answers FILE`): an
/// `agent.json`'s answers. A field this Telchar doesn't know is refused,
/// so nothing else (a key, say) rides along into the agent's files.
pub fn answers_file(file: &Path, name: &str) -> Result<Answers, String> {
    use std::io::Read;
    let shown = file.display();
    // A plain file only: a FIFO or a device would block or never end.
    let m = std::fs::metadata(file).map_err(|e| format!("{shown}: {e}"))?;
    if !m.is_file() {
        return Err(format!("{shown} isn't a plain file"));
    }
    if m.len() > 1024 * 1024 {
        return Err(format!("{shown} is too big for an agent's answers"));
    }
    let f = std::fs::File::open(file).map_err(|e| format!("{shown}: {e}"))?;
    let mut bytes = Vec::new();
    f.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    if bytes.len() > 1024 * 1024 {
        return Err(format!("{shown} is too big for an agent's answers"));
    }
    let mut a: Answers = serde_json::from_slice(&bytes).map_err(|e| {
        format!("{shown} isn't an agent's answers (the format of its agent.json): {e}")
    })?;
    if !a.extra.is_empty() {
        let names: Vec<&str> = a.extra.keys().map(String::as_str).collect();
        return Err(format!(
            "{shown} has fields Telchar doesn't know ({}): an answers file holds only an agent.json's answers, and never a key (the wizard asks for it)",
            names.join(", ")
        ));
    }
    a.name = name.to_string();
    Ok(a)
}
