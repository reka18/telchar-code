//! The dialog slot (#204): the open dialog and what waits behind it. Its
//! fields are private to this module, so the compiler holds everything
//! else, the rest of the app module included, to these functions, and
//! none of them drops a prompt someone waits on. A dropped prompt reads
//! to its asker as the user's refusal (and to Claude Code as an interrupt
//! that stops the subagent asking).

use super::{abandoned, is_prompt, Modal};

#[derive(Default)]
pub struct Slot {
    /// The dialog on screen.
    open: Option<Modal>,
    /// Prompts waiting their turn, first first: those that came while
    /// another prompt was open, question forms that came while a picker or
    /// the help was open, and a prompt a dialog was opened over. After the
    /// prompts, dialogs a background load finished while a prompt showed
    /// ([`Slot::open_after_prompts`]).
    held: Vec<Modal>,
}

/// Whether `m` is a prompt whose asker still waits for its answer.
fn waited_on(m: &Modal) -> bool {
    let replies = matches!(
        m,
        Modal::Permission { reply: Some(_), .. } | Modal::Question { reply: Some(_), .. }
    );
    replies && !abandoned(m)
}

impl Slot {
    /// The open dialog, if any.
    pub fn get(&self) -> Option<&Modal> {
        self.open.as_ref()
    }

    /// The open dialog, to change in place.
    pub fn get_mut(&mut self) -> Option<&mut Modal> {
        self.open.as_mut()
    }

    /// What waits behind the open dialog, first first.
    pub fn held(&self) -> &[Modal] {
        &self.held
    }

    /// Whether the open dialog is a prompt.
    pub fn prompting(&self) -> bool {
        self.open.as_ref().is_some_and(is_prompt)
    }

    /// Whether a prompt is open, or one is held behind a dialog or
    /// another prompt.
    pub fn asking(&self) -> bool {
        self.prompting() || self.held.iter().any(is_prompt)
    }

    /// Hold prompt `m` after the held prompts, before any dialog queued
    /// behind them.
    fn hold_prompt(&mut self, m: Modal) {
        let at = self
            .held
            .iter()
            .position(|h| !is_prompt(h))
            .unwrap_or(self.held.len());
        self.held.insert(at, m);
    }

    /// Show prompt `m`, or hold it behind the prompt already open or held,
    /// or behind an open picker or help (a question only, as OpenCode
    /// keeps a form behind an open dialog). Any other dialog it replaces.
    /// Returns whether a prompt showed, to start the key guard.
    pub fn prompt(&mut self, m: Modal) -> bool {
        if self.asking() {
            self.hold_prompt(m);
            // Held ones may wait with nothing open, when a dialog closed
            // outside a key: the first shows now, not at the next key.
            return self.unhold();
        }
        match self.open {
            Some(Modal::Picker(_) | Modal::Help(_) | Modal::DiffHelp(_))
                if matches!(m, Modal::Question { .. }) =>
            {
                self.hold_prompt(m);
                false
            }
            _ => {
                self.open = Some(m);
                true
            }
        }
    }

    /// Open dialog `m` over whatever is open, an open prompt held to show
    /// again (first) once `m` closes.
    pub fn cover(&mut self, m: Modal) {
        debug_assert!(!is_prompt(&m), "a prompt opens through prompt()");
        if self.prompting() {
            if let Some(p) = self.open.take() {
                self.held.insert(0, p);
            }
        }
        self.open = Some(m);
    }

    /// Open dialog `m` that a background load finished: queued behind the
    /// prompts when a prompt shows, so no key meant for it lands in `m`;
    /// else at once, in place of the open dialog (the loading picker it
    /// replaces), prompts held behind that staying held. Returns whether
    /// a held prompt showed first, to start the key guard.
    pub fn open_after_prompts(&mut self, m: Modal) -> bool {
        debug_assert!(!is_prompt(&m), "a prompt opens through prompt()");
        let shown = self.unhold();
        if self.prompting() {
            self.held.push(m);
        } else {
            self.open = Some(m);
        }
        shown
    }

    /// Close the open dialog, a key's doing: a dialog, or a prompt already
    /// answered. A prompt still waited on stays: it is answered, refused
    /// or withdrawn, never just closed.
    pub fn close(&mut self) {
        if self.open.as_ref().is_some_and(waited_on) {
            debug_assert!(false, "closing a prompt still waited on");
            return;
        }
        self.open = None;
    }

    /// Close the open dialog unless it is a prompt (a dialog closed from
    /// outside a key: a failed read, an answered port).
    pub fn close_unless_prompt(&mut self) {
        if !self.prompting() {
            self.open = None;
        }
    }

    /// Take the open dialog out, to answer or refuse the prompt in it.
    pub fn take(&mut self) -> Option<Modal> {
        self.open.take()
    }

    /// Drop the open dialog if `f` says so (a prompt answered elsewhere
    /// or withdrawn: its asker no longer waits on this one). Returns
    /// whether it went.
    pub fn drop_open_if(&mut self, f: impl Fn(&Modal) -> bool) -> bool {
        if self.open.as_ref().is_some_and(f) {
            self.open = None;
            return true;
        }
        false
    }

    /// Keep only the held ones `f` keeps.
    pub fn retain_held(&mut self, f: impl Fn(&Modal) -> bool) {
        self.held.retain(f);
    }

    /// Take the held prompts out, to refuse them; queued dialogs stay.
    pub fn take_held_prompts(&mut self) -> Vec<Modal> {
        let (prompts, dialogs) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(is_prompt);
        self.held = dialogs;
        prompts
    }

    /// The dialog queued last behind a showing prompt, to change in
    /// place (a key pasted for the key entry a server check opened).
    pub fn queued_mut(&mut self) -> Option<&mut Modal> {
        self.held.iter_mut().rev().find(|m| !is_prompt(m))
    }

    /// Show the next held one once nothing is open, skipping prompts
    /// nobody waits for any more. Returns whether one showed.
    pub fn unhold(&mut self) -> bool {
        if self.open.is_some() {
            return false;
        }
        while !self.held.is_empty() {
            let m = self.held.remove(0);
            if !abandoned(&m) {
                self.open = Some(m);
                return true;
            }
        }
        false
    }

    /// Tests only: put `m` in the slot as it is, to set up a screen.
    #[cfg(test)]
    pub fn set(&mut self, m: Option<Modal>) {
        self.open = m;
    }
}
