//! rcli in the project window: autostart, the title bar menu and agent lifecycle.
//! Interactive rcli commands are typed into the project terminal; the rest run as
//! `rcli --json` in the background.
use super::Give;
use crate::rcli_pulse::{self, Busy};
use give::{
    rcli::{self, Agent, Client, Rcli, Session, SessionGroup, SessionState},
    settings::{self, RcliAutostart},
    theme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long a stopped agent's local client may take for its final sync and exit.
const STOP_WAIT: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct State {
    /// The located binary, for the `rcli_path` it was located from.
    binary: Option<PathBuf>,
    located_for: Option<String>,
    /// Active rcli clients of the open project.
    clients: Vec<Client>,
    /// A running stop, switch or background command.
    operation: Option<String>,
    operation_since: Option<Instant>,
    /// The rcli call the loaders were last drawn for; see `rcli_pulse_tick`.
    pulse_seen: u64,
    /// Agents `rcli doctor` found on the VPS, or that give installed there.
    installed: Vec<Agent>,
    poll_request: u64,
    /// Agent sessions of every project, as the VPS last reported them.
    sessions: Vec<Session>,
    sessions_loaded: bool,
    sessions_loading: bool,
    sessions_error: Option<String>,
    ticks: u64,
    /// The session to return to once the project being opened is ready.
    pub(super) pending_attach: Option<String>,
    /// The window may close without asking about its running agent again.
    close_confirmed: bool,
}

impl State {
    fn begin(&mut self, label: String) {
        self.operation = Some(label);
        self.operation_since = Some(Instant::now());
    }
}

/// What happens to a running agent when the window moves on to something else.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Leave {
    Background,
    Stop,
}

/// An extra answer of the leave question, with the sentence explaining it.
type Keep = (&'static str, &'static str);
const KEEP_CONNECTED: Keep = (
    "Keep Connected",
    "Keep Connected leaves it attached to this window's terminal of that project.",
);
const CLOSE_ANYWAY: Keep = (
    "Close Anyway",
    "Close Anyway only disconnects it: the VPS stops it after its orphan timeout.",
);

/// Where an agent of this project runs, as far as give can tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Running {
    None,
    Here(Option<Agent>),
    Elsewhere(Option<Agent>),
}
impl Running {
    pub(crate) fn agent(self) -> Option<Agent> {
        match self {
            Self::None => None,
            Self::Here(agent) | Self::Elsewhere(agent) => agent,
        }
    }
}

impl Give {
    pub(crate) fn rcli(&self) -> Option<Rcli> {
        Some(Rcli::new(
            self.rcli.binary.clone()?,
            self.repo.as_ref()?.root.clone(),
        ))
    }

    pub(crate) fn rcli_running(&self, cx: &App) -> Running {
        let Some(client) = self.rcli.clients.first() else {
            return Running::None;
        };
        let here = self
            .project_terminal()
            .and_then(|terminal| terminal.read(cx).foreground());
        if self.rcli.clients.iter().any(|c| Some(c.pid) == here) {
            let client = self
                .rcli
                .clients
                .iter()
                .find(|c| Some(c.pid) == here)
                .unwrap_or(client);
            Running::Here(client.agent())
        } else {
            Running::Elsewhere(client.agent())
        }
    }

