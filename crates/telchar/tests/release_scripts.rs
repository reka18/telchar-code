#![cfg(unix)]
//! The release signing scripts, run against stand-ins: `scripts/sign-release.sh`
//! (minisign, on the minisign Mac), `scripts/sign-macos.sh` (Developer ID and
//! notarization, on the mini), the preflight of
//! `scripts/release.sh --draft-upload` and of `scripts/ship-release.sh`, and
//! `scripts/update-apt.sh` (the apt repository's packages). It also checks
//! that names taken out of this public repository stay out.
//!
//! Each test copies the script into a temp "checkout" and runs it with a
//! `PATH` of stand-in `gh`, `minisign`, `codesign` and `xcrun` ahead of the
//! system's tools only, so the real ones (and GitHub, and any real key) are
//! never reached. The stand-ins log every call; the tests assert what was
//! run, and above all what was uploaded.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "2.0.0";
const TAG: &str = "v2.0.0";
const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-musl",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The system tools the scripts need besides the stand-ins.
fn have_system_tools() -> bool {
    ["/bin/sh", "/usr/bin/shasum", "/usr/bin/tar"]
        .iter()
        .all(|p| Path::new(p).exists())
}

const GH: &str = r#"#!/bin/sh
echo "gh $*" >> "$STUB_LOG"
case "$1 $2" in
    "release view")
        case "$*" in
            *isDraft*) [ -n "${STUB_NO_RELEASE:-}" ] && exit 1; echo "${STUB_DRAFT:-true}" ;;
            *assets*) ls "$DRAFT" ;;
        esac ;;
    "release download")
        dir=""
        while [ $# -gt 0 ]; do [ "$1" = --dir ] && dir="$2"; shift; done
        cp "$DRAFT"/* "$dir"/ ;;
    "release upload") echo "UPLOAD $*" >> "$STUB_LOG" ;;
    "release delete-asset") echo "DELETE $*" >> "$STUB_LOG" ;;
    "release create") echo "CREATE $*" >> "$STUB_LOG" ;;
    "auth status") ;;
    *) exit 1 ;;
esac
"#;

const MINISIGN: &str = r#"#!/bin/sh
echo "minisign $*" >> "$STUB_LOG"
case "$1" in
    -S)
        out=""
        while [ $# -gt 0 ]; do [ "$1" = -x ] && out="$2"; shift; done
        printf 'untrusted comment: stub\n%s\ntrusted comment: stub\nstub\n' "${STUB_SIG_LINE:-RUstub}" > "$out" ;;
    -V)
        [ -n "${STUB_VERIFY_FAILS:-}" ] && exit 1
        echo "${STUB_COMMENT-telchar 2.0.0 SHA256SUMS timestamp:1}" ;;
esac
"#;

const CODESIGN: &str = r#"#!/bin/sh
echo "codesign $*" >> "$STUB_LOG"
case "$1" in
    --verify) exit "${STUB_CODESIGN_VERIFY:-0}" ;;
    -dv)
        echo "Authority=${STUB_AUTHORITY:-Developer ID Application: Test (TEAMID1234)}" >&2
        echo "TeamIdentifier=${STUB_TEAM-TEAMID1234}" >&2 ;;
esac
"#;

const XCRUN: &str = r#"#!/bin/sh
echo "xcrun $*" >> "$STUB_LOG"
case "$*" in
    *notarytool\ submit*) echo "status: Accepted" ;;
    *show-sdk-path*) echo /tmp ;;
esac
"#;

const DITTO: &str = "#!/bin/sh\necho \"ditto $*\" >> \"$STUB_LOG\"\n";

/// The Team ID the stand-in `codesign` reports, and the tests pin.
const TEAM: &str = "TEAMID1234";

/// release.sh's BUILT-SHA256SUMS, made the same way from the tarballs in
/// `$1` (the draft): each tarball's hash, and for the macOS ones each
/// member as tar lists it with its file's hash (64 dashes for a folder).
const MANIFEST: &str = r#"
set -eu
cd "$1"
x=$(mktemp -d)
for t in telchar-*.tar.gz; do
    shasum -a 256 "$t"
    case "$t" in
        *apple-darwin.tar.gz)
            rm -rf "$x"/*
            tar -xzf "$t" -C "$x"
            tar -tzf "$t" | LC_ALL=C sort | while IFS= read -r m; do
                case "$m" in
                    */) h=$(printf '%064d' 0 | tr 0 -) ;;
                    *) h=$(shasum -a 256 "$x/$m" 2>/dev/null | cut -c1-64) ;;
                esac
                printf '%s  %s//%s
' "$h" "$t" "$m"
            done ;;
    esac
done | LC_ALL=C sort -k 2 > BUILT-SHA256SUMS
rm -rf "$x"
"#;

struct World {
    dir: tempfile::TempDir,
    /// The BUILT-SHA256SUMS hash release.sh "printed".
    pin: std::cell::RefCell<String>,
}

impl World {
    /// A checkout holding `scripts/<script>` and the real `release_key.pub`,
    /// stand-ins for the tools, a draft with four tarballs whose macOS
    /// binaries are "Developer ID-signed" (by the codesign stand-in), and a
    /// fake secret key outside the checkout.
    fn new(script: &str) -> World {
        let w = World {
            dir: tempfile::tempdir().unwrap(),
            pin: Default::default(),
        };
        let repo = w.repo();
        fs::create_dir_all(repo.join("scripts")).unwrap();
        fs::create_dir_all(repo.join("crates/telchar/src")).unwrap();
        fs::copy(
            repo_root().join("scripts").join(script),
            repo.join("scripts").join(script),
        )
        .unwrap();
        fs::copy(
            repo_root().join("crates/telchar/src/release_key.pub"),
            repo.join("crates/telchar/src/release_key.pub"),
        )
        .unwrap();
        for (name, body) in [
            ("gh", GH),
            ("minisign", MINISIGN),
            ("codesign", CODESIGN),
            ("xcrun", XCRUN),
            ("ditto", DITTO),
        ] {
            w.stub(name, body);
        }
        fs::create_dir_all(w.path("keys")).unwrap();
        fs::write(w.key(), "not a real key\n").unwrap();
        fs::create_dir_all(w.draft()).unwrap();
        fs::create_dir_all(w.path("cwd")).unwrap();
        fs::write(w.path("log"), "").unwrap();
        w.publish_draft();
        w
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
    fn repo(&self) -> PathBuf {
        self.path("repo")
    }
    fn draft(&self) -> PathBuf {
        self.path("draft")
    }
    fn key(&self) -> PathBuf {
        self.path("keys/telchar.key")
    }

    fn stub(&self, name: &str, body: &str) {
        let bin = self.path("bin");
        fs::create_dir_all(&bin).unwrap();
        let file = bin.join(name);
        telchar_test_support::write_executable(&file, body);
    }

    /// Four tarballs on the draft, and a SHA256SUMS that matches them.
    fn publish_draft(&self) {
        let stage = self.path("stage");
        for t in TARGETS {
            let name = format!("telchar-{VERSION}-{t}");
            fs::create_dir_all(stage.join(&name)).unwrap();
            fs::write(stage.join(&name).join("telchar"), format!("binary {t}\n")).unwrap();
            fs::write(stage.join(&name).join("LICENSE"), "MIT\n").unwrap();
            // Telchar's own tmux (D92), where a release ships it.
            let libexec = stage.join(&name).join("libexec/telchar");
            fs::create_dir_all(&libexec).unwrap();
            fs::write(libexec.join("tmux"), format!("tmux {t}\n")).unwrap();
            let ok = Command::new("/usr/bin/tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-C")
                .arg(&stage)
                .arg("-czf")
                .arg(self.draft().join(format!("{name}.tar.gz")))
                .arg(&name)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        let out = Command::new("/usr/bin/shasum")
            .current_dir(self.draft())
            .args(["-a", "256"])
            .args(TARGETS.map(|t| format!("telchar-{VERSION}-{t}.tar.gz")))
            .output()
            .unwrap();
        assert!(out.status.success());
        fs::write(self.draft().join("SHA256SUMS"), out.stdout).unwrap();
        self.built();
    }

    /// Make BUILT-SHA256SUMS from the draft's tarballs as they are now (as
    /// if release.sh had built them), and pin its hash.
    fn built(&self) {
        let ok = Command::new("/bin/sh")
            .args(["-c", MANIFEST, "manifest"])
            .arg(self.draft())
            .env("TMPDIR", self.dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok);
        *self.pin.borrow_mut() = sha256(&self.draft().join("BUILT-SHA256SUMS"));
    }

    /// Replace the draft tarball for `target` with one of `members`
    /// (`(path under the stage, contents)`; a `->` in contents makes a
    /// symlink to the rest), as tar packs them from `name`.
    fn retar(&self, target: &str, members: &[(&str, &str)], top: &[&str]) {
        let name = format!("telchar-{VERSION}-{target}");
        let stage = self.path(&format!("restage-{target}"));
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(stage.join(&name)).unwrap();
        for (rel, body) in members {
            let p = stage.join(&name).join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            match body.strip_prefix("->") {
                Some(to) => std::os::unix::fs::symlink(to, &p).unwrap(),
                None => fs::write(&p, body).unwrap(),
            }
        }
        for t in top {
            fs::write(stage.join(t), "evil\n").unwrap();
        }
        let ok = Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-C")
            .arg(&stage)
            .arg("-czf")
            .arg(self.draft().join(format!("{name}.tar.gz")))
            .arg(&name)
            .args(top)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }

    /// Rewrite the draft's SHA256SUMS to match its tarballs, as an attacker
    /// who changed one would.
    fn resum(&self) {
        let out = Command::new("/usr/bin/shasum")
            .current_dir(self.draft())
            .args(["-a", "256"])
            .args(TARGETS.map(|t| format!("telchar-{VERSION}-{t}.tar.gz")))
            .output()
            .unwrap();
        fs::write(self.draft().join("SHA256SUMS"), out.stdout).unwrap();
    }

    fn command(&self, script: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(self.repo().join("scripts").join(script))
            .args(args)
            .current_dir(self.path("cwd"))
            .env_clear()
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin:/usr/sbin:/sbin",
                    self.path("bin").display()
                ),
            )
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.dir.path())
            .env("STUB_LOG", self.path("log"))
            .env("DRAFT", self.draft())
            .env("TELCHAR_MINISIGN_KEY", self.key())
            .env("TELCHAR_BUILT_SUMS_SHA256", self.pin.borrow().as_str())
            .env("TELCHAR_TEAM_ID", TEAM)
            .stdin(std::process::Stdio::null());
        cmd
    }

    fn run(&self, script: &str, args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
        let mut cmd = self.command(script, args);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap()
    }

    fn uploads(&self) -> Vec<String> {
        self.log()
            .lines()
            .filter(|l| {
                l.starts_with("UPLOAD") || l.starts_with("DELETE") || l.starts_with("CREATE")
            })
            .map(str::to_string)
            .collect()
    }

    fn signed(&self) -> bool {
        self.log().lines().any(|l| l.starts_with("minisign -S"))
    }
}

fn sha256(p: &Path) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(fs::read(p).unwrap());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Neutral names

/// Names this public repository must not carry, taken out of its code and
/// tests: the maintainer's name, machines and devices, a private tailbus
/// agent, private model builds, a real tailnet address, and the swap
/// provider named after a real ssh host alias. Each is written backwards so
/// this file doesn't match itself, and matching ignores case.
const REMOVED_NAMES: &[&str] = &[
    "enohpi s'yar",
    "cam s’yar",
    "s99%08%2e%yar",
    "cam-syar",
    "@elbicurc",
    "cam-elbats",
    "cam-citpeks",
    "1p3k-imik",
    "e5.3qo",
    "2v-citereh",
    "qsm-tib43.2",
    "44.731.27.001",
    ",yar lla(",
    "camkr",
    "senrak",
    "/yar/sresu/",
    // The swap provider: too common a word to ban, so the ways the tests
    // and doc comments used it.
    " elbats paws",
    "/elbats:paws",
    "\"elbats\" ,\"hss\"",
    "\"elbats\" ,\"paws\"",
    "\"elbats\" ,\"sledom\"",
    ":\"elbats\"{",
    "\"elbats\"(wen::weivpaws",
];

/// Names that count only as a whole word, because they are short: the
/// maintainer's first name, as the inline test strings had it.
const REMOVED_WORDS: &[&str] = &["yar", "elbicurc"];

/// The mobile app team's test data, copied byte for byte and pinned
/// (`crates/telchar-core/src/remote/testdata/README.md`), which still has
/// some of the names. It isn't edited here.
const PINNED_TESTDATA: &str = "crates/telchar-core/src/remote/testdata/";

/// The events `remote_frames.json` is written from. The apps pin that file,
/// so the device name in its events ("<first name>'s phone") changes only
/// with the app team.
const FRAMES_TESTS: &str = "crates/telchar-core/src/remote/frames_tests.rs";

fn decoded(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.chars().rev().collect()).collect()
}

/// Whether a tracked file may still hold the removed names: the pinned test
/// data, and the docs, which are cleaned on their own.
fn may_hold_removed_names(path: &str) -> bool {
    path.starts_with("docs/") || (path.starts_with(PINNED_TESTDATA) && path.ends_with(".json"))
}

/// Whether `before` ends in an escape or an encoded byte, which in source
/// text separates words as a space does: `\n`, `\t`, `\x1b`, `\033`,
/// `\u001b`, `%2C`, or a terminal sequence such as `\x1b[1m` or
/// `\u{1b}[2J`. (`\u{1b}` alone ends in `}`, which already separates.)
fn ends_with_escape(before: &str) -> bool {
    let b = before.as_bytes();
    let n = b.len();
    let hex = |c: &u8| c.is_ascii_hexdigit();
    let octal = |c: &u8| (b'0'..=b'7').contains(c);
    let escape = (n >= 2 && b[n - 2] == b'\\' && b[n - 1].is_ascii_alphanumeric())
        || (n >= 3 && b[n - 3] == b'%' && b[n - 2..].iter().all(hex))
        || (n >= 4 && b[n - 4..n - 2] == *b"\\x" && b[n - 2..].iter().all(hex))
        || (n >= 4 && b[n - 4] == b'\\' && b[n - 3..].iter().all(octal))
        || (n >= 6 && b[n - 6..n - 4] == *b"\\u" && b[n - 4..].iter().all(hex));
    if escape {
        return true;
    }
    // A terminal sequence: ESC, `[`, numbers and `;`, and a letter.
    if !b.last().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    let params = b[..n - 1]
        .iter()
        .rev()
        .take_while(|c| c.is_ascii_digit() || **c == b';')
        .count();
    let Some(open) = (n - 1 - params).checked_sub(1) else {
        return false;
    };
    b[open] == b'['
        && ["\u{1b}", "\\x1b", "\\033", "\\e", "\\u001b", "\\u{1b}"]
            .iter()
            .any(|esc| before[..open].ends_with(esc))
}

/// Whether `text` (lowercased) has `name` where a word starts, so that a
/// name doesn't match the end of a longer word; with `whole`, where one ends
/// too. An escape or an encoded byte counts as a break between words, and
/// a name that starts (or ends) with punctuation needs no break there.
fn has_name(text: &str, name: &str, whole: bool) -> bool {
    let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    text.match_indices(name).any(|(i, _)| {
        let before = &text[..i];
        let starts = !alnum(name.chars().next())
            || !alnum(before.chars().next_back())
            || ends_with_escape(before);
        let ends = !whole
            || !alnum(name.chars().next_back())
            || !alnum(text[i + name.len()..].chars().next());
        starts && ends
    })
}

