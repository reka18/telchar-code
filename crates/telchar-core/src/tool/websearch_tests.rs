//! Tests for `websearch` (D86): the parsers against saved pages, the
//! fallback order against local servers (never the network), the
//! provider-search plan, the config and the saved `/web-search` choice.

use super::backends::{self, *};
use super::*;
use crate::tool::testing::Env;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telchar_ai::{Options, Protocol};

const DDG_HTML: &str = include_str!("websearch_fixtures/ddg_html.html");
const DDG_LITE: &str = include_str!("websearch_fixtures/ddg_lite.html");
const DDG_ANOMALY: &str = include_str!("websearch_fixtures/ddg_anomaly.html");
const WIKIPEDIA: &str = include_str!("websearch_fixtures/wikipedia.json");

const DDG_NO_RESULTS: &str = r#"<!DOCTYPE html><html><body>
<form id="search_form" name="x" action="/html/" method="post"><input name="q" value="zzq"></form>
<div class="serp__results"><div id="links" class="results">
<div class="no-results">No results.</div>
</div></div></body></html>"#;

fn hits(p: Page) -> Vec<Hit> {
    match p {
        Page::Hits(h) => h,
        other => panic!("expected results, got {other:?}"),
    }
}

// --- Parsers ---------------------------------------------------------------

#[test]
fn ddg_html_page_gives_real_addresses_titles_and_snippets() {
    let h = hits(backends::parse_ddg_html(DDG_HTML));
    assert!(h.len() >= 8, "{}", h.len());
    assert_eq!(h[0].url, "https://rust-lang.org/");
    assert_eq!(h[0].title.as_deref(), Some("Rust Programming Language"));
    assert_eq!(
        h[1].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    // Every address is decoded from DuckDuckGo's redirect, and none is
    // DuckDuckGo's own.
    for x in &h {
        assert!(x.url.starts_with("http"), "{x:?}");
        assert!(!x.url.contains("duckduckgo.com"), "{x:?}");
        assert!(!x.url.contains("uddg="), "{x:?}");
        assert!(x.title.as_deref().is_some_and(|t| !t.is_empty()), "{x:?}");
    }
    assert!(h.iter().filter(|x| x.content.is_some()).count() >= h.len() - 1);
    let snippet = h[0].content.as_deref().unwrap();
    assert!(
        !snippet.contains('<') && !snippet.contains("&amp;"),
        "{snippet}"
    );
}

#[test]
fn ddg_lite_page_parses_the_same_results() {
    let h = hits(backends::parse_ddg_lite(DDG_LITE));
    assert!(h.len() >= 8, "{}", h.len());
    assert_eq!(h[0].url, "https://rust-lang.org/");
    assert_eq!(h[0].title.as_deref(), Some("Rust Programming Language"));
    assert!(h[0].content.as_deref().is_some_and(|c| !c.is_empty()));
    // The HTML parser does not read the Lite page's classes, nor the
    // other way round.
    assert_eq!(backends::parse_ddg_html(DDG_LITE), Page::Unrecognized);
    assert_eq!(backends::parse_ddg_lite(DDG_HTML), Page::Unrecognized);
}

#[test]
fn ddg_captcha_no_results_and_malformed_pages_are_told_apart() {
    assert_eq!(backends::parse_ddg_html(DDG_ANOMALY), Page::Blocked);
    assert_eq!(backends::parse_ddg_lite(DDG_ANOMALY), Page::Blocked);
    assert_eq!(backends::parse_ddg_html(DDG_NO_RESULTS), Page::NoResults);
    for bad in [
        "",
        "<html><body><p>Service unavailable</p></body></html>",
        "<a class=\"result__a\" href=\"javascript:alert(1)\">x</a>",
        "<<<<>>>> <a class=result__a href=",
        &DDG_HTML[..DDG_HTML.len() / 7],
    ] {
        let p = backends::parse_ddg_html(bad);
        assert!(
            matches!(p, Page::Unrecognized | Page::Hits(_)),
            "{bad:?}: {p:?}"
        );
        if let Page::Hits(h) = p {
            assert!(h.iter().all(|x| x.url.starts_with("http")));
        }
    }
}

#[test]
fn ddg_links_decode_and_ads_are_dropped() {
    let d = backends::decode_ddg_link;
    assert_eq!(
        d("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1&rut=x").as_deref(),
        Some("https://example.com/a?b=1")
    );
    assert_eq!(
        d("/l/?uddg=https%3A%2F%2Fexample.org%2F").as_deref(),
        Some("https://example.org/")
    );
    assert_eq!(
        d("https://example.net/x").as_deref(),
        Some("https://example.net/x")
    );
    for dropped in [
        "//duckduckgo.com/y.js?ad_domain=x&u3=https%3A%2F%2Fad.example",
        "//duckduckgo.com/l/?uddg=javascript%3Aalert(1)",
        "//duckduckgo.com/l/?uddg=https%3A%2F%2Fduckduckgo.com%2Fy.js",
        "//duckduckgo.com/l/?rut=nothing",
        "/settings",
        "mailto:a@example.com",
        "",
    ] {
        assert_eq!(d(dropped), None, "{dropped}");
    }
}

#[test]
fn wikipedia_results_become_article_links() {
    let v: Value = serde_json::from_str(WIKIPEDIA).unwrap();
    let h = backends::parse_wikipedia(&v).unwrap();
    assert_eq!(h.len(), 3);
    assert_eq!(
        h[0].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    assert_eq!(h[0].title.as_deref(), Some("Rust (programming language)"));
    let c = h[0].content.as_deref().unwrap();
    assert!(
        c.starts_with("Rust is") && !c.contains("searchmatch"),
        "{c}"
    );
    assert_eq!(
        backends::wikipedia_url("C++ & Rust? 100%"),
        "https://en.wikipedia.org/wiki/C%2B%2B_%26_Rust%3F_100%25"
    );
    assert_eq!(
        backends::wikipedia_url("Café"),
        "https://en.wikipedia.org/wiki/Caf%C3%A9"
    );
    assert!(backends::parse_wikipedia(&json!({"query": {"search": []}}))
        .unwrap()
        .is_empty());
    assert!(backends::parse_wikipedia(&json!({"error": {"info": "bad"}})).is_err());
    assert!(backends::parse_wikipedia(&json!({"nope": 1})).is_err());
    assert!(
        backends::parse_wikipedia(&json!({"query": {"search": [{"title": ""}, {"x": 1}]}}))
            .unwrap()
            .is_empty()
    );
}

const EXA_TEXT: &str = "Title: Effect docs\nURL: https://effect.website/docs\nPublished: 2026-07-01T00:00:00.000Z\nAuthor: N/A\nHighlights:\nLayers compose services.\nSecond line.\n\n---\n\nTitle: N/A\nURL: https://example.com/x\nPublished: N/A\nText: Plain text body\n\n---\n\nTitle: no url here\nPublished: N/A\n\n---\n\nURL: ftp://example.com/file";

#[test]
fn exa_text_blocks_parse_with_na_dates_and_titles_dropped() {
    let h = backends::parse_exa(EXA_TEXT);
    assert_eq!(h.len(), 2, "{h:?}");
    assert_eq!(h[0].url, "https://effect.website/docs");
    assert_eq!(h[0].title.as_deref(), Some("Effect docs"));
    assert_eq!(h[0].published.as_deref(), Some("2026-07-01T00:00:00.000Z"));
    assert_eq!(
        h[0].content.as_deref(),
        Some("Layers compose services.\nSecond line.")
    );
    assert_eq!(h[1].title, None);
    assert_eq!(h[1].published, None);
    assert_eq!(h[1].content.as_deref(), Some("Plain text body"));
    assert!(backends::parse_exa("").is_empty());
}

#[test]
fn parallel_structured_results_parse() {
    let v = json!({"search_id": "s", "session_id": "x", "results": [
        {"url": "https://a.dev", "title": "A", "publish_date": "2026-01-02", "excerpts": ["one", " ", "two"]},
        {"url": "https://b.dev", "title": null, "publish_date": null, "excerpts": []},
        {"url": "not a url", "excerpts": []},
        {"title": "no url"}
    ]});
    let h = backends::parse_parallel(&v);
    assert_eq!(h.len(), 2);
    assert_eq!(h[0].content.as_deref(), Some("one\n\ntwo"));
    assert_eq!(h[0].published.as_deref(), Some("2026-01-02"));
    assert_eq!(h[1].title, None);
    assert_eq!(h[1].content, None);
    assert!(backends::parse_parallel(&json!({"results": []})).is_empty());
    assert!(backends::parse_parallel(&json!(null)).is_empty());
}

#[test]
fn mcp_replies_parse_as_json_or_server_sent_events() {
    let r = json!({"content": [{"type": "text", "text": "x"}]});
    let direct = json!({"jsonrpc": "2.0", "id": 1, "result": r}).to_string();
    assert_eq!(backends::parse_mcp(&direct).unwrap(), Some(r.clone()));
    // A notification and a request ahead of the answer are passed over.
    let sse = format!(
        "event: message\ndata: {}\n\nevent: message\ndata: {}\n\nevent: message\ndata: {direct}\n\n",
        json!({"jsonrpc": "2.0", "method": "notifications/progress"}),
        json!({"jsonrpc": "2.0", "id": 9, "method": "roots/list"}),
    );
    assert_eq!(backends::parse_mcp(&sse).unwrap(), Some(r));
    let err =
        json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "quota exceeded"}});
    assert_eq!(
        backends::parse_mcp(&err.to_string()),
        Err("quota exceeded".into())
    );
    assert_eq!(backends::parse_mcp("").unwrap(), None);
    assert_eq!(backends::parse_mcp("data: not json\n").unwrap(), None);
    assert_eq!(backends::parse_mcp("<html>").unwrap(), None);
}