    /// rcli for commands that concern every project, such as the session list.
    fn rcli_anywhere(&self) -> Option<Rcli> {
        let project = self
            .repo
            .as_ref()
            .map(|repo| repo.root.clone())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| "/".into());
        Some(Rcli::new(self.rcli.binary.clone()?, project))
    }

    /// The session of the agent `rcli_running` reports.
    fn rcli_current_session(&self, cx: &App) -> Option<String> {
        let here = self
            .project_terminal()
            .and_then(|terminal| terminal.read(cx).foreground());
        let clients = &self.rcli.clients;
        clients
            .iter()
            .find(|client| Some(client.pid) == here)
            .or(clients.first())
            .map(|client| client.session.clone())
            .filter(|session| !session.is_empty())
    }

    /// The session attached in this window's project terminal.
    pub(crate) fn rcli_here_session(&self, cx: &App) -> Option<String> {
        matches!(self.rcli_running(cx), Running::Here(_))
            .then(|| self.rcli_current_session(cx))
            .flatten()
    }

    fn rcli_is_current_project(&self, session: &Session) -> bool {
        !session.root.is_empty()
            && self
                .repo
                .as_ref()
                .is_some_and(|repo| repo.root == Path::new(&session.root))
    }

    /// Every project's sessions, the open project's first.
    pub(crate) fn rcli_sessions(&self) -> Vec<Session> {
        let mut sessions = self.rcli.sessions.clone();
        sessions.sort_by_key(|session| !self.rcli_is_current_project(session));
        sessions
    }

    /// Reads the sessions of every project from the VPS; the list stays as it is
    /// until the answer arrives, which takes an SSH round trip.
    pub(crate) fn rcli_sessions_refresh(&mut self, cx: &mut Context<Self>) {
        self.rcli_sessions_read(false, cx);
    }

    /// `quiet` marks the periodic read nobody asked for.
    fn rcli_sessions_read(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli_anywhere() else {
            return;
        };
        if self.rcli.sessions_loading {
            return;
        }
        self.rcli.sessions_loading = true;
        let rcli = if quiet { rcli.quiet() } else { rcli };
        let task = cx
            .background_executor()
            .spawn(async move { rcli.all_sessions() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.rcli.sessions_loading = false;
                this.rcli.sessions_loaded = true;
                match result {
                    Ok(sessions) => {
                        this.rcli.sessions = sessions;
                        this.rcli.sessions_error = None;
                    }
                    Err(error) => this.rcli.sessions_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Every five seconds: local clients each time, and the VPS sessions every
    /// 15 seconds on the start screen, where they are in view, or 30 otherwise.
    pub(super) fn rcli_tick(&mut self, cx: &mut Context<Self>) {
        self.rcli.ticks += 1;
        self.rcli_poll(cx);
        let every = if self.repo.is_none() { 3 } else { 6 };
        if self.rcli.ticks % every == 0 {
            self.rcli_sessions_read(true, cx);
        }
    }

    /// What this window waits for from rcli, if anything: its own operation, such
    /// as stopping an agent, or else the rcli call that has run the longest.
    pub(crate) fn rcli_busy(&self) -> Option<Busy> {
        match (&self.rcli.operation, self.rcli.operation_since) {
            (Some(operation), Some(since)) => Some(Busy::new(operation, since)),
            _ => rcli::activity::current().map(Busy::from),
        }
    }

    /// Several times a second: draws again when a call became worth a loader or
    /// returned. Calls start and end on background threads, away from any view.
    pub(super) fn rcli_pulse_tick(&mut self, cx: &mut Context<Self>) {
        let pulse = rcli::activity::current().map_or(0, |pulse| pulse.id);
        if pulse != self.rcli.pulse_seen {
            self.rcli.pulse_seen = pulse;
            cx.notify();
        }
    }

    /// The line under the title bar while the user waits for rcli.
    pub(super) fn rcli_line(&self) -> Option<Div> {
        self.rcli_busy()
            .filter(|busy| !busy.quiet)
            .map(|_| rcli_pulse::line("rcli-line"))
    }

    /// The awaited call for the status bar.
    pub(super) fn rcli_status(&self) -> Option<Div> {
        self.rcli_busy()
            .filter(|busy| !busy.quiet)
            .map(|busy| rcli_pulse::status("rcli-status", &busy))
    }

    fn project_terminal(&self) -> Option<&Entity<crate::terminal_view::TerminalView>> {
        self.terminals.get(&self.repo.as_ref()?.root)
    }

    fn rcli_notice(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = message.into();
        self.error = false;
        cx.notify();
    }

    /// Locates the binary when settings name a different path; `then` runs after.
    pub(super) fn rcli_locate(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let configured = settings::current().rcli_path;
        // UI tests open projects; they must not start the developer's real rcli.
        if cfg!(test) || self.rcli.located_for.as_ref() == Some(&configured) {
            then(self, window, cx);
            return;
        }
        let task = cx.background_executor().spawn({
            let configured = configured.clone();
            async move { rcli::locate(&configured) }
        });
        cx.spawn_in(window, async move |view, cx| {
            let binary = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.rcli.binary = binary;
                this.rcli.located_for = Some(configured);
                this.rcli_poll(cx);
                this.rcli_sessions_refresh(cx);
                then(this, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Settings changed the binary path: locate it again.
    pub(super) fn rcli_settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rcli.located_for.as_ref() != Some(&settings::current().rcli_path) {
            self.rcli_locate(window, cx, |_, _, _| {});
        }
    }

    /// Refreshes the active clients from rcli's local cache; no VPS round trip.
    pub(crate) fn rcli_poll(&mut self, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli() else {
            if !self.rcli.clients.is_empty() {
                self.rcli.clients.clear();
                cx.notify();
            }
            return;
        };
        self.rcli.poll_request += 1;
        let request = self.rcli.poll_request;
        let rcli = rcli.quiet();
        let task = cx
            .background_executor()
            .spawn(async move { rcli.clients().unwrap_or_default() });
        cx.spawn(async move |view, cx| {
            let clients = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.rcli.poll_request == request && this.rcli.clients != clients {
                    this.rcli.clients = clients;
                    cx.notify();
                }
                // With an agent in the terminal, a double Ctrl+C asks before it exits.
                // It also learns the agent, which `rcli resume` does not name.
                let running = this.rcli_running(cx);
                let here = matches!(running, Running::Here(_));
                if let Some(terminal) = this.project_terminal().cloned() {
                    terminal.update(cx, |view, cx| {
                        view.set_rcli_agent(here, running.agent(), cx)
                    });
                }
            });
        })
        .detach();
    }

    /// A project terminal was just created: start the agent chosen in settings.
    pub(super) fn rcli_autostart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = settings::current().rcli_autostart;
        if mode == RcliAutostart::Off {
            self.rcli_locate(window, cx, |_, _, _| {});
            return;
        }
        let root = self.repo.as_ref().map(|repo| repo.root.clone());
        self.rcli_locate(window, cx, move |this, window, cx| {
            let Some(rcli) = this.rcli() else {
                return;
            };
            if this.repo.as_ref().map(|repo| &repo.root) != root.as_ref() {
                return;
            }
            // Another client already serves this project; a second would only wait.
            // Sessions of this project that have no client are offered first: rcli
            // would otherwise decide between them and a new agent on its own.
            let folder = root.clone();
            let task = cx.background_executor().spawn(async move {
                let clients = rcli.clients().unwrap_or_default();
                let sessions = if clients.is_empty() {
                    rcli.all_sessions().unwrap_or_default()
                } else {
                    Vec::new()
                };
                let sessions = sessions
                    .into_iter()
                    .filter(|session| {
                        session.state != SessionState::Unknown
                            && !session.root.is_empty()
                            && folder.as_deref() == Some(Path::new(&session.root))
                    })
                    .collect::<Vec<_>>();
                (clients, sessions)
            });
            cx.spawn_in(window, async move |view, cx| {
                let (clients, sessions) = task.await;
                let _ = view.update_in(cx, |this, window, cx| {
                    if this.repo.as_ref().map(|repo| &repo.root) != root.as_ref() {
                        return;
                    }
                    if let Some(client) = clients.first() {
                        let agent = client.agent().map_or("An agent", Agent::label);
                        this.rcli.clients = clients;
                        this.rcli_notice(
                            format!(
                                "rcli: {agent} is already running for this project in another client"
                            ),
                            cx,
                        );
                        return;
                    }
                    if sessions.is_empty() {
                        this.rcli_start_mode(mode, window, cx);
                    } else {
                        this.rcli_ask_return(sessions, mode, window, cx);
                    }
                });
            })
            .detach();
        });
    }

    fn rcli_start_mode(
        &mut self,
        mode: RcliAutostart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match mode {
            RcliAutostart::Claude => self.rcli_start(Agent::Claude, window, cx),
            RcliAutostart::Codex => self.rcli_start(Agent::Codex, window, cx),
            RcliAutostart::OpenCode => self.rcli_start(Agent::OpenCode, window, cx),
            RcliAutostart::Ask => self.rcli_ask(window, cx),
            RcliAutostart::Off => {}
        }
    }

    /// The project already has sessions on the VPS: return to one or start anew.
    fn rcli_ask_return(
        &mut self,
        sessions: Vec<Session>,
        mode: RcliAutostart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = rcli::now();
        let sessions: Vec<Session> = sessions.into_iter().take(3).collect();
        let lines = sessions
            .iter()
            .map(|session| {
                format!(
                    "{} · {} — {}",
                    session.agent_label(),
                    session.title(),
                    session.state_label(now)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut answers: Vec<String> = sessions
            .iter()
            .map(|session| {
                let verb = if session.stopped() {
                    "Continue"
                } else {
                    "Return to"
                };
                format!("{verb} {}", session.agent_label())
            })
            .collect();
        answers.push(match mode {
            RcliAutostart::Claude => "Start New Claude".into(),
            RcliAutostart::Codex => "Start New Codex".into(),
            RcliAutostart::OpenCode => "Start New OpenCode".into(),
            _ => "Start New…".into(),
        });
        answers.push("Shell Only".into());
        let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
        let answer = window.prompt(
            PromptLevel::Info,
            "This project has agent sessions on your VPS",
            Some(&format!(
                "{lines}\n\nReturn to one, or start a new agent. Returning keeps the agent and its conversation as they are."
            )),
            &answers,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            let _ = view.update_in(cx, |this, window, cx| match sessions.get(answer) {
                Some(session) => this.rcli_attach(session.name.clone(), window, cx),
                None if answer == sessions.len() => this.rcli_start_mode(mode, window, cx),
                None => {}
            });
        })
        .detach();
    }

    fn rcli_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .repo
            .as_ref()
            .and_then(|repo| repo.root.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let answer = window.prompt(
            PromptLevel::Info,
            "Start an agent with rcli?",
            Some(&format!(
                "{name} runs on your VPS with live sync to this Mac.\n\nChoose “Always ask”, Claude, Codex, OpenCode or Off in Settings › rcli."
            )),
            &["Claude", "Codex", "OpenCode", "Shell Only"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |this, window, cx| match answer {
                Ok(0) => this.rcli_start(Agent::Claude, window, cx),
                Ok(1) => this.rcli_start(Agent::Codex, window, cx),
                Ok(2) => this.rcli_start(Agent::OpenCode, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Starts `agent`, first stopping another running agent of this project. An
    /// agent missing from the VPS is offered for installation first.
    pub(crate) fn rcli_start(&mut self, agent: Agent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli() else {
            return self.show_error("rcli was not found. Choose it in Settings › rcli.", cx);
        };
        let running = self.rcli_running(cx);
        if running != Running::None && running.agent() == Some(agent) {
            return self.rcli_notice(format!("rcli: {} is already running", agent.label()), cx);
        }
        if self.rcli.installed.contains(&agent) || cfg!(test) {
            return self.rcli_start_installed(agent, window, cx);
        }
        if self.rcli.operation.is_some() {
            return;
        }
        self.rcli.begin(format!("Checking {}…", agent.label()));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { rcli.installed_agents() });
        cx.spawn_in(window, async move |view, cx| {
            let installed = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.rcli.operation = None;
                match installed {
                    Ok(Some(list)) => {
                        this.rcli.installed = list.into_iter().map(|(agent, _)| agent).collect();
                        if this.rcli.installed.contains(&agent) {
                            this.rcli_start_installed(agent, window, cx);
                        } else {
                            this.rcli_offer_install(agent, window, cx);
                        }
                    }
                    // An older rcli reports no agents and an unreachable VPS fails the
                    // launch too; either way rcli itself explains the problem.
                    Ok(None) | Err(_) => this.rcli_start_installed(agent, window, cx),
                }
            });
        })
        .detach();
    }

    fn rcli_start_installed(&mut self, agent: Agent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        let line = rcli.agent_line(agent, settings::current().rcli_dangerous);
        let label = format!("Starting {}…", agent.label());
        self.rcli_launch(line, label, window, cx);
    }

    /// Asks to install a missing `agent` on the VPS with `rcli upgrade`, then starts it.
    fn rcli_offer_install(&mut self, agent: Agent, window: &mut Window, cx: &mut Context<Self>) {
        let label = agent.label();
        let install = format!("Install {label}");
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("{label} is not installed on your VPS"),
            Some(&format!(
                "give can install it there with rcli upgrade {} and then start it. This takes a minute or two.\n\nSign in afterwards from rcli panel › VPS if {label} asks for an account.",
                agent.id()
            )),
            &[install.as_str(), "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let Ok(Some(rcli)) = view.update(cx, |this, cx| {
                if this.rcli.operation.is_some() {
                    return None;
                }
                this.rcli.begin(format!("Installing {label}…"));
                this.rcli_notice(format!("rcli: installing {label} on the VPS…"), cx);
                this.rcli()
            }) else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { rcli.upgrade(Some(agent)) })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.rcli.operation = None;
                let failure = match &result {
                    Ok(results) => results
                        .iter()
                        .find(|result| !result.error.is_empty())
                        .map(|result| result.error.clone()),
                    Err(error) => Some(format!("{error:#}")),
                };
                if let Some(error) = failure {
                    return this
                        .show_error(format!("rcli: {label} was not installed: {error}"), cx);
                }
                let version = result
                    .ok()
                    .and_then(|results| results.into_iter().next())
                    .map(|result| result.after)
                    .unwrap_or_default();
                this.rcli.installed.push(agent);
                this.rcli_notice(
                    format!("rcli: {label} {version} installed").replace("  ", " "),
                    cx,
                );
                this.rcli_start_installed(agent, window, cx);
            });
        })
        .detach();
    }

    /// Continues a saved conversation; rcli keeps its approval mode.
    pub(crate) fn rcli_resume(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        self.rcli_launch(
            rcli.resume_line(&id),
            "Resuming conversation…".into(),
            window,
            cx,
        );
    }

    /// Takes the project over from another rcli client, which exits gracefully.
    pub(crate) fn rcli_takeover(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        let agent = self.rcli_running(cx).agent().unwrap_or(Agent::Claude);
        let line = rcli.takeover_line(agent, settings::current().rcli_dangerous);
        if !self.rcli_type(&line, cx) {
            self.show_error(
                "The project terminal is busy. Quit its program before taking over.",
                cx,
            );
        }
    }

    /// Returns to a session of the open project in its terminal.
    pub(crate) fn rcli_attach(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        if self.rcli_here_session(cx).as_ref() == Some(&name) {
            self.terminal_visible = true;
            return self.rcli_notice("rcli: this session is already open in the terminal", cx);
        }
        self.rcli_launch(
            rcli.attach_line(&name),
            "Returning to the session…".into(),
            window,
            cx,
        );
    }

    /// Opens `session` wherever its project is: in this terminal for the open
    /// project, otherwise by opening that project here first.
    pub(crate) fn rcli_session_open(
        &mut self,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session.root.is_empty() {
            return self.show_error(
                format!(
                    "rcli: this Mac has no folder for {}. Open the project in its folder once, then return to the session.",
                    session.folder()
                ),
                cx,
            );
        }
        if self.rcli_is_current_project(&session) {
            return self.rcli_attach(session.name, window, cx);
        }
        if self.busy || self.opening || self.picking || self.project_open_pending {
            return;
        }
        let root = PathBuf::from(&session.root);
        let name = session.name;
        self.rcli_leave_then_open(root, Some(name), window, cx);
    }

    /// Opens another project in this window. An agent running in the terminal of
    /// the current one is first asked about; `attach` names the session to return
    /// to in the new project.
    pub(super) fn rcli_leave_then_open(
        &mut self,
        root: PathBuf,
        attach: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.rcli.pending_attach = attach;
            this.open(root, window, cx);
        };
        if matches!(self.rcli_running(cx), Running::Here(_)) {
            self.rcli_ask_leave(Some(KEEP_CONNECTED), window, cx, open);
        } else {
            open(self, window, cx);
        }
    }

    /// A project opened for a session: return to it in the project terminal.
    pub(super) fn rcli_attach_pending(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rcli_locate(window, cx, move |this, _, cx| {
            let Some(rcli) = this.rcli() else {
                return this.show_error("rcli was not found. Choose it in Settings › rcli.", cx);
            };
            if this.rcli_here_session(cx).as_ref() == Some(&name) {
                return;
            }
            if this.rcli_type(&rcli.attach_line(&name), cx) {
                this.rcli_notice("rcli: returning to the session…", cx);
            } else {
                this.show_error(
                    "The project terminal is busy. Quit its program, then return to the session from the rcli menu.",
                    cx,
                );
            }
            this.rcli_poll(cx);
        });
    }

    /// Runs an agent `line` in the project terminal. A running agent of this project
    /// first goes to the background or stops, as the user answers.
    fn rcli_launch(
        &mut self,
        line: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rcli.operation.is_some() {
            return;
        }
        self.rcli_ask_leave(None, window, cx, move |this, _, cx| {
            if this.rcli_type(&line, cx) {
                this.rcli_notice(format!("rcli: {}", label.to_lowercase()), cx);
            } else {
                this.show_error(
                    "The project terminal is busy. Quit its program, then start the agent again.",
                    cx,
                );
            }
        });
    }

    /// Asks whether the running agent of this project keeps working in the
    /// background or stops, does that, and continues with `next`. Without a running
    /// agent `next` runs at once. `keep` adds an answer that leaves the agent alone.
    fn rcli_ask_leave(
        &mut self,
        keep: Option<Keep>,
        window: &mut Window,
        cx: &mut Context<Self>,
        next: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let running = self.rcli_running(cx);
        if running == Running::None {
            return next(self, window, cx);
        }
        if self.rcli.operation.is_some() {
            return;
        }
        let agent = running.agent().map_or("An agent", Agent::label);
        let place = match running {
            Running::Elsewhere(_) => "in another rcli client",
            _ => "in this window",
        };
        let current = self.rcli_current_session(cx);
        let title = self
            .rcli
            .sessions
            .iter()
            .find(|session| Some(&session.name) == current.as_ref())
            .filter(|session| session.conversation.is_some())
            .map(|session| format!("{}\n\n", session.title()))
            .unwrap_or_default();
        let mut detail = format!(
            "{title}Leave it working in the background on your VPS, or stop it?\n\nIn the background it keeps working without this Mac and its local tools. Return to it from the rcli menu or the start screen."
        );
        let mut answers = vec!["Leave in Background", "Stop Agent"];
        if let Some((label, note)) = keep {
            answers.push(label);
            detail.push_str("\n\n");
            detail.push_str(note);
        }
        answers.push("Cancel");
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("{agent} is running {place}"),
            Some(&detail),
            &answers,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            let _ = view.update_in(cx, |this, window, cx| match answer {
                0 => this.rcli_leave(Leave::Background, window, cx, next),
                1 => this.rcli_leave(Leave::Stop, window, cx, next),
                2 if keep.is_some() => next(this, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Sends this project's running agent to the background or stops it, waits for
    /// its client to finish the final sync and exit, then runs `next`.
    fn rcli_leave(
        &mut self,
        leave: Leave,
        window: &mut Window,
        cx: &mut Context<Self>,
        next: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        if self.rcli.operation.is_some() {
            return;
        }
        let agent = self.rcli_running(cx).agent().map_or("agent", Agent::label);
        let label = match leave {
            Leave::Background => format!("Leaving {agent} in the background…"),
            Leave::Stop => format!("Stopping {agent}…"),
        };
        self.rcli_notice(format!("rcli: {}", label.to_lowercase()), cx);
        self.rcli.begin(label);
        // Only this agent: the project may have other sessions in the background.
        let session: Vec<String> = self.rcli_current_session(cx).into_iter().collect();
        let command = cx.background_executor().spawn({
            let rcli = rcli.clone();
            async move {
                match leave {
                    Leave::Background => rcli.detach(&session),
                    Leave::Stop if session.is_empty() => rcli.stop(false),
                    Leave::Stop => rcli.stop_sessions(&session),
                }
            }
        });
        cx.spawn_in(window, async move |view, cx| {
            if let Err(error) = command.await {
                let _ = view.update(cx, |this, cx| {
                    this.rcli.operation = None;
                    this.show_error(format!("rcli: {error:#}"), cx);
                });
                return;
            }
            // The local client sees its tmux session go, syncs a last time and exits.
            let started = std::time::Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let clients = cx
                    .background_executor()
                    .spawn({
                        let rcli = rcli.clone().quiet();
                        async move { rcli.clients().unwrap_or_default() }
                    })
                    .await;
                let Ok(idle) = view.update(cx, |this, cx| {
                    this.rcli.clients = clients.clone();
                    cx.notify();
                    clients.is_empty()
                        && this
                            .project_terminal()
                            .is_none_or(|terminal| !terminal.read(cx).busy())
                }) else {
                    return;
                };
                if idle {
                    break;
                }
                if started.elapsed() > STOP_WAIT {
                    let _ = view.update(cx, |this, cx| {
                        this.rcli.operation = None;
                        this.show_error(
                            "rcli: the client has not exited; check the project terminal",
                            cx,
                        );
                    });
                    return;
                }
            }
            let _ = view.update_in(cx, |this, window, cx| {
                this.rcli.operation = None;
                this.rcli_notice(
                    match leave {
                        Leave::Background => "rcli: agent works in the background",
                        Leave::Stop => "rcli: agent stopped",
                    },
                    cx,
                );
                this.rcli_sessions_refresh(cx);
                next(this, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn rcli_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rcli_leave(Leave::Stop, window, cx, |_, _, _| {});
    }

    /// Leaves this project's running agent working on the VPS without the Mac.
    pub(crate) fn rcli_to_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rcli_leave(Leave::Background, window, cx, |_, _, _| {});
    }

    /// Ctrl+C twice in a guarded terminal: instead of letting the agent quit, ask
    /// whether it keeps working in the background or stops.
    pub(super) fn rcli_exit_requested(
        &mut self,
        terminal: Entity<crate::terminal_view::TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.project_terminal() == Some(&terminal);
        if current && matches!(self.rcli_running(cx), Running::Here(_)) {
            self.rcli_ask_leave(None, window, cx, |_, _, _| {});
        } else {
            // The agent is gone already: the key belongs to whatever runs there now.
            terminal.update(cx, |view, cx| {
                view.set_rcli_agent(false, None, cx);
                view.interrupt(cx);
            });
        }
    }

    /// Whether the window may close now. With an agent in its terminal the user is
    /// asked first, and `finish` closes once the agent is dealt with.
    pub(crate) fn rcli_may_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: fn(&mut Window, &mut App),
    ) -> bool {
        if self.rcli.close_confirmed || !matches!(self.rcli_running(cx), Running::Here(_)) {
            return true;
        }
        self.rcli_ask_leave(Some(CLOSE_ANYWAY), window, cx, move |this, window, cx| {
            this.rcli.close_confirmed = true;
            finish(window, cx);
        });
        false
    }

    /// Runs a session command of any project in the background, then reads the
    /// sessions again: the VPS decides their state.
    fn rcli_session_command(
        &mut self,
        label: String,
        done: &'static str,
        run: impl FnOnce(Rcli) -> anyhow::Result<Vec<String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(rcli) = self.rcli_anywhere() else {
            return;
        };
        if self.rcli.operation.is_some() {
            return;
        }
        self.rcli_notice(format!("rcli: {}", label.to_lowercase()), cx);
        self.rcli.begin(label);
        let task = cx.background_executor().spawn(async move { run(rcli) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.rcli.operation = None;
                match result {
                    Ok(_) => this.rcli_notice(format!("rcli: {done}"), cx),
                    Err(error) => this.show_error(format!("rcli: {error:#}"), cx),
                }
                this.rcli_poll(cx);
                this.rcli_sessions_refresh(cx);
            });
        })
        .detach();
    }

    /// Leaves any project's session working without the Mac. A terminal showing it
    /// closes by itself once its rcli has synced.
    pub(crate) fn rcli_session_background(&mut self, session: &Session, cx: &mut Context<Self>) {
        let name = session.name.clone();
        self.rcli_session_command(
            format!("Leaving {} in the background…", session.agent_label()),
            "session works in the background",
            move |rcli| rcli.detach(&[name]),
            cx,
        );
    }

    /// Stops any project's session after confirmation; a stopped one is only
    /// removed from the list.
    pub(crate) fn rcli_session_stop(
        &mut self,
        session: &Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = session.name.clone();
        let agent = session.agent_label().to_owned();
        if session.stopped() {
            return self.rcli_session_command(
                "Removing the stopped session…".into(),
                "session removed; its conversation stays in the history",
                move |rcli| rcli.stop_sessions(&[name]),
                cx,
            );
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Stop {agent} in {}?", session.folder()),
            Some(&format!(
                "{}\n\nThe agent process ends on the VPS. Its conversation stays in the history and can be resumed.",
                session.title()
            )),
            &["Stop", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |this, cx| {
                    this.rcli_session_command(
                        format!("Stopping {agent}…"),
                        "session stopped",
                        move |rcli| rcli.stop_sessions(&[name]),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// Types `line` into the idle project terminal and shows it.
    fn rcli_type(&mut self, line: &str, cx: &mut Context<Self>) -> bool {
        let Some(terminal) = self.project_terminal().cloned() else {
            return false;
        };
        let typed = terminal.update(cx, |view, cx| view.run_line(line, cx));
        if typed {
            self.terminal_visible = true;
        }
        typed
    }

    /// Interactive commands such as login or a VPS shell use the project terminal
    /// when it is idle and the quick terminal beside a running agent otherwise.
    pub(crate) fn rcli_interactive(
        &mut self,
        line: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rcli_type(&line, cx) {
            return;
        }
        let Some(terminal) = self.project_terminal().cloned() else {
            return;
        };
        if !terminal.update(cx, |view, cx| view.run_in_quick_terminal(&line, window, cx)) {
            self.show_error("Both project terminals are busy", cx);
        }
    }

    /// Runs a non-interactive rcli command in the background and reports it.
    pub(crate) fn rcli_background<T: Send + 'static>(
        &mut self,
        label: &str,
        run: impl FnOnce(Rcli) -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        if self.rcli.operation.is_some() {
            return;
        }
        self.rcli.begin(label.to_owned());
        self.rcli_notice(format!("rcli: {}", label.to_lowercase()), cx);
        let task = cx.background_executor().spawn(async move { run(rcli) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.rcli.operation = None;
                match result {
                    Ok(value) => done(this, value, cx),
                    Err(error) => this.show_error(format!("rcli: {error:#}"), cx),
                }
                this.rcli_poll(cx);
            });
        })
        .detach();
    }

    pub(crate) fn rcli_sync(&mut self, prefer: Option<&'static str>, cx: &mut Context<Self>) {
        self.rcli_background(
            "Syncing…",
            move |rcli| rcli.sync(prefer),
            |this, stats, cx| {
                this.rcli_notice(
                    format!(
                        "rcli: synced · {} up · {} down",
                        stats.uploaded, stats.downloaded
                    ),
                    cx,
                );
                this.refresh(cx);
            },
            cx,
        );
    }

    pub(crate) fn rcli_operation(&self) -> Option<&str> {
        self.rcli.operation.as_deref()
    }

    pub(crate) fn rcli_open_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rcli_open_at(crate::rcli_view::Section::Overview, window, cx);
    }

    pub(crate) fn rcli_open_at(
        &mut self,
        section: crate::rcli_view::Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.rcli() {
            Some(rcli) => {
                crate::rcli_view::open(cx.entity().downgrade(), rcli, section, window, cx);
            }
            None if self.rcli.binary.is_none() => crate::settings_view::open_rcli(window, cx),
            None => {}
        }
    }

    /// The title bar's rcli menu, next to Settings.
    pub(super) fn rcli_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::current();
        let p = &theme.colors;
        let view = cx.entity().downgrade();
        let found = self.rcli.binary.is_some();
        let project = self.repo.is_some();
        let running = self.rcli_running(cx);
        let operation = self.rcli.operation.clone();
        let waiting = self.rcli_busy();
        let spinning = waiting.is_some();
        let sessions = self.rcli_sessions();
        let here = self.rcli_here_session(cx);
        let current_root = self.repo.as_ref().map(|repo| repo.root.clone());
        // Agents working without this window are worth a glance at the menu.
        let away = sessions
            .iter()
            .filter(|session| !session.stopped() && Some(&session.name) != here.as_ref())
            .count();
        let (dot, label) = match running {
            Running::None if away > 0 => (p.accent, format!("rcli · {away} in background")),
            Running::None => (p.muted, "rcli".to_owned()),
            Running::Here(agent) => (
                p.green,
                format!("rcli · {}", agent.map_or("agent", Agent::label)),
            ),
            Running::Elsewhere(agent) => (
                p.yellow,
                format!("rcli · {}", agent.map_or("agent", Agent::label)),
            ),
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            // The state dot turns into a spinner of the same color for as long as
            // any rcli call runs, so the state stays readable while waiting.
            .child(
                div()
                    .debug_selector(|| if spinning { "rcli-spinner" } else { "rcli-dot" }.into())
                    .w(px(11.))
                    .h(px(11.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match spinning {
                        true => rcli_pulse::spinner(
                            "rcli-spinner",
                            11.,
                            if found { dot } else { p.muted },
                        )
                        .into_any_element(),
                        false => div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(rgb(if found { dot } else { p.red }))
                            .into_any_element(),
                    }),
            )
            .child(
                Button::new("rcli-menu")
                    .ghost()
                    .xsmall()
                    .label(operation.clone().unwrap_or(label))
                    .icon(gpui_component::Icon::empty().path("icons/chevron-down.svg"))
                    .tooltip(match &waiting {
                        Some(busy) => format!("rcli · {}", busy.text()),
                        None if found => "Remote agents and sync".to_owned(),
                        None => "rcli was not found".to_owned(),
                    })
                    .disabled(self.opening)
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                        let act = |f: fn(&mut Give, &mut Window, &mut Context<Give>)| {
                            let view = view.clone();
                            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                let _ = view.update(cx, |this, cx| f(this, window, cx));
                            }
                        };
                        let mut menu = menu.min_w(px(260.)).max_w(px(440.));
                        if !found {
                            return menu.label("rcli was not found").item(
                                PopupMenuItem::new("Choose rcli binary…").on_click(
                                    |_, window, cx| crate::settings_view::open_rcli(window, cx),
                                ),
                            );
                        }
                        let busy = operation.is_some();
                        if !sessions.is_empty() {
                            // Grouped like the start screen, so a stopped record is not
                            // mistaken for a working agent.
                            let shown: Vec<Session> = sessions.iter().take(8).cloned().collect();
                            for group in SessionGroup::ALL {
                                let rows: Vec<Session> = shown
                                    .iter()
                                    .filter(|s| s.group() == group)
                                    .cloned()
                                    .collect();
                                if rows.is_empty() {
                                    continue;
                                }
                                menu = menu
                                    .label(format!("Sessions · {}", group.label().to_lowercase()));
                                for session in rows {
                                    let open = here.as_ref() == Some(&session.name);
                                    let row = session.clone();
                                    let root = current_root.clone();
                                    let view = view.clone();
                                    menu =
                                        menu.item(
                                            PopupMenuItem::element(move |_, _| {
                                                session_summary(&row, root.as_deref())
                                            })
                                            .checked(open)
                                            .disabled(busy || session.root.is_empty())
                                            .on_click(move |_, window, cx| {
                                                let session = session.clone();
                                                let _ = view.update(cx, |this, cx| {
                                                    this.rcli_session_open(session, window, cx)
                                                });
                                            }),
                                        );
                                }
                            }
                            menu = menu.separator();
                        }
                        if !project {
                            return menu.label("Open a project to start an agent").item(
                                PopupMenuItem::new("rcli settings…").on_click(|_, window, cx| {
                                    crate::settings_view::open_rcli(window, cx)
                                }),
                            );
                        }
                        menu = menu.label(match (&operation, running) {
                            (Some(operation), _) => operation.clone(),
                            (None, Running::None) => "No agent running".into(),
                            (None, Running::Here(agent)) => format!(
                                "{} running in this terminal",
                                agent.map_or("Agent", Agent::label)
                            ),
                            (None, Running::Elsewhere(agent)) => format!(
                                "{} running in another client",
                                agent.map_or("Agent", Agent::label)
                            ),
                        });
                        match running.agent() {
                            None if running == Running::None => {
                                for agent in Agent::ALL {
                                    let view = view.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("Start {}", agent.label()))
                                            .disabled(busy)
                                            .on_click(move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.rcli_start(agent, window, cx)
                                                });
                                            }),
                                    );
                                }
                            }
                            current => {
                                for agent in Agent::ALL {
                                    if Some(agent) == current {
                                        continue;
                                    }
                                    let view = view.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("Switch to {}", agent.label()))
                                            .disabled(busy)
                                            .on_click(move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.rcli_start(agent, window, cx)
                                                });
                                            }),
                                    );
                                }
                                if matches!(running, Running::Elsewhere(_)) {
                                    menu = menu.item(
                                        PopupMenuItem::new("Take over in this window")
                                            .disabled(busy)
                                            .on_click(act(Give::rcli_takeover)),
                                    );
                                }
                                menu = menu
                                    .item(
                                        PopupMenuItem::new("Leave in background")
                                            .disabled(busy)
                                            .on_click(act(Give::rcli_to_background)),
                                    )
                                    .item(
                                        PopupMenuItem::new("Stop agent")
                                            .disabled(busy)
                                            .on_click(act(Give::rcli_stop)),
                                    );
                            }
                        }
                        menu.separator()
                            .item(
                                PopupMenuItem::new("Sync now")
                                    .disabled(busy)
                                    .on_click(act(|this, _, cx| this.rcli_sync(None, cx))),
                            )
                            .item(
                                PopupMenuItem::new("Sessions of every project…").on_click(act(
                                    |this, window, cx| {
                                        this.rcli_open_at(
                                            crate::rcli_view::Section::Sessions,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .item(PopupMenuItem::new("Resume a conversation…").on_click(act(
                                |this, window, cx| {
                                    this.rcli_open_at(
                                        crate::rcli_view::Section::Conversations,
                                        window,
                                        cx,
                                    )
                                },
                            )))
                            .item(PopupMenuItem::new("Open VPS shell").on_click(act(
                                |this, window, cx| {
                                    if let Some(rcli) = this.rcli() {
                                        this.rcli_interactive(rcli.shell_line(), window, cx);
                                    }
                                },
                            )))
                            .separator()
                            .item(
                                PopupMenuItem::new("rcli panel…")
                                    .on_click(act(Give::rcli_open_panel)),
                            )
                            .item(
                                PopupMenuItem::new("rcli settings…").on_click(|_, window, cx| {
                                    crate::settings_view::open_rcli(window, cx)
                                }),
                            )
                    }),
            )
    }

    /// The start screen's agent sessions of every project: click one to open its
    /// project and return to it, or send it to the background or stop it in place.
    pub(super) fn rcli_welcome_sessions(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.rcli.binary.as_ref()?;
        let theme = theme::current();
        let p = &theme.colors;
        let sessions = self.rcli_sessions();
        let state = &self.rcli;
        if sessions.is_empty() && state.sessions_loaded && state.sessions_error.is_none() {
            return None;
        }
        let busy = state.operation.is_some() || self.opening;
        let mut list = div().flex().flex_col().gap_0p5();
        let mut index = 0usize;
        for group in SessionGroup::ALL {
            let rows: Vec<&Session> = sessions.iter().filter(|s| s.group() == group).collect();
            if rows.is_empty() {
                continue;
            }
            list = list.child(
                div()
                    .px_3()
                    .pt_2()
                    .text_size(px(10.))
                    .text_color(rgb(p.muted))
                    .child(group.label()),
            );
            for session in rows {
                index += 1;
                let known = !session.root.is_empty();
                let open = session.clone();
                let background = session.clone();
                let stop = session.clone();
                list = list.child(
                    div()
                        .id(("welcome-session", index))
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(px(5.))
                        .hover(|el| el.bg(rgb(p.surface)))
                        .child(
                            div()
                                .id(("welcome-session-open", index))
                                .debug_selector(|| "welcome-session".into())
                                .flex_1()
                                .min_w_0()
                                .px_3()
                                .py_1p5()
                                .when(known && !busy, |el| el.cursor_pointer())
                                .when(!known || busy, |el| el.opacity(0.6))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.rcli.operation.is_none() {
                                        this.rcli_session_open(open.clone(), window, cx);
                                    }
                                }))
                                .child(session_summary(session, None)),
                        )
                        .when(session.can_background(), |el| {
                            el.child(
                                Button::new(("welcome-session-background", index))
                                    .ghost()
                                    .xsmall()
                                    .label("To background")
                                    .tooltip("Keep it working on the VPS without this Mac")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.rcli_session_background(&background, cx)
                                    })),
                            )
                        })
                        .child(
                            div().pr_2().child(
                                Button::new(("welcome-session-stop", index))
                                    .ghost()
                                    .xsmall()
                                    .label(if session.stopped() { "Remove" } else { "Stop" })
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.rcli_session_stop(&stop, window, cx)
                                    })),
                            ),
                        ),
                );
            }
        }
        let note = match (&state.sessions_error, &state.operation) {
            (_, Some(operation)) => Some((operation.clone(), p.muted)),
            (Some(error), _) => Some((format!("Sessions were not read: {error}"), p.red)),
            _ if !state.sessions_loaded => {
                Some(("Reading agent sessions from your VPS…".to_owned(), p.muted))
            }
            _ => None,
        };
        Some(
            div()
                .w(px(520.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_3()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child("Agent sessions")
                                .when(state.sessions_loading, |el| {
                                    el.child(rcli_pulse::spinner(
                                        "welcome-sessions-spinner",
                                        11.,
                                        p.muted,
                                    ))
                                }),
                        )
                        .child(
                            Button::new("welcome-sessions-refresh")
                                .ghost()
                                .xsmall()
                                .label(if state.sessions_loading {
                                    "Reading…"
                                } else {
                                    "Refresh"
                                })
                                .disabled(state.sessions_loading)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.rcli_sessions_refresh(cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("welcome-sessions")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(list),
                )
                .children(note.map(|(text, color)| {
                    div()
                        .px_3()
                        .pt_1()
                        .text_size(px(11.))
                        .text_color(rgb(color))
                        .child(text)
                })),
        )
    }
}

