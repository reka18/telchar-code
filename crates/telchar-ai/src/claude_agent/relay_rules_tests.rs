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
/// leads to home), is dropped; so is another case spelling of home or a
/// folder above it, whatever the filesystem says, since Claude Code
/// matches path rules without case.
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
    // Another case spelling of home, or of the folder above it: dropped on
    // any filesystem, case-sensitive or not.
    let root = at(&l.root);
    for other in ["users/me", "USERS/ME", "Users/ME", "uSeRs/Me"] {
        for content in [
            format!("/{root}/{other}/**"),
            format!("/{root}/{other}"),
            format!("/{root}/{other}/"),
            format!("/{root}/{other}/*.txt"),
        ] {
            assert!(!kept(&l, "localSettings", w, "Read", &content), "{content}");
        }
        let up = other.split('/').next().unwrap();
        assert!(
            !kept(&l, "localSettings", w, "Edit", &format!("/{root}/{up}/**")),
            "{up}"
        );
    }
    // Below home by another case spelling is still below home.
    assert!(kept(
        &l,
        "localSettings",
        w,
        "Read",
        &format!("/{root}/Users/me/proj/**")
    ));
}

/// Case and Unicode form are ignored by the text alone: a home that isn't
/// on disk (`/home/me`, as on Linux) is still home in any case, and a home
/// with an accent is home in its other Unicode form (NFC or NFD).
#[test]
fn case_and_unicode_spellings_of_home_are_dropped_by_their_text() {
    let l = layout();
    let w = Some(l.work.as_path());
    let only = |home: &Path, content: &str| {
        let s = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
            "rules": [rule("Read", content)]}]);
        !shown_suggestions_at(s.as_array().unwrap(), Some(home), w).is_empty()
    };
    // A home not on disk (as `/home/me` is on macOS, or any home on a
    // case-sensitive filesystem the other spelling of which isn't there).
    let root = at(&l.root);
    let linux = l.root.join("home/me");
    for other in ["HOME/me", "home/ME", "Home/Me", "HOME", "HOME/ME/"] {
        for content in [format!("/{root}/{other}/**"), format!("/{root}/{other}")] {
            assert!(!only(&linux, &content), "{content}");
        }
    }
    assert!(only(&linux, &format!("/{root}/home/me/proj/**")));
    assert!(only(&linux, &format!("/{root}/HOME/ME/proj/**")));
    let mac = Path::new("/Users/me");
    for content in ["//users/me/**", "//Users/ME/**", "//USERS/**", "//USERS"] {
        assert!(!only(mac, content), "{content}");
    }
    // Unicode forms: a home named with é, composed or not, any case.
    let nfc = l.root.join("Caf\u{e9}");
    std::fs::create_dir(&nfc).unwrap();
    for name in [
        "Caf\u{e9}",
        "Cafe\u{301}",
        "CAF\u{c9}",
        "CAFE\u{301}",
        "caf\u{e9}",
    ] {
        let content = format!("/{root}/{name}/**");
        assert!(!only(&nfc, &content), "{name:?}");
    }
    assert!(only(&nfc, &format!("/{root}/Caf\u{e9}/src/**")));
    // The same with a home not on disk, so only the text can tell.
    let away = l.root.join("away/Caf\u{e9}");
    for name in ["Cafe\u{301}", "CAFE\u{301}", "cafe\u{301}", "CAF\u{c9}"] {
        let content = format!("/{root}/away/{name}/**");
        assert!(!only(&away, &content), "{name:?}");
    }
    let decomposed = l.root.join("away/Cafe\u{301}");
    assert!(!only(&decomposed, &format!("/{root}/away/CAF\u{c9}")));
}

/// Spaces: gitignore drops a pattern's trailing spaces, so `~/ ` is home.
/// A step that starts or ends with a space, or a rule ending in
/// whitespace, is dropped.
#[test]
fn a_rule_with_spaces_at_a_steps_ends_is_dropped() {
    let l = layout();
    let w = Some(l.work.as_path());
    let home = at(&l.home);
    let above = at(l.home.parent().unwrap());
    for content in [
        format!("/{home} "),
        format!("/{home}/ "),
        format!("/{home}  "),
        format!("/{above} "),
        format!("/{above} /me"),
        format!("/{home}/ proj/**"),
        format!("/{home}/proj /**"),
        "~/ ".to_string(),
        "~/  ".to_string(),
        "~/ /**".to_string(),
        "// ".to_string(),
        "/ ".to_string(),
        " ".to_string(),
        "src ".to_string(),
        "src/** ".to_string(),
        "src/**\t".to_string(),
        "./ src/**".to_string(),
    ] {
        for tool in ["Read", "Edit"] {
            assert!(
                !kept(&l, "localSettings", w, tool, &content),
                "{tool}({content:?})"
            );
        }
    }
    // A space inside a step is a name like any other.
    std::fs::create_dir(l.work.join("my src")).unwrap();
    assert!(kept(&l, "localSettings", w, "Read", "my src/**"));
    assert!(kept(&l, "localSettings", w, "Read", "~/proj/a b/**"));
}

