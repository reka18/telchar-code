//! Each headless agent's own login service ([D101](../../../DECISIONLOG.md#d101)),
//! as the phone host has one ([`crate::host_service`]): a launchd agent on
//! macOS, a systemd user unit on Linux, running `telchar __agent NAME` at
//! login and again when it fails, its output in the agent's `agent.log`.
//!
//! - macOS: `~/Library/LaunchAgents/com.skepticdogsoftware.telchar.agent.NAME.plist`
//! - Linux: `~/.config/systemd/user/telchar-agent-NAME.service`
//!
//! The service gets the `PATH` saved with the agent, a UTF-8 `LANG`, and
//! the user's data, state and service folders ([`crate::agents::UserDirs`]),
//! so `telchar __agent` finds the agent whatever `HOME` or XDG variables
//! the service manager starts it with.
//!
//! Everything that touches a service manager goes through a [`Runner`]
//! and a [`Places`], so tests use a folder of their own and a runner that
//! only records: they never reach the real launchd, systemd or
//! `~/Library`.

use std::path::{Path, PathBuf};

/// The start of every agent's launchd label; the name follows.
pub const LABEL_PREFIX: &str = "com.skepticdogsoftware.telchar.agent.";
/// The start of every agent's systemd unit; the name and `.service` follow.
pub const UNIT_PREFIX: &str = "telchar-agent-";

/// The service manager's platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// launchd.
    Mac,
    /// systemd.
    Linux,
}

impl Os {
    pub fn here() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// Agent `name`'s launchd label.
pub fn label(name: &str) -> String {
    format!("{LABEL_PREFIX}{name}")
}

/// Agent `name`'s systemd unit.
pub fn unit_name(name: &str) -> String {
    format!("{UNIT_PREFIX}{name}.service")
}

/// Agent `name`'s service file's name.
pub fn file_name(os: Os, name: &str) -> String {
    match os {
        Os::Mac => format!("{}.plist", label(name)),
        Os::Linux => unit_name(name),
    }
}

/// Every agent's service file's name, as a pattern (`*` for the name).
pub fn file_pattern(os: Os) -> String {
    file_name(os, "*")
}

/// The folder the service files are in for `home`, on `os`, with
/// `xdg_config` the `XDG_CONFIG_HOME` to use on Linux.
pub fn dir_for(os: Os, home: &Path, xdg_config: Option<&Path>) -> PathBuf {
    match os {
        Os::Mac => home.join("Library/LaunchAgents"),
        Os::Linux => xdg_config
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".config"))
            .join("systemd/user"),
    }
}

fn xdg_config() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// The user's service folder: [`crate::agents::USER_SERVICE_VAR`] in an
/// agent's own Telchar, else from the account's own home folder (not
/// `$HOME`, which is the agent's in an agent).
pub fn user_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os(crate::agents::USER_SERVICE_VAR).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(v);
        if p.is_absolute() {
            return Some(p);
        }
    }
    let home = crate::paths::account_home().or_else(dirs::home_dir)?;
    Some(dir_for(Os::here(), &home, xdg_config().as_deref()))
}

/// Every folder the user's services may be in, for the protected list:
/// [`user_dir`], and from `$HOME` too where it differs.
pub fn user_dirs() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = user_dir().into_iter().collect();
    for home in [crate::paths::account_home(), dirs::home_dir()]
        .into_iter()
        .flatten()
    {
        let d = dir_for(Os::here(), &home, xdg_config().as_deref());
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// What an agent's service runs, and with what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    /// The Telchar to run.
    pub program: PathBuf,
    /// The agent's `agent.log`.
    pub log: PathBuf,
    pub path: String,
    pub lang: String,
    /// The user's folders, passed to `telchar __agent`.
    pub user: crate::agents::UserDirs,
    /// Its name on tailbus, when it's on there too (D126): the service
    /// runs with `TAILBUS_AGENT` set to it.
    pub tailbus: Option<String>,
}

