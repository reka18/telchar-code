//! D107: Esc then a control key is two keys, and no key of a command
//! Telchar runs is a Ctrl+Alt character key.

use super::*;
use ratatui::crossterm::event::KeyEventKind;
use serde_json::json;
use std::time::{Duration, Instant};

fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, m)
}

fn esc() -> KeyEvent {
    key(KeyCode::Esc, KeyModifiers::NONE)
}

/// A control byte alone, as crossterm 0.29 reads it (`parse_event`).
fn control(b: u8) -> KeyEvent {
    match b {
        b'\t' => key(KeyCode::Tab, KeyModifiers::NONE),
        b'\r' => key(KeyCode::Enter, KeyModifiers::NONE),
        0x7F => key(KeyCode::Backspace, KeyModifiers::NONE),
        0x00 => key(KeyCode::Char(' '), KeyModifiers::CONTROL),
        0x01..=0x1A => key(KeyCode::Char((b - 1 + b'a') as char), KeyModifiers::CONTROL),
        0x1C..=0x1F => key(
            KeyCode::Char((b - 0x1C + b'4') as char),
            KeyModifiers::CONTROL,
        ),
        _ => unreachable!("{b:#x}"),
    }
}

/// The control bytes that read as a Ctrl key with a character.
fn control_bytes() -> impl Iterator<Item = u8> {
    (0x00..=0x1Fu8).filter(|b| !matches!(b, b'\t' | b'\r' | 0x1B))
}

/// `ESC` then `b` in one read, as crossterm reads it: `b` with Alt.
fn with_alt(mut k: KeyEvent) -> KeyEvent {
    k.modifiers |= KeyModifiers::ALT;
    k
}

#[test]
fn esc_then_every_control_byte_is_esc_then_the_ctrl_key() {
    for b in control_bytes() {
        let read = with_alt(control(b));
        assert_eq!(
            read.modifiers,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            "{b:#x}"
        );
        assert_eq!(split_key(read), vec![esc(), control(b)], "{b:#x}");
        // A repeat splits the same way.
        let mut rep = read;
        rep.kind = KeyEventKind::Repeat;
        let mut want = control(b);
        want.kind = KeyEventKind::Repeat;
        assert_eq!(split_key(rep), vec![esc(), want], "{b:#x}");
        // Its release is dropped, as releases are.
        let mut rel = read;
        rel.kind = KeyEventKind::Release;
        assert!(split_key(rel).is_empty(), "{b:#x}");
    }
}

#[test]
fn everything_else_passes_unchanged() {
    let ca = KeyModifiers::CONTROL | KeyModifiers::ALT;
    let same = [
        key(KeyCode::Char('b'), KeyModifiers::ALT),
        key(KeyCode::Char('B'), KeyModifiers::ALT | KeyModifiers::SHIFT),
        key(KeyCode::Char('.'), KeyModifiers::ALT),
        key(KeyCode::Enter, KeyModifiers::ALT),
        key(KeyCode::Tab, KeyModifiers::ALT),
        key(KeyCode::Backspace, KeyModifiers::ALT),
        key(KeyCode::Char('d'), KeyModifiers::CONTROL),
        key(KeyCode::Char('d'), KeyModifiers::NONE),
        esc(),
        key(KeyCode::Esc, KeyModifiers::ALT),
        key(KeyCode::Up, ca),
        key(KeyCode::Down, ca),
        key(KeyCode::Left, ca),
        key(KeyCode::Right, ca),
        key(KeyCode::PageUp, ca),
        key(KeyCode::PageDown, ca),
        key(KeyCode::Home, ca),
        key(KeyCode::End, ca),
        key(KeyCode::F(5), ca),
        // Not what Esc then a control byte reads as: Shift or Super too,
        // a symbol a control byte never is.
        key(KeyCode::Char('d'), ca | KeyModifiers::SHIFT),
        key(KeyCode::Char('d'), ca | KeyModifiers::SUPER),
        key(KeyCode::Char('/'), ca),
        key(KeyCode::Char('8'), ca),
    ];
    for k in same {
        assert_eq!(split_key(k), vec![k], "{k:?}");
    }
    let resize = Event::Resize(80, 24);
    assert_eq!(split_event(resize.clone()), vec![resize]);
    let paste = Event::Paste("\x1b\x04".into());
    assert_eq!(split_event(paste.clone()), vec![paste]);
    assert_eq!(
        split_event(Event::Key(with_alt(control(0x04)))),
        vec![Event::Key(esc()), Event::Key(control(0x04))]
    );
}