/// Only `Read` and `Edit` rules with a path are checked: other tools'
/// rules (`Write`, `Glob`, `Grep` among them) and a `Read` or `Edit` rule
/// with no path pass word for word, as before D116. Another spelling of
/// `Read` or `Edit` (`read`, `Read `, `EDIT`) is dropped, path or not.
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
        ("Reader", "//**"),
    ] {
        assert!(
            kept(&l, "userSettings", None, tool, content),
            "{tool}({content})"
        );
    }
    for tool in [
        "read", "Read ", " Read", "READ", "edit", "Edit\t", "EDIT", "eDit",
    ] {
        for content in ["//**", "~/proj/**", "src/**", ""] {
            let r = json!({"toolName": tool, "ruleContent": content});
            assert!(
                shown(&l, "localSettings", Some(&l.work), vec![r]).is_empty(),
                "{tool:?}"
            );
        }
        assert!(
            shown(&l, "localSettings", None, vec![json!({"toolName": tool})]).is_empty(),
            "{tool:?}"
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
    let ask = ask_at(&req, Some(&l.home), w);
    assert!(ask.save.is_empty(), "{:?}", ask.save);
    assert!(ask.updates.is_empty());
    let r = reply_to(&ask, &req, &Answer::Always(None));
    assert!(r.get("updatedPermissions").is_none(), "{r}");
}

/// A cut rule's line and update match: the prompt shows exactly what is
/// sent, and with no working directory `/path` and relative rules are
/// dropped.
#[test]
fn the_prompt_shows_what_is_sent() {
    let l = layout();
    let req = json!({"tool_name": "Edit", "input": {"file_path": "src/main.rs"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings",
            "rules": [rule("Edit", "/src/**"), rule("Read", "//**")]}]});
    let ask = ask_at(&req, Some(&l.home), Some(&l.work));
    assert_eq!(
        ask.save,
        vec!["in this project: allow Edit(/src/**), everything in the folder /src"]
    );
    let r = reply_to(&ask, &req, &Answer::Always(None));
    assert_eq!(saves(r["updatedPermissions"].as_array().unwrap()), ask.save);
    assert!(ask_at(&req, Some(&l.home), None).save.is_empty());
}

/// #228, D116: a rule is checked once, when the prompt is made
/// (`ask_in`, with the fake home). Its folder replaced by a link to home
/// while the prompt is open changes nothing the answer sends; a fresh
/// check would drop it.
#[cfg(unix)]
#[test]
fn a_rule_is_checked_once_when_the_prompt_is_made() {
    use std::os::unix::fs::symlink;
    let l = layout();
    let lib = l.work.join("lib");
    std::fs::create_dir(&lib).unwrap();
    let req = json!({"tool_name": "Read", "input": {"file_path": "/x"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [rule("Read", "lib/**")]}]});
    let ask = ask_at(&req, Some(&l.home), Some(&l.work));
    assert_eq!(ask.save.len(), 1, "{:?}", ask.save);
    std::fs::remove_dir(&lib).unwrap();
    symlink(&l.home, &lib).unwrap();
    for answer in [Answer::Always(None), Answer::Session(None)] {
        let r = reply_to(&ask, &req, &answer);
        let sent = r["updatedPermissions"].as_array().unwrap();
        assert_eq!(sent[0]["rules"], json!([rule("Read", "lib/**")]), "{r}");
    }
    assert!(ask_at(&req, Some(&l.home), Some(&l.work)).save.is_empty());
    assert!(reply(&req, &Answer::Always(None))
        .get("updatedPermissions")
        .is_none());
}

