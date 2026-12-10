//! Claude Code's releases on `downloads.claude.ai`, read the way its
//! installer (`https://claude.ai/install.sh`, read on 2026-12-09) reads
//! them:
//!
//! - `<base>/latest`: the newest version on the `latest` channel, as text;
//! - `<base>/<version>/manifest.json`: the version, and per platform the
//!   binary's name, SHA256 (`checksum`) and `size`;
//! - `<base>/<version>/manifest.json.sig`: an armored detached OpenPGP
//!   signature of the manifest by Anthropic's release key;
//! - `<base>/<version>/<platform>/claude`: the binary.
//!
//! with `<base>` = `https://downloads.claude.ai/claude-code-releases`.
//! Observed on 2026-12-09 with plain GETs of `latest` (2.1.341), its
//! `manifest.json` and `manifest.json.sig`, which verified against the
//! key in `claude-code.asc`.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// Where Claude Code's releases are.
pub const DOWNLOADS: &str = "https://downloads.claude.ai/claude-code-releases";
/// The only host contacted.
pub const HOST: &str = "downloads.claude.ai";

const MAX_VERSION: usize = 128;
const MAX_MANIFEST: usize = 256 * 1024;
const MAX_SIGNATURE: usize = 16 * 1024;
/// No Claude Code binary is near this; a manifest naming more is refused.
pub const MAX_BINARY: u64 = 1024 * 1024 * 1024;

/// What the manifest says of this platform's binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub platform: String,
    pub checksum: String,
    pub size: u64,
}

