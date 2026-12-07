//! Tests for selecting transcript text with the mouse (D95).

use super::*;
use ratatui::layout::Rect;

fn rows(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn sel(a: (usize, usize), b: (usize, usize), mode: Mode) -> Sel {
    Sel {
        anchor: Pos { up: a.0, col: a.1 },
        head: Pos { up: b.0, col: b.1 },
        mode,
        dragging: false,
    }
}

#[test]
fn clicks_in_a_row_cycle_char_word_line() {
    assert_eq!(Mode::of_clicks(1), Mode::Char);
    assert_eq!(Mode::of_clicks(2), Mode::Word);
    assert_eq!(Mode::of_clicks(3), Mode::Line);
    assert_eq!(Mode::of_clicks(4), Mode::Char);
    assert_eq!(Mode::of_clicks(0), Mode::Char);
}

#[test]
fn a_cell_maps_to_a_row_from_the_bottom_clamped_to_the_transcript() {
    // 10 laid-out rows, the area showing rows 4..9 at y 2..7, x from 1.
    let g = Geom {
        area: Rect::new(1, 2, 20, 6),
        start: 4,
        len: 10,
    };
    assert_eq!(pos_at(&g, 1, 2), Some(Pos { up: 5, col: 0 }));
    assert_eq!(pos_at(&g, 6, 7), Some(Pos { up: 0, col: 5 }));
    // Above and below: the first and last rows shown.
    assert_eq!(pos_at(&g, 3, 0).unwrap().up, 5);
    assert_eq!(pos_at(&g, 3, 30).unwrap().up, 0);
    // Left of the text: column 0.
    assert_eq!(pos_at(&g, 0, 3).unwrap().col, 0);
    // A short transcript drawn from the top: rows past its end are its last.
    let g = Geom {
        area: Rect::new(0, 0, 20, 10),
        start: 0,
        len: 3,
    };
    assert_eq!(pos_at(&g, 0, 8).unwrap().up, 0);
    assert_eq!(pos_at(&g, 0, 0).unwrap().up, 2);
    // Nothing drawn.
    assert_eq!(pos_at(&Geom::default(), 0, 0), None);
}

#[test]
fn a_drag_selects_across_rows_in_reading_order_either_way() {
    let r = rows(&["first line here", "second line", "third"]);
    // up 2 is "first…", up 0 is "third".
    let down = sel((2, 6), (0, 2), Mode::Char);
    assert_eq!(text(&r, &down), "line here\nsecond line\nthi");
    let up = sel((0, 2), (2, 6), Mode::Char);
    assert_eq!(
        text(&r, &up),
        text(&r, &down),
        "dragging upwards is the same"
    );
    // On one row, backwards.
    assert_eq!(text(&r, &sel((1, 10), (1, 7), Mode::Char)), "line");
    // Past the end of a row: to its end, trailing spaces left off.
    let r = rows(&["ab   ", "cd"]);
    assert_eq!(text(&r, &sel((1, 0), (1, 40), Mode::Char)), "ab");
}

#[test]
fn double_click_takes_the_word_triple_click_the_line() {
    let r = rows(&["see src/main.rs:42 now", "x"]);
    assert_eq!(text(&r, &sel((1, 6), (1, 6), Mode::Word)), "src/main.rs:42");
    assert_eq!(text(&r, &sel((1, 0), (1, 0), Mode::Word)), "see");
    // A space or punctuation on its own.
    assert_eq!(text(&r, &sel((1, 3), (1, 3), Mode::Word)), "");
    assert_eq!(
        text(&r, &sel((1, 9), (1, 9), Mode::Line)),
        "see src/main.rs:42 now"
    );
    // A word drag grows by words, a line drag by lines.
    assert_eq!(
        text(&r, &sel((1, 1), (1, 20), Mode::Word)),
        "see src/main.rs:42 now"
    );
    assert_eq!(
        text(&r, &sel((1, 1), (0, 0), Mode::Line)),
        "see src/main.rs:42 now\nx"
    );
}

#[test]
fn wide_characters_count_two_columns() {
    let r = rows(&["日本語 text"]);
    // Columns: 日 0-1, 本 2-3, 語 4-5, space 6, t 7.
    assert_eq!(text(&r, &sel((0, 2), (0, 5), Mode::Char)), "本語");
    assert_eq!(text(&r, &sel((0, 7), (0, 10), Mode::Char)), "text");
    assert_eq!(text(&r, &sel((0, 3), (0, 3), Mode::Word)), "日本語");
    assert_eq!(
        cols("日本語", 1, 4),
        "本",
        "a wide character in when it starts inside"
    );
}

#[test]
fn a_selection_beyond_the_rows_laid_out_is_clamped_not_a_panic() {
    let r = rows(&["only"]);
    assert_eq!(text(&r, &sel((9, 0), (0, 3), Mode::Char)), "only");
    assert_eq!(text(&[], &sel((0, 0), (0, 3), Mode::Char)), "");
    assert_eq!(word_at("", 3), (3, 3));
}

#[test]
fn the_highlight_reverses_only_the_selected_cells_in_view() {
    let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 10, 3));
    let r = rows(&["abcdef", "ghij", "klmn"]);
    for (y, row) in r.iter().enumerate() {
        buf.set_string(0, y as u16, row, ratatui::style::Style::default());
    }
    // Rows 1..3 in view (start 1), a selection from "c" (row 0, off
    // screen) to "i" (row 1).
    let g = Geom {
        area: Rect::new(0, 0, 10, 2),
        start: 1,
        len: 3,
    };
    highlight(&mut buf, &g, &r, &sel((2, 2), (1, 2), Mode::Char));
    let rev = |x: u16, y: u16| {
        buf.cell((x, y))
            .unwrap()
            .modifier
            .contains(Modifier::REVERSED)
    };
    // "ghi" on screen row 0 (laid-out row 1) is reversed, "j" isn't.
    assert!(rev(0, 0) && rev(2, 0) && !rev(3, 0));
    // Screen row 1 ("klmn", laid-out row 2) isn't selected.
    assert!(!rev(0, 1));
}