/// The test's own reading of a rule's folder, apart from `rule_path`: the
/// anchor from the first steps, then each step up to one holding a
/// wildcard, with trailing spaces trimmed as gitignore trims them. None
/// for an anchor this reading doesn't know.
fn oracle_folder(content: &str, dest: &str, home: &Path, cwd: &Path) -> Option<PathBuf> {
    let cwd = std::fs::canonicalize(cwd).ok()?;
    if let Some(rest) = content.strip_prefix("//") {
        let mut folder = PathBuf::from("/");
        for part in rest.split('/') {
            if part.contains(['*', '?', '[', '{', '\\', '!']) {
                break;
            }
            let part = part.trim_end_matches(' ');
            if !part.is_empty() {
                folder.push(part);
            }
        }
        return Some(folder);
    }
    let parts: Vec<&str> = content.split('/').collect();
    let (mut folder, skip) = match parts.as_slice() {
        ["~", ..] => (home.to_path_buf(), 1),
        ["", ..] if dest == "userSettings" => (home.join(".claude"), 1),
        ["", ..] => (cwd, 1),
        [first, ..] if first.starts_with('~') || first.starts_with('!') => return None,
        _ if dest == "userSettings" => return None,
        _ => (cwd, 0),
    };
    for (i, part) in parts[skip..].iter().enumerate() {
        if part.contains(['*', '?', '[', '{', '\\', '!']) {
            break;
        }
        let part = part.trim_end_matches(' ');
        if part.is_empty() || (i == 0 && skip == 0 && part == ".") {
            continue;
        }
        folder.push(part);
    }
    Some(folder)
}

/// Its text, without case or Unicode form, for comparing.
fn folded(p: &Path) -> String {
    use unicode_normalization::UnicodeNormalization;
    let nfc: String = p.to_str().unwrap().nfc().collect();
    let low: String = nfc.to_lowercase().nfc().collect();
    low.trim_end_matches('/').to_string()
}

/// Bounded property: over generated rules (an anchor, then up to four
/// steps of literal names in any case, wildcards, `.`, `..`, empty steps,
/// spaces, links and odd characters), at every destination and from home
/// or a work folder, a shown `Read` or `Edit` rule is sent word for word,
/// has no `.` or `..` step, and its folder, as the test reads it
/// ([`oracle_folder`]), is never `/`, home or a folder above home: not by
/// its text in any case or Unicode form, and not on disk.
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
        "USERS",
        "ME",
        "me ",
        " ",
        "work",
        "a\u{202e}b",
        "x{y}",
        "\\*",
    ];
    let home_up: Vec<PathBuf> = l.home.ancestors().map(Path::to_path_buf).collect();
    let home_folded: Vec<String> = home_up.iter().map(|p| folded(p)).collect();
    let root_prefix = at(&l.root);
    let mut seed: u64 = 0x5eed_d116;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    let mut shown_count = 0;
    for _ in 0..4000 {
        let anchor = anchors[next(anchors.len())];
        let mut parts: Vec<&str> = Vec::new();
        // Often start at the temp root, so absolute rules reach home.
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
        let steps = content.strip_prefix("./").unwrap_or(&content);
        assert!(
            !steps.split('/').any(|s| s == ".." || s == "."),
            "{content}"
        );
        let folder = oracle_folder(&content, dest, &l.home, cwd)
            .unwrap_or_else(|| panic!("shown with no folder: {content}"));
        // A rule naming a file: its folder is the one it is in.
        let f = match std::fs::symlink_metadata(&folder) {
            Ok(m) if !m.is_dir() => folder.parent().unwrap().to_path_buf(),
            _ => folder.clone(),
        };
        for g in [&folder, &f] {
            let text = folded(g);
            assert!(
                !text.is_empty() && !home_folded.contains(&text),
                "{content:?}: {}",
                g.display()
            );
            if let Ok(real) = std::fs::canonicalize(g) {
                assert_eq!(&real, g, "{content:?}: through a link");
                for up in &home_up {
                    assert!(!same_file(&real, up), "{content:?}: {}", g.display());
                }
            }
        }
    }
    // The generator reaches both outcomes.
    assert!(shown_count > 50, "{shown_count}");
    assert!(shown_count < 3000, "{shown_count}");
}