/// Bounded property: no parser panics on arbitrary input, and every
/// address any of them returns is http(s).
#[test]
fn parsers_never_panic_on_arbitrary_input() {
    let pieces = [
        "<a class=\"result__a\" href=\"",
        "<a class='result-link' href='",
        "//duckduckgo.com/l/?uddg=",
        "https%3A%2F%2Fx.dev%2F",
        "\">",
        "</a>",
        "<td class='result-snippet'>",
        "<div class=\"result__snippet\">",
        "</td>",
        "</div>",
        "<b>",
        "&amp;",
        "&#x",
        "<!--",
        "<script>",
        "\n\n---\n\n",
        "URL: ",
        "https://e.dev",
        "Title: ",
        "N/A",
        "Highlights:",
        "data: ",
        "{\"id\":1,\"result\":",
        "{",
        "}",
        "\u{1F600}",
        "é",
        "\0",
        "<",
        ">",
        "\"",
        "'",
    ];
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seed: u64 = 0x5eed_5ea7c4;
    for _ in 0..1500 {
        assert!(Instant::now() < deadline, "the property run took too long");
        let mut s = String::new();
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let n = (seed >> 58) as usize + 1;
        for k in 0..n {
            let r = seed.rotate_left(k as u32 * 7);
            s.push_str(pieces[(r >> 33) as usize % pieces.len()]);
        }
        for p in [backends::parse_ddg_html(&s), backends::parse_ddg_lite(&s)] {
            if let Page::Hits(h) = p {
                assert!(h.iter().all(|x| x.url.starts_with("http")), "{s:?}");
            }
        }
        assert!(backends::parse_exa(&s)
            .iter()
            .all(|x| x.url.starts_with("http")));
        let _ = backends::parse_mcp(&s);
        let _ = backends::decode_ddg_link(&s);
        let _ = backends::wikipedia_url(&s);
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            let _ = backends::parse_wikipedia(&v);
            let _ = backends::parse_parallel(&v);
        }
        let _ = set_mode_text(&s, Mode::Auto);
    }
    // Truncations of the real pages at every 997th byte boundary.
    for page in [DDG_HTML, DDG_LITE, DDG_ANOMALY] {
        let mut i = 0;
        while i < page.len() {
            if page.is_char_boundary(i) {
                let _ = backends::parse_ddg_html(&page[..i]);
                let _ = backends::parse_ddg_lite(&page[i..]);
            }
            i += 997;
        }
    }
}

