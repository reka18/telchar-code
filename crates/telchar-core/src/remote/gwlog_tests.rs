//! Tests for the gateway's connection log (D94).

use super::*;

#[test]
fn values_are_bare_words_or_quoted() {
    assert_eq!(value("remote"), "remote");
    assert_eq!(value("direct:192.0.2.1:5000"), "direct:192.0.2.1:5000");
    assert_eq!(value("not paired (code 1)"), "\"not paired (code 1)\"");
    assert_eq!(value(""), "\"\"");
    assert_eq!(value("a\"b\\c"), "\"a\\\"b\\\\c\"");
    // A line break can't start a forged line.
    assert_eq!(
        value("x\n2026-01-01T00:00:00Z started"),
        "\"x\\n2026-01-01T00:00:00Z started\""
    );
    assert_eq!(value("x\ty"), "\"x y\"");
}

#[test]
fn a_node_id_is_shortened() {
    assert_eq!(short("226b503d1d3c2401198d"), "226b503d1d");
    assert_eq!(short("abc"), "abc");
}

#[test]
fn lines_are_timed_and_appended() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("remote").join("gateway.log");
    let log = Log::new(Some(path.clone()));
    log.line(
        "connect",
        &[("id", "abc".into()), ("why", "two words".into())],
    );
    log.line("stopped", &[]);
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0].ends_with(" connect id=abc why=\"two words\""),
        "{}",
        lines[0]
    );
    assert!(lines[1].ends_with(" stopped"), "{}", lines[1]);
    assert!(
        chrono::DateTime::parse_from_rfc3339(&lines[0][..24]).is_ok(),
        "{}",
        lines[0]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dmode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700);
    }
    // No path: nothing happens.
    Log::new(None).line("connect", &[]);
}

#[test]
fn the_log_rotates_and_tail_reads_across_it() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = Log::new(Some(path.clone()));
    let big = "x".repeat(1000);
    let n = (MAX as usize / 1000) + 50;
    for i in 0..n {
        log.line("line", &[("i", i.to_string()), ("pad", big.clone())]);
    }
    let size = std::fs::metadata(&path).unwrap().len();
    assert!(size <= MAX, "{size}");
    let old = d.path().join("gateway.log.1");
    assert!(old.exists());
    assert!(std::fs::metadata(&old).unwrap().len() <= MAX);
    // The latest lines, in order, even across the rotation.
    let t = tail(&path, 3);
    assert_eq!(t.len(), 3);
    assert!(t[2].contains(&format!(" i={} ", n - 1)), "{t:?}");
    assert!(t[0].contains(&format!(" i={} ", n - 3)), "{t:?}");
    let current = std::fs::read_to_string(&path).unwrap().lines().count();
    let t = tail(&path, current + 5);
    assert_eq!(t.len(), current + 5, "five from the rotated part");
    // Missing: nothing.
    assert!(tail(&d.path().join("none.log"), 10).is_empty());
}

#[test]
fn concurrent_lines_never_interleave() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = std::sync::Arc::new(Log::new(Some(path.clone())));
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let log = log.clone();
            std::thread::spawn(move || {
                for i in 0..200 {
                    log.line("line", &[("t", t.to_string()), ("i", i.to_string())]);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 1600);
    assert!(
        text.lines().all(|l| l.split(' ').count() == 4),
        "every line whole"
    );
}

// D121.

use chrono::TimeZone;

fn at(days_ago: i64, now: DateTime<Utc>) -> DateTime<Utc> {
    now - chrono::Duration::days(days_ago)
}

#[test]
fn lines_older_than_30_days_are_deleted_from_both_parts() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let now = Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap();
    let line = |days: i64, i: u32| format(at(days, now), "connect", &[("i", i.to_string())]);
    let old = [line(45, 1), line(31, 2), line(29, 3)].join("\n") + "\n";
    std::fs::write(older(&path), old).unwrap();
    let cur = [
        line(31, 4),
        line(40, 5),
        "not a log line".into(),
        line(1, 6),
        line(0, 7),
    ]
    .join("\n")
        + "\n";
    std::fs::write(&path, cur).unwrap();
    prune(&path, now);
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    assert_eq!(read(&older(&path)), line(29, 3) + "\n");
    let kept: Vec<String> = read(&path).lines().map(str::to_string).collect();
    // 31 and 40 days and the unreadable line go; the last day stays.
    assert_eq!(kept, [line(1, 6), line(0, 7)]);
    for l in read(&path).lines().chain(read(&older(&path)).lines()) {
        let t = parse(l).unwrap().time;
        assert!(t >= at(30, now), "{l}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [path.clone(), older(&path)] {
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{}", p.display());
        }
    }
    // Nothing left in a part: the file goes, nothing beside it stays.
    prune(&path, now + chrono::Duration::days(60));
    assert!(!path.exists() && !older(&path).exists());
    let left: Vec<_> = std::fs::read_dir(d.path()).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
    // Missing files: nothing happens.
    prune(&path, now);
}