/// Each removed name found in the file `path` under `root`, as `path: name`.
fn removed_names_in(root: &Path, path: &str) -> Vec<String> {
    // A file deleted in the working tree but still tracked has nothing.
    let Ok(bytes) = fs::read(root.join(path)) else {
        return vec![];
    };
    let text = String::from_utf8_lossy(checked_bytes(path, &bytes)).to_lowercase();
    let names = decoded(REMOVED_NAMES).into_iter().map(|n| (n, false));
    let words = decoded(REMOVED_WORDS)
        .into_iter()
        .filter(|_| path != FRAMES_TESTS)
        .map(|n| (n, true));
    names
        .chain(words)
        .filter(|(n, whole)| has_name(&text, n, *whole))
        .map(|(n, _)| format!("{path}: {n}"))
        .collect()
}

/// The part of a file that can carry a name. A JPEG's names live in its
/// metadata (EXIF, XMP, comments), all before the first start-of-scan
/// marker; what follows is compressed image data, where any three letters
/// turn up by chance.
fn checked_bytes<'a>(path: &str, bytes: &'a [u8]) -> &'a [u8] {
    let jpeg = [".jpg", ".jpeg"]
        .iter()
        .any(|ext| path.to_ascii_lowercase().ends_with(ext));
    if !jpeg || !bytes.starts_with(&[0xFF, 0xD8]) {
        return bytes;
    }
    // Walk the segments: each is FF, a marker and a big-endian length that
    // counts itself. Stop at start-of-scan (FF DA); a malformed file is
    // checked whole.
    let mut i = 2;
    while i + 4 <= bytes.len() && bytes[i] == 0xFF {
        if bytes[i + 1] == 0xDA {
            return &bytes[..i];
        }
        let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
        i += 2 + len;
    }
    bytes
}

#[test]
fn a_jpeg_is_checked_by_its_metadata_not_its_image_data() {
    let segment = |marker: u8, body: &[u8]| {
        let mut s = vec![0xFF, marker];
        s.extend_from_slice(&u16::try_from(body.len() + 2).unwrap().to_be_bytes());
        s.extend_from_slice(body);
        s
    };
    let jpeg = |comment: &[u8], scan: &[u8]| {
        let mut b = vec![0xFF, 0xD8];
        b.extend(segment(0xFE, comment));
        b.extend(segment(0xDA, b"\x01\x01\x00"));
        b.extend_from_slice(scan);
        b.extend_from_slice(&[0xFF, 0xD9]);
        b
    };
    let name = b"\x00Name\x00";
    // In the image data: skipped.
    let pixels = jpeg(b"made by hand", name);
    assert!(!String::from_utf8_lossy(checked_bytes("a.jpg", &pixels)).contains("Name"));
    // In the metadata: checked.
    let meta = jpeg(b"by Name", b"\x00\x01");
    assert!(String::from_utf8_lossy(checked_bytes("a.JPEG", &meta)).contains("by Name"));
    // Not a JPEG, a wrong extension, or a malformed one: checked whole.
    assert_eq!(checked_bytes("a.txt", &pixels), &pixels[..]);
    assert_eq!(checked_bytes("a.jpg", b"Name"), b"Name");
    let truncated = &pixels[..5];
    assert_eq!(checked_bytes("a.jpg", truncated), truncated);
}

/// The files the check reads under `root`, relative and with `/`: the
/// tracked files of a git checkout, or, in a copy without `.git` (a source
/// archive, or `scripts/ci-linux.sh`'s copy of the tree), every file but
/// the build output, what the root `.gitignore` names, and hidden folders
/// other than `.github` (an editor's or a tool's local state).
fn files_to_check(root: &Path) -> Vec<String> {
    if root.join(".git").exists() {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["ls-files", "-z"])
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git ls-files: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return out
            .stdout
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
    }
    let ignored: Vec<String> = fs::read_to_string(root.join(".gitignore"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix('/'))
        .map(|l| l.trim_end_matches('/').to_string())
        .chain(["target".to_string()])
        .collect();
    let mut files = vec![];
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(root.join(&dir)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                let hidden = name.starts_with('.') && name != ".github";
                if !hidden && !(dir.is_empty() && ignored.contains(&name)) {
                    dirs.push(path);
                }
            } else if kind.is_file() && !(dir.is_empty() && ignored.contains(&name)) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Every removed name in the files under `root` that may not hold them.
fn removed_names_under(root: &Path) -> Vec<String> {
    files_to_check(root)
        .iter()
        .filter(|p| !may_hold_removed_names(p))
        .flat_map(|p| removed_names_in(root, p))
        .collect()
}

/// Personal names, real hostnames and private model ids stay out of the
/// repository once removed: every tracked file outside the docs and the
/// pinned test data is checked.
#[test]
fn names_taken_out_of_the_public_repository_stay_out() {
    let root = repo_root();
    let files = files_to_check(&root);
    assert!(files.len() > 500, "only {} files to check", files.len());
    assert!(files.iter().any(|f| f == "Cargo.toml"), "{files:?}");
    let found = removed_names_under(&root);
    assert!(
        found.is_empty(),
        "use neutral names (\"My iPhone\", helper@other-mac, my-mac, \
         big-model-2bit, /Users/you, 192.0.2.x, the swap provider \
         \"cluster\"):\n{}",
        found.join("\n")
    );
}

/// The check finds a removed name however source text writes it: quoted,
/// in any case, after an escape (`\n`, `\t`, `\x1b[1m`, `\u{1b}[1m`) or
/// percent-encoded in a URL, and not inside a longer word.
#[test]
fn the_name_check_sees_names_after_escapes_and_encodings() {
    let names = decoded(REMOVED_NAMES);
    let words = decoded(REMOVED_WORDS);
    let before = [
        " ",
        "\"",
        "'",
        "(",
        "/",
        "=",
        "\\n",
        "\\t",
        "\\0",
        "\\e",
        "\\x1b",
        "\\033",
        "\\u001b",
        "\\u{1b}",
        "%2c",
        "%20",
        "%3a",
        "\\x1b[1m",
        "\\x1b[38;5;1m",
        "\\u{1b}[2j",
        "\\e[0m",
        "\\033[1;31m",
        "\\u001b[m",
        "\u{1b}[1m",
    ];
    let after = ["", " ", "\"", "\\u{202e}", "\\n", "%2c", "'s", "[2j"];
    for (list, whole) in [(&names, false), (&words, true)] {
        for n in list.iter() {
            for b in before {
                for a in after {
                    let text = format!("x{b}{n}{a};");
                    assert!(has_name(&text, n, whole), "{text:?} has {n:?}");
                }
            }
            // Inside a longer word it isn't the name; one that starts with
            // punctuation is wherever it is.
            for b in ["a", "ar", "[x", "%zz", "\\x1", "x[1m", "\\x1b[1"] {
                let text = format!("{b}{n}");
                let alone = !n.starts_with(char::is_alphanumeric);
                assert_eq!(has_name(&text, n, whole), alone, "{text:?} and {n:?}");
            }
            if whole {
                for a in ["s", "on", "2"] {
                    let text = format!("\"{n}{a}\"");
                    assert!(!has_name(&text, n, whole), "{text:?} isn't {n:?}");
                }
            }
        }
    }
    // Every name, upper-cased in a file, is found; the pinned events'
    // source may keep the first name as a word, and nothing else.
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<&String> = names.iter().chain(&words).collect();
    let text: String = all
        .iter()
        .map(|n| format!("\"\\u{{1b}}[1m{}\\n\"\n", n.to_uppercase()))
        .collect();
    fs::create_dir_all(dir.path().join("crates/telchar-core/src/remote")).unwrap();
    for f in ["a.rs", FRAMES_TESTS] {
        fs::write(dir.path().join(f), &text).unwrap();
    }
    let in_file = |f: &str| -> Vec<String> {
        removed_names_in(dir.path(), f)
            .into_iter()
            .map(|s| s[f.len() + 2..].to_string())
            .collect()
    };
    let everything: Vec<String> = all.iter().map(|n| n.to_string()).collect();
    assert_eq!(in_file("a.rs"), everything);
    assert_eq!(in_file(FRAMES_TESTS), names);
    assert!(in_file("missing.rs").is_empty());
}

/// In a copy of the tree without `.git` (`scripts/ci-linux.sh`, a source
/// archive) the check reads every file but the build output, the ignored
/// folders and hidden local state, and still leaves out the docs and the
/// pinned test data.
#[test]
fn the_name_check_reads_a_copy_without_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let name = &decoded(REMOVED_NAMES)[3];
    let files = [
        "Cargo.toml",
        "src/a.rs",
        ".github/workflows/ci.yml",
        "target/debug/x.rs",
        "dist/notes.txt",
        ".claude/settings.json",
        "src/.cache/b.rs",
        "docs/remote.md",
        "crates/telchar-core/src/remote/testdata/pairing.json",
    ];
    for f in files {
        fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
        fs::write(root.join(f), format!("host = \"{name}\"\n")).unwrap();
    }
    fs::write(root.join(".gitignore"), "/target\n/dist/\n*.log\n").unwrap();
    assert!(!root.join(".git").exists());
    assert_eq!(
        files_to_check(root),
        [
            ".github/workflows/ci.yml",
            ".gitignore",
            "Cargo.toml",
            "crates/telchar-core/src/remote/testdata/pairing.json",
            "docs/remote.md",
            "src/a.rs",
        ]
    );
    assert_eq!(
        removed_names_under(root),
        [
            format!(".github/workflows/ci.yml: {name}"),
            format!("Cargo.toml: {name}"),
            format!("src/a.rs: {name}"),
        ]
    );
    fs::remove_file(root.join("src/a.rs")).unwrap();
    fs::remove_file(root.join("Cargo.toml")).unwrap();
    fs::remove_file(root.join(".github/workflows/ci.yml")).unwrap();
    assert!(removed_names_under(root).is_empty());
}

// ---------------------------------------------------------------------------
// sign-release.sh

#[test]
fn sign_release_signs_the_final_sums_and_uploads_only_the_signature() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(ok, "{out}");
    let log = w.log();
    // Signed with the given key, a trusted comment naming the version.
    let sign = log.lines().find(|l| l.starts_with("minisign -S")).unwrap();
    assert!(
        sign.contains(&format!("-s {}", w.key().display())),
        "{sign}"
    );
    assert!(
        sign.contains(&format!("-t telchar {VERSION} SHA256SUMS timestamp:")),
        "{sign}"
    );
    // Re-verified against the pinned key, and only that.
    let verify: Vec<&str> = log
        .lines()
        .filter(|l| l.starts_with("minisign -V"))
        .collect();
    assert_eq!(verify.len(), 1, "{log}");
    assert!(verify[0].contains("-P RWTFKe6qhvSs57s1pw5x6aJRK0jdZr42tg1NgNp3a9rAJ3HersFsRoMV"));
    // The macOS binaries and their tmux (D92) were checked for a
    // Developer ID signature.
    assert_eq!(log.matches("codesign --verify").count(), 4, "{log}");
    assert_eq!(log.matches("libexec/telchar/tmux").count(), 4, "{log}");
    let uploads = w.uploads();
    assert_eq!(uploads.len(), 1, "{uploads:?}");
    assert!(
        uploads[0].contains(&format!("release upload {TAG}")),
        "{uploads:?}"
    );
    assert!(uploads[0].ends_with("/SHA256SUMS.minisig"), "{uploads:?}");
    assert!(uploads[0].contains("--clobber"));
    assert!(out.contains("gh release edit v2.0.0"), "{out}");
}

#[test]
fn sign_release_dry_run_signs_but_uploads_nothing() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("TELCHAR_DRY_RUN", "1")]);
    assert!(ok, "{out}");
    assert!(w.signed());
    assert!(w.uploads().is_empty(), "{:?}", w.uploads());
    let kept = w.path("cwd/telchar-signed-2.0.0");
    assert!(kept.join("SHA256SUMS").exists() && kept.join("SHA256SUMS.minisig").exists());
}

#[test]
fn sign_release_check_talks_to_nothing() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &["--check"], &[]);
    assert!(ok, "{out}");
    assert_eq!(w.log(), "", "--check ran something");

    // And it fails, still running nothing, without the secret key.
    fs::remove_file(w.key()).unwrap();
    let (ok, out) = w.run("sign-release.sh", &["--check"], &[]);
    assert!(!ok && out.contains("no minisign secret key"), "{out}");
    assert_eq!(w.log(), "");
}

#[test]
fn sign_release_refuses_sums_that_do_not_match_the_macos_assets() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    // The mini re-tarred a binary but SHA256SUMS still has CI's hash (or the
    // other way round): the draft's tarball no longer matches.
    let tarball = w.draft().join("telchar-2.0.0-aarch64-apple-darwin.tar.gz");
    let mut bytes = fs::read(&tarball).unwrap();
    bytes.extend_from_slice(b"changed");
    fs::write(&tarball, bytes).unwrap();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(!ok, "{out}");
    assert!(out.contains("do not match its SHA256SUMS"), "{out}");
    assert!(!w.signed() && w.uploads().is_empty(), "{}", w.log());
}

#[test]
fn sign_release_refuses_sums_that_miss_or_add_a_tarball() {
    if !have_system_tools() {
        return;
    }
    let sums_path = |w: &World| w.draft().join("SHA256SUMS");
    // A macOS line missing.
    let w = World::new("sign-release.sh");
    let sums = fs::read_to_string(sums_path(&w)).unwrap();
    let without: String = sums
        .lines()
        .filter(|l| !l.contains("x86_64-apple-darwin"))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(sums_path(&w), without).unwrap();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(
        !ok && out.contains("does not list telchar-2.0.0-x86_64-apple-darwin"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty());

    // An extra line.
    let w = World::new("sign-release.sh");
    let mut sums = fs::read_to_string(sums_path(&w)).unwrap();
    sums.push_str(&format!("{}  evil.tar.gz\n", "0".repeat(64)));
    fs::write(sums_path(&w), sums).unwrap();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(
        !ok && out.contains("lines other than the four tarballs"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty());

    // Another version's tarballs.
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &["v2.0.1"], &[]);
    assert!(!ok && out.contains("does not list telchar-2.0.1"), "{out}");
    assert!(!w.signed() && w.uploads().is_empty());
}

#[test]
fn sign_release_refuses_macos_binaries_the_mini_has_not_signed() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_CODESIGN_VERIFY", "1")]);
    assert!(!ok && out.contains("is not code-signed"), "{out}");
    assert!(!w.signed() && w.uploads().is_empty());

    let w = World::new("sign-release.sh");
    let (ok, out) = w.run(
        "sign-release.sh",
        &[TAG],
        &[("STUB_AUTHORITY", "Apple Development: x")],
    );
    assert!(
        !ok && out.contains("not signed with a Developer ID"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty());
}

#[test]
fn sign_release_refuses_a_published_or_missing_release() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_DRAFT", "false")]);
    assert!(!ok && out.contains("already published"), "{out}");
    assert!(!w.signed() && w.uploads().is_empty());

    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_NO_RELEASE", "1")]);
    assert!(!ok && out.contains("no release v2.0.0"), "{out}");
    assert!(!w.signed() && w.uploads().is_empty());
}

#[test]
fn sign_release_refuses_a_secret_key_inside_the_repository() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    for rel in ["telchar.key", "crates/telchar/src/telchar.key"] {
        let inside = w.repo().join(rel);
        fs::write(&inside, "not a real key\n").unwrap();
        for args in [&[TAG][..], &["--check"][..]] {
            let (ok, out) = w.run(
                "sign-release.sh",
                args,
                &[("TELCHAR_MINISIGN_KEY", inside.to_str().unwrap())],
            );
            assert!(
                !ok && out.contains("is inside the repository"),
                "{rel}: {out}"
            );
        }
    }
    // Reached through a symlink to the checkout, too.
    std::os::unix::fs::symlink(w.repo(), w.path("link")).unwrap();
    let via = w.path("link/telchar.key");
    let (ok, out) = w.run(
        "sign-release.sh",
        &[TAG],
        &[("TELCHAR_MINISIGN_KEY", via.to_str().unwrap())],
    );
    assert!(!ok && out.contains("is inside the repository"), "{out}");
    assert_eq!(w.log(), "", "ran something with a key in the repo");
}