/// #301: a file tool's allow rule with no path is every file, anywhere,
/// home included. It is still shown and sent, as Claude Code offers it,
/// and its line says so in every place the save lines go (the terminal's
/// option, a phone's `save`, a bus ask); "for this session" keeps it. A
/// rule with a path reads as before, another tool's bare rule gets no
/// such words, and a bare deny is still neither shown nor sent.
#[test]
fn a_bare_file_rule_says_it_is_every_file_anywhere() {
    let l = layout();
    let request = json!({"tool_name": "Read", "input": {"file_path": "/x/a.rs"},
    "permission_suggestions": [
        {"type": "addRules", "behavior": "allow", "destination": "localSettings",
         "rules": [{"toolName": "Read"}, rule("Edit", ""), {"toolName": "Grep"},
                   rule("Read", "src/**")]},
        {"type": "addRules", "behavior": "deny", "destination": "localSettings",
         "rules": [{"toolName": "Write"}]},
    ]});
    let ask = ask_at(&request, Some(&l.home), Some(&l.work));
    assert_eq!(
        ask.save,
        [
            format!("in this project: allow Read, {EVERYWHERE}"),
            format!("in this project: allow Edit, {EVERYWHERE}"),
            format!("in this project: allow Grep, {EVERYWHERE}"),
            "in this project: allow Read(src/**), everything in the folder src".to_string(),
        ]
    );
    // Sent as Claude Code suggested it, never rewritten or dropped; the
    // deny isn't sent.
    assert_eq!(
        ask.updates,
        [
            json!({"type": "addRules", "behavior": "allow", "destination": "localSettings",
            "rules": [{"toolName": "Read"}, {"toolName": "Edit"}, {"toolName": "Grep"},
                      rule("Read", "src/**")]})
        ]
    );
    assert!(
        !ask.save.iter().any(|l| l.contains("Write")),
        "{:?}",
        ask.save
    );
    assert!(ask.saves_unlimited());
    // A path of only spaces is no path: every file too (#359).
    let blank = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [rule("Read", " ")]}]);
    assert_eq!(
        saves(blank.as_array().unwrap()),
        [format!("in this project: allow Read( ), {EVERYWHERE}")]
    );
    assert!(saves_unlimited(blank.as_array().unwrap()));
    assert!(without_unlimited(blank.as_array().unwrap()).is_empty());
    // Another tool's bare rule gets no such words, and isn't every file;
    // nor is a rule with a path, or a bare deny.
    let other = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [{"toolName": "mcp__s__t"}, rule("Read", "src/**")]}]);
    assert_eq!(
        saves(other.as_array().unwrap()),
        [
            "in this project: allow mcp__s__t",
            "in this project: allow Read(src/**), everything in the folder src"
        ]
    );
    assert!(!saves_unlimited(other.as_array().unwrap()));
    let deny = json!([{"type": "addRules", "behavior": "deny", "destination": "localSettings",
        "rules": [{"toolName": "Read"}]}]);
    assert!(!saves_unlimited(deny.as_array().unwrap()));
    // A line's text never marks it: only the rules parsed do.
    let named = json!({"tool_name": "Bash", "input": {"command": "ls"},
        "permission_suggestions": [{"type": "addRules", "behavior": "allow",
            "destination": "localSettings",
            "rules": [{"toolName": format!("mcp__s__t, {EVERYWHERE}")}]}]});
    let named = ask_at(&named, Some(&l.home), Some(&l.work));
    assert!(named.save[0].ends_with(EVERYWHERE), "{:?}", named.save);
    assert!(!named.saves_unlimited());
    assert_eq!(
        for_session(&ask.save)[0],
        format!("for this session: allow Read, {EVERYWHERE}")
    );
}

/// #301: every tool whose rules Claude Code matches against paths is a
/// file tool, so a bare rule for it says it is every file.
#[test]
fn every_path_tool_is_a_file_tool() {
    for t in PATH_TOOLS {
        assert!(FILE_TOOLS.contains(t), "{t}");
    }
}

