//! Pattern redaction (`export::redact_patterns`, D40 decision 2): each
//! secret shape, its near misses, known credentials first, raw JSON's
//! secret-named fields and opaque fields, and the regression that the
//! existing `/export` and `session export` output changes only by
//! redaction. Secret-shaped test values are built at run time, so no
//! literal looks like a real key.

use serde_json::json;
use telchar_ai::{Media, Message, Part, Role, Source};
use telchar_core::export::{self, Redactions, Transcript, SECRET};
use telchar_core::store::{Entry, Export, Info, Record};

fn red(text: &str) -> (String, Redactions) {
    let mut c = Redactions::default();
    (export::redact_patterns(text, &mut c), c)
}

fn k(prefix: &str, body: &str) -> String {
    format!("{prefix}{body}")
}

#[test]
fn each_key_prefix_is_redacted() {
    let cases = [
        k("sk-", "proj0a1b2c3d4e5f6g7h8i9j0"),
        k("sk-ant-", "api03-0a1b2c3d4e5f6g7h8i9j"),
        k("ghp_", &"a1".repeat(18)),
        k("gho_", &"b2".repeat(18)),
        k("ghs_", &"c3".repeat(18)),
        k("github_pat_", &"d4E".repeat(15)),
        k("glpat-", "0a1b2c3d4e5f6g7h8i9j"),
        k("xoxb-", "1234567890-abcdef"),
        k("AKIA", "ABCDEFGH23456789"),
        k("ASIA", "ZYXWVUTS98765432"),
        k("AIza", &"Sy0".repeat(12)[..35]),
    ];
    for key in &cases {
        let (out, c) = red(&format!("the key is {key}, keep it safe"));
        assert_eq!(out, format!("the key is {SECRET}, keep it safe"), "{key}");
        assert_eq!(c.key, 1, "{key}");
    }
}

#[test]
fn near_misses_of_key_prefixes_stay() {
    for text in [
        "a risk-assessment-for-the-whole-quarter document",
        "use sk-learn-and-numpy-for-the-model-training",
        "sk-short1",
        "ghp_tooshort1",
        "AKIAabcdefgh12345678 is lower case",
        "XAKIAABCDEFGH23456789 is inside a word",
        "AKIAABCDEFGH234567890 runs on",
        "the task-0123456789012345678901 id",
    ] {
        let (out, c) = red(text);
        assert_eq!(out, text);
        assert_eq!(c.total(), 0, "{text}");
    }
}

#[test]
fn authorization_values_are_redacted() {
    let tok = k("tok", "0123456789abcdef");
    for (text, want) in [
        (
            format!("Authorization: Bearer {tok}"),
            format!("Authorization: Bearer {SECRET}"),
        ),
        (
            format!("-H 'authorization: basic {tok}=='"),
            format!("-H 'authorization: basic {SECRET}'"),
        ),
        (
            format!("{{\"Authorization\": \"Bearer {tok}\"}}"),
            format!("{{\"Authorization\": \"Bearer {SECRET}\"}}"),
        ),
    ] {
        let (out, c) = red(&text);
        assert_eq!(out, want);
        assert_eq!(c.authorization, 1);
    }
    // A variable, or a word, is no secret.
    for text in [
        "Authorization: Bearer $TOKEN",
        "Authorization: Bearer short",
        "the authorization step",
    ] {
        assert_eq!(red(text).0, text);
    }
}

#[test]
fn jwts_are_redacted() {
    let jwt = format!(
        "{}.{}.{}",
        k("eyJ", "hbGciOiJIUzI1NiJ9"),
        k("eyJ", "zdWIiOiIxIn0"),
        "c2lnbmF0dXJl"
    );
    let (out, c) = red(&format!("cookie={jwt};"));
    assert!(!out.contains("eyJ"), "{out}");
    assert_eq!(c.total(), 1);
    assert_eq!(
        red("eyJ alone, or eyJabc.def").0,
        "eyJ alone, or eyJabc.def"
    );
}

#[test]
fn private_keys_are_redacted_whole() {
    let begin = format!("-----BEGIN {}PRIVATE KEY-----", "OPENSSH ");
    let end = format!("-----END {}PRIVATE KEY-----", "OPENSSH ");
    let text = format!(
        "before\n{begin}\nb3BlbnNzaC1rZXktdjEAAAAA\nAAAABG5vbmUAAAAEbm9uZQ==\n{end}\nafter"
    );
    let (out, c) = red(&text);
    assert_eq!(out, format!("before\n{SECRET}\nafter"));
    assert_eq!(c.private_key, 1);
    // Cut short (no END line): the key's lines go, the next line stays.
    let text = format!("x {begin}\nb3BlbnNzaC1rZXktdjEAAAAA\nAAAA\nNext: a sentence.");
    assert_eq!(red(&text).0, format!("x {SECRET}\nNext: a sentence."));
    // PGP's block form.
    let pgp =
        "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nlQOYBF\n-----END PGP PRIVATE KEY BLOCK-----";
    assert_eq!(red(pgp).0, SECRET);
    // A public key or a certificate is no secret.
    for text in [
        "-----BEGIN PUBLIC KEY-----\nMFkw\n-----END PUBLIC KEY-----",
        "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----",
        "-----BEGIN ",
    ] {
        assert_eq!(red(text).0, text);
    }
}