// ----- with the reply filter ---------------------------------------------------

fn keys_of(evs: &[Event]) -> Vec<KeyEvent> {
    evs.iter()
        .filter_map(|e| match e {
            Event::Key(k) => Some(*k),
            _ => None,
        })
        .collect()
}

#[test]
fn esc_then_ctrl_g_is_not_the_end_of_a_reply() {
    let mut f = crate::tui::replies::Filter::default();
    let now = Instant::now();
    let mut out = crate::tui::deliver(&mut f, Event::Key(with_alt(control(0x07))), now);
    out.extend(f.expire(now + crate::tui::replies::GAP * 2));
    assert_eq!(keys_of(&out), vec![esc(), control(0x07)]);
}

/// `bytes` as crossterm reads them in one read (the model of its parser
/// these tests use): `ESC` then another byte is that byte with Alt, `ESC`
/// last is Esc, `ESC ESC` one Esc.
fn read(bytes: &[u8]) -> Vec<Event> {
    let one = |b: u8| match b {
        0x00..=0x1F | 0x7F => control(b),
        b => {
            let c = b as char;
            let m = if c.is_ascii_uppercase() {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            key(KeyCode::Char(c), m)
        }
    };
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let k = match (bytes[i], bytes.get(i + 1)) {
            (0x1B, None) => esc(),
            (0x1B, Some(0x1B)) => {
                i += 1;
                esc()
            }
            (0x1B, Some(&b)) => {
                i += 1;
                with_alt(one(b))
            }
            (b, _) => one(b),
        };
        out.push(Event::Key(k));
        i += 1;
    }
    out
}

#[test]
fn a_colour_reply_split_across_reads_is_still_dropped() {
    let reply = b"\x1b]11;rgb:0000/0000/0000\x07";
    for cut in 1..reply.len() {
        let mut f = crate::tui::replies::Filter::default();
        let now = Instant::now();
        let mut out = vec![];
        for e in read(b"ab") {
            out.extend(crate::tui::deliver(&mut f, e, now));
        }
        for part in [&reply[..cut], &reply[cut..]] {
            for e in read(part) {
                out.extend(crate::tui::deliver(&mut f, e, now));
            }
        }
        for e in read(b"cd") {
            out.extend(crate::tui::deliver(&mut f, e, now));
        }
        out.extend(f.expire(now + crate::tui::replies::GAP * 2));
        let typed: String = keys_of(&out)
            .iter()
            .map(|k| match k.code {
                KeyCode::Char(c) => c,
                _ => '?',
            })
            .collect();
        assert_eq!(typed, "abcd", "cut at {cut}");
    }
}

// ----- bounded property and stress ---------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A random stream of keys a user presses: printable keys, Ctrl keys
/// with a character, and Esc, which is always followed by a Ctrl key
/// (Esc then a printable key read together is Alt+key on purpose, and
/// `ESC ESC` one Esc, crossterm's). The bytes, and the keys pressed.
fn stream(r: &mut Rng, n: usize) -> (Vec<u8>, Vec<KeyEvent>) {
    let ctrl: Vec<u8> = control_bytes().collect();
    let printable = b"abcxyzABZ0123456789 .,-/";
    let (mut bytes, mut keys) = (vec![], vec![]);
    while keys.len() < n {
        match r.below(3) {
            0 => {
                let b = printable[r.below(printable.len() as u64) as usize];
                bytes.push(b);
                keys.extend(keys_of(&read(&[b])));
            }
            1 => {
                let b = ctrl[r.below(ctrl.len() as u64) as usize];
                bytes.push(b);
                keys.push(control(b));
            }
            _ => {
                let b = ctrl[r.below(ctrl.len() as u64) as usize];
                bytes.extend([0x1B, b]);
                keys.extend([esc(), control(b)]);
            }
        }
    }
    (bytes, keys)
}

/// `bytes` read in random parts, random gaps apart (none to over the
/// reply filter's wait), through the input thread's path: every key, in
/// order.
fn through(r: &mut Rng, bytes: &[u8]) -> Vec<KeyEvent> {
    let mut f = crate::tui::replies::Filter::default();
    let mut now = Instant::now();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let len = 1 + r.below(8) as usize;
        let part = &bytes[i..(i + len).min(bytes.len())];
        i += part.len();
        for e in read(part) {
            out.extend(crate::tui::deliver(&mut f, e, now));
        }
        now += Duration::from_millis(r.below(80));
        // The input thread's poll times out after a quiet spell.
        out.extend(f.expire(now));
    }
    out.extend(f.expire(now + crate::tui::replies::GAP * 2));
    keys_of(&out)
}