impl Spec {
    /// The spec for agent `a` in `layout`, run by this Telchar.
    pub fn for_agent(
        a: &crate::agents::Answers,
        layout: &crate::agents::Layout,
        user: crate::agents::UserDirs,
    ) -> Result<Spec, String> {
        let here = crate::host_service::Spec::here()?;
        Ok(Spec {
            name: a.name.clone(),
            program: here.program,
            log: layout.log(),
            path: a.path.clone().unwrap_or(here.path),
            lang: here.lang,
            user,
            tailbus: a.tailbus.then(|| a.name.clone()),
        })
    }

    fn env(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("PATH", self.path.clone()),
            ("LANG", self.lang.clone()),
            (
                crate::agents::USER_DATA_VAR,
                self.user.data.display().to_string(),
            ),
            (
                crate::agents::USER_STATE_VAR,
                self.user.state.display().to_string(),
            ),
            (
                crate::agents::USER_SERVICE_VAR,
                self.user.services.display().to_string(),
            ),
            // The user's tailbus folder (#426), resolved as the user: the
            // agent's own `HOME` would put tailbus's socket inside it.
            (
                crate::agents::USER_TAILBUS_VAR,
                self.user.tailbus.display().to_string(),
            ),
        ];
        // On tailbus under its name (D126); off, there's none, and
        // `telchar __agent` removes any it inherits.
        if let Some(n) = &self.tailbus {
            out.push((crate::tailbus_peer::AGENT_ENV, n.clone()));
        }
        out
    }
}

use crate::host_service::{quoted, xml};

/// How long the service manager lets a stopping agent finish before it
/// kills it (launchd's `ExitTimeOut`, systemd's `TimeoutStopSec`): longer
/// than the minute the agent gives its running requests to answer and
/// tidy up (D110), as Claude Code's supervisor gives its sessions about a
/// minute.
pub const STOP_TIMEOUT_SECS: u32 = 75;

/// The launchd agent for `spec`.
pub fn plist(spec: &Spec) -> String {
    let env: String = spec
        .env()
        .iter()
        .map(|(k, v)| format!("\t\t<key>{k}</key>\n\t\t<string>{}</string>\n", xml(v)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		<string>{arg}</string>
		<string>{name}</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
{env}	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>10</integer>
	<key>ExitTimeOut</key>
	<integer>{stop}</integer>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#,
        label = xml(&label(&spec.name)),
        program = xml(&spec.program.display().to_string()),
        arg = crate::agents::CHILD_ARG,
        name = xml(&spec.name),
        log = xml(&spec.log.display().to_string()),
        stop = STOP_TIMEOUT_SECS,
    )
}

/// The systemd user unit for `spec`.
pub fn unit(spec: &Spec) -> String {
    let env: String = spec
        .env()
        .iter()
        .map(|(k, v)| format!("Environment={}\n", quoted(&format!("{k}={v}"))))
        .collect();
    format!(
        "[Unit]\n\
         Description=Telchar headless agent {name}\n\
         \n\
         [Service]\n\
         ExecStart={program} {arg} {name}\n\
         {env}\
         Restart=on-failure\n\
         RestartSec=10\n\
         TimeoutStopSec={stop}\n\
         StandardOutput=append:{log}\n\
         StandardError=append:{log}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        name = spec.name,
        program = quoted(&spec.program.display().to_string()),
        arg = crate::agents::CHILD_ARG,
        log = spec.log.display(),
        stop = STOP_TIMEOUT_SECS,
    )
}

/// The service file's text on `os`.
pub fn file_text(os: Os, spec: &Spec) -> String {
    match os {
        Os::Mac => plist(spec),
        Os::Linux => unit(spec),
    }
}

/// A service manager command: a program and its arguments.
pub type Cmd = Vec<String>;

fn cmd(parts: &[&str]) -> Cmd {
    parts.iter().map(|s| s.to_string()).collect()
}

/// Runs service manager commands.
pub trait Runner {
    /// Run `c`; its output, or why it failed.
    fn run(&self, c: &Cmd) -> Result<String, String>;
}

/// The real service manager (or, with [`crate::host_service::LOG_VAR`]
/// set, that file, as the host's service does).
pub struct System;

impl Runner for System {
    fn run(&self, c: &Cmd) -> Result<String, String> {
        if let Some(log) = std::env::var_os(crate::host_service::LOG_VAR).filter(|v| !v.is_empty())
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .map_err(|e| e.to_string())?;
            writeln!(f, "{}", c.join(" ")).map_err(|e| e.to_string())?;
            return Ok(String::new());
        }
        let out = std::process::Command::new(&c[0])
            .args(&c[1..])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("running {}: {e}", c[0]))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "{} failed: {}",
                c.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

/// Where services go and for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub os: Os,
    /// The service folder.
    pub dir: PathBuf,
    pub uid: u32,
}