/// #301: an answer no person saw sends Claude Code's suggestions without
/// a file tool's rule with no path: the other rules and folders as they
/// were, a suggestion left empty dropped, and nothing at all when that
/// rule was all there was (a plain allow).
#[test]
fn an_unseen_answer_never_sends_a_bare_file_rule() {
    let request = json!({"tool_name": "Read", "input": {"file_path": "/w/a.rs"}});
    let updates = json!([
        {"type": "addRules", "behavior": "allow", "destination": "localSettings",
         "rules": [{"toolName": "Read"}, rule("Bash", "npm test:*")]},
        {"type": "addRules", "behavior": "allow", "destination": "userSettings",
         "rules": [{"toolName": "Edit"}]},
        {"type": "addDirectories", "directories": ["/w/lib"], "destination": "session"},
    ]);
    let updates = updates.as_array().unwrap();
    let kept = json!([
        {"type": "addRules", "behavior": "allow", "destination": "localSettings",
         "rules": [rule("Bash", "npm test:*")]},
        {"type": "addDirectories", "directories": ["/w/lib"], "destination": "session"},
    ]);
    assert_eq!(Value::Array(without_unlimited(updates)), kept);
    let always = Answer::Unseen(Box::new(Answer::Always(Some("ok".into()))));
    assert_eq!(always.comment(), Some("ok"));
    let r = reply_with(&request, &always, updates);
    assert_eq!(r["updatedPermissions"], kept);
    // A person's answer sends them all.
    let r = reply_with(&request, &Answer::Always(None), updates);
    assert_eq!(r["updatedPermissions"], Value::Array(updates.to_vec()));
    // Only the bare rule: nothing to save.
    let only = json!([{"type": "addRules", "behavior": "allow", "destination": "localSettings",
        "rules": [{"toolName": "Read"}]}]);
    assert!(without_unlimited(only.as_array().unwrap()).is_empty());
    for a in [Answer::Always(None), Answer::Session(None)] {
        let r = reply_with(
            &request,
            &Answer::Unseen(Box::new(a)),
            only.as_array().unwrap(),
        );
        assert_eq!(r["behavior"], "allow");
        assert!(r.get("updatedPermissions").is_none(), "{r}");
    }
}

/// #359: the rules with no limit other than a file tool's, in Claude
/// Code's syntax, and the words their lines end with.
fn unlimited_cases() -> Vec<(Value, String)> {
    vec![
        (json!({"toolName": "Bash"}), EVERY_COMMAND.to_string()),
        (rule("Bash", "*"), EVERY_COMMAND.to_string()),
        (
            json!({"toolName": "PowerShell"}),
            EVERY_POWERSHELL_COMMAND.to_string(),
        ),
        (
            rule("PowerShell", "*"),
            EVERY_POWERSHELL_COMMAND.to_string(),
        ),
        (json!({"toolName": "WebFetch"}), EVERY_ADDRESS.to_string()),
        (rule("WebFetch", "domain:*"), EVERY_ADDRESS.to_string()),
        (rule("WebFetch", "domain: *"), EVERY_ADDRESS.to_string()),
        (rule("Bash", "**"), EVERY_COMMAND.to_string()),
        (rule("Bash", ":*"), EVERY_COMMAND.to_string()),
        (json!({"toolName": "Bash(*)"}), EVERY_COMMAND.to_string()),
        (
            rule("PowerShell", "**"),
            EVERY_POWERSHELL_COMMAND.to_string(),
        ),
        (
            rule("PowerShell", ":*"),
            EVERY_POWERSHELL_COMMAND.to_string(),
        ),
        (rule("WebFetch", "*"), EVERY_ADDRESS.to_string()),
        (rule("WebFetch", "domain:*."), EVERY_ADDRESS.to_string()),
        (
            json!({"toolName": "WebFetch(domain:*)"}),
            EVERY_ADDRESS.to_string(),
        ),
        (json!({"toolName": "Skill"}), EVERY_SKILL.to_string()),
        (rule("Skill", "*"), EVERY_SKILL.to_string()),
        (json!({"toolName": "SlashCommand"}), EVERY_SKILL.to_string()),
        (rule("SlashCommand", "*"), EVERY_SKILL.to_string()),
        (
            json!({"toolName": "mcp__github__**"}),
            format!("{EVERY_MCP_TOOL} github"),
        ),
        (
            json!({"toolName": "mcp__github"}),
            format!("{EVERY_MCP_TOOL} github"),
        ),
        (
            json!({"toolName": "mcp__github__*"}),
            format!("{EVERY_MCP_TOOL} github"),
        ),
        (
            json!({"toolName": "mcp__reports__v2__*"}),
            format!("{EVERY_MCP_TOOL} reports__v2"),
        ),
    ]
}