#[test]
fn exactly_30_days_is_kept_and_a_moment_more_is_not() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let now = Utc.with_ymd_and_hms(2026, 12, 11, 12, 0, 0).unwrap();
    let edge = at(30, now);
    let a = format(edge, "a", &[]);
    let b = format(edge - chrono::Duration::milliseconds(1), "b", &[]);
    std::fs::write(&path, format!("{b}\n{a}\n")).unwrap();
    prune(&path, now);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{a}\n"));
}

#[test]
fn a_rotation_and_the_logs_prune_drop_old_lines() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let stale = format(Utc::now() - chrono::Duration::days(31), "stale", &[]);
    // A full part whose oldest line is past its time.
    let fill = "x".repeat(1000);
    let mut body = format!("{stale}\n");
    while body.len() < MAX as usize - 500 {
        body.push_str(&format(Utc::now(), "line", &[("pad", fill.clone())]));
        body.push('\n');
    }
    std::fs::write(&path, &body).unwrap();
    std::fs::write(older(&path), format!("{stale}\n")).unwrap();
    let log = Log::new(Some(path.clone()));
    log.line("line", &[("pad", fill.clone())]);
    // Rotated: the old part is the one that was full, without its stale
    // line; the older one is gone.
    let old = std::fs::read_to_string(older(&path)).unwrap();
    assert!(!old.contains(" stale"), "pruned on rotation");
    assert!(old.lines().count() > 100);
    // And Log::prune, as at the gateway's start.
    std::fs::write(&path, format!("{stale}\n")).unwrap();
    log.prune();
    assert!(!path.exists());
    Log::new(None).prune();
}

#[test]
fn a_line_reads_back_as_written() {
    let t = Utc.with_ymd_and_hms(2026, 12, 11, 14, 2, 3).unwrap();
    let l = format(
        t,
        "disconnect",
        &[
            ("id", "1a2b3c4d5e".into()),
            ("end", "error: transport".into()),
            ("code", "7".into()),
        ],
    );
    assert_eq!(
        l,
        "2026-12-11T14:02:03.000Z disconnect id=1a2b3c4d5e end=\"error: transport\" code=7"
    );
    let e = parse(&l).unwrap();
    assert_eq!(e.time, t);
    assert_eq!(e.event, "disconnect");
    assert_eq!(e.get("end"), Some("error: transport"));
    assert_eq!(e.get("code"), Some("7"));
    assert_eq!(e.get("nope"), None);
    assert_eq!(e.named(&HashMap::new()), l);
    // No fields.
    let s = format(t, "stopped", &[]);
    assert_eq!(parse(&s).unwrap().fields, vec![]);
    // Not the log's.
    for bad in [
        "",
        "hello",
        "2026-12-11T14:02:03.000Z",
        "2026-12-11T14:02:03.000Z ",
        "nottime event",
        "2026-12-11T14:02:03.000Z e k",
        "2026-12-11T14:02:03.000Z e =v",
        "2026-12-11T14:02:03.000Z e k=",
        "2026-12-11T14:02:03.000Z e k=\"open",
        "2026-12-11T14:02:03.000Z e k=\"a\\x\"",
        "2026-12-11T14:02:03.000Z e k=\"a\"b",
        "2026-12-11T14:02:03.000Z e k=v  j=w",
        "2026-12-11T14:02:03.000Z e k=v ",
    ] {
        assert_eq!(parse(bad), None, "{bad:?}");
    }
}

