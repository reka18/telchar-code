//! D116: Claude Code's suggested `Read` and `Edit` path rules are checked
//! on disk, but sent word for word. Every folder here is under a temp
//! folder; home is a fake one, never the real one.

use super::*;
use std::path::{Path, PathBuf};

/// A temp layout: `root` (real, no link in its path), a fake `home` with
/// `proj/src` and a file in it, and `work` outside home with `src` in it.
struct Layout {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
}

fn layout() -> Layout {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let home = root.join("Users/me");
    std::fs::create_dir_all(home.join("proj/src")).unwrap();
    std::fs::write(home.join("proj/notes.txt"), "x").unwrap();
    let work = root.join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/main.rs"), "x").unwrap();
    Layout {
        _tmp: tmp,
        root,
        home,
        work,
    }
}

fn at(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

fn rule(tool: &str, content: &str) -> Value {
    json!({"toolName": tool, "ruleContent": content})
}

/// The rules of one `addRules` suggestion at `destination` that are shown,
/// from Claude Code running in `cwd`.
fn shown(l: &Layout, destination: &str, cwd: Option<&Path>, rules: Vec<Value>) -> Vec<Value> {
    let s = json!([{"type": "addRules", "behavior": "allow", "destination": destination,
        "rules": rules}]);
    shown_suggestions_at(s.as_array().unwrap(), Some(&l.home), cwd)
        .first()
        .map(|s| s["rules"].as_array().unwrap().clone())
        .unwrap_or_default()
}

/// Whether the single rule `tool(content)` is shown.
fn kept(l: &Layout, destination: &str, cwd: Option<&Path>, tool: &str, content: &str) -> bool {
    let r = shown(l, destination, cwd, vec![rule(tool, content)]);
    assert!(r.len() <= 1);
    if let Some(r) = r.first() {
        // Never rewritten: Claude Code's words, as suggested.
        assert_eq!(r, &rule(tool, content), "{tool}({content})");
    }
    !r.is_empty()
}

/// `/`, home and the folders above it are never a shown rule's folder,
/// whichever anchor names them; a folder below them is shown, word for
/// word.
#[test]
fn rules_for_root_or_home_are_dropped_and_others_kept_word_for_word() {
    let l = layout();
    let home = at(&l.home);
    let above = at(l.home.parent().unwrap());
    let w = Some(l.work.as_path());
    let h = Some(l.home.as_path());
    for (cwd, content) in [
        (w, "//**"),
        (w, "//**/.env"),
        (w, "//"),
        (w, "//*"),
        (w, "~/**"),
        (w, "~/"),
        (w, "~/*.txt"),
        (w, &format!("/{home}/**")),
        (w, &format!("/{home}")),
        (w, &format!("/{home}/")),
        (w, &format!("/{above}/**")),
        (w, &format!("/{above}/m*")),
        (w, &format!("/{home}/pro*/**")),
        // From a working directory that is home.
        (h, "/**"),
        (h, "/"),
        (h, "**"),
        (h, "./**"),
        (h, "."),
        (h, "*.env"),
        (h, "src*/**"),
    ] {
        for tool in ["Read", "Edit"] {
            for dest in ["localSettings", "projectSettings", "session", "cliArg"] {
                assert!(
                    !kept(&l, dest, cwd, tool, content),
                    "{tool}({content}) {dest}"
                );
            }
        }
    }
    for (cwd, content) in [
        (w, format!("/{home}/proj/**")),
        (w, format!("/{home}/proj/src/*.rs")),
        (w, format!("/{home}/proj/notes.txt")),
        (w, format!("/{home}/proj/not-made-yet/**")),
        (w, "~/proj/**".to_string()),
        (w, "~/proj/src/**/*.rs".to_string()),
        // A file or folder in `/` or home, not `/` or home itself.
        (w, "//.env".to_string()),
        (w, "~/.ssh".to_string()),
        (w, "~/.ssh/**".to_string()),
        (w, "/src/**".to_string()),
        (w, "/**".to_string()),
        (w, "src/**".to_string()),
        (w, "./src/**".to_string()),
        (w, "*.env".to_string()),
        (w, "src/main.rs".to_string()),
        (h, "proj/**".to_string()),
        (h, "/proj/src/**".to_string()),
    ] {
        for tool in ["Read", "Edit"] {
            assert!(
                kept(&l, "localSettings", cwd, tool, &content),
                "{tool}({content})"
            );
        }
    }
}

/// Claude Code's anchors: `/path` starts from `~/.claude` in user
/// settings and from the working directory elsewhere; a relative rule
/// saved to user settings is dropped, whatever it names.
#[test]
fn anchors_follow_where_the_rule_is_saved() {
    let l = layout();
    let w = Some(l.work.as_path());
    // User settings: `/path` is under `~/.claude`, never the working
    // directory, so a home working directory doesn't drop it.
    assert!(kept(
        &l,
        "userSettings",
        Some(&l.home),
        "Read",
        "/plugins/**"
    ));
    assert!(kept(&l, "userSettings", None, "Read", "/plugins/**"));
    assert!(!kept(&l, "userSettings", w, "Read", "/../**"));
    // Relative rules in user settings: dropped, even ones that would be
    // fine from this working directory.
    for content in ["src/**", "./src/**", "*.env", ".", "src/main.rs"] {
        assert!(!kept(&l, "userSettings", w, "Read", content), "{content}");
        assert!(!kept(&l, "userSettings", w, "Edit", content), "{content}");
        assert!(kept(&l, "localSettings", w, "Read", content), "{content}");
    }
    // `//path` and `~/path` mean the same wherever they're saved.
    for dest in DESTINATIONS {
        assert!(kept(&l, dest, w, "Read", "~/proj/**"), "{dest}");
        assert!(!kept(&l, dest, w, "Read", "~/**"), "{dest}");
        assert!(!kept(&l, dest, w, "Read", "//**"), "{dest}");
    }
    // `/path` from a working directory that is home, in user settings:
    // under `~/.claude`, so kept; anywhere else, home, so dropped.
    assert!(kept(&l, "userSettings", Some(&l.home), "Edit", "/**"));
    assert!(!kept(&l, "localSettings", Some(&l.home), "Edit", "/**"));
}

/// When Telchar can't tell where a rule starts, it is dropped: no working
/// directory or home known, `~` not followed by `/`, a leading `!`.
#[test]
fn a_rule_whose_anchor_cannot_be_told_is_dropped() {
    let l = layout();
    let w = Some(l.work.as_path());
    for content in ["/src/**", "src/**", "./src/**", "*.env", "."] {
        assert!(
            !kept(&l, "localSettings", None, "Read", content),
            "{content}"
        );
        assert!(kept(&l, "localSettings", w, "Read", content), "{content}");
    }
    for content in ["~", "~me/**", "~me", "~root/.ssh/**", "!src/**", "!/x"] {
        assert!(!kept(&l, "localSettings", w, "Read", content), "{content}");
    }
    // No home: `~/` rules are dropped.
    let s = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [rule("Read", "~/proj/**"), rule("Read", "/src/**")]}]);
    assert_eq!(
        shown_suggestions_at(s.as_array().unwrap(), None, w)[0]["rules"],
        json!([rule("Read", "/src/**")])
    );
    // A working directory that can't be resolved: dropped.
    let gone = l.root.join("gone");
    assert!(!kept(&l, "localSettings", Some(&gone), "Read", "src/**"));
}