#[test]
fn a_huge_selection_stays_fast() {
    let big: Vec<String> = (0..20_000)
        .map(|i| format!("row {i} with some text"))
        .collect();
    let s = sel((19_999, 0), (0, 100), Mode::Char);
    let t = std::time::Instant::now();
    let out = text(&big, &s);
    assert_eq!(out.lines().count(), 20_000);
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn dragging_past_the_edge_scrolls_and_a_click_or_esc_clears() {
    use super::super::app::App;
    use super::super::mouse::Areas;
    let mut app = App::default();
    let body = Rect::new(0, 1, 40, 10);
    app.areas.set(Areas {
        transcript: Some(body),
        transcript_max: 30,
        ..Default::default()
    });
    app.select_geom.set(Geom {
        area: Rect::new(1, 1, 38, 10),
        start: 20,
        len: 30,
    });
    let now = std::time::Instant::now();
    app.select_event(Press::Down, 5, 5, now);
    assert!(app
        .select
        .is_some_and(|s| s.dragging && s.mode == Mode::Char));
    // Above the transcript: one row up per drag event, up to its top.
    for _ in 0..3 {
        app.select_event(Press::Drag, 5, 0, now);
    }
    assert_eq!(app.scroll, 3);
    for _ in 0..40 {
        app.select_event(Press::Drag, 5, 0, now);
    }
    assert_eq!(app.scroll, 30, "never past the top");
    // Below it: back down.
    app.select_event(Press::Drag, 5, 20, now);
    assert_eq!(app.scroll, 29);
    app.select_event(Press::Up, 5, 20, now);
    assert!(app.select_copy.get(), "letting go copies");
    assert!(
        app.select.is_some_and(|s| !s.dragging),
        "and the highlight stays"
    );
    // A click elsewhere (outside the transcript) clears it.
    app.select_event(Press::Down, 5, 30, now);
    assert!(app.select.is_none());
    // A double-click on the same cell is a word; a third, a line.
    let t = now + std::time::Duration::from_secs(5);
    for (i, mode) in [Mode::Char, Mode::Word, Mode::Line].into_iter().enumerate() {
        let at = t + std::time::Duration::from_millis(100 * i as u64);
        app.select_event(Press::Down, 7, 5, at);
        assert_eq!(app.select.unwrap().mode, mode);
        app.select_event(Press::Up, 7, 5, at);
    }
    // Too slow: back to a single click.
    app.select_event(Press::Down, 7, 5, t + std::time::Duration::from_secs(9));
    assert_eq!(app.select.unwrap().mode, Mode::Char);
    // In a dialog, nothing is selected.
    app.set_modal(Some(super::super::app::Modal::Help(0)));
    app.select_event(Press::Down, 7, 5, t + std::time::Duration::from_secs(20));
    assert!(app.select.is_none());
}