#[test]
fn sign_release_refuses_a_bad_signature_and_uploads_nothing() {
    if !have_system_tools() {
        return;
    }
    let cases: [(&[(&str, &str)], &str); 3] = [
        (
            &[("STUB_VERIFY_FAILS", "1")],
            "does not verify with any key",
        ),
        (&[("STUB_SIG_LINE", "RWlegacy")], "legacy signature"),
        (
            &[("STUB_COMMENT", "telchar 1.9.0 SHA256SUMS timestamp:1")],
            "unexpected trusted comment",
        ),
    ];
    for (env, expect) in cases {
        let w = World::new("sign-release.sh");
        let (ok, out) = w.run("sign-release.sh", &[TAG], env);
        assert!(!ok && out.contains(expect), "{expect}: {out}");
        assert!(w.uploads().is_empty(), "{expect}: {:?}", w.uploads());
    }
}

/// Finding 2 of security review 8: a Linux tarball swapped on the draft,
/// with SHA256SUMS rewritten to match, is refused: it is not in the manifest.
#[test]
fn sign_release_refuses_a_swapped_linux_tarball() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    w.retar("aarch64-unknown-linux-musl", &[("telchar", "evil\n")], &[]);
    w.resum();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(
        !ok && out.contains("is not the one release.sh built"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty(), "{}", w.log());
}

#[test]
fn sign_release_refuses_a_foreign_team_or_no_pinned_team() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_TEAM", "EVILTEAM99")]);
    assert!(
        !ok && out.contains("signed by team EVILTEAM99, not TEAMID1234"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty());
    // No TeamIdentifier at all (ad hoc), or another team with a Developer
    // ID authority naming ours.
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_TEAM", "")]);
    assert!(!ok && out.contains("not TEAMID1234"), "{out}");
    assert!(!w.signed());
    for team in ["", "teamid1234", "TEAM ID", "TEAM;ID"] {
        let w = World::new("sign-release.sh");
        let (ok, out) = w.run("sign-release.sh", &[TAG], &[("TELCHAR_TEAM_ID", team)]);
        assert!(
            !ok && out.contains("set TELCHAR_TEAM_ID"),
            "{team:?}: {out}"
        );
        assert!(
            !w.signed() && !w.log().contains("release download"),
            "{team:?}"
        );
    }
}

/// The macOS tarballs must hold what was built, but for the binary: an
/// extra member (a `SHA256SUMS` inside the folder), a changed file, a
/// missing one, or a symlink is refused, even with SHA256SUMS rewritten.
#[test]
fn sign_release_refuses_macos_tarballs_with_other_contents() {
    if !have_system_tools() {
        return;
    }
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str], &'a str);
    let cases: [Case; 6] = [
        (
            &[
                ("telchar", "signed\n"),
                ("LICENSE", "MIT\n"),
                ("SHA256SUMS", "x\n"),
            ],
            &[],
            "holds other files than release.sh built",
        ),
        (
            &[("telchar", "signed\n"), ("LICENSE", "GPL\n")],
            &[],
            "holds other files than release.sh built",
        ),
        (
            &[("telchar", "signed\n")],
            &[],
            "holds other files than release.sh built",
        ),
        (
            &[("telchar", "signed\n"), ("LICENSE", "->/etc/passwd")],
            &[],
            "has a link",
        ),
        (
            &[("telchar", "->/bin/sh"), ("LICENSE", "MIT\n")],
            &[],
            "has a link",
        ),
        (
            &[("telchar", "signed\n"), ("LICENSE", "MIT\n")],
            &["SHA256SUMS"],
            "outside",
        ),
    ];
    for (members, top, expect) in cases {
        let w = World::new("sign-release.sh");
        w.retar("x86_64-apple-darwin", members, top);
        w.resum();
        let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
        assert!(!ok && out.contains(expect), "{members:?} {top:?}: {out}");
        assert!(!w.signed() && w.uploads().is_empty(), "{members:?}");
    }
    // Only the binaries may differ from the build: the re-signed binary
    // and its re-signed tmux (D92) pass.
    let w = World::new("sign-release.sh");
    w.retar(
        "x86_64-apple-darwin",
        &[
            ("telchar", "signed by the mini\n"),
            ("LICENSE", "MIT\n"),
            ("libexec/telchar/tmux", "tmux signed by the mini\n"),
        ],
        &[],
    );
    w.resum();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(ok, "{out}");
    assert!(w.signed());
    // Both are checked for the Developer ID signature.
    let log = w.log();
    assert!(
        log.contains("codesign --verify --strict") && log.contains("libexec/telchar/tmux"),
        "{log}"
    );
    // A tarball that lost its tmux holds other files than were built.
    let w = World::new("sign-release.sh");
    w.retar(
        "x86_64-apple-darwin",
        &[("telchar", "signed\n"), ("LICENSE", "MIT\n")],
        &[],
    );
    w.resum();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(
        !ok && out.contains("holds other files than release.sh built"),
        "{out}"
    );
    // An unsigned tmux is refused, naming it.
    let w = World::new("sign-release.sh");
    w.retar(
        "x86_64-apple-darwin",
        &[
            ("telchar", "signed\n"),
            ("LICENSE", "MIT\n"),
            ("libexec/telchar/tmux", "unsigned\n"),
        ],
        &[],
    );
    w.resum();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[("STUB_CODESIGN_VERIFY", "1")]);
    assert!(!ok && out.contains("is not code-signed"), "{out}");
}

#[test]
fn sign_release_refuses_a_manifest_without_the_printed_hash() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let pin = w.pin.borrow().clone();
    w.retar("aarch64-unknown-linux-musl", &[("telchar", "evil\n")], &[]);
    w.resum();
    w.built();
    *w.pin.borrow_mut() = pin;
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(
        !ok && out.contains("does not have the hash release.sh printed"),
        "{out}"
    );
    assert!(!w.signed() && w.uploads().is_empty());
    for pin in ["", "0", &"A".repeat(64)] {
        let w = World::new("sign-release.sh");
        let (ok, out) = w.run(
            "sign-release.sh",
            &[TAG],
            &[("TELCHAR_BUILT_SUMS_SHA256", pin)],
        );
        assert!(
            !ok && out.contains("TELCHAR_BUILT_SUMS_SHA256"),
            "{pin:?}: {out}"
        );
        assert!(!w.signed() && !w.log().contains("release download"));
    }
    // --check needs neither.
    let w = World::new("sign-release.sh");
    let (ok, out) = w.run(
        "sign-release.sh",
        &["--check"],
        &[("TELCHAR_BUILT_SUMS_SHA256", ""), ("TELCHAR_TEAM_ID", "")],
    );
    assert!(ok, "{out}");
}

#[test]
fn sign_release_refuses_while_no_key_is_pinned() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    fs::write(
        w.repo().join("crates/telchar/src/release_key.pub"),
        "# none\nPLACEHOLDER\n",
    )
    .unwrap();
    let (ok, out) = w.run("sign-release.sh", &[TAG], &[]);
    assert!(!ok && out.contains("no release key"), "{out}");
    assert_eq!(w.log(), "");
}

// ---------------------------------------------------------------------------
// sign-macos.sh

#[cfg(target_os = "macos")]
fn sign_macos_env() -> [(&'static str, &'static str); 2] {
    [
        (
            "TELCHAR_SIGN_IDENTITY",
            "Developer ID Application: Test (TEAMID)",
        ),
        ("TELCHAR_NOTARY_PROFILE", "telchar-notary"),
    ]
}

#[cfg(target_os = "macos")]
#[test]
fn sign_macos_never_runs_minisign_and_hands_over_to_sign_release() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-macos.sh");
    // A signature left on the draft by an earlier run.
    fs::write(w.draft().join("SHA256SUMS.minisig"), "stale\n").unwrap();
    let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
    assert!(ok, "{out}");
    let log = w.log();
    assert!(!log.contains("minisign"), "{log}");
    assert_eq!(log.matches("notarytool submit").count(), 2, "{log}");
    let uploads = w.uploads();
    assert_eq!(uploads.len(), 2, "{uploads:?}");
    let upload = &uploads[0];
    assert!(
        upload.starts_with(&format!("UPLOAD release upload {TAG}")),
        "{upload}"
    );
    assert!(
        upload.contains("aarch64-apple-darwin.tar.gz")
            && upload.contains("x86_64-apple-darwin.tar.gz")
    );
    assert!(upload.ends_with("/SHA256SUMS"), "{upload}");
    assert!(
        !upload.contains("minisig") && !upload.contains("linux"),
        "{upload}"
    );
    assert!(
        uploads[1].contains("delete-asset v2.0.0 SHA256SUMS.minisig"),
        "{uploads:?}"
    );
    assert!(
        !log.contains("release edit"),
        "sign-macos.sh must not publish"
    );
    assert!(
        out.contains("run `scripts/sign-release.sh v2.0.0` on the minisign Mac"),
        "{out}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn sign_macos_dry_run_uploads_nothing_and_needs_no_minisign() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-macos.sh");
    fs::remove_file(w.path("bin/minisign")).unwrap();
    fs::remove_file(w.key()).unwrap();
    let (ok, out) = w.run(
        "sign-macos.sh",
        &[TAG],
        &[sign_macos_env()[0], ("TELCHAR_DRY_RUN", "1")],
    );
    assert!(ok, "{out}");
    assert!(w.uploads().is_empty(), "{:?}", w.uploads());
    let kept = w.path("cwd/telchar-signed-2.0.0");
    assert!(kept.join("SHA256SUMS").exists());
    assert!(!kept.join("SHA256SUMS.minisig").exists());
    // The Linux lines are CI's, the macOS lines are the re-tarred tarballs'.
    let before = fs::read_to_string(w.draft().join("SHA256SUMS")).unwrap();
    let after = fs::read_to_string(kept.join("SHA256SUMS")).unwrap();
    assert_eq!(after.lines().count(), 4);
    for line in before.lines().filter(|l| l.contains("linux")) {
        assert!(after.contains(line), "{after}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn sign_macos_refuses_a_published_release_or_mismatched_tarballs() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-macos.sh");
    let (ok, out) = w.run(
        "sign-macos.sh",
        &[TAG],
        &[
            sign_macos_env()[0],
            sign_macos_env()[1],
            ("STUB_DRAFT", "false"),
        ],
    );
    assert!(!ok && out.contains("already published"), "{out}");
    assert!(w.uploads().is_empty());

    let w = World::new("sign-macos.sh");
    let tarball = w.draft().join("telchar-2.0.0-x86_64-apple-darwin.tar.gz");
    let mut bytes = fs::read(&tarball).unwrap();
    bytes.extend_from_slice(b"changed");
    fs::write(&tarball, bytes).unwrap();
    let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
    assert!(
        !ok && out.contains("does not match BUILT-SHA256SUMS"),
        "{out}"
    );
    assert!(w.uploads().is_empty());
    assert!(!w.log().contains("codesign --force"));
}

/// Finding 2 of security review 8: the draft is not trusted. A tarball
/// swapped on the draft, with SHA256SUMS rewritten to match it, used to be
/// signed; now each must match the manifest whose hash release.sh printed.
#[cfg(target_os = "macos")]
#[test]
fn sign_macos_refuses_a_swapped_tarball_even_with_matching_sums() {
    if !have_system_tools() {
        return;
    }
    for target in ["x86_64-unknown-linux-musl", "aarch64-apple-darwin"] {
        let w = World::new("sign-macos.sh");
        w.retar(
            target,
            &[("telchar", "evil binary\n"), ("LICENSE", "MIT\n")],
            &[],
        );
        w.resum();
        let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
        assert!(
            !ok && out.contains("does not match BUILT-SHA256SUMS"),
            "{target}: {out}"
        );
        assert!(w.uploads().is_empty(), "{target}");
        assert!(!w.log().contains("codesign --force"), "{target}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn sign_macos_refuses_a_manifest_without_the_printed_hash() {
    if !have_system_tools() {
        return;
    }
    // The draft's manifest rewritten along with a swapped tarball.
    let w = World::new("sign-macos.sh");
    let pin = w.pin.borrow().clone();
    w.retar("aarch64-apple-darwin", &[("telchar", "evil\n")], &[]);
    w.built();
    *w.pin.borrow_mut() = pin;
    let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
    assert!(
        !ok && out.contains("does not have the hash release.sh printed"),
        "{out}"
    );
    assert!(w.uploads().is_empty() && !w.log().contains("codesign --force"));
    // No hash, a malformed one, or no manifest on the draft.
    for (pin, expect) in [
        ("", "set TELCHAR_BUILT_SUMS_SHA256"),
        ("ABC", "set TELCHAR_BUILT_SUMS_SHA256"),
        ("abc", "must be 64 lowercase hex digits"),
    ] {
        let w = World::new("sign-macos.sh");
        let mut env = sign_macos_env().to_vec();
        env.push(("TELCHAR_BUILT_SUMS_SHA256", pin));
        let (ok, out) = w.run("sign-macos.sh", &[TAG], &env);
        assert!(!ok && out.contains(expect), "{pin:?}: {out}");
        assert_eq!(w.log(), "", "{pin:?}");
    }
    let w = World::new("sign-macos.sh");
    fs::remove_file(w.draft().join("BUILT-SHA256SUMS")).unwrap();
    let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
    assert!(!ok && out.contains("has no BUILT-SHA256SUMS"), "{out}");
    assert!(w.uploads().is_empty());
}

/// A macOS tarball with a symlink, a hardlink-free but unsafe layout, or a
/// member outside its folder (a top-level `SHA256SUMS` that unpacking used
/// to drop over the work folder's) is refused before signing, even when
/// the manifest lists it.
#[cfg(target_os = "macos")]
#[test]
fn sign_macos_refuses_tarballs_with_links_or_members_outside_their_folder() {
    if !have_system_tools() {
        return;
    }
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str], &'a str);
    let cases: [Case; 4] = [
        (&[("telchar", "->/etc/passwd")], &[], "has a link"),
        (
            &[("telchar", "bin\n"), ("docs/x.md", "->../../../SHA256SUMS")],
            &[],
            "has a link",
        ),
        (&[("telchar", "bin\n")], &["SHA256SUMS"], "outside"),
        (&[("telchar", "bin\n")], &["BUILT-SHA256SUMS"], "outside"),
    ];
    for (members, top, expect) in cases {
        let w = World::new("sign-macos.sh");
        w.retar("aarch64-apple-darwin", members, top);
        w.built();
        let (ok, out) = w.run("sign-macos.sh", &[TAG], &sign_macos_env());
        assert!(!ok && out.contains(expect), "{members:?} {top:?}: {out}");
        assert!(w.uploads().is_empty());
        assert!(!w.log().contains("codesign --force"), "{}", w.log());
    }
}

/// Only the binary is unpacked to be signed, and the final SHA256SUMS
/// takes the Linux lines from the manifest, not from the draft's SHA256SUMS.
#[cfg(target_os = "macos")]
#[test]
fn sign_macos_signs_only_the_binary_and_takes_linux_lines_from_the_manifest() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-macos.sh");
    let built = fs::read_to_string(w.draft().join("BUILT-SHA256SUMS")).unwrap();
    // A forged Linux line in the draft's SHA256SUMS is never used.
    fs::write(
        w.draft().join("SHA256SUMS"),
        format!(
            "{}  telchar-2.0.0-x86_64-unknown-linux-musl.tar.gz\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let (ok, out) = w.run(
        "sign-macos.sh",
        &[TAG],
        &[sign_macos_env()[0], ("TELCHAR_DRY_RUN", "1")],
    );
    assert!(ok, "{out}");
    let sums = fs::read_to_string(w.path("cwd/telchar-signed-2.0.0/SHA256SUMS")).unwrap();
    assert_eq!(sums.lines().count(), 4, "{sums}");
    for line in built
        .lines()
        .filter(|l| l.contains("linux") && !l.contains("//"))
    {
        assert!(sums.contains(line), "{sums}");
    }
    assert!(!sums.contains(&"0".repeat(64)), "{sums}");
    let log = w.log();
    let signs: Vec<&str> = log
        .lines()
        .filter(|l| l.starts_with("codesign --force"))
        .map(|l| l.rsplit(' ').next().unwrap())
        .collect();
    // Each Mac's binary and its own tmux (D92).
    assert_eq!(signs.len(), 4, "{signs:?}");
    for s in &signs {
        assert!(
            (s.ends_with("/telchar") || s.ends_with("/libexec/telchar/tmux"))
                && s.contains("/bin-"),
            "{s}"
        );
    }
    assert_eq!(signs.iter().filter(|s| s.ends_with("/tmux")).count(), 2);
    assert!(
        log.contains("--identifier com.skepticdogsoftware.telchar.tmux")
            || log
                .lines()
                .any(|l| l.contains(".tmux ") && l.starts_with("codesign --force")),
        "{log}"
    );
    // The re-tarred tarball keeps the other members as built.
    let tarball = w.path("cwd/telchar-signed-2.0.0/telchar-2.0.0-aarch64-apple-darwin.tar.gz");
    let out = Command::new("/usr/bin/tar")
        .arg("-tzf")
        .arg(&tarball)
        .output()
        .unwrap();
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "telchar-2.0.0-aarch64-apple-darwin/",
            "telchar-2.0.0-aarch64-apple-darwin/LICENSE",
            "telchar-2.0.0-aarch64-apple-darwin/libexec/",
            "telchar-2.0.0-aarch64-apple-darwin/libexec/telchar/",
            "telchar-2.0.0-aarch64-apple-darwin/libexec/telchar/tmux",
            "telchar-2.0.0-aarch64-apple-darwin/telchar",
        ]
    );
}