/// Bounded property: any fields, however hostile, read back as written
/// (control characters other than line breaks become spaces), as exactly
/// the fields written, and print again byte for byte; and no input makes
/// the reader panic.
#[test]
fn any_line_the_log_writes_reads_back_the_same() {
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet: Vec<char> = "ab z=\"\\\n\r\t\u{0}\u{1b}é🙂:/.-_ ".chars().collect();
    let t = Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0).unwrap();
    let keys = ["id", "why", "path", "from", "end"];
    for _ in 0..5000 {
        let n = (next() % 5) as usize;
        let fields: Vec<(&str, String)> = (0..n)
            .map(|i| {
                let len = (next() % 12) as usize;
                let v: String = (0..len)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect();
                (keys[i], v)
            })
            .collect();
        let line = format(t, "ev", &fields);
        assert!(!line.contains('\n') && !line.contains('\r'), "{line:?}");
        let e = parse(&line).unwrap_or_else(|| panic!("{line:?}"));
        assert_eq!(e.fields.len(), fields.len(), "{line:?}");
        for ((k, v), (pk, pv)) in fields.iter().zip(&e.fields) {
            assert_eq!(k, pk);
            let want: String = v
                .chars()
                .map(|c| {
                    if c.is_control() && c != '\n' && c != '\r' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            assert_eq!(*pv, want, "{line:?}");
        }
        assert_eq!(e.named(&HashMap::new()), line);
        // Cut anywhere, or with a byte changed, it never panics.
        let bytes = line.as_bytes();
        let cut = (next() as usize) % (bytes.len() + 1);
        let _ = parse(&String::from_utf8_lossy(&bytes[..cut]));
        let mut b = bytes.to_vec();
        let i = (next() as usize) % b.len();
        b[i] = alphabet[(next() % alphabet.len() as u64) as usize] as u8;
        let _ = parse(&String::from_utf8_lossy(&b));
    }
}

#[test]
fn names_are_added_when_printing_and_never_written() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = Log::new(Some(path.clone()));
    log.line(
        "connect",
        &[
            ("id", "1a2b3c4d5e".into()),
            ("path", "relay:https://r.example/".into()),
        ],
    );
    log.line(
        "refusals",
        &[("from", "192.0.2.1".into()), ("unknown_key", "3".into())],
    );
    log.line("connect", &[("id", "ffffffffff".into())]);
    let lines = read_all(&path);
    let names: HashMap<String, String> = [("1a2b3c4d5e".to_string(), "phone-a".to_string())].into();
    let out = shown(&lines, None, None, &names);
    assert!(
        out[0].ends_with(" connect id=1a2b3c4d5e (phone-a) path=relay:https://r.example/"),
        "{out:?}"
    );
    assert_eq!(out[1], lines[1]);
    assert_eq!(out[2], lines[2], "an unknown id has no name");
    // The file has only short ids.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("phone-a"), "{text}");
    // By device, by time.
    let mine = shown(&lines, Some("1a2b"), None, &names);
    assert_eq!(mine.len(), 1);
    assert!(mine[0].contains("(phone-a)"));
    assert!(shown(&lines, Some("abcd"), None, &names).is_empty());
    let later = Utc::now() + chrono::Duration::hours(1);
    assert!(shown(&lines, None, Some(later), &names).is_empty());
    let earlier = Utc::now() - chrono::Duration::hours(1);
    assert_eq!(shown(&lines, None, Some(earlier), &names).len(), 3);
    // A line that can't be read shows only unfiltered.
    let odd = vec!["garbage".to_string()];
    assert_eq!(shown(&odd, None, None, &names), odd);
    assert!(shown(&odd, Some("1a2b"), None, &names).is_empty());
}

#[test]
fn durations_read_short() {
    let s = Duration::from_secs;
    assert_eq!(duration(s(0)), "0s");
    assert_eq!(duration(Duration::from_millis(999)), "0s");
    assert_eq!(duration(s(45)), "45s");
    assert_eq!(duration(s(312)), "5m12s");
    assert_eq!(duration(s(3600)), "1h");
    assert_eq!(duration(s(3 * 3600 + 120)), "3h2m");
    assert_eq!(duration(s(2 * 86_400 + 5)), "2d5s");
}

