//! Approvals "for this session" that a request's sender gave a headless
//! agent (D101, D126), kept by sender for as long as the agent runs, and
//! shared by every request's asks whatever the transport (#450).
//!
//! An answer "for this session" works as Claude Code's own "don't ask
//! again this session": nothing is saved as a rule. A grant covers the
//! rules answering "always" would save
//! ([`crate::permission::always_saves`]) and, when the asking site marked
//! the request as fully decided by its text (a fully literal shell
//! command, [`crate::permission::exact_session_grant`]), the request
//! itself: the identical action on the identical resources, matched as
//! written, not as a pattern. Such a command "always" saves nothing for
//! (one whose folder is only known when it runs, say) is so still not
//! asked twice. It covers only that sender's requests.
//!
//! Every other ask is never granted as itself ([`grants_itself`]): a
//! dynamic shell command, an automation, a watch event or a plugin's ask
//! keeps asking each time, as does one only a person may approve, the
//! step limit ask, and a prompt Claude Code relays.
//!
//! A request a secret's guard covers is asked each time (#454): no grant
//! is kept for it, and no grant covers it, however wide the rule a plain
//! request's grant kept (`read *`). Each call names the guard to judge by,
//! the asking gate's own ([`crate::permission::Gate::guarded`]); an asker
//! that has none yet counts every request as guarded, so it asks.

use crate::permission::{Access, Effect, Reply, Request, Rule};
use crate::race::Race;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// Whether a secret's guard covers `action` on `resources`: the asking
/// gate's own check ([`crate::permission::Gate::guarded`]).
pub type Guard<'a> = &'a dyn Fn(&str, &[String]) -> bool;

/// A guard kept by an asker until the session that asks through it sets
/// it.
pub type Guarded = Box<dyn Fn(&str, &[String]) -> bool + Send + Sync>;

/// `guarded`, the guard an asker holds, as a [`Guard`] that fails closed:
/// with none set, every request counts as guarded.
pub fn or_closed(guarded: &Option<Guarded>) -> impl Fn(&str, &[String]) -> bool + '_ {
    move |action, resources| guarded.as_ref().is_none_or(|g| g(action, resources))
}

/// What one grant allows.
#[derive(Debug, Clone, PartialEq)]
enum Kept {
    /// A rule "always" would have saved.
    Rule(Rule),
    /// One resource of the request, as written, for its action and
    /// access.
    Exact {
        action: String,
        resource: String,
        access: Option<Access>,
    },
}

/// A grant, with the race the answer that gave it settled, if any: an
/// answer taken back (#238, #245) grants nothing.
type Grant = (Kept, Option<Race<Reply>>);

/// The grants by sender: the local bus's session id, a tailbus sender's
/// `name@machine`.
#[derive(Default)]
pub struct Grants {
    by: Mutex<HashMap<String, Vec<Grant>>>,
}

impl Grants {
    pub fn new() -> Arc<Grants> {
        Arc::default()
    }

    /// Whether `sender` granted `req` for the session already: each of
    /// its resources is allowed by a rule that sender's grants saved, or
    /// was granted as itself, for the same action and an access at least
    /// as wide. Never when `guard` says a secret's guard covers it.
    pub fn covers(&self, sender: &str, req: &Request, guard: Guard<'_>) -> bool {
        if guard(&req.action, &req.resources) {
            return false;
        }
        let by = self.by.lock().unwrap();
        let Some(granted) = by.get(sender) else {
            return false;
        };
        let live = granted
            .iter()
            .filter(|(_, race)| race.as_ref().is_none_or(|r| r.revoked().is_none()));
        let rules: Vec<Rule> = live
            .clone()
            .filter_map(|(k, _)| match k {
                Kept::Rule(r) => Some(r.clone()),
                Kept::Exact { .. } => None,
            })
            .collect();
        let itself = grants_itself(req);
        !req.resources.is_empty()
            && req.resources.iter().all(|r| {
                crate::permission::evaluate(&req.action, r, &rules) == Effect::Allow
                    || (itself
                        && live.clone().any(|(k, _)| match k {
                            Kept::Exact {
                                action,
                                resource,
                                access,
                            } => {
                                *action == req.action
                                    && resource == r
                                    && wide_enough(*access, req.access)
                            }
                            Kept::Rule(_) => false,
                        }))
            })
    }