// ---------------------------------------------------------------------------
// release.sh's BUILT-SHA256SUMS

/// The part of release.sh that writes BUILT-SHA256SUMS, run on the draft's
/// tarballs, writes what the signing scripts expect (the tests' own
/// manifest), and prints its hash.
#[test]
fn release_sh_writes_the_manifest_the_signing_scripts_check() {
    if !have_system_tools() {
        return;
    }
    let w = World::new("sign-release.sh");
    let script = fs::read_to_string(repo_root().join("scripts/release.sh")).unwrap();
    let start = script.find("# >>> built manifest").unwrap();
    let end = script.find("# <<< built manifest").unwrap();
    let part = &script[start..end];
    let dist = w.path("dist");
    fs::create_dir_all(&dist).unwrap();
    for t in TARGETS {
        let n = format!("telchar-{VERSION}-{t}.tar.gz");
        fs::copy(w.draft().join(&n), dist.join(&n)).unwrap();
    }
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("set -eu\n{part}\nprintf '%s\\n' \"$built_sha\""))
        .env("dist", &dist)
        .env("version", VERSION)
        .env("targets", TARGETS.join(" "))
        .env("TMPDIR", w.dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let theirs = fs::read_to_string(dist.join("BUILT-SHA256SUMS")).unwrap();
    let ours = fs::read_to_string(w.draft().join("BUILT-SHA256SUMS")).unwrap();
    assert_eq!(theirs, ours);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        sha256(&dist.join("BUILT-SHA256SUMS"))
    );
    // Four tarball lines, and every macOS member with its hash.
    assert_eq!(theirs.lines().filter(|l| !l.contains("//")).count(), 4);
    let mac = format!("telchar-{VERSION}-aarch64-apple-darwin");
    for m in ["/", "/LICENSE", "/telchar"] {
        assert!(
            theirs.contains(&format!("  {mac}.tar.gz//{mac}{m}\n")),
            "{m}: {theirs}"
        );
    }
    assert!(!theirs.contains("linux-musl.tar.gz//"), "{theirs}");
    assert!(!dist.join("BUILT-SHA256SUMS.tmp").exists());
}

/// Fixed: release.sh's install check ran the real install.sh against the
/// unsigned build, which it refuses, so every release stopped there. It now
/// signs a copy with a throwaway key and runs install.sh trusting only that,
/// so the signature check still runs; a tarball that doesn't match the sums
/// still fails. Needs the real minisign, so it runs only where that is.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn release_sh_install_check_verifies_a_throwaway_signature() {
    let minisign = ["/opt/homebrew/bin/minisign", "/usr/local/bin/minisign"]
        .into_iter()
        .find(|p| Path::new(p).exists());
    let Some(minisign) = minisign else {
        return;
    };
    if !have_system_tools() {
        return;
    }
    let script = fs::read_to_string(repo_root().join("scripts/release.sh")).unwrap();
    let start = script.find("# >>> install check").unwrap();
    let end = script.find("# <<< install check").unwrap();
    let part = &script[start..end];
    let run = |tamper: bool| {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let dist = dir.path().join("dist");
        let name = "telchar-2.0.0-aarch64-apple-darwin";
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(dist.join(name)).unwrap();
        fs::copy(repo_root().join("install.sh"), repo.join("install.sh")).unwrap();
        let bin = dist.join(name).join("telchar");
        telchar_test_support::write_executable(&bin, "#!/bin/sh\necho 'telchar 2.0.0'\n");
        let tarball = format!("{name}.tar.gz");
        let ok = Command::new("/usr/bin/tar")
            .args(["-czf", &tarball, name])
            .current_dir(&dist)
            .status()
            .unwrap();
        assert!(ok.success());
        let mut sum = sha256(&dist.join(&tarball));
        if tamper {
            sum = "0".repeat(64);
        }
        fs::write(dist.join("SHA256SUMS"), format!("{sum}  {tarball}\n")).unwrap();
        // The real minisign, linked among only the tools the check and
        // install.sh need: never the machine's Homebrew, apt or Telchar
        // (which sit beside minisign in Homebrew's bin).
        let bin_dir = telchar_test_support::install_sh_tools(&dir.path().join("tools"));
        std::os::unix::fs::symlink(minisign, bin_dir.join("minisign")).unwrap();
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "set -eu\nsay() {{ printf '== %s\\n' \"$*\" >&2; }}\n\
                 die() {{ printf 'release: error: %s\\n' \"$*\" >&2; exit 1; }}\n\
                 {part}\nprintf '%s\\n' \"$installed\""
            ))
            .current_dir(&repo)
            .env("dist", &dist)
            .env("version", "2.0.0")
            .env("PATH", &bin_dir)
            .env("HOME", dir.path())
            .env("TELCHAR_INSTALL_PLACES", "")
            .env("TMPDIR", dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        // The real install.sh and the checkout are untouched.
        assert_eq!(
            fs::read(repo.join("install.sh")).unwrap(),
            fs::read(repo_root().join("install.sh")).unwrap()
        );
        assert!(!dist.join("SHA256SUMS.minisig").exists());
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr,
        )
    };
    let (ok, stdout, stderr) = run(false);
    assert!(ok, "{stderr}");
    assert_eq!(stdout.trim(), "telchar 2.0.0");
    assert!(stderr.contains("signature ok"), "{stderr}");
    let (ok, _, stderr) = run(true);
    assert!(!ok, "a tarball not matching SHA256SUMS installed: {stderr}");
    assert!(stderr.contains("checksum mismatch"), "{stderr}");
}

// ---------------------------------------------------------------------------
// release.sh --draft-upload preflight

#[cfg(target_os = "macos")]
mod release_sh {
    use super::*;

    /// `cargo`: the link check answers as `$STUB_LINKS` says (passing by
    /// default); anything else but `zigbuild --help` fails.
    const CARGO: &str = r#"#!/bin/sh
echo "cargo $*" >> "$STUB_LOG"
[ "$*" = "zigbuild --help" ] && exit 0
case "$*" in
    *"debug links --check"*)
        [ "${STUB_LINKS:-ok}" = ok ] && exit 0
        echo "BROKEN  https://gone.example/keys  (x API key page): 404"
        exit 1
        ;;
esac
exit 1
"#;
    const RUSTUP: &str = r#"#!/bin/sh
printf '%s\n' aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl
"#;

    fn git(w: &World, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(w.repo())
            .env("HOME", w.path("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A committed checkout at version 2.0.0 with the real release key.
    fn world() -> Option<World> {
        if !have_system_tools() || !Path::new("/usr/bin/git").exists() {
            return None;
        }
        let w = World::new("release.sh");
        w.stub("cargo", CARGO);
        w.stub("rustup", RUSTUP);
        w.stub("zig", "#!/bin/sh\n");
        fs::write(
            w.repo().join("Cargo.toml"),
            "[workspace.package]\nversion = \"2.0.0\"\n",
        )
        .unwrap();
        fs::create_dir_all(w.path("home")).unwrap();
        git(&w, &["init", "-q"]);
        git(&w, &["add", "-A"]);
        git(&w, &["commit", "-qm", "Release 2.0.0"]);
        Some(w)
    }

    fn draft_upload(w: &World) -> (bool, String) {
        let mut cmd = w.command("release.sh", &["2.0.0", "--draft-upload"]);
        cmd.current_dir(w.repo())
            .env("HOME", w.path("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.success(), text)
    }

    fn release(w: &World, args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
        let mut cmd = w.command("release.sh", args);
        cmd.current_dir(w.repo())
            .env("HOME", w.path("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(env.iter().copied());
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.success(), text)
    }

    fn checked_links(w: &World) -> bool {
        w.log().lines().any(|l| l.contains("debug links --check"))
    }

    fn nothing_built_or_created(w: &World) {
        let log = w.log();
        assert!(!log.lines().any(|l| l.starts_with("cargo build")), "{log}");
        assert!(w.uploads().is_empty(), "{log}");
    }

    #[test]
    fn refuses_an_unclean_tree() {
        let Some(w) = world() else { return };
        git(&w, &["tag", "v2.0.0"]);
        fs::write(w.repo().join("stray.txt"), "x").unwrap();
        let (ok, err) = draft_upload(&w);
        assert!(
            !ok && err.contains("the working tree is not clean"),
            "{err}"
        );
        nothing_built_or_created(&w);
    }

    #[test]
    fn refuses_without_the_tag() {
        let Some(w) = world() else { return };
        let (ok, err) = draft_upload(&w);
        assert!(!ok && err.contains("no tag v2.0.0"), "{err}");
        nothing_built_or_created(&w);
    }

    #[test]
    fn refuses_when_head_is_not_at_the_tag() {
        let Some(w) = world() else { return };
        git(&w, &["tag", "v2.0.0"]);
        git(&w, &["commit", "-q", "--allow-empty", "-m", "after"]);
        let (ok, err) = draft_upload(&w);
        assert!(!ok && err.contains("HEAD is not at v2.0.0"), "{err}");
        nothing_built_or_created(&w);
    }

    #[test]
    fn refuses_a_version_other_than_cargo_toml() {
        let Some(w) = world() else { return };
        let mut cmd = w.command("release.sh", &["2.0.1", "--draft-upload"]);
        cmd.current_dir(w.repo()).env("HOME", w.path("home"));
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("does not match Cargo.toml"),
            "{err}"
        );
        nothing_built_or_created(&w);
    }

    #[test]
    fn refuses_without_a_pinned_key_but_proceeds_with_one() {
        let Some(w) = world() else { return };
        // With the real key, a clean tree at the tag gets past preflight
        // and starts building (the cargo stand-in then fails).
        git(&w, &["tag", "v2.0.0"]);
        let (ok, err) = draft_upload(&w);
        assert!(!ok, "{err}");
        assert!(
            w.log().lines().any(|l| l.starts_with("cargo build")),
            "{err}"
        );
        assert!(w.uploads().is_empty());

        fs::write(
            w.repo().join("crates/telchar/src/release_key.pub"),
            "PLACEHOLDER\n",
        )
        .unwrap();
        git(&w, &["commit", "-qam", "no key"]);
        git(&w, &["tag", "-f", "v2.0.0"]);
        fs::write(w.path("log"), "").unwrap();
        let (ok, err) = draft_upload(&w);
        assert!(!ok && err.contains("no release key"), "{err}");
        nothing_built_or_created(&w);
    }

    #[test]
    fn a_broken_outside_link_stops_an_upload_before_building() {
        let Some(w) = world() else { return };
        git(&w, &["tag", "v2.0.0"]);
        let (ok, err) = release(
            &w,
            &["2.0.0", "--draft-upload"],
            &[("STUB_LINKS", "broken")],
        );
        assert!(!ok && err.contains("outside links are broken"), "{err}");
        assert!(
            err.contains("https://gone.example/keys"),
            "the report is shown: {err}"
        );
        assert!(checked_links(&w));
        nothing_built_or_created(&w);
    }

    #[test]
    fn a_dry_run_reports_broken_links_and_goes_on() {
        let Some(w) = world() else { return };
        let (ok, err) = release(&w, &["2.0.0"], &[("STUB_LINKS", "broken")]);
        // It goes on to build (where the cargo stand-in fails).
        assert!(!ok, "{err}");
        assert!(err.contains("an upload would stop here"), "{err}");
        assert!(
            w.log().lines().any(|l| l.starts_with("cargo build")),
            "{err}"
        );
    }

    #[test]
    fn links_that_answer_let_the_build_start() {
        let Some(w) = world() else { return };
        git(&w, &["tag", "v2.0.0"]);
        let (ok, err) = release(&w, &["2.0.0", "--draft-upload"], &[]);
        assert!(!ok, "{err}");
        assert!(checked_links(&w), "{err}");
        assert!(!err.contains("outside links are broken"), "{err}");
        assert!(
            w.log().lines().any(|l| l.starts_with("cargo build")),
            "{err}"
        );
    }

    #[test]
    fn skipping_the_link_check_is_said_and_runs_nothing() {
        let Some(w) = world() else { return };
        git(&w, &["tag", "v2.0.0"]);
        let (_, err) = release(
            &w,
            &["2.0.0", "--draft-upload"],
            &[("STUB_LINKS", "broken"), ("TELCHAR_SKIP_LINKS", "1")],
        );
        assert!(err.contains("outside links not checked"), "{err}");
        assert!(!checked_links(&w), "{}", w.log());
        assert!(
            w.log().lines().any(|l| l.starts_with("cargo build")),
            "{err}"
        );
    }
}

// ---------------------------------------------------------------------------
// update-apt.sh

/// `scripts/update-apt.sh`: packages only a published release's signed
/// Linux binaries, and hands them to the apt repository's `publish.sh`.
mod update_apt {
    use super::*;

    /// A stand-in `cargo deb` that packs the binary it finds into a real
    /// .deb (an ar archive), so the script's own check of what the package
    /// holds runs for real. Like cargo-deb, it reads the binary from
    /// `$CARGO_TARGET_DIR`, else the workspace's `target/`. `STUB_DEB_SWAP`
    /// packs other bytes, `STUB_DEB_VERSION` names another version and
    /// `STUB_DEB_FAIL` fails.
    const CARGO: &str = r#"#!/bin/sh
echo "cargo $*" >> "$STUB_LOG"
[ "$1" = deb ] || exit 1
[ "$2" = --version ] && { echo "cargo-deb 9.9.9"; exit 0; }
echo "env SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-} CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-}" >> "$STUB_LOG"
[ -n "${STUB_DEB_FAIL:-}" ] && exit 1
shift
manifest="" target="" out=""
while [ $# -gt 0 ]; do
    case "$1" in
        --manifest-path) manifest=$2; shift ;;
        --target) target=$2; shift ;;
        -o) out=$2; shift ;;
    esac
    shift
done
case "$target" in x86_64-*) arch=amd64 ;; aarch64-*) arch=arm64 ;; *) exit 1 ;; esac
dir=${CARGO_TARGET_DIR:-$(dirname "$manifest")/../../target}
s=$(mktemp -d)
trap 'rm -rf "$s"' EXIT
mkdir -p "$s/data/usr/bin" "$s/data/usr/libexec/telchar"
if [ -n "${STUB_DEB_SWAP:-}" ]; then echo swapped > "$s/data/usr/bin/telchar"
else cp "$dir/$target/release/telchar" "$s/data/usr/bin/telchar" || exit 1; fi
if [ -n "${STUB_DEB_SWAP_TMUX:-}" ]; then echo swapped > "$s/data/usr/libexec/telchar/tmux"
else cp "$dir/$target/release/tmux" "$s/data/usr/libexec/telchar/tmux" || exit 1; fi
v=${STUB_DEB_VERSION:-2.0.0-1}
printf 'Package: telchar\nVersion: %s\nArchitecture: %s\n' "$v" "$arch" > "$s/control"
cd "$s"
tar -cJf data.tar.xz -C data ./usr
tar -cJf control.tar.xz ./control
echo 2.0 > debian-binary
# A common-format ar archive, as dpkg writes it (macOS's ar adds a symbol
# table and BSD names).
deb="$out/telchar_${v}_${arch}.deb"
printf '!<arch>\n' > "$deb"
for m in debian-binary control.tar.xz data.tar.xz; do
    size=$(wc -c < "$m" | tr -d ' ')
    printf '%-16s%-12s%-6s%-6s%-8s%-10s`\n' "$m" 0 0 0 100644 "$size" >> "$deb"
    cat "$m" >> "$deb"
    [ $((size % 2)) -eq 0 ] || printf '\n' >> "$deb"