/// #359: each rule with no limit is shown with what it covers, in every
/// place the save lines go, and "for this session" keeps the words. Rules
/// with a limit read as before: one command, one domain, one MCP tool or
/// some of a server's tools, and an MCP glob Claude Code skips as an
/// allow rule.
#[test]
fn a_rule_with_no_limit_says_what_it_covers() {
    let l = layout();
    for (r, words) in unlimited_cases() {
        let request = json!({"tool_name": "Bash", "input": {"command": "ls"},
            "permission_suggestions": [{"type": "addRules", "behavior": "allow",
                "destination": "localSettings", "rules": [r.clone()]}]});
        let ask = ask_at(&request, Some(&l.home), Some(&l.work));
        let text = rule_text(&r).unwrap();
        assert_eq!(
            ask.save,
            [format!("in this project: allow {text}, {words}")],
            "{r}"
        );
        assert_eq!(
            for_session(&ask.save),
            [format!("for this session: allow {text}, {words}")],
            "{r}"
        );
        assert!(ask.saves_unlimited(), "{r}");
        assert!(says_unlimited(&format!("{text}, {words}")), "{r}");
        // Sent as Claude Code suggested it.
        assert_eq!(ask.updates[0]["rules"][0]["toolName"], r["toolName"], "{r}");
    }
    for r in [
        rule("Bash", "npm test:*"),
        rule("Bash", "ls *"),
        rule("PowerShell", "Get-ChildItem *"),
        rule("WebFetch", "domain:example.com"),
        rule("WebFetch", "domain:*.example.com"),
        rule("Skill", "commit"),
        json!({"toolName": "mcp__github__get_issue"}),
        json!({"toolName": "mcp__github__get_*"}),
        json!({"toolName": "mcp__reports__v2"}),
        json!({"toolName": "mcp__*"}),
        json!({"toolName": "mcp__g*__*"}),
        json!({"toolName": "mcp__"}),
        json!({"toolName": "mcp__github__"}),
        json!({"toolName": "TodoWrite"}),
        json!({"toolName": "WebSearch"}),
        rule("Bash", ":"),
        rule("WebFetch", "domain:*.example.com."),
        rule("Skill", "commit:*"),
        json!({"toolName": "Bash(npm test:*)"}),
    ] {
        let text = rule_text(&r).unwrap();
        let s = json!([{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [r.clone()]}]);
        let s = s.as_array().unwrap();
        assert_eq!(saves(s), [format!("in this project: allow {text}")], "{r}");
        assert!(!saves_unlimited(s), "{r}");
        assert_eq!(without_unlimited(s), s.to_vec(), "{r}");
    }
    // A bare deny is neither shown nor counted.
    let deny = json!([{"type": "addRules", "behavior": "deny", "destination": "localSettings",
        "rules": [{"toolName": "Bash"}, {"toolName": "mcp__github"}]}]);
    assert!(!saves_unlimited(deny.as_array().unwrap()));
    // Words that don't belong to the rule aren't its scope.
    assert!(!says_unlimited(&format!(
        "Bash(npm test:*), {EVERY_COMMAND}"
    )));
    assert!(!says_unlimited(&format!("Bash, {EVERY_ADDRESS}")));
    assert!(!says_unlimited(&format!(
        "mcp__github__*, {EVERY_MCP_TOOL} gitlab"
    )));
}

/// #359: an answer no person saw never sends a rule with no limit, and
/// sends the prompt's narrower rules as they were; with only such rules,
/// it sends none. A person's answer sends them all.
#[test]
fn an_unseen_answer_never_sends_a_rule_with_no_limit() {
    let request = json!({"tool_name": "Bash", "input": {"command": "npm test"}});
    let narrow = json!([rule("Bash", "npm test:*"), rule("WebFetch", "domain:docs.rs"),
        {"toolName": "mcp__github__get_issue"}]);
    for (r, _) in unlimited_cases() {
        let mut rules = narrow.as_array().unwrap().clone();
        rules.insert(1, r.clone());
        let updates = json!([{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": rules}]);
        let updates = updates.as_array().unwrap();
        let kept = json!([{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": narrow}]);
        assert_eq!(Value::Array(without_unlimited(updates)), kept, "{r}");
        for a in [Answer::Always(None), Answer::Session(None)] {
            let unseen = reply_with(&request, &Answer::Unseen(Box::new(a.clone())), updates);
            let sent = unseen["updatedPermissions"].as_array().unwrap();
            assert!(sent.iter().all(|u| u["rules"] == narrow), "{r}: {unseen}");
            let seen = reply_with(&request, &a, updates);
            assert!(
                seen["updatedPermissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|u| u["rules"].as_array().unwrap().contains(&r)),
                "{r}: {seen}"
            );
        }
        let only = json!([{"type": "addRules", "behavior": "allow",
            "destination": "localSettings", "rules": [r.clone()]}]);
        assert!(
            without_unlimited(only.as_array().unwrap()).is_empty(),
            "{r}"
        );
        let reply = reply_with(
            &request,
            &Answer::Unseen(Box::new(Answer::Always(None))),
            only.as_array().unwrap(),
        );
        assert_eq!(reply["behavior"], "allow", "{r}");
        assert!(reply.get("updatedPermissions").is_none(), "{reply}");
    }
}