/// A rule whose path isn't plain is dropped: a `.` or `..` step (before or
/// after a wildcard), an empty step, a control or invisible character
/// anywhere in it.
#[test]
fn a_rule_that_is_not_plain_is_dropped() {
    let l = layout();
    let w = Some(l.work.as_path());
    let work = at(&l.work);
    for content in [
        format!("/{work}/../**"),
        format!("/{work}/src/../../**"),
        format!("/{work}/./src/**"),
        format!("/{work}/src/**/../../.."),
        format!("/{work}//src/**"),
        format!("/{work}/src/**/./x"),
        "~/proj/../../**".to_string(),
        "~/proj/../**".to_string(),
        "~//proj/**".to_string(),
        "///**".to_string(),
        "src/../../**".to_string(),
        "../**".to_string(),
        "./../**".to_string(),
        "..".to_string(),
        "/../**".to_string(),
        "/src/../..".to_string(),
        "src//x".to_string(),
        format!("/{work}/src/**\u{202e}"),
        format!("/{work}/src\u{200b}/**"),
        format!("/{work}/src/\n**"),
        format!("/{work}/src/\u{1b}[2J**"),
        format!("/{work}/src/\u{feff}x"),
        format!("/{work}/src/\u{a0}x"),
        "src/**\u{2066}".to_string(),
    ] {
        for tool in ["Read", "Edit"] {
            assert!(
                !kept(&l, "localSettings", w, tool, &content),
                "{tool}({content:?})"
            );
        }
    }
}

