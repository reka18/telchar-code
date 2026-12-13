//! A fake Claude Code release (D114): an OpenPGP test key that signs its
//! manifests, a loopback HTTP server laid out as `downloads.claude.ai`
//! (`latest`, `<version>/manifest.json`, `.sig`, `<platform>/claude`),
//! a fake installer binary (a script: `--version`, and `install <version>`
//! puts a fake `claude` in `$HOME/.local/bin`) and that fake `claude`
//! (`--version`, `auth status`, `auth login`, `setup-token`).
//!
//! Nothing here reaches the network or touches a real `claude`.

use pgp::composed::{
    ArmorOptions, DetachedSignature, EncryptionCaps, KeyType, SecretKeyParamsBuilder,
    SignedPublicKey, SignedSecretKey,
};
pub use pgp::crypto::hash::HashAlgorithm;
use pgp::types::Password;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A test signing key.
pub struct TestKey(SignedSecretKey);

impl TestKey {
    /// A new Ed25519 key (quick to make).
    pub fn new(name: &str) -> TestKey {
        let mut p = SecretKeyParamsBuilder::default();
        p.key_type(KeyType::Ed25519Legacy)
            .can_certify(true)
            .can_sign(true)
            .can_encrypt(EncryptionCaps::None)
            .primary_user_id(format!("{name} <test@example.invalid>"));
        let key = p
            .build()
            .unwrap()
            .generate(rand::thread_rng())
            .expect("generating a test key");
        TestKey(key)
    }

    /// A new RSA key of `bits` (for hashes Ed25519 can't sign with, such
    /// as SHA-1).
    pub fn rsa(name: &str, bits: u32) -> TestKey {
        let mut p = SecretKeyParamsBuilder::default();
        p.key_type(KeyType::Rsa(bits))
            .can_certify(true)
            .can_sign(true)
            .can_encrypt(EncryptionCaps::None)
            .primary_user_id(format!("{name} <test@example.invalid>"));
        let key = p
            .build()
            .unwrap()
            .generate(rand::thread_rng())
            .expect("generating a test key");
        TestKey(key)
    }

    /// The armored public key.
    pub fn public_armored(&self) -> String {
        SignedPublicKey::from(self.0.clone())
            .to_armored_string(ArmorOptions::default())
            .unwrap()
    }

    /// An armored detached signature of `data` (binary, SHA-256).
    pub fn sign(&self, data: &[u8]) -> String {
        self.sign_as(data, false, HashAlgorithm::Sha256)
    }

    /// An armored detached signature of `data`: a text signature when
    /// `text`, with `hash` (for the signatures Telchar must refuse).
    pub fn sign_as(&self, data: &[u8], text: bool, hash: HashAlgorithm) -> String {
        let (key, pw) = (&self.0.primary_key, Password::empty());
        let sig = if text {
            DetachedSignature::sign_text_data(rand::thread_rng(), key, &pw, hash, data)
        } else {
            DetachedSignature::sign_binary_data(rand::thread_rng(), key, &pw, hash, data)
        };
        sig.unwrap()
            .to_armored_string(ArmorOptions::default())
            .unwrap()
    }
}

/// The SHA256 of `data`, as hex.
pub fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every platform the real manifests list (macOS, Linux and musl).
pub const PLATFORMS: [&str; 6] = [
    "darwin-arm64",
    "darwin-x64",
    "linux-arm64",
    "linux-x64",
    "linux-arm64-musl",
    "linux-x64-musl",
];

/// A manifest for `version` whose every platform is `binary`.
pub fn manifest(version: &str, binary: &[u8]) -> Vec<u8> {
    let mut platforms = String::new();
    for (i, p) in PLATFORMS.iter().enumerate() {
        if i > 0 {
            platforms.push(',');
        }
        platforms.push_str(&format!(
            "\"{p}\":{{\"binary\":\"claude\",\"checksum\":\"{}\",\"size\":{}}}",
            sha256(binary),
            binary.len()
        ));
    }
    format!("{{\"version\":\"{version}\",\"platforms\":{{{platforms}}}}}").into_bytes()
}