impl Places {
    /// The user's own, on this platform.
    pub fn user() -> Result<Places, String> {
        Ok(Places {
            os: Os::here(),
            dir: user_dir().ok_or("no home folder")?,
            uid: uid(),
        })
    }

    /// Agent `name`'s service file.
    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(file_name(self.os, name))
    }

    fn target(&self, name: &str) -> String {
        format!("gui/{}/{}", self.uid, label(name))
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    /// The commands that load agent `name`'s installed service (replacing
    /// a loaded one) and start it. The first may fail (nothing loaded).
    pub fn install_cmds(&self, name: &str) -> Vec<Cmd> {
        match self.os {
            Os::Mac => vec![
                cmd(&["launchctl", "bootout", &self.target(name)]),
                cmd(&[
                    "launchctl",
                    "bootstrap",
                    &self.domain(),
                    &self.file(name).display().to_string(),
                ]),
            ],
            Os::Linux => vec![
                cmd(&["systemctl", "--user", "daemon-reload"]),
                cmd(&["systemctl", "--user", "enable", "--now", &unit_name(name)]),
            ],
        }
    }

    /// The commands that start it. On macOS the first may fail (loaded
    /// already).
    pub fn start_cmds(&self, name: &str) -> Vec<Cmd> {
        match self.os {
            Os::Mac => vec![
                cmd(&[
                    "launchctl",
                    "bootstrap",
                    &self.domain(),
                    &self.file(name).display().to_string(),
                ]),
                cmd(&["launchctl", "kickstart", &self.target(name)]),
            ],
            Os::Linux => vec![cmd(&["systemctl", "--user", "start", &unit_name(name)])],
        }
    }

    /// The commands that stop it until it's started again (launchd would
    /// otherwise bring a stopped agent back).
    pub fn stop_cmds(&self, name: &str) -> Vec<Cmd> {
        match self.os {
            Os::Mac => vec![cmd(&["launchctl", "bootout", &self.target(name)])],
            Os::Linux => vec![cmd(&["systemctl", "--user", "stop", &unit_name(name)])],
        }
    }

    /// The commands that stop and unload it before its file goes.
    pub fn uninstall_cmds(&self, name: &str) -> Vec<Cmd> {
        match self.os {
            Os::Mac => vec![cmd(&["launchctl", "bootout", &self.target(name)])],
            Os::Linux => vec![cmd(&[
                "systemctl",
                "--user",
                "disable",
                "--now",
                &unit_name(name),
            ])],
        }
    }

    /// The commands after its file is removed.
    pub fn after_uninstall_cmds(&self) -> Vec<Cmd> {
        match self.os {
            Os::Mac => Vec::new(),
            Os::Linux => vec![cmd(&["systemctl", "--user", "daemon-reload"])],
        }
    }

    /// The command that asks whether it runs.
    pub fn status_cmd(&self, name: &str) -> Cmd {
        match self.os {
            Os::Mac => cmd(&["launchctl", "print", &self.target(name)]),
            Os::Linux => cmd(&["systemctl", "--user", "is-active", &unit_name(name)]),
        }
    }
}