done
"#;

    /// The apt checkout's `publish.sh`: logs, and copies the packages into
    /// the checkout.
    const PUBLISH: &str = "#!/bin/sh\necho \"publish $*\" >> \"$STUB_LOG\"\nfor d in \"$@\"; do cp \"$d\" \"$(dirname \"$0\")/..\"/; done\n";

    /// The tag's commit time, which the packages' dates must be.
    const TAG_TIME: &str = "1767323045";

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_COMMITTER_DATE", format!("{TAG_TIME} +0000"))
            .env("GIT_AUTHOR_DATE", format!("{TAG_TIME} +0000"))
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    /// `ar` and xz-compressed tar, which the script's package check uses.
    fn have_deb_tools() -> bool {
        if !have_system_tools() || !Path::new("/usr/bin/ar").exists() {
            return false;
        }
        let dir = tempfile::tempdir().unwrap();
        Command::new("/usr/bin/tar")
            .arg("-cJf")
            .arg(dir.path().join("probe.tar.xz"))
            .arg("-C")
            .arg(dir.path())
            .arg(".")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// The real release key (`release_key.pub`'s first key line).
    fn release_key() -> String {
        fs::read_to_string(repo_root().join("crates/telchar/src/release_key.pub"))
            .unwrap()
            .lines()
            .find(|l| l.starts_with("RW"))
            .unwrap()
            .to_string()
    }

    /// A published release with a signature, a checkout tagged at it (with
    /// `[package.metadata.deb]` in crates/telchar/Cargo.toml or not), and
    /// an apt checkout whose publish.sh logs.
    fn world(metadata: bool) -> Option<World> {
        if !have_deb_tools() {
            return None;
        }
        let w = World::new("update-apt.sh");
        w.stub("cargo", CARGO);
        fs::write(
            w.draft().join("SHA256SUMS.minisig"),
            "untrusted comment: x\nRUsig\n",
        )
        .unwrap();
        let manifest = if metadata {
            "[package]\nname = \"telchar\"\nversion = \"2.0.0\"\n\n[package.metadata.deb]\nsection = \"devel\"\n"
        } else {
            "[package]\nname = \"telchar\"\nversion = \"2.0.0\"\n"
        };
        fs::write(w.repo().join("crates/telchar/Cargo.toml"), manifest).unwrap();
        git(&w.repo(), &["init", "-q"]);
        git(&w.repo(), &["add", "-A"]);
        git(&w.repo(), &["commit", "-qm", "Release 2.0.0"]);
        git(&w.repo(), &["tag", TAG]);
        let apt = w.path("apt/scripts");
        fs::create_dir_all(&apt).unwrap();
        telchar_test_support::write_executable(apt.join("publish.sh"), PUBLISH);
        Some(w)
    }

    fn run_tag(w: &World, tag: &str, env_over: &[(&str, &str)]) -> (bool, String) {
        let apt = w.path("apt");
        let mut env = vec![("STUB_DRAFT", "false")];
        // Later entries win: a test's own settings override the defaults.
        env.extend_from_slice(env_over);
        w.run("update-apt.sh", &[tag, apt.to_str().unwrap()], &env)
    }

    fn run(w: &World, env_over: &[(&str, &str)]) -> (bool, String) {
        run_tag(w, TAG, env_over)
    }

    fn published(w: &World) -> Vec<String> {
        w.log()
            .lines()
            .filter(|l| l.starts_with("publish "))
            .map(str::to_string)
            .collect()
    }

    /// What `usr/bin/telchar` in a package holds.
    fn binary_in(deb: &Path) -> String {
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg("ar -p \"$1\" data.tar.xz | tar -xJOf - ./usr/bin/telchar")
            .arg("sh")
            .arg(deb)
            .output()
            .unwrap();
        assert!(out.status.success(), "{deb:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A refusal: it failed, said why, and published nothing.
    fn refused(w: &World, (ok, out): (bool, String), why: &str) {
        assert!(!ok, "{out}");
        assert!(out.contains(why), "wanted {why:?}: {out}");
        assert!(published(w).is_empty(), "{}", w.log());
    }

    #[test]
    fn packages_the_released_linux_binaries_and_publishes_them() {
        let Some(w) = world(true) else { return };
        // A SOURCE_DATE_EPOCH of the caller's own is overridden by the tag's.
        let (ok, out) = run(&w, &[("SOURCE_DATE_EPOCH", "1")]);
        assert!(ok, "{out}");
        let p = published(&w);
        assert_eq!(p.len(), 1, "{}", w.log());
        assert!(p[0].contains("telchar_2.0.0-1_amd64.deb"), "{p:?}");
        assert!(p[0].contains("telchar_2.0.0-1_arm64.deb"), "{p:?}");
        // Checked against the pinned key, from the published release.
        let log = w.log();
        assert!(
            log.contains(&format!("minisign -V -Q -P {}", release_key())),
            "{log}"
        );
        assert!(
            log.contains("gh release view v2.0.0 --repo reka18/telchar-code"),
            "{log}"
        );
        // Packaged from the released files only, never built, and only Linux.
        let debs: Vec<&str> = log
            .lines()
            .filter(|l| l.starts_with("cargo deb --manifest"))
            .collect();
        assert_eq!(debs.len(), 2, "{log}");
        for l in &debs {
            assert!(l.contains("--no-build --no-strip --offline -Z xz"), "{l}");
            assert!(l.contains("linux-musl"), "{l}");
        }
        assert!(!log.contains("apple-darwin"), "{log}");
        assert!(!log.lines().any(|l| l.starts_with("cargo build")), "{log}");
        // The packages' dates are the tag's, so a second run makes the same.
        let dated = format!("env SOURCE_DATE_EPOCH={TAG_TIME} ");
        assert_eq!(log.matches(&dated).count(), 2, "{log}");
        // The packages hold exactly the released binaries.
        for (arch, t) in [
            ("amd64", "x86_64-unknown-linux-musl"),
            ("arm64", "aarch64-unknown-linux-musl"),
        ] {
            let deb = w.path(&format!("apt/telchar_2.0.0-1_{arch}.deb"));
            assert_eq!(binary_in(&deb), format!("binary {t}\n"));
        }
        // Its work folder (holding dl/, src/ and debs/) is gone.
        let left: Vec<_> = fs::read_dir(w.dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.join("dl").exists() || p.join("debs").exists())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Fixed: with `CARGO_TARGET_DIR` set on the Mac (as release.sh allows),
    /// cargo-deb would package whatever binary was in that folder, not the
    /// released one. The script points it at the tag's own target folder.
    #[test]
    fn a_target_dir_set_on_this_mac_is_not_what_gets_packaged() {
        let Some(w) = world(true) else { return };
        let decoy = w.path("decoy");
        for t in ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"] {
            let d = decoy.join(t).join("release");
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("telchar"), "a local build\n").unwrap();
        }
        let (ok, out) = run(&w, &[("CARGO_TARGET_DIR", decoy.to_str().unwrap())]);
        assert!(ok, "{out}");
        let deb = w.path("apt/telchar_2.0.0-1_amd64.deb");
        assert_eq!(binary_in(&deb), "binary x86_64-unknown-linux-musl\n");
        assert!(!w
            .log()
            .contains(&format!("CARGO_TARGET_DIR={}", decoy.display())));
    }

    #[test]
    fn refuses_a_bad_signature() {
        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_VERIFY_FAILS", "1")]);
        refused(&w, r, "doesn't verify");
        assert!(!w.log().contains("cargo deb --manifest"), "{}", w.log());
    }

    #[test]
    fn refuses_a_signature_that_does_not_name_this_version() {
        for comment in [
            "telchar 1.9.0 SHA256SUMS timestamp:1",
            "telchar 2.0.00 SHA256SUMS timestamp:1",
            "telchar 2.0.0-rc.1 SHA256SUMS timestamp:1",
            "telchar 2.0.0 BUILT-SHA256SUMS timestamp:1",
            "telchar 2.0.0SHA256SUMS timestamp:1",
            " telchar 2.0.0 SHA256SUMS timestamp:1",
            "tailbus 2.0.0 SHA256SUMS timestamp:1",
            "Telchar 2.0.0 release checksums",
            "telchar 2.0.0 SHA256SUMS",
            "",
        ] {
            let Some(w) = world(true) else { return };
            let r = run(&w, &[("STUB_COMMENT", comment)]);
            refused(&w, r, "unexpected trusted comment");
        }
    }

    #[test]
    fn refuses_while_no_key_is_pinned() {
        let Some(w) = world(true) else { return };
        fs::write(
            w.repo().join("crates/telchar/src/release_key.pub"),
            "# no key yet\nPLACEHOLDER\n",
        )
        .unwrap();
        let r = run(&w, &[]);
        refused(&w, r, "no key in crates/telchar/src/release_key.pub");
        assert!(!w.log().contains("gh "), "{}", w.log());
    }

    #[test]
    fn refuses_a_tarball_that_does_not_match_the_sums() {
        for t in ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"] {
            let Some(w) = world(true) else { return };
            w.retar(t, &[("telchar", "evil binary\n")], &[]);
            let r = run(&w, &[]);
            refused(&w, r, "doesn't match SHA256SUMS");
        }
    }

    #[test]
    fn refuses_sums_without_a_line_for_a_linux_tarball() {
        let Some(w) = world(true) else { return };
        let sums = fs::read_to_string(w.draft().join("SHA256SUMS")).unwrap();
        let kept: String = sums
            .lines()
            .filter(|l| !l.contains("aarch64-unknown-linux-musl"))
            .map(|l| format!("{l}\n"))
            .collect();
        fs::write(w.draft().join("SHA256SUMS"), kept).unwrap();
        let r = run(&w, &[]);
        refused(
            &w,
            r,
            "SHA256SUMS has no line for telchar-2.0.0-aarch64-unknown-linux-musl.tar.gz",
        );
    }

    #[test]
    fn refuses_a_release_missing_a_linux_tarball_or_the_signature() {
        let Some(w) = world(true) else { return };
        fs::remove_file(
            w.draft()
                .join("telchar-2.0.0-x86_64-unknown-linux-musl.tar.gz"),
        )
        .unwrap();
        let r = run(&w, &[]);
        refused(
            &w,
            r,
            "has no telchar-2.0.0-x86_64-unknown-linux-musl.tar.gz",
        );

        let Some(w) = world(true) else { return };
        fs::remove_file(w.draft().join("SHA256SUMS.minisig")).unwrap();
        let r = run(&w, &[]);
        refused(&w, r, "has no SHA256SUMS or SHA256SUMS.minisig");
    }

    /// A signed tarball whose binary is missing, misplaced or a symlink
    /// (to a file on this Mac) is refused, not packaged empty or followed.
    #[test]
    fn refuses_a_tarball_without_a_plain_binary() {
        let t = "x86_64-unknown-linux-musl";
        let cases: [&[(&str, &str)]; 3] = [
            &[("LICENSE", "MIT\n")],
            &[("bin/telchar", "binary\n")],
            &[("telchar", "->/etc/hosts")],
        ];
        for members in cases {
            let Some(w) = world(true) else { return };
            w.retar(t, members, &[]);
            w.resum();
            let r = run(&w, &[]);
            refused(
                &w,
                r,
                "has no telchar-2.0.0-x86_64-unknown-linux-musl/telchar",
            );
        }
    }

    #[test]
    fn refuses_a_package_that_does_not_hold_the_released_binary() {
        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_DEB_SWAP", "1")]);
        refused(&w, r, "doesn't hold the released binary");
    }

    /// Telchar's own tmux (D92) is packaged from the release, and checked.
    #[test]
    fn refuses_a_package_whose_tmux_is_not_the_released_one() {
        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_DEB_SWAP_TMUX", "1")]);
        refused(&w, r, "doesn't hold the released tmux");
    }

    #[test]
    fn refuses_a_release_without_tmux() {
        let Some(w) = world(true) else { return };
        w.retar(
            "x86_64-unknown-linux-musl",
            &[
                ("telchar", "binary x86_64-unknown-linux-musl\n"),
                ("LICENSE", "MIT\n"),
            ],
            &[],
        );
        w.resum();
        let r = run(&w, &[]);
        refused(
            &w,
            r,
            "has no telchar-2.0.0-x86_64-unknown-linux-musl/libexec/telchar/tmux",
        );
    }

    #[test]
    fn refuses_a_package_for_another_version_or_a_failed_cargo_deb() {
        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_DEB_VERSION", "1.9.0-1")]);
        refused(&w, r, "not telchar_2.0.0-1_amd64.deb");

        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_DEB_FAIL", "1")]);
        refused(&w, r, "cargo deb failed for x86_64-unknown-linux-musl");
    }

    #[test]
    fn refuses_a_draft_or_a_release_gh_cannot_see() {
        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_DRAFT", "true")]);
        refused(&w, r, "still a draft");
        assert!(!w.log().contains("release download"), "{}", w.log());

        let Some(w) = world(true) else { return };
        let r = run(&w, &[("STUB_NO_RELEASE", "1")]);
        refused(&w, r, "gh cannot see release v2.0.0");
    }

    #[test]
    fn refuses_a_release_from_before_apt_packaging() {
        let Some(w) = world(false) else { return };
        let r = run(&w, &[]);
        refused(&w, r, "predates apt packaging");
        assert!(!w.log().contains("cargo deb --manifest"), "{}", w.log());
    }

    #[test]
    fn refuses_a_tag_this_checkout_does_not_have() {
        let Some(w) = world(true) else { return };
        let r = run_tag(
            &w,
            "v2.0.1",
            &[("STUB_COMMENT", "telchar 2.0.1 SHA256SUMS timestamp:1")],
        );
        refused(&w, r, "no tag v2.0.1 here");
        assert!(!w.log().contains("gh "), "{}", w.log());
    }

    #[test]
    fn refuses_an_apt_folder_without_publish_sh() {
        let Some(w) = world(true) else { return };
        fs::create_dir_all(w.path("empty")).unwrap();
        let empty = w.path("empty");
        let missing = w.path("missing");
        for (dir, why) in [
            (
                empty.to_str().unwrap(),
                "is not a checkout of the apt repository",
            ),
            (missing.to_str().unwrap(), "no such directory"),
        ] {
            let r = w.run("update-apt.sh", &[TAG, dir], &[("STUB_DRAFT", "false")]);
            refused(&w, r, why);
        }
        let r = w.run("update-apt.sh", &[TAG], &[]);
        refused(&w, r, "usage:");
    }

    /// Bounded property: a tag is `v` then a version of letters, digits and
    /// `.+-` only. Anything else (shell or glob characters, a path, spaces,
    /// unicode) is refused before any tool runs.
    #[test]
    fn refuses_any_tag_that_is_not_a_plain_version() {
        let Some(w) = world(true) else { return };
        let mut bad: Vec<String> = [
            "2.0.0",
            "v2.0",
            "v",
            "",
            "-v2.0.0",
            "V2.0.0",
            "va.b.c",
            "v2.0.0/../x",
            "v2.0.0 ",
            " v2.0.0",
            "v2.0.0\n",
            "v2.0.0$(id)",
            "v2.0.0`id`",
            "v2.0.0;id",
            "v2.0.0é",
            "v２.0.0",
            "v2.0.0\u{0}",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for c in (0x20u8..0x7f).map(char::from) {
            if !(c.is_ascii_alphanumeric() || ".+-".contains(c)) {
                bad.push(format!("v2.0.0{c}"));
                bad.push(format!("v2{c}0.0"));
            }
        }
        for tag in &bad {
            if tag.contains('\0') {
                continue; // an argument can't hold NUL
            }
            fs::write(w.path("log"), "").unwrap();
            let r = run_tag(&w, tag, &[]);
            assert!(!r.0, "{tag:?} was accepted: {}", r.1);
            assert!(w.log().is_empty(), "{tag:?} ran tools: {}", w.log());
        }
    }
}

// ---------------------------------------------------------------------------
// ship-release.sh and the apt repository

/// `scripts/ship-release.sh` checks for cargo-deb and gpg and runs the apt
/// repository's `publish.sh --check` (which signs a test message) before it
/// talks to GitHub about the release, so a release is never published that
/// then can't reach the apt repository. Its apt step only runs
/// update-apt.sh: publish.sh uploads to the apt repository's release, and
/// nothing is committed or pushed there.
mod ship_release_apt {
    use super::*;

    /// `git`: a clone makes a stand-in checkout (the apt one with a
    /// publish.sh that logs, and fails `--check` when `STUB_APT_CHECK_FAILS`
    /// is set), except the tap's when `STUB_TAP_REMOTE` names a local
    /// repository: that one is really cloned, so the tap step runs real git
    /// against it. A command inside a stand-in checkout is logged and
    /// succeeds; anything else is the real git.
    const GIT: &str = r#"#!/bin/sh
for a in "$@"; do
    if [ "$a" = clone ]; then
        echo "git clone $*" >> "$STUB_LOG"
        for d in "$@"; do dir=$d; done
        case "$*" in
            *homebrew-tap.git*)
                if [ -n "${STUB_TAP_REMOTE:-}" ]; then
                    exec "$STUB_REAL_GIT" clone --quiet "$STUB_TAP_REMOTE" "$dir"
                fi ;;
        esac
        /bin/mkdir -p "$dir/scripts" "$dir/Formula"
        : > "$dir/.stub-clone"
        /bin/cat > "$dir/scripts/publish.sh" <<'PUB'
#!/bin/sh
echo "publish $*" >> "$STUB_LOG"
[ "$1" = --check ] && [ -n "${STUB_APT_CHECK_FAILS:-}" ] && exit 1
exit 0
PUB
        /bin/chmod 755 "$dir/scripts/publish.sh"
        exit 0
    fi
done
if [ "$1" = -C ] && [ -e "$2/.stub-clone" ]; then
    echo "git-in-clone $*" >> "$STUB_LOG"
    exit 0
fi
exec "$STUB_REAL_GIT" "$@"
"#;

    /// `gpg`: logs, and when git asks it to sign (`--status-fd`), reads
    /// all of what git sends (exiting early would break git's write) and
    /// answers as gpg does, so the tap's signed commit is made.
    const GPG: &str = r#"#!/bin/sh
echo "gpg $*" >> "$STUB_LOG"
case "$*" in
    *--status-fd*)
        /bin/cat > /dev/null
        printf '\n[GNUPG:] SIG_CREATED D 1 8 00 0 0\n' >&2
        printf -- '-----BEGIN PGP SIGNATURE-----\n\nstub\n-----END PGP SIGNATURE-----\n' ;;