/// A rule's folder that is a link, or is reached through one, is dropped:
/// Claude Code's rule would match nothing. Wherever it leads: home, above
/// it, or a fine folder.
#[cfg(unix)]
#[test]
fn a_rule_through_a_link_is_dropped() {
    use std::os::unix::fs::symlink;
    let l = layout();
    let w = Some(l.work.as_path());
    symlink(&l.home, l.root.join("to-home")).unwrap();
    symlink(&l.root, l.root.join("to-root")).unwrap();
    symlink(l.work.join("src"), l.root.join("to-src")).unwrap();
    symlink(l.work.join("src/main.rs"), l.work.join("main-link.rs")).unwrap();
    symlink(l.home.join("proj"), l.work.join("proj-link")).unwrap();
    symlink(l.root.join("nowhere"), l.work.join("broken")).unwrap();
    symlink(l.work.join("loop"), l.work.join("loop")).unwrap();
    let root = at(&l.root);
    for content in [
        format!("/{root}/to-home/**"),
        format!("/{root}/to-home/proj/**"),
        format!("/{root}/to-root/**"),
        format!("/{root}/to-src/**"),
        format!("/{root}/to-src/main.rs"),
        format!("/{root}/to-src/new/**"),
        "/main-link.rs".to_string(),
        "main-link.rs".to_string(),
        "proj-link/**".to_string(),
        "./proj-link/src/**".to_string(),
        "broken/**".to_string(),
        "loop/**".to_string(),
    ] {
        for tool in ["Read", "Edit"] {
            assert!(
                !kept(&l, "localSettings", w, tool, &content),
                "{tool}({content})"
            );
        }
    }
    // The real folders the links lead to are fine.
    assert!(kept(
        &l,
        "localSettings",
        w,
        "Read",
        &format!("/{root}/work/src/**")
    ));
    assert!(kept(&l, "localSettings", w, "Read", "~/proj/**"));
    // Home given through a link: `~/` rules go through it, so dropped.
    let s = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [rule("Read", "~/proj/**")]}]);
    assert!(
        shown_suggestions_at(s.as_array().unwrap(), Some(&l.root.join("to-home")), w).is_empty()
    );
    // A working directory given through a link: Claude Code runs in the
    // real one, so `/path` and relative rules start there.
    let to_work = l.root.join("to-work");
    symlink(&l.work, &to_work).unwrap();
    for content in ["/src/**", "src/**"] {
        assert!(
            kept(&l, "localSettings", Some(&to_work), "Read", content),
            "{content}"
        );
    }
    // A link to home as the working directory is home.
    assert!(!kept(
        &l,
        "localSettings",
        Some(&l.root.join("to-home")),
        "Read",
        "/**"
    ));
}

/// macOS: `/tmp` and `/etc` are links into `/private`, so rules under
/// them are dropped; the same folders by their real path are kept. Only
/// read, never written.
#[cfg(target_os = "macos")]
#[test]
fn rules_under_tmp_and_etc_are_dropped_on_macos() {
    let l = layout();
    let w = Some(l.work.as_path());
    for content in [
        "//tmp/**",
        "//tmp/x/**",
        "//etc/hosts",
        "//etc/**",
        "//var/**",
    ] {
        assert!(!kept(&l, "localSettings", w, "Read", content), "{content}");
    }
    assert!(kept(&l, "localSettings", w, "Read", "//private/etc/hosts"));
}

/// A folder that holds home in fact, though its path doesn't say so (a
/// firmlink, a mount: here a fake data volume whose copy of home's path
/// leads to home), is dropped; so is another case spelling of home where
/// the filesystem ignores case.
#[cfg(unix)]
#[test]
fn firmlinks_and_case_spellings_of_home_are_dropped() {
    use std::os::unix::fs::symlink;
    let l = layout();
    let w = Some(l.work.as_path());
    let data = l.root.join("System/Volumes/Data");
    let tail = l.home.strip_prefix("/").unwrap();
    std::fs::create_dir_all(data.join(tail.parent().unwrap())).unwrap();
    symlink(&l.home, data.join(tail)).unwrap();
    let d = at(&data);
    for content in [format!("/{d}/**"), format!("/{d}"), format!("/{d}/*")] {
        assert!(!kept(&l, "localSettings", w, "Read", &content), "{content}");
    }
    // Another case spelling: home exactly when the filesystem says so.
    let root = at(&l.root);
    for other in ["users/me", "USERS/ME", "Users/ME"] {
        let p = l.root.join(other);
        let same = same_file(&p, &l.home);
        for content in [format!("/{root}/{other}/**"), format!("/{root}/{other}")] {
            assert_eq!(
                kept(&l, "localSettings", w, "Read", &content),
                !same,
                "{content}: the same folder as home: {same}"
            );
        }
        let up = l.root.join(other.split('/').next().unwrap());
        if same_file(&up, l.home.parent().unwrap()) {
            assert!(!kept(
                &l,
                "localSettings",
                w,
                "Read",
                &format!("/{}/**", at(&up))
            ));
        }
    }
}