fn uid() -> u32 {
    #[cfg(unix)]
    {
        crate::daemon::fs::euid()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Write `spec`'s service file (0644, as service managers expect, never
/// through a symlink) and start the service.
pub fn install(p: &Places, spec: &Spec, r: &dyn Runner) -> Result<PathBuf, String> {
    let file = write(p, spec)?;
    for (i, c) in p.install_cmds(&spec.name).iter().enumerate() {
        // Unloading what isn't loaded fails; that's fine.
        let quiet = p.os == Os::Mac && i == 0;
        if let Err(e) = r.run(c) {
            if !quiet {
                return Err(e);
            }
        }
    }
    Ok(file)
}

/// Write `spec`'s service file, checked first.
fn write(p: &Places, spec: &Spec) -> Result<PathBuf, String> {
    if !crate::agents::valid_name(&spec.name) {
        return Err(format!("{:?} can't name an agent", spec.name));
    }
    for v in [
        spec.program.display().to_string(),
        spec.log.display().to_string(),
        spec.path.clone(),
        spec.lang.clone(),
        spec.tailbus.clone().unwrap_or_default(),
        spec.user.tailbus.display().to_string(),
    ] {
        if v.chars().any(char::is_control) {
            return Err("the service's settings can't hold control characters".into());
        }
    }
    std::fs::create_dir_all(&p.dir).map_err(|e| format!("{}: {e}", p.dir.display()))?;
    let file = p.file(&spec.name);
    write_service_file(&file, file_text(p.os, spec).as_bytes())?;
    Ok(file)
}

/// Rewrite `spec`'s service file after a change to it (D126: tailbus
/// turned on or off), and restart the service when `running`, so it runs
/// with the new file; a stopped one stays stopped.
pub fn rewrite(p: &Places, spec: &Spec, r: &dyn Runner, running: bool) -> Result<PathBuf, String> {
    if running {
        install(p, spec, r)?;
        // systemd's `enable --now` leaves a running unit as it is.
        if p.os == Os::Linux {
            r.run(&cmd(&[
                "systemctl",
                "--user",
                "restart",
                &unit_name(&spec.name),
            ]))?;
        }
        return Ok(p.file(&spec.name));
    }
    let file = write(p, spec)?;
    if p.os == Os::Linux {
        let _ = r.run(&cmd(&["systemctl", "--user", "daemon-reload"]));
    }
    Ok(file)
}

/// `bytes` at `path` (0644), by renaming a new file over it.
fn write_service_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::paths::write_private(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Start agent `name`'s service.
pub fn start(p: &Places, name: &str, r: &dyn Runner) -> Result<(), String> {
    if !p.file(name).is_file() {
        return Err(format!("{name} has no service installed"));
    }
    for (i, c) in p.start_cmds(name).iter().enumerate() {
        let quiet = p.os == Os::Mac && i == 0;
        if let Err(e) = r.run(c) {
            if !quiet {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Stop agent `name`'s service (it stays installed).
pub fn stop(p: &Places, name: &str, r: &dyn Runner) -> Result<(), String> {
    p.stop_cmds(name)
        .iter()
        .try_for_each(|c| r.run(c).map(|_| ()))
}

/// Stop agent `name`'s service and remove its file.
pub fn uninstall(p: &Places, name: &str, r: &dyn Runner) -> Result<(), String> {
    for c in p.uninstall_cmds(name) {
        let _ = r.run(&c);
    }
    let file = p.file(name);
    match std::fs::remove_file(&file) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", file.display())),
    }
    for c in p.after_uninstall_cmds() {
        let _ = r.run(&c);
    }
    Ok(())
}

/// Whether agent `name`'s service is installed, and running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub installed: bool,
    pub running: bool,
}

/// Agent `name`'s service's status.
pub fn status(p: &Places, name: &str, r: &dyn Runner) -> Status {
    let installed = p.file(name).is_file();
    let running = installed
        && r.run(&p.status_cmd(name)).is_ok_and(|out| match p.os {
            Os::Mac => out.lines().any(|l| l.trim() == "state = running"),
            Os::Linux => out.trim() == "active",
        });
    Status { installed, running }
}

#[cfg(test)]
#[path = "agent_service_tests.rs"]
mod tests;