esac
"#;

    /// A local tap repository (bare), with `formula` as its
    /// Formula/telchar.rb when given. Returns its path.
    fn tap(w: &World, git: &str, formula: Option<&str>) -> PathBuf {
        let src = w.path("tap-src");
        let bare = w.path("tap.git");
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&bare);
        fs::create_dir_all(src.join("Formula")).unwrap();
        fs::write(src.join("Formula/other.rb"), "class Other\n").unwrap();
        if let Some(f) = formula {
            fs::write(src.join("Formula/telchar.rb"), f).unwrap();
        }
        let run = |dir: &Path, args: &[&str]| {
            let ok = Command::new(git)
                .current_dir(dir)
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&src, &["init", "-q", "-b", "main"]);
        run(&src, &["add", "-A"]);
        run(
            &src,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "tap",
            ],
        );
        run(
            &w.repo(),
            &[
                "clone",
                "-q",
                "--bare",
                src.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        bare
    }

    /// `git` in `dir` (the real one), its output.
    fn git_out(git: &str, dir: &Path, args: &[&str]) -> String {
        let out = Command::new(git)
            .current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A committed checkout with ship-release.sh and logging stand-ins for
    /// update-homebrew.sh and update-apt.sh, and a PATH of only the
    /// stand-ins, so a missing tool really is missing.
    fn world() -> Option<(World, PathBuf, &'static str)> {
        let git = [
            "/usr/bin/git",
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists())?;
        if !have_system_tools() {
            return None;
        }
        let w = World::new("ship-release.sh");
        for (name, body) in [
            (
                "update-homebrew.sh",
                "#!/bin/sh\necho \"update-homebrew $*\" >> \"$STUB_LOG\"\necho \"class Telchar # $1\"\n",
            ),
            (
                "update-apt.sh",
                "#!/bin/sh\necho \"update-apt $*\" >> \"$STUB_LOG\"\n",
            ),
        ] {
            let f = w.repo().join("scripts").join(name);
            telchar_test_support::write_executable(&f, body);
        }
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "t"][..],
            &["config", "user.email", "t@example.com"][..],
            &["add", "-A"][..],
            &["-c", "commit.gpgsign=false", "commit", "-qm", "x"][..],
        ] {
            let ok = Command::new(git)
                .current_dir(w.repo())
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        }
        let only = w.path("only");
        fs::create_dir_all(&only).unwrap();
        for (name, body) in [
            ("git", GIT.to_string()),
            ("gh", GH.to_string()),
            (
                "security",
                "#!/bin/sh\necho \"security $*\" >> \"$STUB_LOG\"\n".to_string(),
            ),
            (
                "cargo",
                "#!/bin/sh\necho \"cargo $*\" >> \"$STUB_LOG\"\n[ \"$*\" = \"deb --version\" ] && [ -z \"${STUB_NO_DEB:-}\" ]\n"
                    .to_string(),
            ),
            ("gpg", GPG.to_string()),
            ("cmp", "#!/bin/sh\nexec /usr/bin/cmp \"$@\"\n".to_string()),
            ("mktemp", "#!/bin/sh\nexec /usr/bin/mktemp \"$@\"\n".to_string()),
            ("mv", "#!/bin/sh\nexec /bin/mv \"$@\"\n".to_string()),
            ("rm", "#!/bin/sh\nexec /bin/rm \"$@\"\n".to_string()),
        ] {
            let f = only.join(name);
            telchar_test_support::write_executable(&f, body);
        }
        Some((w, only, git))
    }

    fn ship(w: &World, only: &Path, git: &str, env: &[(&str, &str)]) -> (bool, String) {
        let mut cmd = w.command("ship-release.sh", &[TAG]);
        cmd.current_dir(w.repo())
            .env("PATH", only)
            .env("STUB_REAL_GIT", git)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs(env.iter().copied());
        let out = cmd.output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// The line number of the first log line starting with `prefix`.
    fn first(log: &str, prefix: &str) -> Option<usize> {
        log.lines().position(|l| l.starts_with(prefix))
    }

    /// Nothing went to GitHub's release, the tap or the apt repository.
    fn nothing_touched(w: &World) {
        let log = w.log();
        assert!(!log.contains("gh release"), "{log}");
        assert!(!log.contains("update-homebrew"), "{log}");
        assert!(!log.contains("update-apt"), "{log}");
    }

    #[test]
    fn stops_without_cargo_deb_before_anything_else() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let (ok, err) = ship(&w, &only, git, &[("STUB_NO_DEB", "1")]);
        assert!(!ok && err.contains("cargo-deb not found"), "{err}");
        assert!(!w.log().contains("git clone"), "{}", w.log());
        nothing_touched(&w);
    }

    #[test]
    fn stops_without_gpg_before_anything_else() {
        let Some((w, only, git)) = world() else {
            return;
        };
        fs::remove_file(only.join("gpg")).unwrap();
        let (ok, err) = ship(&w, &only, git, &[]);
        assert!(!ok && err.contains("gpg not found"), "{err}");
        assert!(!w.log().contains("git clone"), "{}", w.log());
        nothing_touched(&w);
    }

    /// A wrong apt passphrase (publish.sh --check can't sign) stops the
    /// release before gh is asked about it, so nothing is published.
    #[test]
    fn a_failed_apt_key_check_stops_before_the_release() {
        let Some((w, only, git)) = world() else {
            return;
        };
        for draft in ["true", "false"] {
            fs::write(w.path("log"), "").unwrap();
            let (ok, err) = ship(
                &w,
                &only,
                git,
                &[("STUB_APT_CHECK_FAILS", "1"), ("STUB_DRAFT", draft)],
            );
            assert!(!ok && err.contains("the apt key check failed"), "{err}");
            let log = w.log();
            assert!(log.contains("git clone"), "{log}");
            assert!(log.contains("https://github.com/reka18/apt.git"), "{log}");
            assert!(log.contains("publish --check"), "{log}");
            nothing_touched(&w);
        }
    }

    #[test]
    fn checks_the_apt_key_before_it_asks_github_about_the_release() {
        let Some((w, only, git)) = world() else {
            return;
        };
        // A draft: it then stops at the signing identity (none here),
        // still before publishing anything.
        let (ok, err) = ship(&w, &only, git, &[]);
        assert!(!ok, "{err}");
        let log = w.log();
        let check = first(&log, "publish --check").expect(&log);
        let view = first(&log, "gh release view").expect(&log);
        assert!(first(&log, "cargo deb --version").unwrap() < check, "{log}");
        assert!(check < view, "{log}");
        assert!(!log.contains("release edit"), "{log}");
        assert!(w.uploads().is_empty(), "{log}");
        assert!(!log.contains("update-apt"), "{log}");
    }

    /// For a published release it goes on to the tap and then runs
    /// update-apt.sh with the clone made in the pre-flight, and never
    /// commits or pushes in the apt checkout.
    #[test]
    fn the_apt_step_only_runs_update_apt_with_the_preflight_clone() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let remote = tap(&w, git, Some("class Telchar # 2.0.0\n"));
        let (ok, err) = ship(
            &w,
            &only,
            git,
            &[
                ("STUB_DRAFT", "false"),
                ("STUB_TAP_REMOTE", remote.to_str().unwrap()),
            ],
        );
        assert!(ok, "{err}");
        assert!(err.contains("the formula is already at"), "{err}");
        let log = w.log();
        let clones: Vec<&str> = log
            .lines()
            .filter(|l| l.starts_with("git clone") && l.contains("reka18/apt.git"))
            .collect();
        assert_eq!(clones.len(), 1, "{log}");
        let aptdir = clones[0].split_whitespace().last().unwrap();
        let apt: Vec<&str> = log
            .lines()
            .filter(|l| l.starts_with("update-apt "))
            .collect();
        assert_eq!(
            apt,
            [format!("update-apt v2.0.0 {aptdir}").as_str()],
            "{log}"
        );
        assert!(first(&log, "publish --check").unwrap() < first(&log, "gh release view").unwrap());
        // Nothing is committed or pushed anywhere: the tap's formula was
        // unchanged, and the apt repository isn't a git push any more.
        for l in log.lines().filter(|l| l.starts_with("git-in-clone")) {
            assert!(
                !l.contains("commit") && !l.contains("push") && !l.contains(" add "),
                "{l}"
            );
            assert!(!l.contains(aptdir), "{l}");
        }
        assert!(
            log.lines().filter(|l| l.starts_with("publish ")).count() == 1,
            "{log}"
        );
        assert!(err.contains("sudo apt update && sudo apt upgrade"), "{err}");
        // The pre-flight clone is removed at the end.
        assert!(!Path::new(aptdir).exists(), "{aptdir}");
    }

    /// The first release of a formula: the tap has no Formula/telchar.rb
    /// yet. It's committed (signed) and pushed, not taken for "already at
    /// this version" because `git diff` can't see a new file (1.0.0 went
    /// out without its formula that way).
    #[test]
    fn a_formula_the_tap_doesnt_have_yet_is_added_and_pushed() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let remote = tap(&w, git, None);
        let (ok, err) = ship(
            &w,
            &only,
            git,
            &[
                ("STUB_DRAFT", "false"),
                ("STUB_TAP_REMOTE", remote.to_str().unwrap()),
            ],
        );
        assert!(ok, "{err}");
        assert!(!err.contains("already at"), "{err}");
        assert!(err.contains("formula in reka18/homebrew-tap"), "{err}");
        let shown = git_out(git, &remote, &["show", "main:Formula/telchar.rb"]);
        assert_eq!(shown, "class Telchar # 2.0.0\n");
        let subject = git_out(git, &remote, &["log", "-1", "--format=%s"]);
        assert!(subject.starts_with("telchar "), "{subject}");
        // Signed, as this repository's commits are.
        let raw = git_out(git, &remote, &["cat-file", "commit", "main"]);
        assert!(raw.contains("gpgsig "), "{raw}");
        // The tap's other formulae are left alone.
        let other = git_out(git, &remote, &["show", "main:Formula/other.rb"]);
        assert_eq!(other, "class Other\n");
    }

    /// An older formula in the tap is replaced by this release's.
    #[test]
    fn an_older_formula_is_replaced() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let remote = tap(&w, git, Some("class Telchar # v1.0.0\n"));
        let (ok, err) = ship(
            &w,
            &only,
            git,
            &[
                ("STUB_DRAFT", "false"),
                ("STUB_TAP_REMOTE", remote.to_str().unwrap()),
            ],
        );
        assert!(ok, "{err}");
        let shown = git_out(git, &remote, &["show", "main:Formula/telchar.rb"]);
        assert_eq!(shown, "class Telchar # 2.0.0\n");
    }

    /// A push the tap doesn't take is an error, never "formula updated":
    /// the run checks the tap itself afterwards.
    #[test]
    fn a_push_the_tap_refuses_fails_the_run() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let remote = tap(&w, git, None);
        // A hook that refuses every push.
        let hook = remote.join("hooks/pre-receive");
        telchar_test_support::write_executable(&hook, "#!/bin/sh\nexit 1\n");
        let (ok, err) = ship(
            &w,
            &only,
            git,
            &[
                ("STUB_DRAFT", "false"),
                ("STUB_TAP_REMOTE", remote.to_str().unwrap()),
            ],
        );
        assert!(!ok, "{err}");
        assert!(err.contains("cannot push the formula"), "{err}");
        assert!(!w.log().contains("update-apt"), "{}", w.log());
    }

    /// The apt clone is removed however the run ends, here when the apt key
    /// check fails.
    #[test]
    fn the_apt_clone_is_removed_when_a_run_stops_early() {
        let Some((w, only, git)) = world() else {
            return;
        };
        let (_, err) = ship(&w, &only, git, &[("STUB_APT_CHECK_FAILS", "1")]);
        let log = w.log();
        let clone = log
            .lines()
            .find(|l| l.starts_with("git clone") && l.contains("reka18/apt.git"))
            .expect(&err);
        let aptdir = clone.split_whitespace().last().unwrap();
        assert!(!Path::new(aptdir).exists(), "{aptdir}");
    }
}