#[test]
fn random_key_streams_lose_and_reorder_nothing() {
    let mut r = Rng(0x00D1_0700_5EED_0001);
    for case in 0..400 {
        let (bytes, keys) = stream(&mut r, 1 + (case % 40));
        assert_eq!(through(&mut r, &bytes), keys, "case {case}: {bytes:?}");
    }
}

#[test]
fn a_long_stream_split_anywhere_comes_through_whole() {
    let mut r = Rng(0x00D1_0700_5EED_0002);
    let (bytes, keys) = stream(&mut r, 20_000);
    let got = through(&mut r, &bytes);
    assert_eq!(got.len(), keys.len());
    assert!(got == keys);
    let escs = keys.iter().filter(|k| k.code == KeyCode::Esc).count();
    assert!(escs > 1000, "{escs}");
}

// ----- the default keys --------------------------------------------------------

fn ka(code: KeyCode, m: KeyModifiers) -> Stroke {
    stroke(&key(code, m)).unwrap()
}

#[test]
fn no_default_of_a_command_telchar_runs_is_a_ctrl_alt_character_key() {
    let k = Keymap::default();
    for id in std::iter::once("leader").chain(scope::ALL.iter().flat_map(|s| s.iter().copied())) {
        let (_, dropped) = drop_unsendable(k.binds.get(id));
        assert!(
            dropped.is_empty(),
            "{id}: {:?}",
            dropped.iter().map(|u| &u.text).collect::<Vec<_>>()
        );
    }
    assert!(k.warnings.is_empty(), "{:?}", k.warnings);
}

#[test]
fn the_new_defaults() {
    let k = Keymap::default();
    assert_eq!(k.list("session.line.up"), ["ctrl+alt+↑"]);
    assert_eq!(k.list("session.line.down"), ["ctrl+alt+↓"]);
    assert!(k.list("session.half.page.up").is_empty());
    assert!(k.list("session.half.page.down").is_empty());
    assert_eq!(k.list("session.page.up"), ["pgup"]);
    assert_eq!(k.list("session.page.down"), ["pgdn"]);
    assert_eq!(k.list("session.last"), ["end", "ctrl+end"]);
    assert!(k.list("which-key.toggle").is_empty());
    assert!(k.list("which-key.layout.toggle").is_empty());
    assert!(k.list("which-key.pending.toggle").is_empty());
    assert!(k.list("which-key.scroll.up").is_empty());
    assert!(k.list("which-key.scroll.down").is_empty());
    assert_eq!(k.list("which-key.group.previous"), ["ctrl+alt+←"]);
    assert_eq!(k.list("which-key.group.next"), ["ctrl+alt+→"]);
    assert_eq!(k.list("which-key.page.up"), ["ctrl+alt+pgup"]);
    assert_eq!(k.list("which-key.end"), ["ctrl+alt+end"]);
    // OpenCode's defaults are kept as they are.
    assert_eq!(def("session.line.up").unwrap().default, "ctrl+alt+y");
}