/// The fake's side of Claude Code's stream-json start (the login check):
/// every control request answered, `initialize` with the version, the
/// login (from `$HOME/claude-logged-in` or a token) and two models.
const STREAM: &str = r#"
import json, os, sys
v = sys.argv[1]
logged = os.path.exists(os.path.join(os.environ.get("HOME", "/nonexistent"), "claude-logged-in")) or bool(os.environ.get("CLAUDE_CODE_OAUTH_TOKEN"))
account = {"tokenSource": "claude.ai" if logged else "none", "apiProvider": "firstParty", "subscriptionType": "max"}
models = [{"value": "opus", "displayName": "Opus", "supportedEffortLevels": ["low", "high"]}, {"value": "haiku", "displayName": "Haiku", "supportedEffortLevels": []}]
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("type") != "control_request":
        continue
    sub = m.get("request", {}).get("subtype")
    r = {"claude_code_version": v, "account": account, "models": models} if sub == "initialize" else {}
    print(json.dumps({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"), "response": r}}), flush=True)
"#;

/// The fake `claude` the installer puts in place. Its login is a file in
/// `$HOME`: `auth login` makes it, `auth status` checks it (after making
/// `$HOME/auth-status-started` and sleeping as many seconds as
/// `$HOME/auth-status-waits` says, when that file is there; `--version`
/// does the same once with `$HOME/version-waits` and
/// `$HOME/version-started`). `auth login`, `setup-token` and any other
/// command add their arguments to `$HOME/claude-calls`. Started as
/// Telchar starts Claude Code (stream-json), it answers the login check
/// with `python3`.
pub fn fake_claude(version: &str) -> String {
    let stream = STREAM.replace('\'', "");
    format!(
        r#"#!/bin/sh
for a in "$@"; do
  if [ "$a" = "stream-json" ]; then exec python3 -I -B -c '{stream}' "{version}"; fi
done
case "$1" in
--version)
  if [ -f "$HOME/version-waits" ]; then w=$(cat "$HOME/version-waits"); rm -f "$HOME/version-waits"; : > "$HOME/version-started"; sleep "$w"; fi
  echo "{version} (Claude Code)" ;;
auth)
  case "$2" in
  status)
    if [ -f "$HOME/auth-status-waits" ]; then : > "$HOME/auth-status-started"; sleep "$(cat "$HOME/auth-status-waits")"; fi
    [ -f "$HOME/claude-logged-in" ] && {{ echo "Logged in"; exit 0; }}; echo "Not logged in"; exit 1 ;;
  login) echo "fake claude auth login"; : > "$HOME/claude-logged-in"; echo "$*" >> "$HOME/claude-calls"; exit 0 ;;
  esac ;;
setup-token)
  echo "$*" >> "$HOME/claude-calls"
  echo "Your OAuth token (valid for 1 year):"
  echo ""
  echo "sk-ant-oat01-FakeFakeFakeFakeFakeFakeFakeFakeFakeFake0123456789_-FakeFakeFakeFakeFake-xyzAA"
  echo ""
  echo "Store this token securely."
  ;;
*) echo "$*" >> "$HOME/claude-calls" ;;
esac
"#
    )
}

/// The fake installer binary: `--version` prints `reports`; `install
/// latest` puts a fake `claude` of `version` in `$HOME/.local/bin` (a link
/// into `~/.local/share/claude/versions`), and records its arguments and
/// `HTTPS_PROXY` in `$HOME/installer-ran`. `$HOME/fail-install` makes it
/// fail. `marker` makes each test's binary its own.
pub fn installer(version: &str, reports: &str, marker: &str) -> Vec<u8> {
    format!(
        r#"#!/bin/sh
# fake Claude Code installer {marker}
case "$1" in
--version) echo "{reports} (Claude Code)" ;;
install)
  echo "args=$*" >> "$HOME/installer-ran"
  echo "proxy=${{HTTPS_PROXY:-}}" >> "$HOME/installer-ran"
  echo "self=$0" >> "$HOME/installer-ran"
  echo "cwd=$(pwd)" >> "$HOME/installer-ran"
  if [ -f "$HOME/fail-install" ]; then echo "fake installer failed on purpose" >&2; exit 3; fi
  mkdir -p "$HOME/.local/bin" "$HOME/.local/share/claude/versions"
  cat > "$HOME/.local/share/claude/versions/{version}" <<'CLAUDE'
{claude}
CLAUDE
  chmod 755 "$HOME/.local/share/claude/versions/{version}"
  ln -sf "$HOME/.local/share/claude/versions/{version}" "$HOME/.local/bin/claude"
  echo "Claude Code successfully installed!"
  ;;
esac
"#,
        claude = fake_claude(version)
    )
    .into_bytes()
}

/// What the server answers for a path.
#[derive(Clone, Debug)]
pub enum Route {
    Body(Vec<u8>),
    /// A 302 to this location.
    Redirect(String),
    /// Says `Content-Length: declared`, sends `body`, and hangs up.
    Truncated {
        declared: usize,
        body: Vec<u8>,
    },
    Status(u16),
    /// Never answers (the connection is held for a minute, then closed).
    Stall,
}