// --- Backends against local servers -----------------------------------------

#[derive(Clone, Debug)]
struct Seen {
    /// The request line and headers.
    head: String,
    body: String,
}

impl Seen {
    fn path(&self) -> &str {
        self.head.split(' ').nth(1).unwrap_or("")
    }
}

type Reply = (u16, &'static str, String);
type Route = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;

/// A loopback server answering with `route`; its base URL and requests.
async fn serve(route: Route) -> (String, Arc<Mutex<Vec<Seen>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let log: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (log, route) = (seen.clone(), route.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                // The head, then as much body as Content-Length says.
                loop {
                    let n = s.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                let req = Seen {
                    head: head.to_string(),
                    body: body.to_string(),
                };
                log.lock().unwrap().push(req.clone());
                let (status, ctype, body) = route(&req);
                let out = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(out.as_bytes()).await;
            });
        }
    });
    (base, log)
}

fn endpoints(base: &str) -> Endpoints {
    Endpoints {
        exa: format!("{base}/exa"),
        parallel: format!("{base}/parallel"),
        ddg_html: format!("{base}/html/"),
        ddg_lite: format!("{base}/lite/"),
        wikipedia: format!("{base}/w/api.php"),
    }
}

fn mcp(result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "result": result}).to_string()
}

fn exa_ok() -> Reply {
    let r = json!({"content": [{"type": "text", "text": EXA_TEXT}]});
    // Exa answers as server-sent events.
    (
        200,
        "text/event-stream",
        format!("event: message\ndata: {}\n\n", mcp(r)),
    )
}

fn parallel_ok() -> Reply {
    let r = json!({"content": [{"type": "text", "text": "…"}], "structuredContent": {
        "search_id": "s", "session_id": "x",
        "results": [{"url": "https://parallel.example/r", "title": "From Parallel", "excerpts": ["p"]}]
    }});
    (200, "application/json", mcp(r))
}

fn tool_error() -> Reply {
    let r = json!({"isError": true, "content": [{"type": "text", "text": "free quota used up"}]});
    (200, "application/json", mcp(r))
}

/// Which backend a request went to.
fn which(s: &Seen) -> &'static str {
    let p = s.path();
    if p.starts_with("/exa") {
        "exa"
    } else if p.starts_with("/parallel") {
        "parallel"
    } else if p.starts_with("/html/") {
        "html"
    } else if p.starts_with("/lite/") {
        "lite"
    } else if p.starts_with("/w/api.php") {
        "wikipedia"
    } else if p.starts_with("/search") {
        "searxng"
    } else {
        "?"
    }
}

struct Run {
    out: Result<String, String>,
    sent: Vec<&'static str>,
    log: Vec<Seen>,
}

async fn search(
    route: Route,
    mode: Mode,
    cfg: WebSearchConfig,
    keys: Keys,
    cooldown: &Cooldown,
) -> Run {
    let (base, log) = serve(route).await;
    let env = Env::new();
    let mut ctx = env.ctx();
    let cfg = WebSearchConfig {
        url: cfg.url.map(|_| base.clone()),
        ..cfg
    };
    ctx.websearch = Some(cfg);
    let out = run_with(
        &ctx,
        &json!({"query": "effect layers"}),
        &endpoints(&base),
        &keys,
        cooldown,
        mode,
    )
    .await
    .map(|o| o.content);
    let log = log.lock().unwrap().clone();
    Run {
        out,
        sent: log.iter().map(which).collect(),
        log,
    }
}