// ---------------------------------------------------------------------------
// The packages across the rename (D76)

/// The crate, its binary and the .deb are `telchar`, and the .deb takes the
/// place of the package with the old name (conflicts, replaces), so
/// installing it removes that and no command of that name is left. It
/// doesn't provide the old name (D104): nothing answers to it.
#[test]
fn the_package_is_telchar_and_replaces_the_old_package() {
    let text = fs::read_to_string(repo_root().join("crates/telchar/Cargo.toml")).unwrap();
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    assert_eq!(doc["package"]["name"].as_str(), Some("telchar"));
    let bins = doc["bin"].as_array_of_tables().unwrap();
    let names: Vec<&str> = bins.iter().filter_map(|b| b["name"].as_str()).collect();
    assert_eq!(names, ["telchar"]);
    let deb = &doc["package"]["metadata"]["deb"];
    for field in ["conflicts", "replaces"] {
        assert_eq!(deb[field].as_str(), Some(old_name().as_str()), "{field}");
    }
    assert!(deb.get("provides").is_none(), "{deb}");
    let assets = deb["assets"].as_array().unwrap();
    let first = assets.get(0).unwrap().as_array().unwrap();
    assert_eq!(
        first.get(0).unwrap().as_str(),
        Some("target/release/telchar")
    );
    assert_eq!(first.get(1).unwrap().as_str(), Some("usr/bin/"));
    // Nothing installs anything under the old name.
    for a in assets.iter() {
        for part in a.as_array().unwrap().iter() {
            assert!(!part.as_str().unwrap().contains(&old_name()), "{a}");
        }
    }
    let workspace = fs::read_to_string(repo_root().join("Cargo.toml")).unwrap();
    assert!(workspace.contains("repository = \"https://github.com/reka18/telchar-code\""));
}

/// update-homebrew.sh renders `Telchar`'s formula from a release's
/// SHA256SUMS: the `telchar-<version>-<target>` tarballs from the new
/// repository, and nothing under the old name.
#[test]
fn the_homebrew_formula_is_telchars() {
    let dir = tempfile::tempdir().unwrap();
    let sums = dir.path().join("SHA256SUMS");
    let targets = [
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "aarch64-unknown-linux-musl",
        "x86_64-unknown-linux-musl",
    ];
    let mut text = String::new();
    for (i, t) in targets.iter().enumerate() {
        text.push_str(&format!(
            "{}  telchar-1.0.0-{t}.tar.gz\n",
            format!("{i}").repeat(64)
        ));
    }
    fs::write(&sums, &text).unwrap();
    let out = dir.path().join("telchar.rb");
    let status = Command::new("sh")
        .arg(repo_root().join("scripts/update-homebrew.sh"))
        .args(["1.0.0"])
        .arg(&sums)
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let formula = fs::read_to_string(&out).unwrap();
    assert!(formula.contains("class Telchar < Formula"), "{formula}");
    for (i, t) in targets.iter().enumerate() {
        assert!(formula.contains(&format!(
            "https://github.com/reka18/telchar-code/releases/download/v#{{version}}/telchar-#{{version}}-{t}.tar.gz"
        )), "{t}: {formula}");
        assert!(formula.contains(&format!("sha256 \"{}\"", format!("{i}").repeat(64))));
    }
    assert!(formula.contains("bin.install \"telchar\""), "{formula}");
    assert!(!formula.to_lowercase().contains(&old_name()), "{formula}");
    // A release that lists only the old names is refused.
    fs::write(&sums, text.replace("telchar-", &format!("{}-", old_name()))).unwrap();
    let status = Command::new("sh")
        .arg(repo_root().join("scripts/update-homebrew.sh"))
        .args(["1.0.0"])
        .arg(&sums)
        .arg(dir.path().join("other.rb"))
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
}

// ---------------------------------------------------------------------------
// The old name (D76, D104)

/// The marker on a line that keeps the old name for the upgrade from 0.8,
/// or to say an old name is no longer read (D104), allowed only in
/// [`OLD_NAME_MARKED`]. Spelled in pieces so this file doesn't carry it.
fn old_name_marker() -> String {
    ["OLD-NAME", " (D104)"].concat()
}

/// The project's name until 1.0.0, spelled so this file doesn't hold it.
fn old_name() -> String {
    ["code", "sm", "ith"].concat()
}

/// History, which keeps the name it was written with.
const OLD_NAME_HISTORY: &[&str] = &["CHANGELOG.md", "DECISIONLOG.md", "LICENSE"];

/// Folders of history: the decisions from D102 on, and the changelog's
/// entries to come.
const OLD_NAME_HISTORY_DIRS: &[&str] = &["docs/decisions/", "changes/"];

/// The upgrade from 0.8 and the messages for old names no longer read
/// (D104), whole: the module that holds every old name the code still
/// knows, and the tests of the upgrade.
const OLD_NAME_MIGRATION: &[&str] = &[
    "crates/telchar-core/src/legacy.rs",
    "crates/telchar-core/src/legacy_tests.rs",
    "crates/telchar/src/upgrade/rename_tests.rs",
    "crates/telchar/src/tui/view_rename_tests.rs",
    "crates/telchar/tests/e2e/rename.rs",
];

/// The files whose lines may carry [`old_name_marker`]: install.sh (which
/// removes the old binary and says its old variable is ignored), the
/// package (which replaces the old one), and the upgrade's instructions.
const OLD_NAME_MARKED: &[&str] = &[
    "install.sh",
    "crates/telchar/Cargo.toml",
    "README.md",
    "docs/getting-started.md",
    "RELEASING.md",
];

/// Not ours: the app team's fixtures, copied byte for byte and pinned.
/// (`pairing.json` carries the old scheme only in the link the apps, and
/// Telchar, refuse as an old machine's; `remote_frames.json` is ours and
/// has the new names.)
const OLD_NAME_THEIRS: &[&str] = &[
    "crates/telchar-core/src/remote/testdata/remote_events.json",
    "crates/telchar-core/src/remote/testdata/pairing.json",
];

/// Names others own, kept until they change them: the default relay's host
/// name. (The remote protocol's wire names were here until 1.0.0 renamed
/// them, D79.)
fn old_names_kept() -> Vec<String> {
    let o = old_name();
    vec![
        format!("relay-us.{o}.skepticdogsoftware.com"),
        format!("relay-eu.{o}.skepticdogsoftware.com"),
    ]
}

/// Where the old name is in the files under `root`, outside history,
/// others' files, the names kept, the upgrade's files, and lines marked
/// [`old_name_marker`] in [`OLD_NAME_MARKED`]; and the marker anywhere
/// else.
fn old_name_hits(root: &Path) -> Vec<String> {
    let old = old_name();
    let marker = old_name_marker();
    let kept = old_names_kept();
    let mut hits = vec![];
    for path in files_to_check(root) {
        let p = path.as_str();
        if OLD_NAME_HISTORY.contains(&p)
            || OLD_NAME_HISTORY_DIRS.iter().any(|d| p.starts_with(d))
            || OLD_NAME_THEIRS.contains(&p)
            || OLD_NAME_MIGRATION.contains(&p)
        {
            continue;
        }
        if path.to_lowercase().contains(&old) {
            hits.push(format!("{path}: in its name"));
        }
        let Ok(text) = fs::read(root.join(&path)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&text);
        let marked = OLD_NAME_MARKED.contains(&p);
        for (i, line) in text.lines().enumerate() {
            if line.contains(&marker) && !marked {
                hits.push(format!("{path}:{}: the marker: {}", i + 1, line.trim()));
                continue;
            }
            let mut l = line.to_lowercase();
            if !l.contains(&old) || line.contains(&marker) {
                continue;
            }
            for k in &kept {
                l = l.replace(k.as_str(), "");
            }
            if l.contains(&old) {
                hits.push(format!("{path}:{}: {}", i + 1, line.trim()));
            }
        }
    }
    hits
}

/// The project is Telchar, and from 1.0 the old names are not read
/// (D104): the old name is only in history, in others' files, in the
/// names others own, in the upgrade from 0.8 (`legacy.rs` and its tests,
/// which also hold the messages for old names no longer read), and on the
/// marked lines of the few files that may have them.
#[test]
fn the_old_name_is_only_where_it_must_be() {
    let hits = old_name_hits(&repo_root());
    assert!(
        hits.is_empty(),
        "the old name outside history and the upgrade from 0.8 (an old name Telchar reports belongs in legacy.rs):\n{}",
        hits.join("\n")
    );
}

#[test]
fn the_old_name_check_finds_it_in_any_case_and_honours_its_exceptions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let o = old_name();
    let m = old_name_marker();
    let upper = o.to_uppercase();
    let files: &[(&str, String)] = &[
        ("a.rs", format!("let x = \"{upper}_DB\";\n")),
        ("b.md", format!("Code{}\n", &o[4..])),
        // The marker counts only in the files that may carry it.
        ("c.rs", format!("// {o} // {m}\n")),
        ("install.sh", format!("rm {o}  # {m}\nrm {o}\n")),
        ("g.rs", format!("// {m}\n")),
        (
            "d.md",
            format!("relay `relay-us.{o}.skepticdogsoftware.com`\n"),
        ),
        (
            "e.md",
            format!("relay `relay-us.{o}.skepticdogsoftware.com` and {o} itself\n"),
        ),
        // The wire names are no longer kept (D79).
        ("h.md", format!("ALPN `{o}/pair/1`\n")),
        (
            "i.rs",
            format!("const M: &str = \"application/x-{o}-events-1\";\n"),
        ),
        // 1.0's marker for compatibility, which 1.0 removes (D104): no
        // longer an exception, on a line or as a whole file's first line.
        (
            "f.rs",
            format!(
                "//! Goes in 1.1. {}\nlet a = \"{o}\";\n",
                ["REMOVE-IN-", "1.1 (D76)"].concat()
            ),
        ),
        ("CHANGELOG.md", format!("{o}\n")),
        ("changes/x.md", format!("- {upper}_X is ignored\n")),
        ("docs/decisions/d1.md", format!("{o}\n")),
        ("crates/telchar-core/src/legacy.rs", format!("\"{o}\"\n")),
        ("crates/telchar/tests/e2e/rename.rs", format!("\"{o}\"\n")),
        (
            &*Box::leak(format!("{o}.txt").into_boxed_str()),
            "x\n".to_string(),
        ),
    ];
    for (p, t) in files {
        let p = root.join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, t).unwrap();
    }
    let hits = old_name_hits(root);
    let named: Vec<&str> = hits.iter().map(|h| h.split(':').next().unwrap()).collect();
    for hit in [
        "a.rs", "b.md", "c.rs", "g.rs", "e.md", "h.md", "i.rs", "f.rs",
    ] {
        assert!(named.contains(&hit), "{hit}: {hits:?}");
    }
    assert!(named.contains(&format!("{o}.txt").as_str()), "{hits:?}");
    // install.sh: its marked line is allowed, its unmarked one isn't.
    assert!(
        hits.iter().any(|h| h.starts_with("install.sh:2:")),
        "{hits:?}"
    );
    assert!(
        !hits.iter().any(|h| h.starts_with("install.sh:1:")),
        "{hits:?}"
    );
    for ok in [
        "d.md",
        "CHANGELOG.md",
        "changes/x.md",
        "docs/decisions/d1.md",
        "crates/telchar-core/src/legacy.rs",
        "crates/telchar/tests/e2e/rename.rs",
    ] {
        assert!(!named.contains(&ok), "{ok}: {hits:?}");
    }
}

// ---------------------------------------------------------------------------
// install.sh and Telchar's own tmux (D92)

/// install.sh puts the release's tmux in `../libexec/telchar/tmux` beside
/// the binary (where Telchar looks for it), and installs a release from
/// before it, which has none, as before.
#[test]
fn install_sh_puts_the_releases_tmux_beside_the_binary() {
    if !have_system_tools() {
        return;
    }
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        _ => return,
    };
    for with_tmux in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let rel = dir.path().join("release");
        let name = format!("telchar-2.0.0-{target}");
        let stage = dir.path().join("stage").join(&name);
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("telchar"), "#!/bin/sh\necho 'telchar 2.0.0'\n").unwrap();
        if with_tmux {
            fs::create_dir_all(stage.join("libexec/telchar")).unwrap();
            fs::write(
                stage.join("libexec/telchar/tmux"),
                "#!/bin/sh\necho 'tmux 3.8'\n",
            )
            .unwrap();
        }
        fs::create_dir_all(&rel).unwrap();
        let ok = Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-C")
            .arg(dir.path().join("stage"))
            .arg("-czf")
            .arg(rel.join(format!("{name}.tar.gz")))
            .arg(&name)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let sum = sha256(&rel.join(format!("{name}.tar.gz")));
        fs::write(rel.join("SHA256SUMS"), format!("{sum}  {name}.tar.gz\n")).unwrap();
        let bin = dir.path().join("home/.local/bin");
        // No minisign on PATH: install.sh checks SHA256SUMS only. Only the
        // tools it needs, never the machine's Homebrew, apt or Telchar.
        let tools = telchar_test_support::install_sh_tools(&dir.path().join("tools"));
        let out = Command::new("/bin/sh")
            .arg(repo_root().join("install.sh"))
            .env_clear()
            .env("PATH", &tools)
            .env("HOME", dir.path().join("home"))
            .env("TELCHAR_VERSION", "2.0.0")
            .env("TELCHAR_BASE_URL", format!("file://{}", rel.display()))
            .env("TELCHAR_INSTALL_DIR", &bin)
            .env("TELCHAR_NO_PROMPT", "1")
            // Only PATH is looked in for another Telchar, never the
            // machine's Homebrew or /usr/local.
            .env("TELCHAR_INSTALL_PLACES", "")
            .env("TMPDIR", dir.path())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        assert!(bin.join("telchar").is_file(), "{err}");
        let tmux = dir.path().join("home/.local/libexec/telchar/tmux");
        if with_tmux {
            assert_eq!(
                fs::read_to_string(&tmux).unwrap(),
                "#!/bin/sh\necho 'tmux 3.8'\n"
            );
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&tmux).unwrap().permissions().mode() & 0o777,
                0o755
            );
            let left: Vec<_> = fs::read_dir(tmux.parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(left.len(), 1, "{left:?}");
        } else {
            assert!(!dir.path().join("home/.local/libexec").exists(), "{err}");
        }
    }
}

// ---------------------------------------------------------------------------
// install.sh and another Telchar already installed (the maintainer,
// 2026-12-09: "detect a duplicate installation and ask the user to upgrade
// the existing installation instead, or remove it first")

mod install_twice {
    use super::*;