fn state_color(state: SessionState) -> u32 {
    let theme = theme::current();
    let p = &theme.colors;
    match state {
        SessionState::Connected | SessionState::Attached | SessionState::Unknown => p.green,
        SessionState::Background => p.accent,
        SessionState::Detached => p.yellow,
        SessionState::Stopped => p.muted,
    }
}

/// A session as a state dot, its conversation title and a line naming the agent,
/// the project folder and the state. A session of `current`, the open project, is
/// marked as such.
pub(crate) fn session_summary(session: &Session, current: Option<&Path>) -> Div {
    let theme = theme::current();
    let p = &theme.colors;
    let mut detail = vec![session.agent_label().to_owned()];
    detail.push(
        if !session.root.is_empty() && current == Some(Path::new(&session.root)) {
            "this project".to_owned()
        } else {
            session.folder()
        },
    );
    detail.push(session.state_label(rcli::now()));
    if session.dangerous() {
        detail.push("-y".into());
    }
    if session.root.is_empty() {
        detail.push("no folder on this Mac".into());
    }
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(
            div()
                .w(px(7.))
                .h(px(7.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgb(state_color(session.state))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.text))
                        .truncate()
                        .child(session.title()),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(rgb(p.muted))
                        .truncate()
                        .child(detail.join(" · ")),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::Root;
    // The GPUI glob also exports a `test` macro; the generated attribute needs Rust's.
    use std::prelude::v1::test;

    fn session(name: &str, state: SessionState, root: &str) -> Session {
        Session {
            name: name.into(),
            state,
            root: root.into(),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn start_screen_lists_sessions_and_opens_their_project(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("gone");
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let give = cx.new(|cx| Give::new(None, None, window, cx));
            view = Some(give.clone());
            Root::new(give, window, cx)
        });
        let view = view.unwrap();

        // Without rcli the start screen has no session block.
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("welcome-session").is_none());

        view.update(cx, |give, cx| {
            give.rcli.binary = Some("/nonexistent/rcli".into());
            give.rcli.sessions_loaded = true;
            give.rcli.sessions = vec![
                session("rcli-a-1-claude", SessionState::Stopped, "/a"),
                session(
                    "rcli-gone-2-codex",
                    SessionState::Background,
                    missing.to_str().unwrap(),
                ),
            ];
            // The open project's sessions lead; here no project is open.
            assert_eq!(give.rcli_sessions()[0].name, "rcli-a-1-claude");
            cx.notify();
        });
        cx.refresh().unwrap();

        // Running sessions are listed above stopped ones, so the first row is the
        // background session; a click opens its project to return to it.
        let row = cx.debug_bounds("welcome-session").unwrap();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |give, _| {
            assert!(give.error, "the session's project folder was opened");
            assert!(give.repo.is_none());
            assert_eq!(
                give.rcli.pending_attach, None,
                "a failed open forgets the session"
            );
        });

        // A session whose project this Mac never opened cannot be returned to.
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.error = false;
                give.rcli_session_open(
                    session("rcli-x-3-claude", SessionState::Background, ""),
                    window,
                    cx,
                );
                assert!(give.error && give.notice.contains("no folder"));
            });
        });
    }
}