/// The loopback release server.
pub struct Server {
    pub url: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub fn start() -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/claude-code-releases",
            listener.local_addr().unwrap()
        );
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r, h) = (routes.clone(), hits.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { break };
                let (r, h) = (r.clone(), h.clone());
                std::thread::spawn(move || serve(&mut conn, &r, &h));
            }
        });
        Server { url, routes, hits }
    }

    /// Answer `path` (after `/claude-code-releases`) with `route`.
    pub fn route(&self, path: &str, route: Route) {
        self.routes
            .lock()
            .unwrap()
            .insert(format!("/claude-code-releases{path}"), route);
    }

    /// A release: `latest`, its manifest signed by `key`, and `binary`.
    pub fn release(&self, key: &TestKey, version: &str, binary: &[u8]) {
        let m = manifest(version, binary);
        self.route("/latest", Route::Body(format!("{version}\n").into_bytes()));
        self.route(
            &format!("/{version}/manifest.json.sig"),
            Route::Body(key.sign(&m).into_bytes()),
        );
        self.route(&format!("/{version}/manifest.json"), Route::Body(m));
        for p in PLATFORMS {
            self.route(
                &format!("/{version}/{p}/claude"),
                Route::Body(binary.to_vec()),
            );
        }
    }

    /// The paths asked for, in order.
    pub fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }

    /// Whether any binary was downloaded.
    pub fn binary_fetched(&self) -> bool {
        self.hits().iter().any(|p| p.ends_with("/claude"))
    }
}

fn serve(
    conn: &mut std::net::TcpStream,
    routes: &Mutex<HashMap<String, Route>>,
    hits: &Mutex<Vec<String>>,
) {
    let mut req = Vec::new();
    let mut b = [0u8; 1024];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
        match conn.read(&mut b) {
            Ok(0) | Err(_) => return,
            Ok(n) => req.extend_from_slice(&b[..n]),
        }
        if req.len() > 64 * 1024 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&req);
    let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
    hits.lock().unwrap().push(path.clone());
    let route = routes.lock().unwrap().get(&path).cloned();
    let head = |status: &str, len: usize, extra: &str| {
        format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n{extra}\r\n")
    };
    let _ = match route {
        Some(Route::Body(body)) => conn
            .write_all(head("200 OK", body.len(), "").as_bytes())
            .and_then(|_| conn.write_all(&body)),
        Some(Route::Redirect(to)) => {
            conn.write_all(head("302 Found", 0, &format!("Location: {to}\r\n")).as_bytes())
        }
        Some(Route::Truncated { declared, body }) => conn
            .write_all(head("200 OK", declared, "").as_bytes())
            .and_then(|_| conn.write_all(&body)),
        Some(Route::Status(n)) => conn.write_all(head(&format!("{n} X"), 0, "").as_bytes()),
        Some(Route::Stall) => {
            std::thread::sleep(std::time::Duration::from_secs(60));
            Ok(())
        }
        None => conn.write_all(head("404 Not Found", 0, "").as_bytes()),
    };
    let _ = conn.flush();
    let _ = conn.shutdown(std::net::Shutdown::Both);
}

/// A fake `codesign` that accepts everything and records its arguments in
/// `log`.
pub fn fake_codesign(dir: &Path, log: &Path, ok: bool) -> std::path::PathBuf {
    let p = dir.join(if ok { "codesign-ok" } else { "codesign-bad" });
    crate::write_executable(
        &p,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n{}\n",
            log.display(),
            if ok {
                "exit 0"
            } else {
                "echo 'code object is not signed at all' >&2; exit 1"
            }
        ),
    );
    p
}

/// A fake Homebrew `brew` at `dir/brew`: it records each run's arguments
/// in `log`; `install --cask claude-code` puts the fake `claude` (reporting
/// `version`) into `prefix/Caskroom/claude-code/<version>/claude` and links
/// it from `bin/claude`, as the cask does. It fails when `log` has a line
/// that is just `fail` (write one there first). It never touches `$HOME`.
pub fn fake_brew(
    dir: &Path,
    version: &str,
    log: &Path,
    prefix: &Path,
    bin: &Path,
) -> std::path::PathBuf {
    let p = dir.join("brew");
    let cask = prefix.join("Caskroom/claude-code").join(version);
    crate::write_executable(
        &p,
        format!(
            r#"#!/bin/sh
echo "$*" >> '{log}'
if [ "$*" != "install --cask claude-code" ]; then exit 1; fi
if grep -qx fail '{log}'; then echo "fake brew failed on purpose" >&2; exit 1; fi
mkdir -p '{cask}' '{bin}'
cat > '{cask}/claude' <<'CLAUDE'
{claude}
CLAUDE
chmod 755 '{cask}/claude'
ln -sf '{cask}/claude' '{bin}/claude'
echo "==> Installing Cask claude-code"
"#,
            log = log.display(),
            cask = cask.display(),
            bin = bin.display(),
            claude = fake_claude(version),
        ),
    );
    p
}