/// Only `Read` and `Edit` rules with a path are checked: other tools'
/// rules (`Write`, `Glob`, `Grep` among them) and a `Read` or `Edit` rule
/// with no path pass word for word, as before D116.
#[test]
fn other_rules_are_unchanged() {
    let l = layout();
    for (tool, content) in [
        ("Write", "//**"),
        ("Glob", "~/**"),
        ("Grep", "//**/.env"),
        ("NotebookEdit", "~/**"),
        ("Bash", "cat ~/.ssh/id:*"),
        ("WebFetch", "domain:example.com"),
        ("read", "//**"),
        ("Read ", "//**"),
    ] {
        assert!(
            kept(&l, "userSettings", None, tool, content),
            "{tool}({content})"
        );
    }
    let s = json!([{"type": "addRules", "behavior": "allow", "destination": "userSettings",
        "rules": [{"toolName": "Read"}, {"toolName": "Edit", "ruleContent": ""}]}]);
    assert_eq!(
        shown_suggestions_at(s.as_array().unwrap(), Some(&l.home), None),
        vec![
            json!({"type": "addRules", "behavior": "allow", "destination": "userSettings",
            "rules": [{"toolName": "Read"}, {"toolName": "Edit"}]})
        ]
    );
}

/// In one suggestion, only the dropped rules go; the rest are shown and
/// sent, and a suggestion left with none is dropped, so the prompt
/// offers only Yes and No.
#[test]
fn a_mix_keeps_only_the_checked_rules() {
    let l = layout();
    let w = Some(l.work.as_path());
    let rules = vec![
        rule("Read", "//**"),
        rule("Read", "~/proj/**"),
        rule("Bash", "npm test:*"),
        rule("Edit", "~/**"),
        rule("Edit", "/src/**"),
    ];
    assert_eq!(
        shown(&l, "localSettings", w, rules),
        vec![
            rule("Read", "~/proj/**"),
            rule("Bash", "npm test:*"),
            rule("Edit", "/src/**")
        ]
    );
    let req = json!({"tool_name": "Read", "input": {"file_path": "/x"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [rule("Read", "//**"), rule("Read", "~/**")]}]});
    let ask = ask_in(&req, w);
    assert!(ask.save.is_empty(), "{:?}", ask.save);
    assert!(ask.updates.is_empty());
    let r = reply_to(&ask, &req, &Answer::Always(None));
    assert!(r.get("updatedPermissions").is_none(), "{r}");
}

/// A cut rule's `ask_in` line and update match: the prompt shows exactly
/// what is sent, and `ask_of` (no working directory) drops `/path` and
/// relative rules.
#[test]
fn the_prompt_shows_what_is_sent() {
    let l = layout();
    let req = json!({"tool_name": "Edit", "input": {"file_path": "src/main.rs"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings",
            "rules": [rule("Edit", "/src/**"), rule("Read", "//**")]}]});
    let ask = ask_in(&req, Some(&l.work));
    assert_eq!(
        ask.save,
        vec!["in this project: allow Edit(/src/**), everything in the folder /src"]
    );
    let r = reply_to(&ask, &req, &Answer::Always(None));
    assert_eq!(saves(r["updatedPermissions"].as_array().unwrap()), ask.save);
    assert!(ask_of(&req).save.is_empty());
}