fn route(f: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Route {
    Arc::new(move |s: &Seen| f(which(s)))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chain_moves_past_limits_captchas_and_tool_errors_in_order() {
    let cd = Cooldown::new();
    let r = search(
        route(|b| match b {
            "exa" => (429, "text/plain", "slow down".into()),
            "parallel" => tool_error(),
            "html" => (200, "text/html", DDG_ANOMALY.into()),
            "lite" => (200, "text/html", DDG_LITE.into()),
            _ => (500, "text/plain", String::new()),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &cd,
    )
    .await;
    let out = r.out.unwrap();
    assert_eq!(r.sent, ["exa", "parallel", "html", "lite"]);
    assert!(
        out.starts_with(
            "Results from DuckDuckGo.\n\n## [Rust Programming Language](https://rust-lang.org/)"
        ),
        "{out}"
    );
    // The rate-limited ones rest for 15 minutes and the next search skips
    // them; DuckDuckGo answered (from its Lite page), so it does not rest.
    assert!(cd.cooling(Backend::Exa) && cd.cooling(Backend::Parallel));
    assert!(!cd.cooling(Backend::Wikipedia) && !cd.cooling(Backend::DuckDuckGo));
    let later = Instant::now() + COOLDOWN + Duration::from_secs(1);
    assert!(!cd.cooling_at(Backend::Exa, later));
    let r = search(
        route(|b| match b {
            "wikipedia" => (200, "application/json", WIKIPEDIA.into()),
            "html" => (200, "text/html", DDG_ANOMALY.into()),
            "lite" => (200, "text/html", DDG_ANOMALY.into()),
            _ => exa_ok(),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &cd,
    )
    .await;
    assert_eq!(r.sent, ["html", "lite", "wikipedia"]);
    assert!(r.out.unwrap().starts_with("Results from Wikipedia."));
    assert!(cd.cooling(Backend::DuckDuckGo));
}

#[tokio::test(flavor = "multi_thread")]
async fn exa_answers_first_when_it_can() {
    let r = search(
        route(|b| match b {
            "exa" => exa_ok(),
            _ => panic!("only Exa should be asked"),
        }),
        Mode::Provider,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert_eq!(r.sent, ["exa"]);
    let out = r.out.unwrap();
    assert!(
        out.starts_with("Results from Exa.\n\n## [Effect docs](https://effect.website/docs) (published 2026-07-01T00:00:00.000Z)"),
        "{out}"
    );
    // A direct tools/call, as OpenCode sends it, with no key in it.
    let req = &r.log[0];
    assert!(req.head.starts_with("POST /exa HTTP/1.1"), "{}", req.head);
    assert!(req
        .head
        .to_ascii_lowercase()
        .contains("accept: application/json, text/event-stream"));
    let body: Value = serde_json::from_str(&req.body).unwrap();
    assert_eq!(body["method"], "tools/call");
    assert_eq!(body["params"]["name"], "web_search_exa");
    assert_eq!(body["params"]["arguments"]["query"], "effect layers");
    assert_eq!(body["params"]["arguments"]["numResults"], 8);
    assert!(!req.head.contains("exaApiKey"));
}

#[tokio::test(flavor = "multi_thread")]
async fn searxng_is_still_first_when_configured() {
    let cfg = WebSearchConfig {
        url: Some("set below".into()),
        ..Default::default()
    };
    let r = search(
        route(|b| match b {
            "searxng" => (
                200,
                "application/json",
                json!({"results": [{"url": "https://s.dev", "title": "S"}]}).to_string(),
            ),
            _ => panic!("only SearXNG should be asked"),
        }),
        Mode::Provider,
        cfg.clone(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert_eq!(r.sent, ["searxng"]);
    assert_eq!(
        r.out.unwrap(),
        "Results from SearXNG.\n\n## [S](https://s.dev)"
    );
    // A SearXNG that fails falls through to the next.
    let r = search(
        route(|b| match b {
            "searxng" => (500, "text/plain", String::new()),
            _ => exa_ok(),
        }),
        Mode::Auto,
        cfg,
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert_eq!(r.sent, ["searxng", "exa"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn when_every_backend_fails_the_error_names_each() {
    let r = search(
        route(|b| match b {
            "exa" => (503, "text/plain", String::new()),
            "parallel" => (
                200,
                "application/json",
                "{\"jsonrpc\":\"2.0\",\"id\":1}".into(),
            ),
            "html" | "lite" => (200, "text/html", "<html>changed</html>".into()),
            _ => (200, "application/json", "not json".into()),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    let err = r.out.unwrap_err();
    for name in ["Exa", "Parallel", "DuckDuckGo", "Wikipedia"] {
        assert!(err.contains(name), "{name}: {err}");
    }
    assert!(err.contains("HTTP 503") && err.contains("markup"), "{err}");
    assert_eq!(r.sent, ["exa", "parallel", "html", "lite", "wikipedia"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_results_anywhere_is_the_concise_fallback() {
    let r = search(
        route(|b| match b {
            "exa" => (
                200,
                "application/json",
                mcp(json!({"content": [{"type": "text", "text": ""}]})),
            ),
            "parallel" => (
                200,
                "application/json",
                mcp(json!({"structuredContent": {"results": []}})),
            ),
            "html" => (200, "text/html", DDG_NO_RESULTS.into()),
            _ => (
                200,
                "application/json",
                json!({"query": {"search": []}}).to_string(),
            ),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert_eq!(r.out.unwrap(), NO_RESULTS);
    assert_eq!(r.sent, ["exa", "parallel", "html", "wikipedia"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_backend_is_the_only_one_tried() {
    for (mode, backend) in [
        (Mode::Exa, "exa"),
        (Mode::Parallel, "parallel"),
        (Mode::Duckduckgo, "html"),
        (Mode::Wikipedia, "wikipedia"),
    ] {
        let r = search(
            route(|_| (429, "text/plain", String::new())),
            mode,
            WebSearchConfig::default(),
            Keys::default(),
            &Cooldown::new(),
        )
        .await;
        let err = r.out.unwrap_err();
        assert!(
            err.contains("429") || err.contains("rate limited"),
            "{mode:?}: {err}"
        );
        assert_eq!(r.sent[0], backend, "{mode:?}");
        // DuckDuckGo tries its Lite page; nothing else is asked.
        let expected = if mode == Mode::Duckduckgo { 2 } else { 1 };
        assert_eq!(r.sent.len(), expected, "{mode:?}: {:?}", r.sent);
    }
    // A cooling backend chosen by name is still asked.
    let cd = Cooldown::new();
    cd.rest_at(Backend::Wikipedia, Instant::now());
    let r = search(
        route(|_| (200, "application/json", WIKIPEDIA.into())),
        Mode::Wikipedia,
        WebSearchConfig::default(),
        Keys::default(),
        &cd,
    )
    .await;
    assert!(r.out.unwrap().starts_with("Results from Wikipedia."));
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_are_optional_sent_as_opencode_sends_them_and_never_shown() {
    let keys = Keys {
        exa: Some("exa-secret".into()),
        parallel: Some("par-secret".into()),
    };
    let r = search(
        route(|b| match b {
            "exa" => (401, "text/plain", String::new()),
            _ => parallel_ok(),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        keys.clone(),
        &Cooldown::new(),
    )
    .await;
    assert!(r.log[0].path().contains("exaApiKey=exa-secret"));
    assert!(r.log[1]
        .head
        .lines()
        .any(|l| l.eq_ignore_ascii_case("authorization: Bearer par-secret")));
    // The refused key is reported with the results, by its variable only.
    let out = r.out.unwrap();
    assert!(out.starts_with("Results from Parallel."), "{out}");
    assert!(
        out.contains("Note: Exa refused the key in EXA_API_KEY"),
        "{out}"
    );
    assert!(!out.contains("exa-secret"), "{out}");
    // Chosen on its own, the refusal is the error.
    let r = search(
        route(|_| (403, "text/plain", String::new())),
        Mode::Exa,
        WebSearchConfig::default(),
        keys,
        &Cooldown::new(),
    )
    .await;
    let err = r.out.unwrap_err();
    assert!(
        err.contains("EXA_API_KEY") && !err.contains("exa-secret"),
        "{err}"
    );
    // Without a key, a refusal is just a skip, and no key goes out.
    let r = search(
        route(|b| match b {
            "exa" => (401, "text/plain", String::new()),
            _ => parallel_ok(),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert!(!r.out.as_ref().unwrap().contains("Note:"));
    assert!(!r.log[1].head.to_ascii_lowercase().contains("authorization"));
    assert_eq!(
        Keys::from_lookup(|k| (k == "EXA_API_KEY").then(|| "  ".to_string())),
        Keys::default()
    );
    assert_eq!(
        Keys::from_lookup(|k| (k == "PARALLEL_API_KEY").then(|| " k ".to_string())).parallel,
        Some("k".into())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn off_and_a_missing_searxng_url_are_refused_before_anything_is_sent() {
    let r = search(
        route(|_| panic!("nothing should be sent")),
        Mode::Off,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert!(r.out.unwrap_err().contains("Web search is off"));
    let r = search(
        route(|_| panic!("nothing should be sent")),
        Mode::Searxng,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert!(r.out.unwrap_err().contains("websearch.url"));
    assert!(r.sent.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_requests_carry_a_generic_user_agent() {
    let r = search(
        route(|b| match b {
            "exa" | "parallel" => (429, "text/plain", String::new()),
            _ => (200, "text/html", DDG_HTML.into()),
        }),
        Mode::Auto,
        WebSearchConfig::default(),
        Keys::default(),
        &Cooldown::new(),
    )
    .await;
    assert!(r.out.is_ok());
    for s in &r.log {
        let ua = s
            .head
            .lines()
            .find_map(|l| {
                l.strip_prefix("user-agent: ")
                    .or_else(|| l.strip_prefix("User-Agent: "))
            })
            .unwrap_or("");
        assert_eq!(ua, crate::tool::webfetch::USER_AGENT, "{}", s.head);
    }
    assert!(
        r.log[2].path().contains("q=effect+layers"),
        "{}",
        r.log[2].path()
    );
}

// --- The plan: provider search or the local tool --------------------------

#[test]
fn provider_search_only_on_first_party_apis() {
    use Protocol::*;
    assert_eq!(
        provider_search(AnthropicMessages, "https://api.anthropic.com/v1"),
        Some("web_search")
    );
    assert_eq!(
        provider_search(OpenaiResponses, "https://api.openai.com/v1"),
        Some("web_search")
    );
    assert_eq!(
        provider_search(
            GoogleGemini,
            "https://generativelanguage.googleapis.com/v1beta"
        ),
        Some("google_search")
    );
    for (p, url) in [
        // OpenAI Chat has no hosted tools.
        (OpenaiChat, "https://api.openai.com/v1"),
        // Gateways, proxies and Anthropic-format endpoints elsewhere.
        (AnthropicMessages, "https://api.moonshot.ai/anthropic"),
        (AnthropicMessages, "https://gateway.example.com/v1"),
        (OpenaiResponses, "https://openrouter.ai/api/v1"),
        (OpenaiResponses, "https://myco.openai.azure.com/openai/v1"),
        // Local servers, a port, plain http, a look-alike host.
        (OpenaiResponses, "http://localhost:8000/v1"),
        (AnthropicMessages, "http://127.0.0.1:10240/v1"),
        (AnthropicMessages, "https://api.anthropic.com:8443/v1"),
        (AnthropicMessages, "http://api.anthropic.com/v1"),
        (AnthropicMessages, "https://api.anthropic.com.evil.dev/v1"),
        // The right host on the wrong protocol.
        (OpenaiResponses, "https://api.anthropic.com/v1"),
        (GoogleGemini, "https://api.openai.com/v1"),
        (AnthropicMessages, ""),
    ] {
        assert_eq!(provider_search(p, url), None, "{p:?} {url}");
    }
}

fn opts(v: Value) -> Options {
    Options::from_value(v)
}

#[test]
fn the_plan_adds_provider_search_by_default_and_the_users_list_wins() {
    let none = opts(json!({}));
    let p = |mode, ps, o: &Options| plan(mode, ps, Protocol::AnthropicMessages, o);
    // First party: hosted search, no local tool.
    assert_eq!(
        p(Mode::Provider, Some("web_search"), &none),
        Plan {
            hosted: Some("web_search"),
            local: false
        }
    );
    // No provider search (local, gateway): the local tool.
    assert_eq!(
        p(Mode::Provider, None, &none),
        Plan {
            hosted: None,
            local: true
        }
    );
    // The user's list, even an empty one, replaces the default.
    for (list, local) in [
        (json!([]), true),
        (json!(["code_execution"]), true),
        (json!(["web_search"]), false),
        (
            json!([{"type": "web_search_20250305", "name": "web_search", "maxUses": 2}]),
            false,
        ),
    ] {
        let o = opts(json!({"hostedTools": list.clone()}));
        assert_eq!(
            p(Mode::Provider, Some("web_search"), &o),
            Plan {
                hosted: None,
                local
            },
            "{list}"
        );
        // Snake case is the same option.
        let o = opts(json!({"hosted_tools": list.clone()}));
        assert_eq!(p(Mode::Provider, Some("web_search"), &o).hosted, None);
    }
    // A hosted search on a gateway counts as provider search too.
    let o = opts(json!({"hostedTools": ["web_search"]}));
    assert!(!p(Mode::Provider, None, &o).local);
    // OpenAI Chat ignores hostedTools, so the local tool stays.
    assert!(plan(Mode::Provider, None, Protocol::OpenaiChat, &o).local);
    let g = opts(json!({"hostedTools": [{"googleSearch": {}}]}));
    assert!(!plan(Mode::Provider, None, Protocol::GoogleGemini, &g).local);
    // Any other choice: no default, the local tool; off: neither.
    for m in [
        Mode::Auto,
        Mode::Exa,
        Mode::Parallel,
        Mode::Duckduckgo,
        Mode::Wikipedia,
        Mode::Searxng,
    ] {
        assert_eq!(
            p(m, Some("web_search"), &none),
            Plan {
                hosted: None,
                local: true
            },
            "{m:?}"
        );
    }
    assert_eq!(
        p(Mode::Off, Some("web_search"), &none),
        Plan {
            hosted: None,
            local: false
        }
    );
}

#[test]
fn with_hosted_sets_the_list_only_for_a_default() {
    let base = opts(json!({"effort": "high"}));
    let o = with_hosted(
        &base,
        Plan {
            hosted: Some("google_search"),
            local: false,
        },
    );
    assert_eq!(o.get("hostedTools"), Some(&json!(["google_search"])));
    assert_eq!(o.str("effort"), Some("high"));
    let o = with_hosted(
        &base,
        Plan {
            hosted: None,
            local: true,
        },
    );
    assert_eq!(o, base);
}

// --- Config and the saved choice -------------------------------------------

#[test]
fn config_takes_false_enabled_and_mode() {
    let c = |v: Value| serde_json::from_value::<WebSearchConfig>(v);
    assert_eq!(c(json!(false)).unwrap().configured_mode(), Mode::Off);
    assert_eq!(c(json!(true)).unwrap().configured_mode(), Mode::Provider);
    assert_eq!(c(json!(null)).unwrap(), WebSearchConfig::default());
    assert_eq!(
        c(json!({"enabled": false})).unwrap().configured_mode(),
        Mode::Off
    );
    // A mode set as well wins (what `/web-search` writes).
    assert_eq!(
        c(json!({"enabled": false, "mode": "exa"}))
            .unwrap()
            .configured_mode(),
        Mode::Exa
    );
    let full =
        c(json!({"url": "http://localhost:8888", "engines": "x", "results": 3, "mode": "searxng"}))
            .unwrap();
    assert!(full.searxng());
    assert_eq!(full.results, Some(3));
    assert_eq!(full.configured_mode(), Mode::Searxng);
    assert_eq!(WebSearchConfig::default().configured_mode(), Mode::Provider);
    let err = c(json!({"mode": "bing"})).unwrap_err().to_string();
    assert!(err.contains("bing") && err.contains("duckduckgo"), "{err}");
    assert!(c(json!("auto")).is_err());
    assert!(c(json!(3)).is_err());
    // An unknown key is ignored, as before.
    assert!(c(json!({"other": 1})).is_ok());
    // The process's choice wins over the config.
    assert_eq!(resolve(Some(Mode::Wikipedia), &full), Mode::Wikipedia);
    assert_eq!(resolve(None, &full), Mode::Searxng);
    assert!(!WebSearchConfig {
        url: Some(" ".into()),
        ..Default::default()
    }
    .searxng());
    for m in Mode::ALL {
        assert_eq!(Mode::parse(m.key()), Some(m));
        assert_eq!(c(json!({"mode": m.key()})).unwrap().mode, Some(m));
    }
}

#[test]
fn the_choice_is_written_into_the_config_keeping_the_rest() {
    let read = |t: &str| -> Value { serde_json::from_str(&crate::config::strip_jsonc(t)).unwrap() };
    let cases = [
        "",
        "{}",
        "{ }",
        "{\n  // a comment\n  \"model\": \"a/b\"\n}\n",
        "{\"websearch\": false}",
        "{\"websearch\": true, \"x\": 1}",
        "{\"websearch\": {}}",
        "{\"websearch\": {\"url\": \"http://localhost:8888\", /* mine */ \"results\": 3}}",
        "{\"websearch\": {\"mode\": \"off\", \"url\": \"u\"}}",
        "{\"a\": {\"websearch\": 1}, \"websearch\": {\"enabled\": false}, \"b\": [1, {\"c\": \"}\"}],}",
    ];
    for text in cases {
        for m in [Mode::Exa, Mode::Off] {
            let out = set_mode_text(text, m).unwrap_or_else(|e| panic!("{text}: {e}"));
            let v = read(&out);
            assert_eq!(v["websearch"]["mode"], m.key(), "{text} -> {out}");
            if !text.trim().is_empty() {
                let before = read(text);
                for (k, val) in before.as_object().unwrap() {
                    if k != "websearch" {
                        assert_eq!(&v[k], val, "{text} -> {out}");
                    }
                }
                if let Some(o) = before["websearch"].as_object() {
                    for (k, val) in o {
                        if k != "mode" {
                            assert_eq!(&v["websearch"][k], val, "{text} -> {out}");
                        }
                    }
                }
            }
            if text.contains("// a comment") {
                assert!(out.contains("// a comment"));
            }
            if text.contains("/* mine */") {
                assert!(out.contains("/* mine */"));
            }
        }
    }
    for bad in ["[1]", "{\"websearch\": ", "{\"websearch\" 1}", "nope"] {
        assert!(set_mode_text(bad, Mode::Auto).is_err(), "{bad}");
    }
}

#[test]
fn the_choice_is_saved_to_the_folder_given_only() {
    let d = tempfile::tempdir().unwrap();
    let p = save_global_mode(d.path(), Mode::Parallel).unwrap();
    assert_eq!(p, d.path().join("telchar.json"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["websearch"]["mode"], "parallel");
    // A jsonc file there is the one written.
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("telchar.jsonc"), "{ // x\n}\n").unwrap();
    let p = save_global_mode(d.path(), Mode::Off).unwrap();
    assert_eq!(p, d.path().join("telchar.jsonc"));
    assert!(!d.path().join("telchar.json").exists());
    // A file that can't be edited is left alone.
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("telchar.json"), "[1, 2]").unwrap();
    assert!(save_global_mode(d.path(), Mode::Off).is_err());
    assert_eq!(
        std::fs::read_to_string(d.path().join("telchar.json")).unwrap(),
        "[1, 2]"
    );
}

#[test]
fn spec_and_answer_text() {
    let (d, p) = spec();
    assert!(d.contains("The current year is 20"));
    assert_eq!(p["required"], json!(["query"]));
    let a = Answer {
        backend: Some(Backend::Wikipedia),
        hits: vec![Hit {
            url: "https://w.dev".into(),
            title: None,
            content: None,
            published: None,
        }],
        notes: vec!["n".into()],
    };
    assert_eq!(
        answer_text(&a),
        "Results from Wikipedia.\n\n## [https://w.dev](https://w.dev)\n\nNote: n"
    );
    assert_eq!(answer_text(&Answer::default()), NO_RESULTS);
    let parsed = parse(&json!({"results": [
        {"url": "https://a.dev", "title": "A dev", "content": "About A", "publishedDate": "2026-11-01"},
        {"url": "https://b.dev", "title": "  ", "content": ""},
        {"title": "no url"}
    ]}));
    assert_eq!(parsed.len(), 2);
    assert_eq!(format(&parsed), "## [A dev](https://a.dev) (published 2026-11-01)\n\nAbout A\n\n## [https://b.dev](https://b.dev)");
}

#[test]
fn webfetch_tells_the_model_never_to_guess_urls() {
    let (d, _) = crate::tool::webfetch::spec();
    assert!(d.ends_with(crate::tool::webfetch::NO_GUESSED_URLS), "{d}");
    assert!(d.contains("Never construct or guess a URL."));
    assert!(d.contains("URLs from search results"));
    assert!(d.starts_with("Fetch content from an HTTP or HTTPS URL"));
}

#[test]
fn only_refusals_of_the_search_tool_itself_match() {
    use telchar_ai::Error;
    let status = |status: u16, body: &str| Error::Status {
        status,
        body: body.into(),
        retry_after: None,
    };
    let yes = [
        (
            Protocol::AnthropicMessages,
            status(
                400,
                r#"{"error":{"type":"invalid_request_error","message":"Web search is not enabled for this organization."}}"#,
            ),
        ),
        (
            Protocol::AnthropicMessages,
            status(400, "'web_search_20250305' is not supported on this model"),
        ),
        (
            Protocol::OpenaiResponses,
            status(400, "Hosted tool 'web_search' is not supported with gpt-x."),
        ),
        (
            Protocol::OpenaiResponses,
            status(
                403,
                "The web_search tool is not available for your organization",
            ),
        ),
        (
            Protocol::GoogleGemini,
            status(400, "Search Grounding is not supported."),
        ),
        (
            Protocol::GoogleGemini,
            status(400, "Tool use with function calling is unsupported"),
        ),
        (
            Protocol::GoogleGemini,
            status(400, "google_search tool is not supported for this model"),
        ),
        // Inside a stream (a failed response).
        (
            Protocol::OpenaiResponses,
            Error::Provider {
                message: "web_search is not supported for this model".into(),
                retryable: false,
            },
        ),
    ];
    for (p, e) in &yes {
        assert!(is_search_refusal(*p, e), "{p:?} {e}");
    }
    let no = [
        // Another 400, or one naming the tool without refusing it.
        (
            Protocol::AnthropicMessages,
            status(400, "max_tokens: must be at most 8192"),
        ),
        (
            Protocol::AnthropicMessages,
            status(400, "tools.0.max_uses: must be greater than 0 (web_search)"),
        ),
        // The refusal text on a status that isn't a refusal.
        (
            Protocol::AnthropicMessages,
            status(500, "Web search is not enabled"),
        ),
        (
            Protocol::AnthropicMessages,
            status(429, "web search not available, slow down"),
        ),
        // The other protocol's tool name.
        (
            Protocol::GoogleGemini,
            status(400, "web_search is not supported"),
        ),
        (
            Protocol::AnthropicMessages,
            status(400, "Search Grounding is not supported."),
        ),
        // Protocols with no hosted search.
        (
            Protocol::OpenaiChat,
            status(400, "web_search is not supported"),
        ),
        (
            Protocol::BedrockConverse,
            status(400, "web_search is not supported"),
        ),
        (
            Protocol::AnthropicMessages,
            Error::Transport("web_search not supported".into()),
        ),
        (
            Protocol::AnthropicMessages,
            Error::Invalid("web_search not supported".into()),
        ),
    ];
    for (p, e) in &no {
        assert!(!is_search_refusal(*p, e), "{p:?} {e}");
    }
}

// ---- The turn's budget (D89) -------------------------------------------------

fn hosted(name: &str, input: Value) -> telchar_ai::Hosted {
    telchar_ai::Hosted {
        id: "h".into(),
        name: name.into(),
        input,
        protocol: Protocol::OpenaiResponses,
        result: None,
    }
}

fn with_tools(v: Value) -> Options {
    let mut o = Options::default();
    o.set("hostedTools", v);
    o
}

#[test]
fn max_per_turn_defaults_to_five_and_zero_means_no_limit() {
    let parse = |v: Value| serde_json::from_value::<WebSearchConfig>(v).unwrap();
    assert_eq!(
        parse(json!(null)).max_per_turn(),
        Some(DEFAULT_MAX_PER_TURN)
    );
    assert_eq!(DEFAULT_MAX_PER_TURN, 5);
    assert_eq!(parse(json!(false)).max_per_turn(), Some(5));
    assert_eq!(parse(json!({"maxPerTurn": 12})).max_per_turn(), Some(12));
    assert_eq!(parse(json!({"maxPerTurn": 1})).max_per_turn(), Some(1));
    assert_eq!(parse(json!({"maxPerTurn": 0})).max_per_turn(), None);
    // Kept beside the other keys.
    let c = parse(json!({"mode": "auto", "maxPerTurn": 3}));
    assert_eq!(
        (c.configured_mode(), c.max_per_turn()),
        (Mode::Auto, Some(3))
    );
    // Not a count: refused, as other bad values are.
    for bad in [
        json!({"maxPerTurn": -1}),
        json!({"maxPerTurn": "5"}),
        json!({"maxPerTurn": 2.5}),
    ] {
        assert!(
            serde_json::from_value::<WebSearchConfig>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn take_stops_at_the_budget_and_never_counts_past_it() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let used = AtomicU32::new(0);
    assert!(take(&used, Some(2)).is_ok());
    assert_eq!(remaining(&used, Some(2)), Some(1));
    assert!(take(&used, Some(2)).is_ok());
    assert_eq!(remaining(&used, Some(2)), Some(0));
    let refused = take(&used, Some(2)).unwrap_err();
    assert_eq!(refused, limit_reached(2));
    assert!(refused.contains("2 web searches"));
    assert_eq!(used.load(Ordering::SeqCst), 2, "a refusal isn't counted");
    // Provider searches can overshoot (counted after the response): what's
    // left never goes below none.
    used.store(9, Ordering::SeqCst);
    assert_eq!(remaining(&used, Some(2)), Some(0));
    assert!(take(&used, Some(2)).is_err());
    // No limit: always taken, still counted.
    assert!(take(&used, None).is_ok());
    assert_eq!(remaining(&used, None), None);
    assert_eq!(used.load(Ordering::SeqCst), 10);
}

#[test]
fn take_holds_the_budget_under_concurrent_calls() {
    use std::sync::atomic::{AtomicU32, Ordering};
    for max in [1u32, 5, 37] {
        let used = Arc::new(AtomicU32::new(0));
        let ok = Arc::new(AtomicU32::new(0));
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let (used, ok) = (used.clone(), ok.clone());
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        if take(&used, Some(max)).is_ok() {
                            ok.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(ok.load(Ordering::SeqCst), max);
        assert_eq!(used.load(Ordering::SeqCst), max);
    }
}

#[test]
fn hosted_searches_counts_searches_not_page_reads() {
    // Anthropic and OpenAI: one per call.
    assert_eq!(
        hosted_searches(&hosted("web_search", json!({"query": "q"}))),
        1
    );
    assert_eq!(hosted_searches(&hosted("web_search", json!({}))), 1);
    assert_eq!(
        hosted_searches(&hosted(
            "web_search",
            json!({"type": "search", "query": "q"})
        )),
        1
    );
    assert_eq!(hosted_searches(&hosted("web_search_preview", json!({}))), 1);
    // OpenAI opening a page it found, or searching within it: no search.
    for t in ["open_page", "find_in_page"] {
        assert_eq!(
            hosted_searches(&hosted("web_search", json!({"type": t}))),
            0
        );
    }
    // Gemini: one per query it grounded on, at least one.
    let g = |q: Value| hosted_searches(&hosted("google_search", json!({"queries": q})));
    assert_eq!(g(json!(["a", "b", "c"])), 3);
    assert_eq!(g(json!([])), 1);
    assert_eq!(hosted_searches(&hosted("google_search", json!({}))), 1);
    // Other hosted tools aren't searches.
    for n in [
        "code_interpreter",
        "image_generation",
        "web_fetch",
        "code_execution",
        "url_context",
    ] {
        assert_eq!(hosted_searches(&hosted(n, json!({}))), 0, "{n}");
    }
}

#[test]
fn budgeted_caps_anthropic_at_the_whole_budget_and_keeps_the_rest() {
    let o = with_tools(json!(["web_search", "code_execution"]));
    let b = budgeted(&o, Protocol::AnthropicMessages, Some(5), Some(2));
    // The whole budget, not what's left, so the definitions stay put.
    assert_eq!(
        b.get("hostedTools").unwrap(),
        &json!([{"type": "web_search_20250305", "name": "web_search", "max_uses": 5}, "code_execution"])
    );
    assert_eq!(
        budgeted(&o, Protocol::AnthropicMessages, Some(5), Some(5)).get("hostedTools"),
        b.get("hostedTools")
    );
    // A user's own cap: the smaller wins, camelCase or not; a version
    // other than the shorthand's is kept.
    for key in ["maxUses", "max_uses"] {
        let o = with_tools(json!([{"type": "web_search_20260101", "name": "web_search", key: 9}]));
        let b = budgeted(&o, Protocol::AnthropicMessages, Some(5), Some(5));
        assert_eq!(
            b.get("hostedTools").unwrap(),
            &json!([{"type": "web_search_20260101", "name": "web_search", "max_uses": 5}])
        );
        let o = with_tools(json!([{"type": "web_search_20250305", "name": "web_search", key: 2}]));
        let b = budgeted(&o, Protocol::AnthropicMessages, Some(5), Some(5));
        assert_eq!(b.get("hostedTools").unwrap()[0]["max_uses"], 2);
    }
}

#[test]
fn budgeted_drops_only_the_search_once_spent() {
    let cases = [
        (
            Protocol::AnthropicMessages,
            json!(["web_search", "code_execution"]),
            json!(["code_execution"]),
        ),
        (
            Protocol::OpenaiResponses,
            json!(["web_search", "code_interpreter"]),
            json!(["code_interpreter"]),
        ),
        (
            Protocol::OpenaiResponses,
            json!([{"type": "web_search_preview"}]),
            json!([]),
        ),
        (
            Protocol::GoogleGemini,
            json!(["google_search", "url_context"]),
            json!(["url_context"]),
        ),
        (
            Protocol::GoogleGemini,
            json!([{"googleSearch": {}}, {"codeExecution": {}}]),
            json!([{"codeExecution": {}}]),
        ),
    ];
    for (p, tools, want) in cases {
        let b = budgeted(&with_tools(tools.clone()), p, Some(3), Some(0));
        assert_eq!(b.get("hostedTools").unwrap(), &want, "{p:?} {tools}");
    }
}

#[test]
fn budgeted_leaves_options_alone_where_it_has_nothing_to_do() {
    let o = with_tools(json!(["web_search"]));
    // No limit.
    assert_eq!(
        budgeted(&o, Protocol::AnthropicMessages, None, None).get("hostedTools"),
        o.get("hostedTools")
    );
    // Searches left on a protocol with no per-response cap.
    for p in [
        Protocol::OpenaiResponses,
        Protocol::GoogleGemini,
        Protocol::OpenaiChat,
    ] {
        assert_eq!(
            budgeted(&o, p, Some(5), Some(1)).get("hostedTools"),
            o.get("hostedTools")
        );
    }
    // No hosted tools at all, spent or not.
    let none = Options::default();
    assert!(
        budgeted(&none, Protocol::AnthropicMessages, Some(5), Some(0))
            .get("hostedTools")
            .is_none()
    );
}