#[test]
fn secret_named_values_are_redacted() {
    let cases = [
        (
            "DB_PASSWORD=hunter2hunter2",
            format!("DB_PASSWORD={SECRET}"),
        ),
        (
            "export API_KEY=abc123def456\n",
            format!("export API_KEY={SECRET}\n"),
        ),
        (
            "https://h/cb?code=1&access_token=a1b2c3d4&x=y",
            format!("https://h/cb?code=1&access_token={SECRET}&x=y"),
        ),
        (
            r#"{"client_secret": "s3cr3t-v4lue", "name": "app"}"#,
            format!(r#"{{"client_secret": "{SECRET}", "name": "app"}}"#),
        ),
        (r#""password":"p\"w""#, format!(r#""password":"{SECRET}""#)),
    ];
    for (text, want) in cases {
        let (out, c) = red(text);
        assert_eq!(out, want, "{text}");
        assert_eq!(c.assignment, 1, "{text}");
    }
}

#[test]
fn placeholders_and_code_are_not_secrets() {
    // A `.env.example`, references, code and counts.
    for text in [
        "API_KEY=\nDB_PASSWORD=\n",
        "API_KEY=your-api-key-here",
        "API_KEY=<your key>",
        "TOKEN=${GITHUB_TOKEN}",
        "TOKEN=$GITHUB_TOKEN",
        "SECRET=changeme",
        "PASSWORD=xxxxxxxx",
        "PASSWORD=********",
        "token = getToken()",
        "token=parse(x)",
        "MAX_TOKEN=4096",
        "max_tokens=100",
        r#"{"max_tokens": 100, "tokenizer": "bpe", "password": ""}"#,
        r#"{"api_key": "${KEY}"}"#,
        "the password is in the vault",
    ] {
        let (out, c) = red(text);
        assert_eq!(out, text);
        assert_eq!(c.total(), 0, "{text}");
    }
}

#[test]
fn known_credentials_go_first_and_count_apart() {
    let known = vec!["my-configured-key-123".to_string()];
    let mut c = Redactions::default();
    let out = export::redact(
        "a my-configured-key-123 b password=other-secret-9",
        &known,
        &mut c,
    );
    assert_eq!(out, format!("a [redacted:credential] b password={SECRET}"));
    assert_eq!((c.credential, c.assignment), (1, 1));
    assert_eq!(c.describe(), "1 credential, 1 password or secret value");
    assert_eq!(Redactions::default().describe(), "none");
}

#[test]
fn unicode_and_huge_text_redact_in_bounded_time() {
    let key = k("sk-", "0a1b2c3d4e5f6g7h8i9j0k");
    let text = format!("é漢🦀 {key} 🦀");
    assert_eq!(red(&text).0, format!("é漢🦀 {SECRET} 🦀"));
    // Many unterminated BEGIN lines and long runs: linear, not quadratic.
    let begin = format!("-----BEGIN {}PRIVATE KEY-----", "RSA ");
    let mut big = String::new();
    for _ in 0..20_000 {
        big.push_str(&begin);
        big.push_str("\nnot a key line!\n");
    }
    big.push_str(&"password".repeat(100_000));
    let t = std::time::Instant::now();
    let (_, c) = red(&big);
    assert_eq!(c.private_key, 20_000);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        t.elapsed()
    );
}

fn rich_with(secret: &str) -> Export {
    let entry = |seq, record| Entry {
        seq,
        created: 0,
        record,
    };
    Export {
        info: Info {
            id: "ses_r".into(),
            directory: "/p".into(),
            title: Some(format!("about {secret}")),
            agent: "build".into(),
            model: "fake/m".into(),
            parent_id: None,
            created: 0,
            updated: 0,
            usage: Default::default(),
        },
        entries: vec![
            entry(
                1,
                Record::Message {
                    message: Message::user(format!("use {secret} please")),
                },
            ),
            entry(
                2,
                Record::Message {
                    message: Message {
                        role: Role::Assistant,
                        parts: vec![
                            Part::text(format!("ok {secret}")),
                            Part::tool_call(
                                "c1",
                                "bash",
                                json!({"command": format!("curl -H 'Authorization: Bearer {secret}'"), "password": "hunter2-real"}),
                            ),
                        ],
                    },
                },
            ),
            entry(
                3,
                Record::Message {
                    message: Message {
                        role: Role::User,
                        parts: vec![
                            Part::ToolResult {
                                id: "c1".into(),
                                name: "bash".into(),
                                content: format!("echo {secret}"),
                                is_error: false,
                                media: vec![],
                            },
                            // Base64 that happens to hold a key shape stays:
                            // media bytes are never text.
                            Part::Media(Media {
                                mime: "image/png".into(),
                                source: Source::Base64(format!("iVBOR{secret}")),
                                filename: None,
                                meta: Default::default(),
                            }),
                        ],
                    },
                },
            ),
        ],
    }
}

/// Regression: turning the detector on changes `/export`'s Markdown and
/// `session export`'s JSON only where it redacts. An export of a session
/// with a secret equals the export of the same session with the marker
/// already in place of the secret (outside media bytes).
#[test]
fn existing_exports_change_only_by_redaction() {
    let key = k("sk-", "proj0a1b2c3d4e5f6g7h8i9j0");
    let with = rich_with(&key);
    let mut marked = rich_with(SECRET);
    // The JSON-named secret is a field's value, the bearer token a header's.
    let md = |e: &Export| {
        export::markdown(
            e,
            Transcript {
                thinking: true,
                tools: true,
            },
            &[],
        )
    };
    let a = md(&with);
    assert!(!a.contains(&key), "{a}");
    assert!(!a.contains("hunter2-real"), "{a}");
    // The password field is redacted in both; nothing else differs.
    assert_eq!(a, md(&marked));
    let (raw, counts) = export::raw_json_counted(&with, &[]);
    let s = raw.to_string();
    assert!(!s.contains(&format!("use {key}")), "{s}");
    assert!(
        s.contains(&format!("iVBOR{key}")),
        "media bytes are left alone"
    );
    assert!(counts.total() >= 5, "{counts:?}");
    // With the media the same in both, the rest is the marked session.
    if let Record::Message { message } = &mut marked.entries[2].record {
        if let Part::Media(m) = &mut message.parts[1] {
            m.source = Source::Base64(format!("iVBOR{key}"));
        }
    }
    assert_eq!(raw, export::raw_json(&marked, &[]));
    // And it still imports.
    serde_json::from_value::<Export>(raw).unwrap();
    // Sanitized JSON is unchanged: it holds no content to redact.
    assert_eq!(
        export::sanitized(&with)["entries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

/// #532: credentials written into commands: a URL's password, an API key
/// header's value, curl's `-u user:password` and a `--password`-style
/// flag's value. The user name and the rest of the command stay.
#[test]
fn credentials_in_commands_are_redacted() {
    let pw = k("Pw", "9x7Qz2Lm4");
    let key = k("kq", "81Zr5tYw3Vn");
    let cases = [
        (
            format!("git clone https://deploy:{pw}@git.example.invalid/r.git"),
            format!("git clone https://deploy:{SECRET}@git.example.invalid/r.git"),
        ),
        (
            format!("curl -H 'x-api-key: {key}' https://api.example.invalid"),
            format!("curl -H 'x-api-key: {SECRET}' https://api.example.invalid"),
        ),
        (
            format!("curl -H \"Api-Key: {key}\" -d @f"),
            format!("curl -H \"Api-Key: {SECRET}\" -d @f"),
        ),
        (
            format!("curl -s -u admin:{pw} https://h.example.invalid"),
            format!("curl -s -u admin:{SECRET} https://h.example.invalid"),
        ),
        (
            format!("/usr/bin/curl --user=admin:{pw} x"),
            format!("/usr/bin/curl --user=admin:{SECRET} x"),
        ),
        (
            format!("tool login --password {pw} --user me"),
            format!("tool login --password {SECRET} --user me"),
        ),
        (
            format!("gh auth --api-token='{key}' status"),
            format!("gh auth --api-token='{SECRET}' status"),
        ),
        (
            format!("psql postgres://app:{pw}@db.example.invalid/x"),
            format!("psql postgres://app:{SECRET}@db.example.invalid/x"),
        ),
    ];
    for (input, want) in &cases {
        let (out, c) = red(input);
        assert_eq!(&out, want, "{input}");
        assert_eq!(c.assignment, 1, "{input}");
    }
}

/// #532: ordinary commands are left alone: `-u` outside curl, a user and
/// group, flags naming a file, references, placeholders, URLs without a
/// password, scp-style and ssh URLs.
#[test]
fn ordinary_commands_keep_their_words() {
    for text in [
        "git push -u origin main",
        "sort -u names.txt",
        "docker run -u app:staff image",
        "docker run -u 1000:1000 image",
        "curl https://example.invalid/a:b@c",
        "git clone https://github.com/o/r.git",
        "git clone git@github.com:o/r.git",
        "git clone ssh://git@host.example.invalid/r.git",
        "curl -u \"$USER:$PASS\" https://h.example.invalid",
        "curl https://user:$TOKEN@h.example.invalid",
        "tool --token-file ./t --password-stdin",
        "tool --password $PASSWORD",
        "tool --password --verbose",
        "tool --token <your-token>",
        "curl -H 'x-api-key: short' x",
        "curl -H 'x-api-key: $API_KEY' x",
        "echo 'token: none today'",
        "cargo test -- --test-threads 4",
    ] {
        let (out, c) = red(text);
        assert_eq!(out, text);
        assert_eq!(c.assignment, 0, "{text}");
    }
}
