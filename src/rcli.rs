//! rcli integration: finding the binary, its `--json` commands, and the shell lines
//! give types into a project terminal for its interactive commands.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    ffi::OsString,
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::Duration,
};
use wait_timeout::ChildExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    Claude,
    Codex,
    #[serde(rename = "agy")]
    Antigravity,
    #[serde(rename = "opencode")]
    OpenCode,
}
impl Agent {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Antigravity, Self::OpenCode];
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::OpenCode => "opencode",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
        }
    }
    fn approval_flag(agent: Option<Self>) -> &'static str {
        if agent == Some(Self::Antigravity) {
            "--approvals=native"
        } else {
            "--approvals=ide"
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.id() == text)
    }
    /// The agent of a tmux session named `rcli-<project-id>-<agent>`.
    pub fn of_session(name: &str) -> Option<Self> {
        Self::parse(name.rsplit('-').next()?)
    }
}

/// Directories GUI apps often miss from PATH, where rcli and its tools are installed.
fn extra_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join("go/bin"));
        dirs.push(home.join("bin"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs
}

/// PATH of the user's login shell plus common install directories. A Finder-launched
/// app inherits a minimal PATH without ssh, rsync or rcli itself.
pub fn search_path() -> &'static OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = login_shell_path()
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        if let Some(current) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&current));
        }
        dirs.extend(extra_dirs());
        let mut unique = Vec::new();
        for dir in dirs {
            if !dir.as_os_str().is_empty() && !unique.contains(&dir) {
                unique.push(dir);
            }
        }
        std::env::join_paths(unique).unwrap_or_default()
    })
}

fn login_shell_path() -> Option<OsString> {
    if cfg!(windows) {
        return None;
    }
    const MARKER: &str = "__GIVE_PATH__";
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-c", &format!("printf '\\n{MARKER}%s' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    if child.wait_timeout(Duration::from_secs(3)).ok()?.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let text = reader.join().ok()?;
    let path = text.rsplit_once(MARKER)?.1.trim();
    (!path.is_empty()).then(|| path.into())
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| path.into()),
        None => path.into(),
    }
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

/// The rcli binary: the configured path when one is set, otherwise the first
/// `rcli` on the search path.
pub fn locate(configured: &str) -> Option<PathBuf> {
    // The first search starts a login shell for its PATH.
    let _running = activity::begin("Looking for rcli", false);
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = expand_home(configured);
        return executable(&path).then_some(path);
    }
    let name = if cfg!(windows) { "rcli.exe" } else { "rcli" };
    std::env::split_paths(search_path())
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
}

/// Quotes `text` for a POSIX shell command line.
pub fn shell_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+=:@%,".contains(&b))
    {
        return text.into();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// What the VPS reports about a session. `Unknown` covers an older rcli, which
/// sends only `name` and `attached`, and states added to the contract later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    /// An rcli client on a Mac holds the project: sync and local_mac work.
    Connected,
    /// Open in a terminal without an rcli client, as with `rcli shell`.
    Attached,
    /// Left to work without the Mac on purpose.
    Background,
    /// Lost its Mac without the background mark; the VPS stops it at `stops_at`.
    Detached,
    /// Stopped by the VPS with its conversation saved; attaching continues it.
    Stopped,
    #[default]
    #[serde(other)]
    Unknown,
}

/// How the interface groups sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionGroup {
    Running,
    Stopping,
    Stopped,
}
impl SessionGroup {
    pub const ALL: [Self; 3] = [Self::Running, Self::Stopping, Self::Stopped];
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Stopping => "Stopping soon",
            Self::Stopped => "Stopped",
        }
    }
}

/// One agent session of any project, from `rcli --json sessions`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Session {
    pub run: String,
    pub limit: Option<u32>,
    pub approval_run: Option<String>,
    /// The tmux session and the key `attach`, `detach` and `stop` take.
    pub name: String,
    pub attached: bool,
    /// The workspace id on the VPS.
    pub project: String,
    #[serde(rename = "agent")]
    pub agent_id: String,
    pub state: SessionState,
    pub terminals: u32,
    pub client: bool,
    pub created: String,
    pub activity: String,
    /// Since when the session is in background, detached or stopped.
    pub since: String,
    /// Only for a detached session: when the VPS stops the agent.
    pub stops_at: String,
    pub conversation: Option<Conversation>,
    /// The project folder on this Mac; empty when this Mac never opened it.
    pub root: String,
}
impl Session {
    pub fn agent(&self) -> Option<Agent> {
        Agent::parse(&self.agent_id).or_else(|| Agent::of_session(&self.name))
    }
    pub fn agent_label(&self) -> &str {
        match self.agent() {
            Some(agent) => agent.label(),
            None if self.agent_id.is_empty() => "Agent",
            None => &self.agent_id,
        }
    }
    pub fn group(&self) -> SessionGroup {
        match self.state {
            SessionState::Detached => SessionGroup::Stopping,
            SessionState::Stopped => SessionGroup::Stopped,
            _ => SessionGroup::Running,
        }
    }
    pub fn stopped(&self) -> bool {
        self.state == SessionState::Stopped
    }
    /// Whether `rcli detach` applies: the agent runs and is not in background yet.
    pub fn can_background(&self) -> bool {
        matches!(
            self.state,
            SessionState::Connected | SessionState::Attached | SessionState::Detached
        )
    }
    /// The conversation's first line, or the agent when it is unknown.
    pub fn title(&self) -> String {
        self.conversation
            .as_ref()
            .and_then(|conversation| {
                conversation
                    .title
                    .lines()
                    .find(|line| !line.trim().is_empty())
            })
            .map(|line| line.trim().to_owned())
            .unwrap_or_else(|| format!("{} session", self.agent_label()))
    }
    pub fn dangerous(&self) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.dangerous)
    }
    /// The project folder's name, or the workspace id without its hash.
    pub fn folder(&self) -> String {
        if let Some(name) = Path::new(&self.root).file_name() {
            return name.to_string_lossy().into_owned();
        }
        match self.project.rsplit_once('-') {
            Some((name, hash))
                if !name.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                name.to_owned()
            }
            _ if self.project.is_empty() => self.name.clone(),
            _ => self.project.clone(),
        }
    }
    /// The state in words at unix time `now`, with how long it lasts or has left.
    pub fn state_label(&self, now: i64) -> String {
        let since = unix_time(&self.since).map(|at| span(now - at));
        match self.state {
            SessionState::Connected => "connected to this Mac".into(),
            SessionState::Attached => "open in a terminal".into(),
            SessionState::Background => match since {
                Some(time) => format!("in background {time}"),
                None => "in background".into(),
            },
            SessionState::Detached => match unix_time(&self.stops_at) {
                Some(at) if at > now => format!("stops in {}", span(at - now)),
                Some(_) => "stopping".into(),
                None => "without a Mac".into(),
            },
            SessionState::Stopped => match since {
                Some(time) => format!("stopped {time} ago"),
                None => "stopped".into(),
            },
            SessionState::Unknown if self.attached => "attached".into(),
            SessionState::Unknown => "running".into(),
        }
    }
}