#[test]
fn the_last_connection_is_the_latest_line_per_device() {
    let t = |m: u32| Utc.with_ymd_and_hms(2026, 12, 11, 10, m, 0).unwrap();
    let lines = vec![
        format(
            t(0),
            "connect",
            &[("id", "a".into()), ("path", "direct:1.2.3.4:5".into())],
        ),
        format(
            t(1),
            "disconnect",
            &[
                ("id", "a".into()),
                ("end", "reset".into()),
                ("path", "relay:https://r/".into()),
            ],
        ),
        format(t(2), "refusals", &[("from", "1.2.3.4".into())]),
        format(
            t(3),
            "path",
            &[("id", "a".into()), ("to", "direct:9.9.9.9:1".into())],
        ),
        format(
            t(4),
            "connect",
            &[("id", "b".into()), ("path", "direct:1.2.3.4:5".into())],
        ),
        format(
            t(5),
            "refused",
            &[
                ("id", "c".into()),
                ("why", "revoked".into()),
                ("path", "relay:https://r/".into()),
            ],
        ),
        "junk".into(),
    ];
    let l = last_seen(&lines);
    assert_eq!(l.len(), 3);
    assert_eq!(
        l["a"],
        Last {
            time: t(1),
            path: "relay:https://r/".into(),
            how: "reset".into()
        }
    );
    assert_eq!(l["b"].how, "open");
    assert_eq!(l["c"].how, "refused (revoked)");
    assert_eq!(path_kind("relay:https://r/"), "relay");
    assert_eq!(path_kind("direct:[::1]:5"), "direct");
    assert_eq!(path_kind("odd"), "odd");
}

fn lines_of(path: &Path) -> Vec<Entry> {
    read_all(path).iter().filter_map(|l| parse(l)).collect()
}

#[test]
fn path_changes_are_logged_from_and_to() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = Log::new(Some(path.clone()));
    let start = Instant::now();
    let mut t = PathTrack::new("1a2b3c4d5e".into(), "relay:https://r/".into(), start);
    // The path it arrived on again: nothing.
    t.selected(&log, "relay:https://r/".into(), start);
    t.selected(&log, "direct:192.0.2.1:5".into(), start);
    t.selected(&log, "relay:https://r/".into(), start);
    t.lagged(&log, 3, Some("direct:192.0.2.2:6".into()), start);
    assert_eq!(t.current(), "direct:192.0.2.2:6");
    let e = lines_of(&path);
    assert_eq!(e.len(), 3);
    assert!(e
        .iter()
        .all(|e| e.event == "path" && e.get("id") == Some("1a2b3c4d5e")));
    assert_eq!(e[0].get("from"), Some("relay:https://r/"));
    assert_eq!(e[0].get("to"), Some("direct:192.0.2.1:5"));
    assert_eq!(e[1].get("to"), Some("relay:https://r/"));
    assert_eq!(e[2].get("lagged"), Some("3"));
    assert_eq!(e[2].get("to"), Some("direct:192.0.2.2:6"));
    assert_eq!(t.due(), None);
}

#[test]
fn path_lines_stop_at_ten_a_minute_then_one_count() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = Log::new(Some(path.clone()));
    let start = Instant::now();
    let mut t = PathTrack::new("x".into(), "p0".into(), start);
    for i in 1..=25 {
        t.selected(&log, format!("p{i}"), start + Duration::from_secs(i));
    }
    assert_eq!(lines_of(&path).len(), PATH_LINES as usize);
    assert_eq!(t.due(), Some(start + Duration::from_secs(60)));
    // The minute ends: one count line, then a fresh minute.
    t.roll(&log, start + Duration::from_secs(60));
    let e = lines_of(&path);
    assert_eq!(e.len(), 11);
    assert_eq!(e[10].get("changes"), Some("15"));
    assert_eq!(e[10].get("window"), Some("60s"));
    assert_eq!(t.due(), None);
    t.selected(&log, "q".into(), start + Duration::from_secs(61));
    assert_eq!(lines_of(&path).len(), 12);
    // A flood never writes more than ten a minute plus one count.
    let mut t = PathTrack::new("y".into(), "a".into(), start);
    for i in 0..10_000u64 {
        let now = start + Duration::from_millis(i * 30);
        t.selected(&log, if i % 2 == 0 { "b" } else { "a" }.into(), now);
        t.lagged(&log, 1, None, now);
    }
    t.flush(&log);
    let y: Vec<Entry> = lines_of(&path)
        .into_iter()
        .filter(|e| e.get("id") == Some("y"))
        .collect();
    // 300 s: five minutes and a bit, each at most 11 lines.
    assert!(y.len() <= 6 * 11, "{}", y.len());
    let counted: u64 = y
        .iter()
        .map(|e| e.get("changes").map_or(1, |c| c.parse().unwrap()))
        .sum();
    assert_eq!(counted, 20_000, "every change is in a line or a count");
}