    /// Keep `sender`'s grant of `req`, given by the answer that settled
    /// `race`: if that answer is taken back, so is the grant. Nothing is
    /// kept when `guard` says a secret's guard covers it.
    pub fn grant(
        self: &Arc<Self>,
        sender: &str,
        req: &Request,
        race: Option<&Race<Reply>>,
        guard: Guard<'_>,
    ) {
        if guard(&req.action, &req.resources) {
            return;
        }
        {
            let mut by = self.by.lock().unwrap();
            let kept = by.entry(sender.to_string()).or_default();
            let mut add = |k: Kept| {
                // The same grant again adds nothing, unless an answer
                // that can be taken back gives it.
                if race.is_some() || !kept.iter().any(|(had, r)| *had == k && r.is_none()) {
                    kept.push((k, race.cloned()));
                }
            };
            for s in crate::permission::always_saves(req) {
                add(Kept::Rule(Rule::new(&req.action, &s, Effect::Allow)));
            }
            if grants_itself(req) {
                for r in &req.resources {
                    add(Kept::Exact {
                        action: req.action.clone(),
                        resource: r.clone(),
                        access: req.access,
                    });
                }
            }
        }
        // Dropped once taken back ([`Grants::covers`] already skips it).
        // The race is kept here, so it holds these grants weakly: grants
        // and race never keep each other alive (#454).
        if let Some(r) = race {
            let me: Weak<Grants> = Arc::downgrade(self);
            r.on_revoked(move |_| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                for kept in me.by.lock().unwrap().values_mut() {
                    kept.retain(|(_, race)| race.as_ref().is_none_or(|r| r.revoked().is_none()));
                }
            });
        }
    }
}

impl Grants {
    /// Take in `other`'s grants (a session's, before it was reloaded):
    /// they hold here too from now on.
    pub fn adopt(&self, other: &Grants) {
        if std::ptr::eq(self, other) {
            return;
        }
        let theirs = std::mem::take(&mut *other.by.lock().unwrap());
        let mut by = self.by.lock().unwrap();
        for (sender, grants) in theirs {
            let kept = by.entry(sender).or_default();
            for g in grants {
                if g.1.is_some() || !kept.iter().any(|(k, r)| *k == g.0 && r.is_none()) {
                    kept.push(g);
                }
            }
        }
    }
}

/// Whether "for this session" is all a prompt for `req` can offer to
/// remember, and it remembers the request itself (#450, #453): "always"
/// would save no rule for it, and it may be granted as written
/// ([`grants_itself`]). The prompt then offers "Yes, for this session"
/// for the identical request, wherever it shows: the terminal, a phone,
/// a headless agent's sender. Call on the thread asking.
pub fn offers_itself(req: &Request) -> bool {
    !req.resources.is_empty()
        && crate::permission::always_saves(req).is_empty()
        && grants_itself(req)
}

/// Whether an answer "for this session" to `req` grants the request
/// itself, as written, besides the rules "always" would save: only when
/// the asking site marked it as fully decided by its text
/// ([`crate::permission::exact_session_grant`]: a fully literal shell
/// command), and never for a request only a person may approve, the step
/// limit ask (D120), or a prompt Claude Code relays (D96, its own
/// suggestions decide), nor for a resource that isn't a command's own
/// text ([`command_text`]: a folder or folder pattern). Call on the
/// thread asking.
pub fn grants_itself(req: &Request) -> bool {
    crate::permission::exact_grant_marked()
        && !req.resources.is_empty()
        && req.resources.iter().all(|r| command_text(r))
        && !crate::permission::person_only(&req.action, &req.resources)
        && req.action != crate::permission::STEP_LIMIT
        && !crate::permission::step_limit_asked()
        && !crate::permission::relayed()
}

/// Whether `resource` can be granted as written: a command's own text,
/// never a folder. A folder pattern (`<dir>/*`, anything ending in `*`),
/// a path ending in `/`, or a folder that exists is refused, so a grant
/// as written can never allow every later command in a folder (home,
/// `/tmp`, an ancestor of home) that "always" refused to save.
fn command_text(resource: &str) -> bool {
    let r = resource.trim();
    !r.is_empty()
        && !r.ends_with('*')
        && !r.ends_with('/')
        && !r.ends_with('\\')
        && !std::path::Path::new(r).is_dir()
}

/// Whether a grant for `granted` access covers a request for `asked`:
/// writing covers reading.
fn wide_enough(granted: Option<Access>, asked: Option<Access>) -> bool {
    granted == asked || (granted == Some(Access::Write) && asked == Some(Access::Read))
}

#[cfg(test)]
#[path = "grants_tests.rs"]
mod tests;