/// A version as the installer accepts it: `1.2.3`, with an optional
/// `-suffix` of letters, digits, dots and hyphens.
pub fn valid_version(v: &str) -> bool {
    let (core, suffix) = match v.split_once('-') {
        Some((c, s)) => (c, Some(s)),
        None => (v, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
        && suffix.is_none_or(|s| {
            // Dot-separated identifiers, as semver's pre-release: no empty
            // one, so no `..` and no leading or trailing dot.
            s.len() <= 64
                && s.split('.').all(|id| {
                    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
}

/// The URLs of `version`.
pub fn manifest_url(base: &str, version: &str) -> String {
    format!("{}/{version}/manifest.json", base.trim_end_matches('/'))
}

pub fn signature_url(base: &str, version: &str) -> String {
    format!("{}/{version}/manifest.json.sig", base.trim_end_matches('/'))
}

pub fn binary_url(base: &str, version: &str, platform: &str) -> String {
    format!("{}/{version}/{platform}/claude", base.trim_end_matches('/'))
}

/// This platform's entry of a verified `manifest`, which must name
/// `version`.
pub fn build(manifest: &[u8], version: &str, platform: &str) -> Result<Build> {
    let m: Value = serde_json::from_slice(manifest).context("the release manifest isn't JSON")?;
    let named = m["version"].as_str().unwrap_or_default();
    if named != version {
        bail!("the release manifest is for version {named:?}, not {version}");
    }
    let p = &m["platforms"][platform];
    if !p.is_object() {
        bail!("Claude Code {version} has no build for {platform}");
    }
    if p["binary"].as_str() != Some("claude") {
        bail!("the release manifest names an unexpected binary for {platform}");
    }
    let checksum = p["checksum"].as_str().unwrap_or_default().to_string();
    if checksum.len() != 64
        || !checksum
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        bail!("the release manifest has no valid checksum for {platform}");
    }
    let size = p["size"].as_u64().unwrap_or(0);
    if size == 0 || size > MAX_BINARY {
        bail!("the release manifest gives an unusable size for {platform}");
    }
    Ok(Build {
        version: version.to_string(),
        platform: platform.to_string(),
        checksum,
        size,
    })
}

/// What decides the platform: the system, the architecture, Rosetta, and
/// on Linux whether the C library is musl.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct System {
    pub os: &'static str,
    pub arch: &'static str,
    /// An x64 process translated by Rosetta on an Apple silicon Mac.
    pub rosetta: bool,
    pub musl: bool,
}

/// The installer's platform name for `s`, or why Claude Code doesn't run
/// there.
pub fn platform(s: System) -> Result<String, String> {
    let os = match s.os {
        "macos" => "darwin",
        "linux" => "linux",
        _ => return Err(UNSUPPORTED.into()),
    };
    let arch = match s.arch {
        "x86_64" if os == "darwin" && s.rosetta => "arm64",
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return Err(UNSUPPORTED.into()),
    };
    Ok(if os == "linux" && s.musl {
        format!("linux-{arch}-musl")
    } else {
        format!("{os}-{arch}")
    })
}

pub const UNSUPPORTED: &str = "Claude Code doesn't support this system.";

/// This machine, detected as the installer detects it.
pub fn this_system() -> System {
    let rosetta = cfg!(all(target_os = "macos", target_arch = "x86_64"))
        && std::process::Command::new("sysctl")
            .args(["-n", "sysctl.proc_translated"])
            .stderr(std::process::Stdio::null())
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1");
    System {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        rosetta,
        musl: std::env::consts::OS == "linux" && musl_here(),
    }
}

/// The installer's check: musl's loader in `/lib`, or `ldd` saying musl.
fn musl_here() -> bool {
    if Path::new("/lib/libc.musl-x86_64.so.1").exists()
        || Path::new("/lib/libc.musl-aarch64.so.1").exists()
    {
        return true;
    }
    std::process::Command::new("ldd")
        .arg("/bin/ls")
        .output()
        .is_ok_and(|o| {
            String::from_utf8_lossy(&o.stdout).contains("musl")
                || String::from_utf8_lossy(&o.stderr).contains("musl")
        })
}

/// Whether `base` is a loopback address (only a test build's override can
/// be).
fn loopback(base: &str) -> bool {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| h == "127.0.0.1" || h == "localhost" || h == "[::1]")
}

/// The host every request and redirect must stay on.
fn host_of(base: &str) -> Result<String> {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .ok_or_else(|| anyhow!("not a URL: {base}"))
}

/// Plain GETs with Telchar's user agent and no cookies or credentials:
/// HTTPS only (loopback for a test build), and redirects only on the same
/// host.
pub fn client(base: &str) -> Result<reqwest::Client> {
    let local = loopback(base);
    if !local && !base.starts_with("https://") {
        bail!("Claude Code's downloads must use https: {base}");
    }
    let host = host_of(base)?;
    if !local && host != HOST {
        bail!("Claude Code is downloaded only from {HOST}");
    }
    let policy = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() >= 5 {
            return a.error("too many redirects");
        }
        if a.url().host_str() != Some(host.as_str()) {
            let to = a.url().host_str().unwrap_or("").to_string();
            return a.error(format!("a redirect to another host ({to}) was refused"));
        }
        a.follow()
    });
    reqwest::Client::builder()
        .user_agent(format!("telchar/{}", env!("CARGO_PKG_VERSION")))
        .https_only(!local)
        .redirect(policy)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .context("building the HTTP client")
}

/// Why a request failed, in words that say what to check.
pub fn explain(e: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut chain = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        chain.push_str(": ");
        chain.push_str(&s.to_string());
        src = s.source();
    }
    let lower = chain.to_lowercase();
    let hint = if lower.contains("redirect") {
        ""
    } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake")
    {
        " (a TLS error: a proxy that inspects TLS can cause it)"
    } else if lower.contains("dns") || lower.contains("resolve") || lower.contains("lookup") {
        " (no network, or DNS failed)"
    } else if e.is_connect() {
        " (no network, the connection was refused, or a proxy is needed: HTTPS_PROXY is honoured)"
    } else if e.is_timeout() {
        " (it timed out)"
    } else {
        ""
    };
    format!("{chain}{hint}")
}

/// GET `url` into memory, at most `max` bytes.
/// How long a small file (`latest`, the manifest, its signature) may take
/// in all.
pub const SMALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A stop check polled while waiting.
pub type Stop<'a> = &'a (dyn Fn() -> bool + Sync);

/// Fetch a small file whole: at most `max` bytes, within
/// [`SMALL_TIMEOUT`], ended early when `stop` says so (Ctrl-C).
pub async fn fetch(
    client: &reqwest::Client,
    url: &str,
    max: usize,
    stop: Stop<'_>,
) -> Result<Vec<u8>> {
    let body = fetch_whole(client, url, max);
    tokio::pin!(body);
    let deadline = tokio::time::sleep(SMALL_TIMEOUT);
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            r = &mut body => return r,
            _ = &mut deadline => bail!("{url} took longer than {} seconds", SMALL_TIMEOUT.as_secs()),
            _ = tick.tick() => {
                if stop() {
                    bail!("stopped");
                }
            }
        }
    }
}