/// Seconds since the unix epoch of an RFC 3339 time such as
/// `2026-11-21T09:58:40+03:00` or `2026-10-28T05:37:01.18Z`.
pub fn unix_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let zone = text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let seconds = zone.get(1..3)?.parse::<i64>().ok()? * 3600
                + zone.get(4..6)?.parse::<i64>().ok()? * 60;
            if *sign == b'-' { -seconds } else { seconds }
        }
        _ => return None,
    };
    // Days from the civil date, after Howard Hinnant's algorithm.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// The current unix time in seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// A duration in its largest unit: `40 s`, `12 min`, `3 h`, `2 d`.
pub fn span(seconds: i64) -> String {
    let seconds = seconds.max(0);
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        3600..86_400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86_400),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Status {
    pub id: String,
    pub local: String,
    pub remote: String,
    pub client_active: bool,
    pub upload_pending: u64,
    pub download_pending: u64,
    pub conflicts: Vec<String>,
    pub sessions: Vec<Session>,
    pub updated: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Conversation {
    pub agent: String,
    pub id: String,
    pub title: String,
    pub updated: String,
    pub dangerous: bool,
    /// The live session that has this conversation open, in `resume --list`.
    pub session: String,
    pub state: SessionState,
}
impl Conversation {
    /// Whether a session on the VPS has this conversation open, stopped or not.
    pub fn live(&self) -> bool {
        !self.session.is_empty()
    }
    /// Whether its agent is working on the VPS right now.
    pub fn running(&self) -> bool {
        self.live() && self.state != SessionState::Stopped
    }
    /// Whether `rcli detach` applies: the agent runs and is not in background yet.
    pub fn can_background(&self) -> bool {
        self.live()
            && matches!(
                self.state,
                SessionState::Connected | SessionState::Attached | SessionState::Detached
            )
    }
    pub fn agent_label(&self) -> &str {
        match Agent::parse(&self.agent) {
            Some(agent) => agent.label(),
            None if self.agent.is_empty() => "Agent",
            None => &self.agent,
        }
    }
    /// The first line of the title.
    pub fn headline(&self) -> String {
        self.title
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(|| "Untitled".to_owned(), str::to_owned)
    }
    /// The state of its session in words; `None` for a saved conversation.
    pub fn state_label(&self) -> Option<&'static str> {
        self.live().then_some(match self.state {
            SessionState::Connected => "connected",
            SessionState::Attached => "in a terminal",
            SessionState::Background => "in background",
            SessionState::Detached => "stopping soon",
            SessionState::Stopped => "stopped",
            SessionState::Unknown => "running",
        })
    }
    /// How long ago it was last written at unix time `now`: `3 h ago`.
    pub fn age(&self, now: i64) -> Option<String> {
        unix_time(&self.updated).map(|at| format!("{} ago", span(now - at)))
    }
}

/// An rcli client connected to this project, from the local answer cache.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Client {
    pub session: String,
    pub agent: String,
    pub pid: u32,
    pub active: bool,
    pub conversation: String,
    pub markdown: String,
}
impl Client {
    pub fn agent(&self) -> Option<Agent> {
        Agent::parse(&self.agent).or_else(|| Agent::of_session(&self.session))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SyncStats {
    #[serde(alias = "Uploaded")]
    pub uploaded: u64,
    #[serde(alias = "Downloaded")]
    pub downloaded: u64,
    #[serde(alias = "Conflicts")]
    pub conflicts: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Upgrade {
    pub agent: String,
    pub before: String,
    pub after: String,
    pub changed: bool,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CleanItem {
    pub name: String,
    pub kind: String,
    pub root: String,
    pub when: String,
    pub reason: String,
    pub bytes: i64,
    pub remove: bool,
    pub active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CleanReport {
    pub host: String,
    pub disk_total_bytes: i64,
    pub disk_used_bytes: i64,
    pub storage_bytes: i64,
    pub planned_bytes: i64,
    pub items: Vec<CleanItem>,
    pub freed_bytes: i64,
    pub failed: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpencodeModel {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// A provider OpenCode knows on the VPS; its key stays there except the last characters.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct OpencodeProvider {
    pub id: String,
    pub name: String,
    /// api, oauth or wellknown; empty for a custom provider without a stored key.
    pub auth: String,
    pub key_hint: String,
    pub custom: bool,
    pub npm: String,
    pub base_url: String,
    pub models: Vec<OpencodeModel>,
    pub disabled: bool,
    /// Every model of a custom provider sends reasoning_split, so APIs such as
    /// MiniMax's return thinking apart from the answer.
    pub reasoning_split: bool,
}

/// `rcli opencode providers`: every provider and the default model.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct OpencodeReport {
    pub providers: Vec<OpencodeProvider>,
    pub model: String,
    pub config_path: String,
    pub auth_path: String,
    pub warning: String,
}

/// Adds or updates a provider: a key alone signs in to a built-in one, a base URL
/// defines a custom OpenAI-compatible one.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct OpencodeSpec {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<OpencodeModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Version {
    pub version: String,
    pub commit: String,
}

/// The rcli calls running right now, so the interface can show a loader for each
/// of them wherever it was started from. A call registers itself when it starts
/// and leaves when it returns, also on an error or a timeout.
pub mod activity {
    use std::{
        sync::{
            Mutex, MutexGuard,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    /// A call that answers faster than this shows no loader: one that only
    /// flashes is noise.
    pub const GRACE: Duration = Duration::from_millis(350);

    /// A running call worth showing.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Pulse {
        /// Changes with the call, so a view can tell when to draw again.
        pub id: u64,
        /// What rcli is doing, without a trailing ellipsis: `Reading sessions`.
        pub label: String,
        pub started: Instant,
        /// Periodic housekeeping rather than something the user waits for.
        pub quiet: bool,
        /// Grows when rcli reports progress, so the label is drawn again.
        pub revision: u64,
    }

    #[derive(Default)]
    pub struct Registry {
        calls: Mutex<Vec<Pulse>>,
        next: AtomicU64,
    }

    /// Keeps its call registered until dropped.
    pub struct Running<'a> {
        registry: &'a Registry,
        id: u64,
    }
    impl Running<'_> {
        pub fn id(&self) -> u64 {
            self.id
        }
    }
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.registry.lock().retain(|call| call.id != self.id);
        }
    }

    impl Registry {
        fn lock(&self) -> MutexGuard<'_, Vec<Pulse>> {
            self.calls.lock().unwrap_or_else(|error| error.into_inner())
        }

        pub fn begin(&self, label: impl Into<String>, quiet: bool) -> Running<'_> {
            let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
            self.lock().push(Pulse {
                id,
                label: label.into(),
                started: Instant::now(),
                quiet,
                revision: 0,
            });
            Running { registry: self, id }
        }