#[test]
fn ctrl_alt_up_and_down_scroll_a_line_and_clash_with_nothing() {
    let k = Keymap::default();
    let ca = KeyModifiers::CONTROL | KeyModifiers::ALT;
    for (code, id) in [
        (KeyCode::Up, "session.line.up"),
        (KeyCode::Down, "session.line.down"),
    ] {
        let s = ka(code, ca);
        for (name, ids) in [("prompt", scope::PROMPT), ("transcript", scope::TRANSCRIPT)] {
            assert_eq!(
                k.lookup(ids, std::slice::from_ref(&s)).exact,
                [id],
                "{name}"
            );
        }
        for ids in scope::ALL {
            let l = k.lookup(ids, std::slice::from_ref(&s));
            assert!(l.exact.len() <= 1 && !l.prefix, "{ids:?}: {l:?}");
        }
    }
    let mut a = crate::tui::app::App::new();
    a.on_key(key(KeyCode::Up, ca));
    a.on_key(key(KeyCode::Up, ca));
    assert_eq!(a.scroll, 2);
    a.on_key(key(KeyCode::Down, ca));
    assert_eq!(a.scroll, 1);
    a.on_key(key(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(a.scroll, 0);
    assert!(a.input.is_empty());
}

// ----- a configured Ctrl+Alt key -----------------------------------------------

fn keymap(binds: serde_json::Value) -> Keymap {
    Keymap::new(binds.as_object().unwrap(), LEADER_TIMEOUT_MS, true)
}

#[test]
fn a_moved_key_warns_naming_the_new_one_and_falls_back() {
    let k = keymap(json!({"session.line.up": "ctrl+alt+y"}));
    assert_eq!(
        k.warnings,
        [
            "keybinds: session.line.up: ctrl+alt+y is ignored: terminals send it as esc, \
          then ctrl+y (D107); its key is now ctrl+alt+↑"
        ]
    );
    assert_eq!(k.list("session.line.up"), ["ctrl+alt+↑"]);
    assert!(!k.binds.configured("session.line.up"));
}

#[test]
fn a_key_with_no_default_left_warns_bind_another() {
    let k = keymap(json!({"session.half.page.up": "ctrl+alt+u"}));
    assert_eq!(
        k.warnings,
        [
            "keybinds: session.half.page.up: ctrl+alt+u is ignored: terminals send it as esc, \
          then ctrl+u (D107); bind another key"
        ]
    );
    assert!(k.list("session.half.page.up").is_empty());
    assert!(k.sequences("session.half.page.up").is_empty());
}

#[test]
fn the_other_alternatives_stay() {
    let k = keymap(json!({"session.page.up": "pgup,ctrl+alt+b"}));
    assert_eq!(k.list("session.page.up"), ["pgup"]);
    assert_eq!(
        k.warnings,
        [
            "keybinds: session.page.up: ctrl+alt+b is ignored: terminals send it as esc, \
          then ctrl+b (D107); pgup still does it"
        ]
    );
    assert!(k.binds.configured("session.page.up"));
    // A list of bindings, one of them a key object.
    let k = keymap(json!({"session.last": ["home", {"name": "g", "ctrl": true, "meta": true}]}));
    assert_eq!(k.list("session.last"), ["home"]);
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
    assert!(k.warnings[0].contains("ctrl+alt+g is ignored"));
}

#[test]
fn a_removed_key_says_what_still_does_it() {
    let k = keymap(json!({"session.last": "ctrl+alt+g"}));
    assert_eq!(
        k.warnings,
        [
            "keybinds: session.last: ctrl+alt+g is ignored: terminals send it as esc, \
          then ctrl+g (D107); end still does it"
        ]
    );
    assert_eq!(k.list("session.last"), ["end", "ctrl+end"]);
}

#[test]
fn a_key_object_with_meta_warns_the_same() {
    let k = keymap(json!({"session.line.down": {"name": "e", "ctrl": true, "meta": true}}));
    assert_eq!(
        k.warnings,
        [
            "keybinds: session.line.down: ctrl+alt+e is ignored: terminals send it as esc, \
          then ctrl+e (D107); its key is now ctrl+alt+↓"
        ]
    );
    let k =
        keymap(json!({"session.line.down": {"key": {"name": "space", "ctrl": true, "alt": true}}}));
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
    assert!(k.warnings[0].contains("then ctrl+space"));
}

#[test]
fn shift_and_sequences_count_too() {
    let k = keymap(json!({"session.tool.select": "ctrl+alt+shift+t,<leader>ctrl+alt+u"}));
    assert_eq!(k.warnings.len(), 2, "{:?}", k.warnings);
    assert!(k.warnings[0].contains("ctrl+alt+shift+t is ignored"));
    assert!(k.warnings[0].contains("then ctrl+t"));
    assert!(k.warnings[1].contains("<leader>ctrl+alt+u is ignored"));
    // Back to its default.
    assert_eq!(k.list("session.tool.select"), ["ctrl+x ↑"]);
    assert!(k.warnings[1].ends_with("ctrl+x ↑ still does it"));
}

#[test]
fn ctrl_alt_with_a_named_key_does_not_warn() {
    let k = keymap(json!({
        "session.line.up": "ctrl+alt+up",
        "session.page.up": "ctrl+alt+pageup",
        "session.first": "ctrl+alt+home",
        "session.last": "ctrl+alt+end,ctrl+alt+f5",
    }));
    assert!(k.warnings.is_empty(), "{:?}", k.warnings);
    assert_eq!(k.list("session.page.up"), ["ctrl+alt+pgup"]);
}

#[test]
fn a_command_telchar_never_runs_loads_quietly() {
    let k = keymap(json!({
        "which-key.toggle": "ctrl+alt+k",
        "which-key.scroll.up": "ctrl+alt+p",
    }));
    assert!(k.warnings.is_empty(), "{:?}", k.warnings);
}

#[test]
fn a_ctrl_alt_leader_falls_back_to_ctrl_x() {
    let k = keymap(json!({"leader": "ctrl+alt+o"}));
    assert_eq!(k.warnings.len(), 1, "{:?}", k.warnings);
    assert!(k.warnings[0].starts_with("keybinds: leader: ctrl+alt+o is ignored"));
    assert!(k.warnings[0].ends_with("ctrl+x still does it"));
    assert_eq!(k.list("session.tool.select"), ["ctrl+x ↑"]);
}

#[test]
fn a_binding_that_does_not_parse_keeps_its_own_warning() {
    let k = keymap(json!({"session.page.up": "ctrl+alt+b,ctrl+hyperdrive"}));
    assert!(
        k.warnings
            .iter()
            .any(|w| w.contains("ctrl+alt+b is ignored")),
        "{:?}",
        k.warnings
    );
    assert!(
        k.warnings
            .iter()
            .any(|w| w.contains("`ctrl+hyperdrive` is not a key")),
        "{:?}",
        k.warnings
    );
}

#[test]
fn a_ctrl_alt_key_unbound_in_help() {
    let k = keymap(json!({"session.half.page.down": "ctrl+alt+d"}));
    let help = crate::tui::app::help_text(&k);
    assert!(!help.contains("ctrl+alt+d"), "{help}");
    assert!(!help.contains("half a page"), "{help}");
}

// The key log the end-to-end tests read exists in debug builds only: a
// release build has no code that reads `TELCHAR_KEY_LOG`.
#[test]
fn the_key_log_is_debug_only() {
    let src = include_str!("mod.rs");
    let reads: Vec<_> = src.match_indices("\"TELCHAR_KEY_LOG\"").collect();
    assert_eq!(reads.len(), 1, "read in one place");
    let before = &src[..reads[0].0];
    let gate = before.rfind("#[cfg(").unwrap();
    let f = before.rfind("fn key_log_path()").unwrap();
    assert!(gate < f, "the gate is on key_log_path");
    assert_eq!(
        &before[gate..f],
        "#[cfg(all(debug_assertions, unix))]\n",
        "key_log_path is gated"
    );
    for call in ["log_key(&self.app, &k);", "fn log_key("] {
        let at = src.find(call).unwrap();
        let line_start = src[..at].rfind('\n').unwrap();
        let prev = src[..line_start].lines().last().unwrap().trim();
        assert_eq!(prev, "#[cfg(all(debug_assertions, unix))]", "{call}");
    }
}

#[test]
fn the_warning_names_the_ctrl_key_only_when_there_is_one() {
    for (key, ctrl) in [
        ("ctrl+alt+a", "ctrl+a"),
        ("ctrl+alt+z", "ctrl+z"),
        ("ctrl+alt+h", "ctrl+h"),
        ("ctrl+alt+space", "ctrl+space"),
        ("ctrl+alt+4", "ctrl+4"),
        ("ctrl+alt+7", "ctrl+7"),
        ("ctrl+alt+shift+k", "ctrl+k"),
    ] {
        let k = keymap(json!({"session.half.page.up": key}));
        assert_eq!(
            k.warnings,
            [format!(
                "keybinds: session.half.page.up: {key} is ignored: terminals send it as esc, \
                 then {ctrl} (D107); bind another key"
            )],
            "{key}"
        );
    }
    for key in [
        "ctrl+alt+i",
        "ctrl+alt+m",
        "ctrl+alt+1",
        "ctrl+alt+8",
        "ctrl+alt+[",
        "ctrl+alt+/",
        "ctrl+alt+comma",
    ] {
        let k = keymap(json!({"session.half.page.up": key}));
        assert_eq!(
            k.warnings,
            [format!(
                "keybinds: session.half.page.up: {key} is ignored: terminals don't send it \
                 as itself (D107); bind another key"
            )],
            "{key}"
        );
    }
}