    /// This machine's release target, if releases are built for it.
    fn target() -> Option<&'static str> {
        Some(match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "aarch64-apple-darwin",
            ("macos", "x86_64") => "x86_64-apple-darwin",
            ("linux", "x86_64") => "x86_64-unknown-linux-musl",
            ("linux", "aarch64") => "aarch64-unknown-linux-musl",
            _ => return None,
        })
    }

    /// A temp world: a release of 2.0.0 to install from (`file://`), a
    /// home, an install dir, a folder of the test's stand-ins put first on
    /// PATH, and last a folder of links to only the system tools install.sh
    /// needs, with failing `brew` and `dpkg`. Nothing outside the world is
    /// looked in: no system folder is on PATH, `TELCHAR_INSTALL_PLACES`
    /// names only the world's own `places`, and HOME is the world's.
    struct World {
        dir: tempfile::TempDir,
    }

    impl World {
        fn new() -> Option<World> {
            if !have_system_tools() {
                return None;
            }
            let target = target()?;
            let dir = tempfile::tempdir().unwrap();
            let w = World { dir };
            let name = format!("telchar-2.0.0-{target}");
            let stage = w.root().join("stage").join(&name);
            fs::create_dir_all(&stage).unwrap();
            fs::write(stage.join("telchar"), "#!/bin/sh\necho 'telchar 2.0.0'\n").unwrap();
            let rel = w.root().join("release");
            fs::create_dir_all(&rel).unwrap();
            let ok = Command::new("/usr/bin/tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-C")
                .arg(w.root().join("stage"))
                .arg("-czf")
                .arg(rel.join(format!("{name}.tar.gz")))
                .arg(&name)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            let sum = sha256(&rel.join(format!("{name}.tar.gz")));
            fs::write(rel.join("SHA256SUMS"), format!("{sum}  {name}.tar.gz\n")).unwrap();
            fs::create_dir_all(w.stubs()).unwrap();
            fs::create_dir_all(w.root().join("home")).unwrap();
            telchar_test_support::install_sh_tools(&w.root().join("tools"));
            Some(w)
        }

        fn root(&self) -> PathBuf {
            self.dir.path().canonicalize().unwrap()
        }

        fn home(&self) -> PathBuf {
            self.root().join("home")
        }

        fn bin(&self) -> PathBuf {
            self.home().join(".local/bin")
        }

        fn stubs(&self) -> PathBuf {
            self.root().join("stubs")
        }

        /// A `telchar` at `rel` (under the world), printing `version`.
        fn copy(&self, rel: &str, version: &str) -> PathBuf {
            let p = self.root().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            telchar_test_support::write_executable(
                &p,
                format!("#!/bin/sh\necho 'telchar {version}'\n"),
            );
            p
        }

        fn stub(&self, name: &str, body: &str) {
            telchar_test_support::write_executable(self.stubs().join(name), body);
        }

        /// install.sh with `path` folders (under the world) on PATH, after
        /// the stand-ins and before the linked system tools.
        fn command(&self, path: &[&str], env: &[(&str, &str)]) -> Command {
            let mut dirs = vec![self.stubs().display().to_string()];
            dirs.extend(
                path.iter()
                    .map(|d| self.root().join(d).display().to_string()),
            );
            dirs.push(self.root().join("tools").display().to_string());
            let mut c = Command::new("/bin/sh");
            c.arg(repo_root().join("install.sh"))
                .env_clear()
                .env("PATH", dirs.join(":"))
                .env("HOME", self.home())
                .env("TELCHAR_VERSION", "2.0.0")
                .env(
                    "TELCHAR_BASE_URL",
                    format!("file://{}", self.root().join("release").display()),
                )
                .env("TELCHAR_INSTALL_DIR", self.bin())
                .env("TELCHAR_NO_PROMPT", "1")
                .env(
                    "TELCHAR_INSTALL_PLACES",
                    self.root().join("places").display().to_string(),
                )
                .env("TMPDIR", self.root())
                .envs(env.iter().copied());
            c
        }

        /// Run install.sh with no terminal: whether it succeeded, and its
        /// stderr.
        fn run(&self, path: &[&str], env: &[(&str, &str)]) -> (bool, String) {
            let out = self.command(path, env).output().unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        }

        fn installed(&self) -> bool {
            self.bin().join("telchar").is_file()
        }
    }

    /// Stopped without a terminal: nothing installed, no failure banner,
    /// and how to go on said.
    fn stopped(w: &World, ok: bool, err: &str) {
        assert!(!ok, "{err}");
        assert!(!w.installed(), "{err}");
        assert!(err.contains("nothing installed"), "{err}");
        assert!(err.contains("TELCHAR_INSTALL_ANYWAY=1"), "{err}");
        assert!(!err.contains("forge failed"), "no failure banner: {err}");
    }

    #[test]
    fn no_other_copy_installs_as_before() {
        let Some(w) = World::new() else { return };
        let (ok, err) = w.run(&[], &[]);
        assert!(ok, "{err}");
        assert!(w.installed());
        assert!(!err.contains("already installed"), "{err}");
        assert!(!err.contains("Install another copy"), "{err}");
        assert!(err.contains("installed telchar 2.0.0"), "{err}");
    }

    /// Homebrew's copy: its prefix's link into the Cellar, found through
    /// `brew --prefix` even off PATH.
    #[test]
    fn a_homebrew_copy_is_named_with_brews_commands() {
        let Some(w) = World::new() else { return };
        let cellar = w.copy("brew/Cellar/telchar/1.0.0/bin/telchar", "1.0.0");
        fs::create_dir_all(w.root().join("brew/bin")).unwrap();
        std::os::unix::fs::symlink(&cellar, w.root().join("brew/bin/telchar")).unwrap();
        w.stub(
            "brew",
            &format!(
                "#!/bin/sh\n[ \"$1\" = --prefix ] && echo '{}' && exit 0\nexit 1\n",
                w.root().join("brew").display()
            ),
        );
        let (ok, err) = w.run(&[], &[]);
        stopped(&w, ok, &err);
        let shown = w.root().join("brew/bin/telchar");
        assert!(
            err.contains(&format!(
                "already installed at {} (Homebrew)",
                shown.display()
            )),
            "{err}"
        );
        assert!(
            err.contains("To upgrade that copy instead: brew upgrade reka18/tap/telchar"),
            "{err}"
        );
        assert!(
            err.contains("To remove it first:           brew uninstall reka18/tap/telchar"),
            "{err}"
        );
    }

    #[test]
    fn an_apt_copy_is_named_with_apts_commands() {
        let Some(w) = World::new() else { return };
        let usr = w.copy("places/telchar", "1.0.0");
        // dpkg says the telchar package owns that file, and nothing else.
        w.stub(
            "dpkg",
            &format!(
                "#!/bin/sh\n[ \"$1\" = -S ] && [ \"$2\" = '{0}' ] && echo 'telchar: {0}' && exit 0\necho \"dpkg-query: no path found matching pattern $2\" >&2\nexit 1\n",
                usr.display()
            ),
        );
        let (ok, err) = w.run(&[], &[]);
        stopped(&w, ok, &err);
        assert!(err.contains(&format!("{} (apt)", usr.display())), "{err}");
        assert!(
            err.contains("sudo apt update && sudo apt install --only-upgrade telchar"),
            "{err}"
        );
        assert!(err.contains("sudo apt remove telchar"), "{err}");
    }

    #[test]
    fn a_cargo_copy_is_named_with_cargos_commands() {
        let Some(w) = World::new() else { return };
        w.copy("home/.cargo/bin/telchar", "1.0.0");
        let (ok, err) = w.run(&[], &[]);
        stopped(&w, ok, &err);
        assert!(err.contains("(cargo install)"), "{err}");
        assert!(
            err.contains(
                "cargo install --locked --git https://github.com/reka18/telchar-code telchar"
            ),
            "{err}"
        );
        assert!(err.contains("cargo uninstall telchar"), "{err}");
    }

    /// A copy an earlier run of install.sh put elsewhere (its tmux beside
    /// it), and one of unknown origin: both upgraded by running install.sh
    /// into their own folder, or removed with rm.
    #[test]
    fn an_earlier_install_or_an_unknown_copy_is_named_with_install_sh() {
        let Some(w) = World::new() else { return };
        let old = w.copy("opt/it's here/bin/telchar", "1.0.0");
        w.copy("opt/it's here/libexec/telchar/tmux", "3.5");
        let hand = w.copy("hand/telchar", "0.9.0");
        let (ok, err) = w.run(&["opt/it's here/bin", "hand"], &[]);
        stopped(&w, ok, &err);
        let old_dir = old.parent().unwrap().display().to_string();
        let quoted = format!("'{}'", old_dir.replace('\'', r"'\''"));
        assert!(err.contains("(an earlier run of this script)"), "{err}");
        assert!(
            err.contains(&format!(
                "curl -fsSL https://raw.githubusercontent.com/reka18/telchar-code/main/install.sh | TELCHAR_INSTALL_DIR={quoted} sh"
            )),
            "{err}"
        );
        assert!(
            err.contains(&format!(
                "rm '{}'",
                old.display().to_string().replace('\'', r"'\''")
            )),
            "{err}"
        );
        assert!(
            err.contains(&format!("{} (installed by hand", hand.display())),
            "{err}"
        );
        assert!(err.contains(&format!("rm {}", hand.display())), "{err}");
    }

    #[test]
    fn the_env_override_installs_another_copy() {
        let Some(w) = World::new() else { return };
        w.copy("hand/telchar", "0.9.0");
        let (ok, err) = w.run(&["hand"], &[("TELCHAR_INSTALL_ANYWAY", "1")]);
        assert!(ok, "{err}");
        assert!(w.installed(), "{err}");
        assert!(err.contains("already installed at"), "{err}");
        assert!(
            err.contains("TELCHAR_INSTALL_ANYWAY=1: installing another copy"),
            "{err}"
        );
        // Anything but 1 is no override.
        let w = World::new().unwrap();
        w.copy("hand/telchar", "0.9.0");
        let (ok, err) = w.run(&["hand"], &[("TELCHAR_INSTALL_ANYWAY", "yes")]);
        stopped(&w, ok, &err);
    }

    /// A copy in the install dir, or a link elsewhere to it, is the one
    /// being upgraded: no question, even with no terminal.
    #[test]
    fn the_same_dir_upgrades_in_place_without_a_question() {
        let Some(w) = World::new() else { return };
        let mine = w.copy("home/.local/bin/telchar", "1.0.0");
        fs::create_dir_all(w.root().join("links")).unwrap();
        std::os::unix::fs::symlink(&mine, w.root().join("links/telchar")).unwrap();
        let (ok, err) = w.run(&["links", "home/.local/bin"], &[]);
        assert!(ok, "{err}");
        assert_eq!(
            fs::read_to_string(w.bin().join("telchar")).unwrap(),
            "#!/bin/sh\necho 'telchar 2.0.0'\n"
        );
        assert!(err.contains("upgrading the Telchar already in"), "{err}");
        assert!(!err.contains("already installed at"), "{err}");
    }

    /// An upgrade of the copy in the install dir goes on even with another
    /// copy elsewhere and no terminal: the other is only noted, with how
    /// to upgrade or remove it.
    #[test]
    fn an_upgrade_in_place_notes_other_copies_and_goes_on() {
        let Some(w) = World::new() else { return };
        w.copy("home/.local/bin/telchar", "1.0.0");
        let hand = w.copy("hand/telchar", "0.9.0");
        let (ok, err) = w.run(&["hand"], &[]);
        assert!(ok, "{err}");
        assert_eq!(
            fs::read_to_string(w.bin().join("telchar")).unwrap(),
            "#!/bin/sh\necho 'telchar 2.0.0'\n"
        );
        assert!(err.contains("upgrading the Telchar already in"), "{err}");
        assert!(err.contains("installed elsewhere too"), "{err}");
        assert!(
            err.contains(&format!("already installed at {}", hand.display())),
            "{err}"
        );
        assert!(!err.contains("nothing installed"), "{err}");
        assert!(!err.contains("Install another copy"), "{err}");
    }

    /// A copy in a folder you can't write to: installing into it, or
    /// removing it, takes sudo.
    #[test]
    fn a_copy_in_a_folder_you_cant_write_is_named_with_sudo() {
        let Some(w) = World::new() else { return };
        let locked = w.copy("locked/telchar", "0.9.0");
        let dir = locked.parent().unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        // As root every folder is writable: nothing to check.
        let writable = fs::write(dir.join("probe"), "").is_ok();
        let (ok, err) = w.run(&["locked"], &[]);
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        stopped(&w, ok, &err);
        if !writable {
            assert!(
                err.contains(&format!("| sudo TELCHAR_INSTALL_DIR={} sh", dir.display())),
                "{err}"
            );
            assert!(
                err.contains(&format!("sudo rm {}", locked.display())),
                "{err}"
            );
        }
    }

    /// At a terminal (`script(1)` gives it one), it asks, and only a yes
    /// installs; the default, Enter, is no.
    #[test]
    fn at_a_terminal_it_asks_and_no_is_the_default() {
        if !Path::new("/usr/bin/script").exists() {
            return;
        }
        for (answer, installs) in [("n\n", false), ("\n", false), ("y\n", true)] {
            let Some(w) = World::new() else { return };
            w.copy("hand/telchar", "0.9.0");
            let c = w.command(&["hand"], &[]);
            // script(1) runs the same command with the same environment,
            // on a terminal of its own.
            let inner = format!(
                "exec /bin/sh '{}'",
                repo_root().join("install.sh").display()
            );
            let args: Vec<String> = if cfg!(target_os = "macos") {
                ["-q", "/dev/null", "/bin/sh", "-c", &inner]
                    .iter()
                    .map(|s| s.to_string())
                    .collect()
            } else {
                ["-qfec", &inner, "/dev/null"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect()
            };
            let mut s = Command::new("/usr/bin/script");
            s.args(&args).env_clear();
            for (k, v) in c.get_envs() {
                if let Some(v) = v {
                    s.env(k, v);
                }
            }
            let mut child = s
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            // Its output, read as it comes, so the answer is typed once the
            // question is up.
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let reader = {
                use std::io::Read;
                let seen = seen.clone();
                let mut out = child.stdout.take().unwrap();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = out.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        seen.lock().unwrap().extend_from_slice(&buf[..n]);
                    }
                })
            };
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !String::from_utf8_lossy(&seen.lock().unwrap()).contains("[y/N]") {
                assert!(
                    std::time::Instant::now() < until,
                    "never asked: {}",
                    String::from_utf8_lossy(&seen.lock().unwrap())
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // Kept open until the script ends: macOS script(1) types an
            // end of file into the terminal when its input closes, which
            // can reach the question before the answer does.
            let mut stdin = child.stdin.take().unwrap();
            {
                use std::io::Write;
                stdin.write_all(answer.as_bytes()).unwrap();
                stdin.flush().unwrap();
            }
            child.wait().unwrap();
            drop(stdin);
            reader.join().unwrap();
            let shown = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
            assert!(
                shown.contains("Install another copy anyway, to"),
                "{answer:?}: {shown}"
            );
            assert!(shown.contains("[y/N]"), "{shown}");
            assert_eq!(w.installed(), installs, "{answer:?}: {shown}");
            if !installs {
                assert!(shown.contains("nothing installed"), "{shown}");
                assert!(!shown.contains("forge failed"), "{shown}");
            }
        }
    }
}

/// release.sh's smoke tests expect `telchar --version` to print exactly
/// what a release binary prints. Since D85 that has the build id after the
/// version, so the script exports the commit it builds as
/// `TELCHAR_BUILD_ID` before building and expects `telchar VERSION (ID)`.
/// The 1.0.0 dry run stopped on the bare `telchar VERSION` it used to
/// expect.
#[test]
fn release_smoke_tests_expect_the_version_line_a_release_binary_prints() {
    let root = repo_root();
    let script = fs::read_to_string(root.join("scripts/release.sh")).unwrap();
    let id_at = script
        .find(r#"build_id=$(git rev-parse --short=12 HEAD)"#)
        .expect("release.sh takes the build id from the commit");
    let export_at = script
        .find("export TELCHAR_BUILD_ID")
        .expect("release.sh exports TELCHAR_BUILD_ID");
    let build_at = script
        .find("cargo build --release --locked -p telchar")
        .expect("release.sh builds telchar");
    assert!(
        id_at < export_at && export_at < build_at,
        "the build id is set before the builds"
    );
    assert!(
        script.contains(r#"expect="telchar ${version} (${build_id})""#),
        "the smoke tests expect the version and build id"
    );

    // The real binary, built from this checkout, prints that line.
    let Ok(head) = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(&root)
        .output()
    else {
        return;
    };
    if !head.status.success() || std::env::var_os("TELCHAR_BUILD_ID").is_some() {
        return;
    }
    let id = String::from_utf8(head.stdout).unwrap().trim().to_string();
    let out = Command::new(env!("CARGO_BIN_EXE_telchar"))
        .arg("--version")
        .output()
        .unwrap();
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        first,
        format!("telchar {} ({id})", env!("CARGO_PKG_VERSION"))
    );
}