/// Review of #315: two gateway processes (one taking over) share the file;
/// a prune in one never drops a line the other wrote between its read and
/// its rewrite. Two `Log`s on one path stand in for the two processes
/// (their `flock`s are separate open files, as across processes).
#[test]
fn a_prune_in_one_process_never_loses_another_processes_line() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let writer = std::sync::Arc::new(Log::new(Some(path.clone())));
    let pruner = Log::new(Some(path.clone()));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let w = {
        let (writer, done) = (writer.clone(), done.clone());
        std::thread::spawn(move || {
            for i in 0..2000 {
                writer.line("line", &[("i", i.to_string())]);
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };
    let stale = Utc::now() - chrono::Duration::days(40);
    let mut prunes = 0;
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        // Something past its time each round, so each prune rewrites.
        pruner.line_at(stale, "stale", &[]);
        pruner.prune();
        prunes += 1;
    }
    w.join().unwrap();
    assert!(prunes > 0);
    let kept: Vec<String> = read_all(&path)
        .iter()
        .filter_map(|l| parse(l))
        .filter(|e| e.event == "line")
        .map(|e| e.get("i").unwrap().to_string())
        .collect();
    let want: Vec<String> = (0..2000).map(|i| i.to_string()).collect();
    assert_eq!(kept, want, "every line, once, in order");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(lock_path(&path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

/// Review of #315: following the log across a prune (the file rewritten
/// in place) shows each line once; across a rotation, the new file from its
/// top; and never half a line.
#[test]
fn following_survives_prunes_and_rotations_without_repeats_or_half_lines() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("gateway.log");
    let log = Log::new(Some(path.clone()));
    let stale = Utc::now() - chrono::Duration::days(40);
    log.line_at(stale, "stale", &[]);
    for i in 0..5 {
        log.line("line", &[("i", i.to_string())]);
    }
    let all = read_all(&path);
    let mut f = Follow::at_end(&path, all.last().cloned());
    assert!(f.poll(&path).is_empty());
    // A prune rewrites the file smaller, then it grows past where it was.
    log.prune();
    for i in 5..12 {
        log.line("line", &[("i", i.to_string())]);
    }
    let got: Vec<String> = f
        .poll(&path)
        .iter()
        .map(|l| parse(l).unwrap().get("i").unwrap().to_string())
        .collect();
    assert_eq!(got, ["5", "6", "7", "8", "9", "10", "11"]);
    // Half a line: nothing until it's whole.
    use std::io::Write;
    let whole = format(Utc::now(), "line", &[("i", "12".into())]);
    let (a, b) = whole.split_at(20);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(a.as_bytes())
        .unwrap();
    assert!(f.poll(&path).is_empty());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(format!("{b}\n").as_bytes())
        .unwrap();
    assert_eq!(f.poll(&path), [whole]);
    // Rotated: the new file, from its top.
    std::fs::rename(&path, older(&path)).unwrap();
    log.line("line", &[("i", "13".into())]);
    log.line("line", &[("i", "14".into())]);
    let got: Vec<String> = f
        .poll(&path)
        .iter()
        .map(|l| parse(l).unwrap().get("i").unwrap().to_string())
        .collect();
    assert_eq!(got, ["13", "14"]);
    // Gone for a moment: nothing, and no panic.
    std::fs::remove_file(&path).unwrap();
    assert!(f.poll(&path).is_empty());
}

/// The log keeps its file open between lines (#413), and opens it again
/// when the file at its path is another one: removed, or moved away by
/// another process's rotation.
#[test]
fn the_kept_file_follows_the_path() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("remote").join("gateway.log");
    let log = Log::new(Some(path.clone()));
    log.line("started", &[]);
    std::fs::remove_file(&path).unwrap();
    log.line("relay", &[("home", "none".into())]);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains(" relay home=none") && !text.contains("started"),
        "{text}"
    );
    std::fs::rename(&path, older(&path)).unwrap();
    log.line("stopped", &[("why", "asked to stop".into())]);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(" stopped why=\"asked to stop\""), "{text}");
    assert!(!std::fs::read_to_string(older(&path))
        .unwrap()
        .contains("stopped"));
    // Another writer's lines and this one's interleave, none lost.
    let other = Log::new(Some(path.clone()));
    for i in 0..5 {
        log.line("a", &[("n", i.to_string())]);
        other.line("b", &[("n", i.to_string())]);
    }
    let lines = read_all(&path);
    assert_eq!(lines.iter().filter(|l| l.contains(" a n=")).count(), 5);
    assert_eq!(lines.iter().filter(|l| l.contains(" b n=")).count(), 5);
}