        /// Replaces a running call's label with the progress rcli reported.
        pub fn relabel(&self, id: u64, label: impl Into<String>) {
            if let Some(call) = self.lock().iter_mut().find(|call| call.id == id) {
                call.label = label.into();
                call.revision += 1;
            }
        }

        /// The call to show at `now`: one the user waits for before housekeeping,
        /// and the longest running of those.
        pub fn current(&self, now: Instant) -> Option<Pulse> {
            self.lock()
                .iter()
                .filter(|call| now.saturating_duration_since(call.started) >= GRACE)
                .min_by_key(|call| (call.quiet, call.started))
                .cloned()
        }
    }

    static REGISTRY: Registry = Registry {
        calls: Mutex::new(Vec::new()),
        next: AtomicU64::new(0),
    };

    pub fn begin(label: impl Into<String>, quiet: bool) -> Running<'static> {
        REGISTRY.begin(label, quiet)
    }

    pub fn current() -> Option<Pulse> {
        REGISTRY.current(Instant::now())
    }

    pub fn relabel(id: u64, label: impl Into<String>) {
        REGISTRY.relabel(id, label)
    }

    /// The text of a progress line rcli prints to stderr while it prepares a
    /// project: `{"progress": {"text": "Copying the project to the VPS · 45% · …"}}`.
    pub fn progress_text(line: &str) -> Option<String> {
        let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        let text = value.get("progress")?.get("text")?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    /// The arguments of an `rcli --json` call in words.
    pub fn describe(args: &[&str]) -> String {
        let has = |flag: &str| args.contains(&flag);
        match args {
            ["plugin" | "marketplace", "list", ..] => "Reading plugin settings".into(),
            ["plugin" | "marketplace", ..] => "Updating plugin settings".into(),
            ["status", ..] => "Reading project status".into(),
            ["version", ..] => "Checking rcli".into(),
            ["last-message", ..] => "Checking running agents".into(),
            ["resume", ..] => "Reading conversations".into(),
            ["sessions", ..] => "Reading sessions".into(),
            ["logs", ..] => "Reading the journal".into(),
            ["sync", ..] => "Syncing".into(),
            ["stop", ..] => "Stopping".into(),
            ["detach", ..] => "Leaving in the background".into(),
            ["doctor", ..] => "Checking the VPS".into(),
            ["config", ..] => "Reading configuration".into(),
            ["upgrade", ..] => "Updating agents on the VPS".into(),
            ["clean", ..] if has("--dry-run") => "Inspecting the VPS".into(),
            ["clean", ..] => "Cleaning the VPS".into(),
            ["remove", ..] => "Removing the VPS copy".into(),
            ["connect", ..] => "Connecting the project".into(),
            ["opencode", "providers"] => "Reading OpenCode providers".into(),
            ["opencode", "models"] => "Asking OpenCode for its models".into(),
            ["opencode", ..] => "Updating OpenCode".into(),
            [command, ..] => format!("Running rcli {command}"),
            [] => "Running rcli".into(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn progress_lines_relabel_the_running_call() {
            let registry = Registry::default();
            let call = registry.begin("Connecting the project", false);
            let line = r#"{"progress":{"phase":"Copying","text":"Copying the project to the VPS · 45% · 17.0 MiB of 37.1 MiB","percent":45}}"#;
            registry.relabel(call.id(), progress_text(line).unwrap());
            let shown = registry.current(Instant::now() + GRACE).unwrap();
            assert_eq!(shown.label, "Copying the project to the VPS · 45% · 17.0 MiB of 37.1 MiB");
            assert_eq!(shown.revision, 1);
            assert_eq!(progress_text("rcli: something failed"), None);
            assert_eq!(progress_text(r#"{"error":"x"}"#), None);
        }

        #[test]
        fn shows_the_awaited_call_after_the_grace_period_until_it_returns() {
            let registry = Registry::default();
            let start = Instant::now();
            assert_eq!(registry.current(start + GRACE * 2), None);

            let poll = registry.begin("Checking running agents", true);
            let read = registry.begin("Reading sessions", false);
            assert_eq!(registry.current(start), None, "a fast call shows nothing");

            let later = Instant::now() + GRACE;
            let shown = registry.current(later).unwrap();
            assert_eq!(
                (shown.label.as_str(), shown.quiet),
                ("Reading sessions", false)
            );

            drop(read);
            let shown = registry.current(later).unwrap();
            assert_eq!(shown.label, "Checking running agents");
            assert!(shown.quiet);

            drop(poll);
            assert_eq!(registry.current(later), None);
        }

        #[test]
        fn describes_calls_by_their_arguments() {
            assert_eq!(describe(&["sessions"]), "Reading sessions");
            assert_eq!(describe(&["stop", "rcli-a-1-claude"]), "Stopping");
            assert_eq!(
                describe(&["clean", "--older-than", "24h", "--dry-run"]),
                "Inspecting the VPS"
            );
            assert_eq!(
                describe(&["clean", "--older-than", "24h", "--yes"]),
                "Cleaning the VPS"
            );
            assert_eq!(
                describe(&["opencode", "providers"]),
                "Reading OpenCode providers"
            );
            assert_eq!(
                describe(&["opencode", "providers", "remove", "x"]),
                "Updating OpenCode"
            );
            assert_eq!(describe(&["future"]), "Running rcli future");
        }
    }
}

/// A located rcli binary run for one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rcli {
    pub binary: PathBuf,
    pub project: PathBuf,
    /// Its calls are periodic housekeeping nobody waits for; see `activity`.
    quiet: bool,
}

#[derive(Debug, Deserialize)]
pub struct PluginReport {
    pub marketplaces: Vec<Marketplace>,
    pub plugins: Vec<Plugin>,
}

#[derive(Debug, Deserialize)]
pub struct Marketplace {
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct Plugin {
    pub id: String,
    pub marketplace: String,
    pub enabled: std::collections::HashMap<Agent, bool>,
    pub overrides: std::collections::HashMap<Agent, bool>,
}

#[derive(Clone)]
pub enum PluginChange {
    Marketplace(String, bool),
    Toggle(String, Agent, bool),
    Inherit(String),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConnectedProject {
    pub id: String,
    pub name: String,
    pub root: PathBuf,
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServiceStatus {
    pub loaded: bool,
    pub online: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct QueueItem {
    pub conversation: String,
    pub id: i64,
    pub agent: String,
    pub project: String,
    pub prompt: String,
    pub state: String,
    pub due: i64,
    pub result: String,
}

impl Rcli {
    pub fn queue_request(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<QueueItem>> {
        let value = self
            .json_values_with(args, Duration::from_secs(45), input)?
            .into_iter()
            .next()
            .context("Missing queue reply")?;
        Ok(serde_json::from_value(value)?)
    }

    pub fn projects(&self) -> Result<Vec<ConnectedProject>> {
        self.json(&["projects"], Duration::from_secs(10))
    }
    pub fn registered_projects(&self) -> Result<Vec<ConnectedProject>> {
        self.json(&["service", "list"], Duration::from_secs(10))
    }

    pub fn ensure_connected(&self) -> Result<ConnectedProject> {
        let p: ConnectedProject =
            self.json(&["connect", "--background"], Duration::from_secs(260))?;
        anyhow::ensure!(
            p.root == self.project || self.project.canonicalize().is_ok_and(|root| root == p.root),
            "rcli connected a different project"
        );
        Ok(p)
    }
    pub fn disconnect(&self) -> Result<()> {
        self.json_values(&["disconnect"], Duration::from_secs(120))?;
        Ok(())
    }
    pub fn stop_run(&self, session: &Session) -> Result<()> {
        self.json_values(
            &["stop", &session.name, "--run", &session.run],
            Duration::from_secs(120),
        )?;
        Ok(())
    }
    pub fn set_agent_limit(&self, limit: u32) -> Result<()> {
        self.json_values(
            &["agent-limit", &limit.to_string()],
            Duration::from_secs(60),
        )?;
        Ok(())
    }
    pub fn start_detached(
        &self,
        agent: Agent,
        auto: bool,
        previous: Option<&Session>,
        conversation: Option<&str>,
    ) -> Result<()> {
        let mut args = vec!["start", agent.id()];
        if let Some(id) = conversation {
            anyhow::ensure!(!id.is_empty(), "Missing conversation ID");
            args.extend(["--resume", id]);
        }
        let source;
        if let Some(old) = previous {
            source = format!("{}/{}", old.project, old.agent_id);
            args.extend(["--switch-from", &source, "--run", &old.run]);
        }
        if auto {
            args.push("-y");
        }
        self.json_values(&args, Duration::from_secs(290))?;
        Ok(())
    }

    pub fn new(binary: PathBuf, project: PathBuf) -> Self {
        Self {
            binary,
            project,
            quiet: false,
        }
    }

    /// The same rcli for polling in the background: its calls only spin the
    /// small indicator instead of announcing themselves as something to wait for.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    fn command(&self, args: &[&str], input: bool) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .arg("--json")
            .args(args)
            .current_dir(&self.project)
            .env("PATH", search_path())
            .stdin(if input { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Every JSON document `rcli --json ARGS` printed; a trailing `{"error"}` fails.
    pub fn json_values(&self, args: &[&str], timeout: Duration) -> Result<Vec<serde_json::Value>> {
        self.json_values_with(args, timeout, None)
    }

    /// Like `json_values`, writing `input` to rcli's stdin, which keeps secrets such
    /// as API keys out of the process list.
    pub(crate) fn json_values_with(
        &self,
        args: &[&str],
        timeout: Duration,
        input: Option<Vec<u8>>,
    ) -> Result<Vec<serde_json::Value>> {
        // Every `rcli --json` call passes here, so none can run without a loader.
        let _running = activity::begin(activity::describe(args), self.quiet);
        let mut child = self
            .command(args, input.is_some())
            .spawn()
            .with_context(|| format!("Starting {}", self.binary.display()))?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            std::thread::spawn(move || stdin.write_all(&input));
        }
        let mut stdout = child.stdout.take().context("rcli stdout")?;
        let stderr = child.stderr.take().context("rcli stderr")?;
        let out = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        // Progress lines relabel the loader as they arrive; the rest is kept for errors.
        let call = _running.id();
        let err = std::thread::spawn(move || {
            let mut text = String::new();
            for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                match activity::progress_text(&line) {
                    Some(progress) => activity::relabel(call, progress),
                    None => {
                        text.push_str(&line);
                        text.push('\n');
                    }
                }
            }
            text
        });
        let status = match child.wait_timeout(timeout)? {
            Some(status) => status,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "rcli {} timed out after {}s",
                    args.join(" "),
                    timeout.as_secs()
                );
            }
        };
        let stdout = out.join().unwrap_or_default();
        let stderr = err.join().unwrap_or_default();
        parse_documents(&stdout, status.success(), &stderr)
    }

    pub fn json<T: DeserializeOwned>(&self, args: &[&str], timeout: Duration) -> Result<T> {
        let value = self
            .json_values(args, timeout)?
            .into_iter()
            .next()
            .unwrap_or(serde_json::Value::Null);
        serde_json::from_value(value).context("Reading rcli JSON")
    }

    pub fn status(&self) -> Result<Status> {
        self.json(&["status"], Duration::from_secs(45))
    }
    pub fn version(&self) -> Result<Version> {
        self.json(&["version"], Duration::from_secs(10))
    }
    /// Active clients of this project; reads local files only.
    pub fn clients(&self) -> Result<Vec<Client>> {
        let clients: Option<Vec<Client>> =
            self.json(&["last-message", "--list"], Duration::from_secs(10))?;
        Ok(clients
            .unwrap_or_default()
            .into_iter()
            .filter(|client| client.active)
            .collect())
    }
    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        let list: Option<Vec<Conversation>> =
            self.json(&["resume", "--list"], Duration::from_secs(45))?;
        Ok(list.unwrap_or_default())
    }
    pub fn approval_watch(&self, session: &str) -> Result<std::process::Child> {
        Ok(self
            .command(&["approvals", "watch", session], false)
            .stderr(Stdio::null())
            .spawn()?)
    }
    pub fn all_sessions(&self) -> Result<Vec<Session>> {
        let list: Option<Vec<Session>> = self.json(&["sessions"], Duration::from_secs(45))?;
        Ok(list.unwrap_or_default())
    }
    pub fn logs(&self, lines: usize) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
        let lines = lines.to_string();
        Ok(self
            .json_values(&["logs", "-n", &lines], Duration::from_secs(15))?
            .into_iter()
            .filter_map(|value| match value {
                serde_json::Value::Object(map) => Some(map),
                _ => None,
            })
            .collect())
    }
    pub fn sync(&self, prefer: Option<&str>) -> Result<SyncStats> {
        match prefer {
            Some(side) => self.json(&["sync", "--prefer", side], Duration::from_secs(300)),
            None => self.json(&["sync"], Duration::from_secs(300)),
        }
    }
    /// Stops this project's agent sessions, or every project's with `all`.
    pub fn stop(&self, all: bool) -> Result<Vec<String>> {
        let args: &[&str] = if all { &["stop", "--all"] } else { &["stop"] };
        self.named("stopped", args)
    }
    /// Stops the named sessions of any project. A stopped session's record is
    /// removed instead; its conversation stays in the history.
    pub fn stop_sessions(&self, names: &[String]) -> Result<Vec<String>> {
        let mut args = vec!["stop"];
        args.extend(names.iter().map(String::as_str));
        self.named("stopped", &args)
    }
    /// Leaves the named sessions working without the Mac; with no names, this
    /// project's. Their rcli clients sync a last time and exit.
    pub fn detach(&self, names: &[String]) -> Result<Vec<String>> {
        let mut args = vec!["detach"];
        args.extend(names.iter().map(String::as_str));
        self.named("background", &args)
    }
    /// The session names a command reports under `key`.
    fn named(&self, key: &str, args: &[&str]) -> Result<Vec<String>> {
        let value: serde_json::Value = self.json(args, Duration::from_secs(60))?;
        Ok(value
            .get(key)
            .and_then(|names| serde_json::from_value(names.clone()).ok())
            .unwrap_or_default())
    }
    pub fn doctor(&self) -> Result<Vec<(String, String)>> {
        let report: serde_json::Map<String, serde_json::Value> =
            self.json(&["doctor"], Duration::from_secs(60))?;
        Ok(report
            .into_iter()
            .map(|(key, value)| (key, plain(&value)))
            .collect())
    }
    /// Agent versions on the VPS from `rcli doctor`; `None` when this rcli does not
    /// report them. A missing agent has no entry.
    pub fn installed_agents(&self) -> Result<Option<Vec<(Agent, String)>>> {
        let report: serde_json::Map<String, serde_json::Value> =
            self.json(&["doctor"], Duration::from_secs(60))?;
        Ok(report.get("agents").map(installed_from))
    }
    pub fn plugins(&self, project: bool, change: Option<PluginChange>) -> Result<PluginReport> {
        let toggle = |on| if on { "enable" } else { "disable" };
        let mut args = match &change {
            None => vec!["plugin", "list"],
            Some(PluginChange::Marketplace(name, on)) => {
                vec!["marketplace", toggle(*on), name.as_str()]
            }
            Some(PluginChange::Toggle(id, agent, on)) => {
                vec!["plugin", toggle(*on), id.as_str(), "--agent", agent.id()]
            }
            Some(PluginChange::Inherit(id)) => vec!["plugin", "inherit", id.as_str()],
        };
        if project && args[0] == "plugin" {
            args.extend(["--project", "."]);
        }
        self.json(&args, Duration::from_secs(15))
    }

    pub fn opencode_providers(&self) -> Result<OpencodeReport> {
        self.json(&["opencode", "providers"], Duration::from_secs(60))
    }
    pub fn opencode_add(&self, spec: &OpencodeSpec) -> Result<OpencodeReport> {
        let input = serde_json::to_vec(spec)?;
        let value = self
            .json_values_with(
                &["opencode", "providers", "add", "--spec-stdin"],
                Duration::from_secs(60),
                Some(input),
            )?
            .into_iter()
            .next()
            .unwrap_or_default();
        serde_json::from_value(value).context("Reading rcli JSON")
    }
    pub fn opencode_remove(&self, id: &str) -> Result<OpencodeReport> {
        self.json(
            &["opencode", "providers", "remove", id],
            Duration::from_secs(60),
        )
    }
    pub fn opencode_enable(&self, id: &str, enabled: bool) -> Result<OpencodeReport> {
        let action = if enabled { "enable" } else { "disable" };
        self.json(
            &["opencode", "providers", action, id],
            Duration::from_secs(60),
        )
    }
    /// Turns reasoning_split on or off for every model of a custom provider.
    pub fn opencode_reasoning_split(&self, id: &str, on: bool) -> Result<OpencodeReport> {
        let state = if on { "on" } else { "off" };
        self.json(
            &["opencode", "providers", "reasoning-split", id, state],
            Duration::from_secs(60),
        )
    }
    /// Sets the default model, `PROVIDER/MODEL`, or clears it with `None`.
    pub fn opencode_set_model(&self, model: Option<&str>) -> Result<OpencodeReport> {
        self.json(
            &["opencode", "model", model.unwrap_or("none")],
            Duration::from_secs(60),
        )
    }
    /// Every `PROVIDER/MODEL` OpenCode can use with the configured providers.
    pub fn opencode_models(&self) -> Result<Vec<String>> {
        let list: Option<Vec<String>> =
            self.json(&["opencode", "models"], Duration::from_secs(150))?;
        Ok(list.unwrap_or_default())
    }
    pub fn config(&self) -> Result<serde_json::Value> {
        self.json(&["config", "show"], Duration::from_secs(10))
    }
    pub fn upgrade(&self, agent: Option<Agent>) -> Result<Vec<Upgrade>> {
        let mut args = vec!["upgrade"];
        args.extend(agent.map(Agent::id));
        let list: Option<Vec<Upgrade>> = self.json(&args, Duration::from_secs(900))?;
        Ok(list.unwrap_or_default())
    }
    pub fn clean(&self, older_than: &str, dry_run: bool) -> Result<CleanReport> {
        let mode = if dry_run { "--dry-run" } else { "--yes" };
        self.json(
            &["clean", "--older-than", older_than, mode],
            Duration::from_secs(300),
        )
    }
    pub fn remove(&self) -> Result<()> {
        self.json_values(&["remove"], Duration::from_secs(120))
            .map(drop)
    }

    fn line(&self, args: &[&str]) -> String {
        std::iter::once(self.binary.to_string_lossy().as_ref())
            .chain(args.iter().copied())
            .map(shell_quote)
            .collect::<Vec<_>>()
            .join(" ")
    }
    /// The shell line that attaches `agent` with live synchronization.
    pub fn agent_line(&self, agent: Agent, dangerous: bool) -> String {
        let mut args = vec![Agent::approval_flag(Some(agent))];
        if dangerous {
            args.push("-y");
        }
        args.extend(["--", agent.id()]);
        self.line(&args)
    }
    /// The connected owner already knows the agent. Avoid the extra VPS-wide
    /// session lookup performed by "attach". The shell may have changed cwd.
    pub fn connected_line(
        &self,
        project: &ConnectedProject,
        session: &str,
        dangerous: bool,
    ) -> String {
        if let Some(agent) = Agent::of_session(session)
            && self.project == project.root
            && session == format!("rcli-{}-{}", project.id, agent.id())
            && let Some(root) = project.root.to_str()
        {
            return self.line(&[
                "--project",
                root,
                Agent::approval_flag(Some(agent)),
                if dangerous { "-y" } else { "--dangerous=false" },
                "--",
                agent.id(),
            ]);
        }
        self.attach_line(session, dangerous)
    }

    pub fn resume_line(&self, id: &str, agent: Option<Agent>, dangerous: bool) -> String {
        self.line(&[
            Agent::approval_flag(agent),
            if dangerous { "-y" } else { "--dangerous=false" },
            "resume",
            id,
        ])
    }
    /// Returns to a session of any project; a stopped one continues its
    /// conversation. rcli changes to the project folder itself.
    pub fn attach_line(&self, session: &str, dangerous: bool) -> String {
        let agent = Agent::of_session(session);
        self.line(&[
            Agent::approval_flag(agent),
            if dangerous { "-y" } else { "--dangerous=false" },
            "attach",
            session,
        ])
    }
    pub fn login_line(&self, agent: Agent) -> String {
        self.line(&["login", agent.id()])
    }
    pub fn shell_line(&self) -> String {
        self.line(&["shell"])
    }
    pub fn watch_line(&self) -> String {
        self.line(&["watch"])
    }
    pub fn takeover_line(&self, agent: Agent, dangerous: bool) -> String {
        let mut args = vec![Agent::approval_flag(Some(agent)), "--takeover"];
        if dangerous {
            args.push("-y");
        }
        args.extend(["--", agent.id()]);
        self.line(&args)
    }
}

/// Splits rcli's stdout into JSON documents. JSON Lines and an error document after
/// a partial result both occur.
fn parse_documents(stdout: &str, success: bool, stderr: &str) -> Result<Vec<serde_json::Value>> {
    let mut values = Vec::new();
    for value in serde_json::Deserializer::from_str(stdout).into_iter::<serde_json::Value>() {
        match value {
            Ok(value) => values.push(value),
            Err(error) if values.is_empty() && !success => {
                bail!("{}", last_line(stderr).unwrap_or_else(|| error.to_string()))
            }
            Err(error) => return Err(error).context("Reading rcli JSON"),
        }
    }
    if let Some(message) = values
        .last()
        .and_then(|value| value.get("error"))
        .and_then(|error| error.as_str())
        .filter(|_| {
            values
                .last()
                .is_some_and(|value| value.get("code").is_some())
        })
    {
        bail!("{message}");
    }
    if !success && values.is_empty() {
        bail!(
            "{}",
            last_line(stderr).unwrap_or_else(|| "rcli failed without output".into())
        );
    }
    Ok(values)
}

fn last_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(Into::into)
}

/// The installed agents of doctor's `agents` map, where "-" marks a missing one.
fn installed_from(agents: &serde_json::Value) -> Vec<(Agent, String)> {
    Agent::ALL
        .into_iter()
        .filter_map(|agent| {
            let version = agents.get(agent.id())?.as_str()?.trim();
            (!version.is_empty() && version != "-").then(|| (agent, version.to_owned()))
        })
        .collect()
}

/// A JSON value as display text: strings unquoted.
pub fn plain(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub fn format_bytes(bytes: i64) -> String {
    let mut value = bytes.max(0) as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024. {
            return if unit == "B" {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    format!("{value:.1} TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_what_the_shell_would_split() {
        assert_eq!(
            shell_quote("/Users/me/.local/bin/rcli"),
            "/Users/me/.local/bin/rcli"
        );
        assert_eq!(
            shell_quote("/Applications/My Tools/rcli"),
            "'/Applications/My Tools/rcli'"
        );
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn agent_lines_pass_agent_after_separator() {
        let rcli = Rcli::new("/opt/rcli bin/rcli".into(), "/tmp".into());
        assert_eq!(
            rcli.agent_line(Agent::Antigravity, false),
            "'/opt/rcli bin/rcli' --approvals=native -- agy"
        );
        assert_eq!(
            rcli.agent_line(Agent::Claude, false),
            "'/opt/rcli bin/rcli' --approvals=ide -- claude"
        );
        assert_eq!(
            rcli.agent_line(Agent::Codex, true),
            "'/opt/rcli bin/rcli' --approvals=ide -y -- codex"
        );
        assert_eq!(
            rcli.resume_line("01a0fd26", Some(Agent::Codex), false),
            "'/opt/rcli bin/rcli' --approvals=ide --dangerous=false resume 01a0fd26"
        );
    }

    #[test]
    fn antigravity_uses_the_rcli_wire_name_and_native_permissions() {
        let rcli = Rcli::new("/opt/rcli".into(), "/tmp".into());
        let agent = Agent::Antigravity;
        assert_eq!(serde_json::to_value(agent).unwrap(), "agy");
        assert_eq!(
            serde_json::from_value::<Agent>("agy".into()).unwrap(),
            agent
        );
        assert_eq!(rcli.login_line(agent), "/opt/rcli login agy");
        assert_eq!(
            rcli.attach_line("rcli-project-agy", false),
            "/opt/rcli --approvals=native --dangerous=false attach rcli-project-agy"
        );
        assert_eq!(
            rcli.resume_line("saved", Some(agent), false),
            "/opt/rcli --approvals=native --dangerous=false resume saved"
        );
        assert_eq!(
            rcli.takeover_line(agent, true),
            "/opt/rcli --approvals=native --takeover -y -- agy"
        );
    }

    #[test]
    fn sessions_name_their_agent() {
        assert_eq!(
            Agent::of_session("rcli-give-31506148707f-claude"),
            Some(Agent::Claude)
        );
        assert_eq!(Agent::of_session("rcli-a-b-codex"), Some(Agent::Codex));
        assert_eq!(
            Agent::of_session("rcli-give-1-opencode"),
            Some(Agent::OpenCode)
        );
        assert_eq!(Agent::of_session("rcli-give-31506148707f-sh"), None);
    }

    #[test]
    fn reads_status_errors_and_json_lines() {
        let status: Status = serde_json::from_value(
            parse_documents(
                r#"{"client_active":true,"conflicts":["a.rs"],"download_pending":0,"id":"give-1","sessions":[{"name":"rcli-give-1-claude","attached":true}],"upload_pending":2}"#,
                true,
                "",
            )
            .unwrap()
            .remove(0),
        )
        .unwrap();
        assert!(status.client_active);
        assert_eq!(status.conflicts, ["a.rs"]);
        assert_eq!(status.upload_pending, 2);
        assert_eq!(status.sessions[0].agent(), Some(Agent::Claude));

        let error = parse_documents(
            "{\"Uploaded\":0,\"Downloaded\":1,\"Conflicts\":[\"x\"]}\n{\"error\":\"concurrent edits preserved\",\"code\":1}\n",
            false,
            "",
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "concurrent edits preserved");

        let lines = parse_documents("{\"msg\":\"a\"}\n{\"msg\":\"b\"}\n", true, "").unwrap();
        assert_eq!(lines.len(), 2);
        assert!(
            parse_documents("", false, "ssh: connection refused\n")
                .unwrap_err()
                .to_string()
                .contains("connection refused")
        );
        let stats: SyncStats =
            serde_json::from_str(r#"{"Uploaded":3,"Downloaded":1,"Conflicts":null}"#).unwrap();
        assert_eq!((stats.uploaded, stats.downloaded), (3, 1));
    }

    #[test]
    fn reads_live_sessions_and_tolerates_the_old_contract() {
        let list: Vec<Session> = serde_json::from_str(
            r#"[{"name":"rcli-draftika-98c1476c550a-codex","project":"draftika-98c1476c550a","agent":"codex","state":"background","terminals":0,"client":false,"since":"2026-11-21T09:58:40+03:00","conversation":{"agent":"codex","id":"01a1","title":"Banner\nsecond line","updated":"2026-11-21T10:01:59+03:00","dangerous":true},"root":"/Users/me/pp/draftika","attached":false,"later":1},
                {"name":"rcli-give-1-claude","project":"give-1","agent":"claude","state":"detached","stops_at":"2026-11-21T10:05:00+03:00","attached":false},
                {"name":"rcli-old-2-claude","attached":true},
                {"name":"rcli-new-3-claude","state":"paused"}]"#,
        )
        .unwrap();
        let now = unix_time("2026-11-21T10:01:40+03:00").unwrap();
        let background = &list[0];
        assert_eq!(background.state, SessionState::Background);
        assert_eq!(background.agent(), Some(Agent::Codex));
        assert_eq!(background.title(), "Banner");
        assert_eq!(background.folder(), "draftika");
        assert!(background.dangerous() && !background.can_background());
        assert_eq!(background.state_label(now), "in background 3 min");
        assert_eq!(background.group(), SessionGroup::Running);

        let detached = &list[1];
        assert_eq!(detached.group(), SessionGroup::Stopping);
        assert_eq!(detached.state_label(now), "stops in 3 min");
        assert_eq!(detached.title(), "Claude session");
        assert_eq!(detached.folder(), "give");
        assert!(detached.can_background());

        assert_eq!(list[2].state, SessionState::Unknown);
        assert_eq!(list[2].state_label(now), "attached");
        assert_eq!(list[2].agent(), Some(Agent::Claude));
        assert_eq!(list[3].state, SessionState::Unknown);

        let conversations: Vec<Conversation> = serde_json::from_str(
            r#"[{"agent":"codex","id":"01a1","session":"rcli-draftika-98c1476c550a-codex","state":"background"},{"agent":"claude","id":"2d28"}]"#,
        )
        .unwrap();
        assert_eq!(conversations[0].state, SessionState::Background);
        assert!(conversations[0].running() && !conversations[0].can_background());
        assert_eq!(conversations[0].state_label(), Some("in background"));
        assert_eq!(conversations[0].agent_label(), "Codex");
        assert!(!conversations[1].live());
        assert_eq!(conversations[1].state_label(), None);
        assert_eq!(conversations[1].headline(), "Untitled");
    }

    #[test]
    fn reads_rfc_3339_times() {
        assert_eq!(unix_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_time("2026-11-21T09:58:40+03:00"), Some(1_795_244_320));
        assert_eq!(
            unix_time("2026-11-21T06:58:40.180Z"),
            unix_time("2026-11-21T09:58:40+03:00")
        );
        assert_eq!(unix_time("2024-02-29T23:59:59-01:30"), Some(1_709_256_599));
        assert_eq!(unix_time(""), None);
        assert_eq!(unix_time("2026-11-21 09:58"), None);
        assert_eq!(
            [span(-5), span(59), span(60), span(7199), span(172_800)],
            ["0 s", "59 s", "1 min", "1 h", "2 d"]
        );
    }

    #[test]
    fn connected_terminal_targets_only_the_selected_project() {
        let project = ConnectedProject {
            id: "abc-123".into(),
            name: "my app".into(),
            root: "/tmp/my app".into(),
            limit: 1,
        };
        let r = Rcli::new("rcli".into(), project.root.clone());
        assert_eq!(
            r.connected_line(&project, "rcli-abc-123-codex", true),
            "rcli --project '/tmp/my app' --approvals=ide -y -- codex"
        );
        assert_eq!(
            r.connected_line(&project, "rcli-other-codex", false),
            r.attach_line("rcli-other-codex", false)
        );
    }

    #[test]
    fn session_lines_name_the_session() {
        let rcli = Rcli::new("/opt/rcli".into(), "/tmp".into());
        assert_eq!(
            rcli.attach_line("rcli-give-1-claude", false),
            "/opt/rcli --approvals=ide --dangerous=false attach rcli-give-1-claude"
        );
    }

    #[test]
    fn doctor_lists_installed_agents() {
        let agents = serde_json::json!({"claude": "2.1.290 (Claude Code)", "codex": "codex-cli 0.50.0", "opencode": "-"});
        assert_eq!(
            installed_from(&agents),
            [
                (Agent::Claude, "2.1.290 (Claude Code)".to_owned()),
                (Agent::Codex, "codex-cli 0.50.0".to_owned())
            ]
        );
        assert_eq!(
            serde_json::from_str::<Agent>("\"opencode\"").unwrap(),
            Agent::OpenCode
        );
    }

    #[test]
    fn plugins_read_scope_and_marketplace_state() {
        let report: PluginReport = serde_json::from_str(
            r#"{
            "marketplaces":[{"name":"demo","enabled":false,"count":1}],
            "plugins":[{"id":"tool@demo","marketplace":"demo","installed":true,
                "enabled":{"claude":true,"codex":false},"overrides":{"codex":false}}]
        }"#,
        )
        .unwrap();
        assert!(!report.marketplaces[0].enabled);
        let plugin = &report.plugins[0];
        assert!(plugin.enabled[&Agent::Claude]);
        assert!(!plugin.overrides[&Agent::Codex]);
        assert!(!plugin.overrides.contains_key(&Agent::Claude));
    }

    #[test]
    fn opencode_specs_omit_empty_fields_and_reports_read_masked_keys() {
        let spec = OpencodeSpec {
            id: "local".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec![OpencodeModel {
                id: "llama3.2".into(),
                name: String::new(),
            }],
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&spec).unwrap(),
            r#"{"id":"local","base_url":"http://127.0.0.1:11434/v1","models":[{"id":"llama3.2"}]}"#
        );
        let report: OpencodeReport = serde_json::from_str(
            r#"{"providers":[{"id":"openrouter","auth":"api","key_hint":"…abcd","custom":false,"models":[],"disabled":false,"reasoning_split":true}],"model":"openrouter/x","config_path":"/c","auth_path":"/a"}"#,
        )
        .unwrap();
        assert_eq!(report.providers[0].key_hint, "…abcd");
        assert!(report.providers[0].reasoning_split);
        assert_eq!(report.model, "openrouter/x");
    }

    #[cfg(unix)]
    #[test]
    fn connections_require_a_confirmed_project_and_preserve_run_ids() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("rcli");
        std::fs::write(&file, r#"#!/bin/sh
case "$*" in
  "--json connect --background") printf '{"id":"a","root":"%s","name":"A","limit":1}' "$PWD" ;;
  "--json start claude --resume saved-1"|"--json start codex --switch-from b/claude --run 42"|"--json stop rcli-b-claude --run 42"|"--json disconnect") echo '{}' ;;
  *) exit 2 ;;
esac
"#).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let client = Rcli::new(file.clone(), root);
        assert_eq!(client.ensure_connected().unwrap().id, "a");
        let old = Session {
            name: "rcli-b-claude".into(),
            project: "b".into(),
            agent_id: "claude".into(),
            run: "42".into(),
            ..Default::default()
        };
        client
            .start_detached(Agent::Codex, false, Some(&old), None)
            .unwrap();
        client
            .start_detached(Agent::Claude, false, None, Some("saved-1"))
            .unwrap();
        client.stop_run(&old).unwrap();
        client.disconnect().unwrap();
        std::fs::write(
            file,
            "#!/bin/sh\necho '{\"error\":\"sync conflict\"}'\nexit 1\n",
        )
        .unwrap();
        assert!(client.ensure_connected().is_err());
    }

    #[test]
    fn configured_path_must_be_executable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rcli");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        assert_eq!(locate(file.to_str().unwrap()), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(locate(file.to_str().unwrap()), Some(file));
        }
    }
}