async fn fetch_whole(client: &reqwest::Client, url: &str, max: usize) -> Result<Vec<u8>> {
    let mut r = client
        .get(url)
        .send()
        .await
        .map_err(|e| anyhow!("couldn't download {url}: {}", explain(&e)))?;
    if !r.status().is_success() {
        bail!("{url} returned HTTP {}", r.status().as_u16());
    }
    if r.content_length().is_some_and(|n| n > max as u64) {
        bail!("{url} is larger than expected");
    }
    let mut body = Vec::new();
    while let Some(chunk) = r
        .chunk()
        .await
        .map_err(|e| anyhow!("the download of {url} was interrupted: {}", explain(&e)))?
    {
        if body.len() + chunk.len() > max {
            bail!("{url} is larger than expected");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The newest version on the `latest` channel.
pub async fn latest(client: &reqwest::Client, base: &str, stop: Stop<'_>) -> Result<String> {
    let url = format!("{}/latest", base.trim_end_matches('/'));
    let body = fetch(client, &url, MAX_VERSION, stop).await?;
    let v = String::from_utf8_lossy(&body).trim().to_string();
    if !valid_version(&v) {
        bail!("{url} didn't name a version (a blocked download service, or a region it doesn't serve?)");
    }
    Ok(v)
}

/// `version`'s manifest and its signature.
pub async fn manifest(
    client: &reqwest::Client,
    base: &str,
    version: &str,
    stop: Stop<'_>,
) -> Result<(Vec<u8>, String)> {
    let m = fetch(client, &manifest_url(base, version), MAX_MANIFEST, stop).await?;
    let s = fetch(client, &signature_url(base, version), MAX_SIGNATURE, stop).await?;
    let s = String::from_utf8(s).map_err(|_| anyhow!("the manifest's signature isn't text"))?;
    Ok((m, s))
}

/// Stream `url` into `dest` (created owner-only, new), which must come to
/// exactly `size` bytes with SHA256 `checksum`. `stop` is polled, so an
/// interrupt ends a stalled download too.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    size: u64,
    checksum: &str,
    stop: Stop<'_>,
) -> Result<()> {
    use sha2::Digest;
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(dest)
        .with_context(|| format!("creating {}", dest.display()))?;
    let mut r = client
        .get(url)
        .send()
        .await
        .map_err(|e| anyhow!("couldn't download {url}: {}", explain(&e)))?;
    if !r.status().is_success() {
        bail!("{url} returned HTTP {}", r.status().as_u16());
    }
    if r.content_length().is_some_and(|n| n > size) {
        bail!("the download is larger than the manifest says ({size} bytes)");
    }
    let mut hash = sha2::Sha256::new();
    let mut got: u64 = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        let chunk = tokio::select! {
            c = r.chunk() => c.map_err(|e| anyhow!("the download was interrupted: {}", explain(&e)))?,
            _ = tick.tick() => {
                if stop() {
                    bail!("stopped");
                }
                continue;
            }
        };
        let Some(chunk) = chunk else { break };
        got += chunk.len() as u64;
        if got > size {
            bail!("the download is larger than the manifest says ({size} bytes)");
        }
        hash.update(&chunk);
        file.write_all(&chunk)
            .with_context(|| format!("writing {} (is the disk full?)", dest.display()))?;
        if stop() {
            bail!("stopped");
        }
    }
    if got != size {
        bail!("the download was interrupted: {got} of {size} bytes arrived");
    }
    file.sync_all().ok();
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != checksum {
        bail!("its SHA256 doesn't match the signed manifest");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_checked_as_the_installer_checks_them() {
        for v in ["2.1.341", "0.0.1", "10.20.30-beta.1", "2.1.89-rc-2"] {
            assert!(valid_version(v), "{v}");
        }
        for v in [
            "",
            "2.1",
            "2.1.3.4",
            "v2.1.3",
            "2.1.x",
            "2.1.3-",
            "2.1.3-a b",
            "../2.1.3",
            "2.1.3/../../x",
            "2.1.3-a..b",
            "2.1.3-.a",
            "2.1.3-a.",
            "<html>",
            "2.1.3\n",
        ] {
            assert!(!valid_version(v), "{v:?}");
        }
    }

    #[test]
    fn urls_follow_the_installers_layout() {
        assert_eq!(
            manifest_url(DOWNLOADS, "2.1.341"),
            "https://downloads.claude.ai/claude-code-releases/2.1.341/manifest.json"
        );
        assert_eq!(
            signature_url(&format!("{DOWNLOADS}/"), "2.1.341"),
            "https://downloads.claude.ai/claude-code-releases/2.1.341/manifest.json.sig"
        );
        assert_eq!(
            binary_url(DOWNLOADS, "2.1.341", "darwin-arm64"),
            "https://downloads.claude.ai/claude-code-releases/2.1.341/darwin-arm64/claude"
        );
    }

    #[test]
    fn platforms_follow_the_installer() {
        let s = |os, arch, rosetta, musl| System {
            os,
            arch,
            rosetta,
            musl,
        };
        assert_eq!(
            platform(s("macos", "aarch64", false, false)).unwrap(),
            "darwin-arm64"
        );
        assert_eq!(
            platform(s("macos", "x86_64", false, false)).unwrap(),
            "darwin-x64"
        );
        // Rosetta gets the native build, as the installer does.
        assert_eq!(
            platform(s("macos", "x86_64", true, false)).unwrap(),
            "darwin-arm64"
        );
        assert_eq!(
            platform(s("linux", "x86_64", false, false)).unwrap(),
            "linux-x64"
        );
        assert_eq!(
            platform(s("linux", "aarch64", false, false)).unwrap(),
            "linux-arm64"
        );
        assert_eq!(
            platform(s("linux", "x86_64", false, true)).unwrap(),
            "linux-x64-musl"
        );
        assert_eq!(
            platform(s("linux", "aarch64", false, true)).unwrap(),
            "linux-arm64-musl"
        );
        for (os, arch) in [
            ("freebsd", "x86_64"),
            ("linux", "x86"),
            ("linux", "riscv64"),
            ("windows", "x86_64"),
        ] {
            assert_eq!(
                platform(s(os, arch, false, false)),
                Err(UNSUPPORTED.into()),
                "{os} {arch}"
            );
        }
    }

    #[test]
    fn the_real_manifest_gives_each_platforms_build() {
        let m = include_bytes!("../../tests/fixtures/claude-code-release/manifest.json");
        let b = build(m, "2.1.341", "darwin-arm64").unwrap();
        assert_eq!(
            b.checksum,
            "d8764aa714ef64a5b11dfc56015586a1c93f9d013444c721a86d9bc8b1fbebcd"
        );
        assert_eq!(b.size, 313691088);
        let musl = build(m, "2.1.341", "linux-x64-musl").unwrap();
        assert_eq!(musl.size, 295895504);
        // Windows builds are claude.exe: never this installer's.
        assert!(build(m, "2.1.341", "win32-x64").is_err());
        // A manifest for another version is refused.
        let e = build(m, "2.1.340", "darwin-arm64").unwrap_err();
        assert!(e.to_string().contains("not 2.1.340"), "{e}");
        assert!(build(m, "2.1.341", "plan9-mips").is_err());
    }

    #[test]
    fn a_malformed_manifest_entry_is_refused() {
        let entry = |p: serde_json::Value| {
            serde_json::json!({"version": "1.2.3", "platforms": {"linux-x64": p}}).to_string()
        };
        let good = serde_json::json!({"binary": "claude", "checksum": "a".repeat(64), "size": 10});
        assert!(build(entry(good.clone()).as_bytes(), "1.2.3", "linux-x64").is_ok());
        for bad in [
            serde_json::json!({"binary": "claude", "checksum": "A".repeat(64), "size": 10}),
            serde_json::json!({"binary": "claude", "checksum": "a".repeat(63), "size": 10}),
            serde_json::json!({"binary": "claude", "checksum": "g".repeat(64), "size": 10}),
            serde_json::json!({"binary": "claude", "checksum": "a".repeat(64), "size": 0}),
            serde_json::json!({"binary": "claude", "checksum": "a".repeat(64), "size": MAX_BINARY + 1}),
            serde_json::json!({"binary": "claude", "checksum": "a".repeat(64), "size": -1}),
            serde_json::json!({"binary": "../claude", "checksum": "a".repeat(64), "size": 10}),
            serde_json::json!({"checksum": "a".repeat(64), "size": 10}),
            serde_json::json!("claude"),
        ] {
            assert!(
                build(entry(bad.clone()).as_bytes(), "1.2.3", "linux-x64").is_err(),
                "{bad}"
            );
        }
        assert!(build(b"not json", "1.2.3", "linux-x64").is_err());
    }

    #[test]
    fn only_https_on_downloads_claude_ai_or_loopback_is_used() {
        assert!(client(DOWNLOADS).is_ok());
        assert!(client("http://127.0.0.1:9/r").is_ok());
        let e = client("http://downloads.claude.ai/claude-code-releases").unwrap_err();
        assert!(e.to_string().contains("https"), "{e}");
        let e = client("https://evil.example/claude-code-releases").unwrap_err();
        assert!(
            e.to_string().contains("only from downloads.claude.ai"),
            "{e}"
        );
    }
}