/// #228, D116: a rule is checked once, when the prompt is made. Its
/// folder replaced by a link to home while the prompt is open changes
/// nothing the answer sends; a fresh check would drop it.
#[cfg(unix)]
#[test]
fn a_rule_is_checked_once_when_the_prompt_is_made() {
    use std::os::unix::fs::symlink;
    let l = layout();
    let lib = l.work.join("lib");
    std::fs::create_dir(&lib).unwrap();
    let content = format!("/{}/**", at(&lib));
    let req = json!({"tool_name": "Read", "input": {"file_path": "/x"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [rule("Read", &content)]}]});
    let s = req["permission_suggestions"].as_array().unwrap();
    let ask = Ask {
        save: saves(&shown_suggestions_at(s, Some(&l.home), None)),
        updates: shown_suggestions_at(s, Some(&l.home), None),
        ..ask_of(&json!({"tool_name": "Read"}))
    };
    assert_eq!(ask.updates.len(), 1);
    std::fs::remove_dir(&lib).unwrap();
    symlink(&l.home, &lib).unwrap();
    let r = reply_to(&ask, &req, &Answer::Always(None));
    assert_eq!(r["updatedPermissions"], json!(ask.updates));
    assert!(shown_suggestions_at(s, Some(&l.home), None).is_empty());
}

/// Bounded property: over generated rules (an anchor, then up to four
/// steps of literal names, wildcards, `.`, `..`, empty steps, links and
/// odd characters), at every destination and from home or a work folder,
/// a shown `Read` or `Edit` rule is sent word for word, has no `.` or `..`
/// step, and its folder is absolute, real (no link), and never `/`, home
/// or a folder above home.
#[cfg(unix)]
#[test]
fn property_no_shown_path_rule_reaches_root_or_home() {
    use std::os::unix::fs::symlink;
    let l = layout();
    symlink(&l.home, l.work.join("h")).unwrap();
    symlink("/", l.work.join("r")).unwrap();
    let anchors = ["//", "~/", "/", "./", "", "~", "!"];
    let steps = [
        "src",
        "proj",
        "**",
        "*",
        "*.rs",
        "?",
        "[ab]",
        ".",
        "..",
        "",
        "h",
        "r",
        "Users",
        "me",
        "work",
        "a\u{202e}b",
        "x{y}",
        "\\*",
    ];
    let home_up: Vec<PathBuf> = l.home.ancestors().map(Path::to_path_buf).collect();
    let root_prefix = at(&l.root);
    let mut seed: u64 = 0x5eed_d116;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    let mut shown_count = 0;
    for _ in 0..3000 {
        let anchor = anchors[next(anchors.len())];
        let mut parts: Vec<&str> = Vec::new();
        // Sometimes start at the temp root, so absolute rules reach it.
        let lead = if anchor == "//" && next(2) == 0 {
            root_prefix.trim_start_matches('/').to_string()
        } else {
            String::new()
        };
        for _ in 0..next(5) {
            parts.push(steps[next(steps.len())]);
        }
        let mut tail = parts.join("/");
        if !lead.is_empty() {
            tail = if tail.is_empty() {
                lead
            } else {
                format!("{lead}/{tail}")
            };
        }
        let content = format!("{anchor}{tail}");
        if content.is_empty() {
            continue;
        }
        let dest = DESTINATIONS[next(DESTINATIONS.len())];
        let cwd = if next(2) == 0 { &l.home } else { &l.work };
        let tool = if next(2) == 0 { "Read" } else { "Edit" };
        let r = shown(&l, dest, Some(cwd), vec![rule(tool, &content)]);
        let Some(r) = r.first() else { continue };
        shown_count += 1;
        assert_eq!(r, &rule(tool, &content));
        assert!(!content.split('/').any(|s| s == ".."), "{content}");
        let folder = rule_path(&content, dest, Some(&l.home), Some(cwd)).unwrap();
        assert!(
            folder.starts_with('/') && folder != "/",
            "{content}: {folder}"
        );
        let f = Path::new(&folder);
        assert_eq!(real_path(f).as_deref(), Some(f), "{content}");
        // A rule naming a file: its folder is the one it is in.
        let f = match std::fs::metadata(f) {
            Ok(m) if !m.is_dir() => f.parent().unwrap(),
            _ => f,
        };
        let real = std::fs::canonicalize(f).ok();
        for up in &home_up {
            assert_ne!(f, up.as_path(), "{content}");
            if let Some(real) = &real {
                assert!(!same_file(real, up), "{content}: {folder}");
            }
        }
    }
    // The generator reaches both outcomes.
    assert!(shown_count > 50, "{shown_count}");
    assert!(shown_count < 2500, "{shown_count}");
}
