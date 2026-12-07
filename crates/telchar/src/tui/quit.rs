//! The quit keys (D109, the maintainer's decision of 2026-12-06): ctrl+c or
//! ctrl+d on an empty prompt, where they would quit, only say "Press ctrl+c
//! again to quit" (naming what would stop); a second press of either within
//! [`WINDOW_MS`] quits at once, with no question, stopping every tab's
//! background agents (each noted why) and background commands. After the
//! window the next press starts over. `/exit` and `/upgrade` keep their
//! questions.

use std::sync::Arc;
use telchar_core::claude_agents::count_words;

/// How long after a first quit press a second one quits.
pub const WINDOW_MS: u64 = 1000;

/// Milliseconds since the epoch; tests give their own.
#[derive(Clone)]
pub struct Clock(pub Arc<dyn Fn() -> u64 + Send + Sync>);

impl Clock {
    pub fn now(&self) -> u64 {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Clock {
        Clock(Arc::new(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
        }))
    }
}

/// Whether a quit press is the second of two.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Gate {
    /// When the first press came, while it counts.
    armed: Option<u64>,
}

impl Gate {
    /// A quit press at `now`: `true` to quit (the second within the
    /// window), `false` when it's a first press (it arms the gate).
    pub fn press(&mut self, now: u64) -> bool {
        if self.armed_at(now) {
            self.armed = None;
            return true;
        }
        self.armed = Some(now);
        false
    }

    /// Whether a first press at most [`WINDOW_MS`] before `now` is waiting
    /// for its second (a clock that went back starts over).
    pub fn armed_at(&self, now: u64) -> bool {
        self.armed.is_some_and(|t| now >= t && now - t <= WINDOW_MS)
    }

    /// How long the first press still counts at `now`, for the redraw that
    /// takes its message away.
    pub fn left(&self, now: u64) -> Option<u64> {
        let t = self.armed.filter(|_| self.armed_at(now))?;
        Some(t + WINDOW_MS + 1 - now)
    }

    /// Another key came between: the next press starts over.
    pub fn disarm(&mut self) {
        self.armed = None;
    }
}

/// The message a first press shows: `Press ctrl+c again to quit`, and
/// when something runs in any tab, what quitting stops.
pub fn hint(key: &str, agents: usize, commands: usize) -> String {
    let key = if key.is_empty() { "it" } else { key };
    let mut stops = Vec::new();
    if agents > 0 {
        stops.push(count_words(agents));
    }
    if commands > 0 {
        stops.push(format!(
            "{commands} command{}",
            if commands == 1 { "" } else { "s" }
        ));
    }
    if stops.is_empty() {
        format!("Press {key} again to quit")
    } else {
        format!(
            "Press {key} again to quit: it stops {}",
            stops.join(" and ")
        )
    }
}

/// A key as the message names it: `ctrl+c`.
pub fn key_name(k: &ratatui::crossterm::event::KeyEvent) -> String {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    let mut out = String::new();
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        out.push_str("ctrl+");
    }
    if k.modifiers.contains(KeyModifiers::ALT) {
        out.push_str("alt+");
    }
    match k.code {
        KeyCode::Char(c) => out.push(c.to_ascii_lowercase()),
        _ => return String::new(),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_press_in_the_window_quits_and_a_late_one_starts_over() {
        let mut g = Gate::default();
        assert!(!g.press(10_000), "a first press only arms");
        assert!(g.armed_at(10_500));
        assert_eq!(g.left(10_400), Some(601));
        assert!(g.press(10_999), "within the second");
        assert!(!g.armed_at(11_000), "and it's spent");
        // 1.1 s apart: the second is a first press again.
        assert!(!g.press(20_000));
        assert!(!g.press(21_100));
        assert!(g.press(21_900));
        // Exactly at the window still counts; a clock gone back doesn't.
        assert!(!g.press(30_000));
        assert!(g.press(31_000));
        assert!(!g.press(40_000));
        assert!(!g.press(39_000));
        // Another key between starts over.
        assert!(!g.press(50_000));
        g.disarm();
        assert!(!g.press(50_100));
        assert_eq!(g.left(60_000), None);
    }

    /// Bounded property: any sequence of presses quits exactly on a press
    /// that comes within the window of an unspent first press.
    #[test]
    fn quits_exactly_on_a_second_press_in_time() {
        let mut seed: u64 = 0x1234_5678_9abc_def1;
        for _ in 0..200 {
            let mut g = Gate::default();
            let mut now = 1_000_000u64;
            let mut first: Option<u64> = None;
            for _ in 0..30 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                now += seed % 2_200;
                let expect = first.is_some_and(|t| now - t <= WINDOW_MS);
                assert_eq!(g.press(now), expect);
                first = if expect { None } else { Some(now) };
            }
        }
    }

    #[test]
    fn the_message_names_the_key_and_what_stops() {
        assert_eq!(hint("ctrl+c", 0, 0), "Press ctrl+c again to quit");
        assert_eq!(
            hint("ctrl+d", 2, 1),
            "Press ctrl+d again to quit: it stops 2 background agents and 1 command"
        );
        assert_eq!(
            hint("ctrl+c", 1, 0),
            "Press ctrl+c again to quit: it stops 1 background agent"
        );
        assert_eq!(
            hint("", 0, 3),
            "Press it again to quit: it stops 3 commands"
        );
    }
}
