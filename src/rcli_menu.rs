//! rcli in the project window: autostart, the title bar menu and agent lifecycle.
//! Interactive rcli commands are typed into the project terminal; the rest run as
//! `rcli --json` in the background.
use super::Give;
use crate::rcli_pulse::{self, Busy};
use give::{
    rcli::{self, Agent, Client, Conversation, Rcli, Session, SessionState},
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
/// How many recent projects the start screen reads conversations of; each one is
/// an SSH round trip.
const RESUME_PROJECTS: usize = 6;
/// How many conversations the start screen and the menu list.
const RESUME_SHOWN: usize = 40;

/// A conversation `rcli resume` offers, with the project it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Resumable {
    pub(crate) root: PathBuf,
    pub(crate) conversation: Conversation,
}
impl Resumable {
    pub(crate) fn folder(&self) -> String {
        self.root
            .file_name()
            .map_or_else(
                || self.root.to_string_lossy(),
                |name| name.to_string_lossy(),
            )
            .into_owned()
    }
}

/// What to run in a project's terminal once the project is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Return {
    /// `rcli attach`: a session has the conversation open.
    Attach(String),
    /// `rcli resume`: a saved conversation starts its agent again.
    Resume(String, Option<Agent>),
}
impl Return {
    fn to(conversation: &Conversation) -> Self {
        if conversation.live() {
            Self::Attach(conversation.session.clone())
        } else {
            Self::Resume(conversation.id.clone(), Agent::parse(&conversation.agent))
        }
    }
}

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
    /// What `rcli resume --list` offers: the open project's conversations, or on
    /// the start screen those of the recent projects.
    resume: Vec<Resumable>,
    /// The project the list was read for; `Some(None)` is the start screen.
    resume_for: Option<Option<PathBuf>>,
    resume_loading: bool,
    resume_error: Option<String>,
    ticks: u64,
    /// The conversation to continue once the project being opened is ready.
    pub(super) pending: Option<Return>,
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

    fn rcli_is_current_project(&self, root: &Path) -> bool {
        self.repo.as_ref().is_some_and(|repo| repo.root == root)
    }

    /// The project the resume list belongs to; `None` on the start screen.
    fn rcli_resume_scope(&self) -> Option<PathBuf> {
        self.repo.as_ref().map(|repo| repo.root.clone())
    }

    /// The conversations `rcli resume` offers here, running ones first and then
    /// the newest. With a project open these are its own.
    pub(crate) fn rcli_resumables(&self) -> Vec<Resumable> {
        let scope = self.rcli_resume_scope();
        let mut list: Vec<Resumable> = self
            .rcli
            .resume
            .iter()
            .filter(|item| scope.as_ref().is_none_or(|root| *root == item.root))
            .cloned()
            .collect();
        list.sort_by_key(|item| {
            let conversation = &item.conversation;
            (
                !conversation.running(),
                std::cmp::Reverse(rcli::unix_time(&conversation.updated).unwrap_or(0)),
            )
        });
        list
    }

    /// Reads the conversations from the VPS; the list stays as it is until the
    /// answer arrives, which takes an SSH round trip per project.
    pub(crate) fn rcli_resume_refresh(&mut self, cx: &mut Context<Self>) {
        self.rcli_resume_read(false, cx);
    }

    /// `quiet` marks the periodic read nobody asked for.
    fn rcli_resume_read(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let Some(binary) = self.rcli.binary.clone() else {
            return;
        };
        if self.rcli.resume_loading {
            return;
        }
        let scope = self.rcli_resume_scope();
        let roots: Vec<PathBuf> = match &scope {
            Some(root) => vec![root.clone()],
            None => self.recent.iter().take(RESUME_PROJECTS).cloned().collect(),
        };
        self.rcli.resume_loading = true;
        let task = cx.background_executor().spawn(async move {
            let read = |root: &PathBuf| {
                let rcli = Rcli::new(binary.clone(), root.clone());
                if quiet { rcli.quiet() } else { rcli }.conversations()
            };
            let answers: Vec<_> = std::thread::scope(|threads| {
                let read = &read;
                let running: Vec<_> = roots
                    .iter()
                    .map(|root| threads.spawn(move || read(root)))
                    .collect();
                running
                    .into_iter()
                    .map(|thread| {
                        thread
                            .join()
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("the reader stopped")))
                    })
                    .collect()
            });
            let mut list = Vec::new();
            let mut error = None;
            for (root, answer) in roots.into_iter().zip(answers) {
                match answer {
                    Ok(conversations) => {
                        list.extend(conversations.into_iter().map(|conversation| Resumable {
                            root: root.clone(),
                            conversation,
                        }))
                    }
                    // A recent project that never ran with rcli has nothing to resume.
                    Err(failure) => {
                        let text = format!("{failure:#}");
                        if !text.contains("not initialized") {
                            error.get_or_insert(text);
                        }
                    }
                }
            }
            (list, error)
        });
        cx.spawn(async move |view, cx| {
            let (list, error) = task.await;
            let _ = view.update(cx, |this, cx| {
                this.rcli.resume_loading = false;
                // The window moved to another project meanwhile: read for that one.
                if this.rcli_resume_scope() != scope {
                    return this.rcli_resume_read(quiet, cx);
                }
                this.rcli.resume_for = Some(scope);
                // A failed read keeps the last list of the same projects.
                if error.is_none() || !list.is_empty() || this.rcli.resume.is_empty() {
                    this.rcli.resume = list;
                }
                this.rcli.resume_error = error;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Every five seconds: local clients each time, and the conversations every
    /// 30 seconds, or at once after the window moved to another project.
    pub(super) fn rcli_tick(&mut self, cx: &mut Context<Self>) {
        if self.rcli.ticks.is_multiple_of(6) || self.approval_needs_discovery(&self.rcli.clients) {
            self.approval_discover(cx);
        }
        self.rcli.ticks += 1;
        self.rcli_poll(cx);
        let moved = self.rcli.resume_for != Some(self.rcli_resume_scope());
        if moved || self.rcli.ticks.is_multiple_of(6) {
            self.rcli_resume_read(true, cx);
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
        self.approval_events(cx);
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

    pub(super) fn project_terminal(&self) -> Option<&Entity<crate::terminal_view::TerminalView>> {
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
                this.rcli_resume_refresh(cx);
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
        self.rcli.poll_request += 1;
        let Some(rcli) = self.rcli() else {
            if !self.rcli.clients.is_empty() {
                self.rcli.clients.clear();
                cx.notify();
            }
            return;
        };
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
                let reply = this
                    .rcli
                    .clients
                    .iter()
                    .any(|client| !client.markdown.trim().is_empty());
                if let Some(terminal) = this.project_terminal().cloned() {
                    terminal.update(cx, |view, cx| {
                        if let Some(id) = this.rcli.clients.iter().find_map(|client| {
                            let (id, _) = client.session.strip_prefix("rcli-")?.rsplit_once('-')?;
                            (!id.is_empty() && !id.contains('/')).then_some(id)
                        }) {
                            view.remote_root =
                                Some(std::path::Path::new("/srv/rcli/workspaces").join(id));
                        }
                        view.set_rcli_agent(here, running.agent(), cx);
                        view.set_agent_reply(reply, cx);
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
            RcliAutostart::Antigravity => self.rcli_start(Agent::Antigravity, window, cx),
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
            RcliAutostart::Antigravity => "Start New Antigravity".into(),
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
                "{name} runs on your VPS with live sync to this Mac.\n\nChoose “Always ask”, Claude, Codex, Antigravity, OpenCode or Off in Settings › rcli."
            )),
            &["Claude", "Codex", "OpenCode", "Antigravity", "Shell Only"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.await;
            let _ = view.update_in(cx, |this, window, cx| match answer {
                Ok(0) => this.rcli_start(Agent::Claude, window, cx),
                Ok(1) => this.rcli_start(Agent::Codex, window, cx),
                Ok(2) => this.rcli_start(Agent::OpenCode, window, cx),
                Ok(3) => this.rcli_start(Agent::Antigravity, window, cx),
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

    /// Continues a saved conversation; a new agent uses the launch preference.
    pub(crate) fn rcli_resume(
        &mut self,
        id: String,
        agent: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rcli) = self.rcli() else {
            return;
        };
        self.rcli_launch(
            rcli.resume_line(&id, agent, settings::current().rcli_dangerous),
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
            self.rcli_show_prompt(window, cx);
            return self.rcli_notice("rcli: this session is already open in the terminal", cx);
        }
        self.rcli_launch(
            rcli.attach_line(&name, settings::current().rcli_dangerous),
            "Returning to the session…".into(),
            window,
            cx,
        );
    }

    /// Continues `item` wherever its project is: in this terminal for the open
    /// project, otherwise by opening that project here first. A conversation a
    /// session has open is returned to, so its agent keeps running.
    pub(crate) fn rcli_resume_open(
        &mut self,
        item: Resumable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = Return::to(&item.conversation);
        if self.rcli_is_current_project(&item.root) {
            return match target {
                Return::Attach(session) => self.rcli_attach(session, window, cx),
                Return::Resume(id, agent) => self.rcli_resume(id, agent, window, cx),
            };
        }
        if self.project_navigation_busy() {
            return;
        }
        self.rcli_leave_then_open(item.root, Some(target), window, cx);
    }

    /// Opens another project in this window. An agent running in the terminal of
    /// the current one is first asked about; `then` names the conversation to
    /// continue in the new project.
    pub(super) fn rcli_leave_then_open(
        &mut self,
        root: PathBuf,
        then: Option<Return>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.rcli.pending = then;
            this.open(root, window, cx);
        };
        if matches!(self.rcli_running(cx), Running::Here(_)) {
            self.rcli_ask_leave(Some(KEEP_CONNECTED), window, cx, open);
        } else {
            open(self, window, cx);
        }
    }

    /// A project opened for a conversation: continue it in the project terminal.
    pub(super) fn rcli_return_pending(
        &mut self,
        target: Return,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rcli_locate(window, cx, move |this, window, cx| {
            let Some(rcli) = this.rcli() else {
                return this.show_error("rcli was not found. Choose it in Settings › rcli.", cx);
            };
            let (line, notice) = match &target {
                Return::Attach(session) => {
                    if this.rcli_here_session(cx).as_ref() == Some(session) {
                        this.rcli_show_prompt(window, cx);
                        return;
                    }
                    (rcli.attach_line(session, settings::current().rcli_dangerous), "rcli: returning to the session…")
                }
                Return::Resume(id, agent) => (rcli.resume_line(id, *agent, settings::current().rcli_dangerous), "rcli: resuming conversation…"),
            };
            if this.rcli_type(&line, cx) {
                this.rcli_show_prompt(window, cx);
                this.rcli_notice(notice, cx);
            } else {
                this.show_error(
                    "The project terminal is busy. Quit its program, then resume the conversation from the rcli menu.",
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
        self.rcli_ask_leave(None, window, cx, move |this, window, cx| {
            if this.rcli_type(&line, cx) {
                this.rcli_show_prompt(window, cx);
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
            .resume
            .iter()
            .map(|item| &item.conversation)
            .find(|conversation| {
                conversation.live() && Some(&conversation.session) == current.as_ref()
            })
            .map(|conversation| format!("{}\n\n", conversation.headline()))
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
                this.rcli_resume_refresh(cx);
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

    pub(super) fn project_navigation_busy(&self) -> bool {
        self.busy
            || self.opening
            || self.picking
            || self.project_open_pending
            || self.rcli.operation.is_some()
    }

    pub(super) fn close_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo.is_none() || self.project_navigation_busy() {
            return;
        }
        if matches!(self.rcli_running(cx), Running::Here(_)) {
            let epoch = self.epoch;
            self.rcli_ask_leave(Some(CLOSE_ANYWAY), window, cx, move |this, window, cx| {
                if this.epoch == epoch {
                    this.return_to_dashboard(window, cx);
                }
            });
        } else {
            self.return_to_dashboard(window, cx);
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
    /// conversations again: the VPS decides the state of their sessions.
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
                this.rcli_resume_refresh(cx);
            });
        })
        .detach();
    }

    /// Leaves the session of a conversation working without the Mac. A terminal
    /// showing it closes by itself once its rcli has synced.
    pub(crate) fn rcli_session_background(&mut self, item: &Resumable, cx: &mut Context<Self>) {
        let name = item.conversation.session.clone();
        self.rcli_session_command(
            format!(
                "Leaving {} in the background…",
                item.conversation.agent_label()
            ),
            "session works in the background",
            move |rcli| rcli.detach(&[name]),
            cx,
        );
    }

    /// Stops the session of a conversation after confirmation; a stopped one is
    /// only removed. The conversation stays in the list either way.
    pub(crate) fn rcli_session_stop(
        &mut self,
        item: &Resumable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conversation = &item.conversation;
        let name = conversation.session.clone();
        let agent = conversation.agent_label().to_owned();
        if !conversation.running() {
            return self.rcli_session_command(
                "Removing the stopped session…".into(),
                "session removed; its conversation stays in the list",
                move |rcli| rcli.stop_sessions(&[name]),
                cx,
            );
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Stop {agent} in {}?", item.folder()),
            Some(&format!(
                "{}\n\nThe agent process ends on the VPS. Its conversation stays in the list and can be resumed.",
                conversation.headline()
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

    /// An explicit return to an agent also reopens a previously collapsed composer.
    fn rcli_show_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.project_terminal().cloned() {
            self.terminal_visible = true;
            terminal.update(cx, |view, cx| view.set_prompt_open(true, window, cx));
            cx.notify();
        }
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
        let approval_sessions = self.has_approval_sessions();
        let resume = self.rcli_resumables();
        let resume_note = match (&self.rcli.resume_error, self.rcli.resume_for.is_some()) {
            (Some(error), _) => format!("Not read: {error}"),
            (None, false) => "Reading conversations from your VPS…".to_owned(),
            (None, true) => "No conversations yet".to_owned(),
        };
        let here = self.rcli_here_session(cx);
        // Agents working without this window are worth a glance at the menu.
        let away = resume
            .iter()
            .map(|item| &item.conversation)
            .filter(|c| c.running() && Some(&c.session) != here.as_ref())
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
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, window, cx| {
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
                        // `rcli resume`: every conversation, the running ones first.
                        menu = menu
                            .submenu("Resume", window, cx, {
                                let (view, here) = (view.clone(), here.clone());
                                let (resume, note) = (resume.clone(), resume_note.clone());
                                move |mut menu, _, _| {
                                    menu = menu
                                        .min_w(px(320.))
                                        .max_w(px(460.))
                                        .max_h(px(520.))
                                        .scrollable(true);
                                    if resume.is_empty() {
                                        return menu.label(note.clone());
                                    }
                                    for item in resume.iter().take(RESUME_SHOWN).cloned() {
                                        let open = item.conversation.live()
                                            && here.as_ref() == Some(&item.conversation.session);
                                        let row = item.clone();
                                        let view = view.clone();
                                        menu = menu.item(
                                            PopupMenuItem::element(move |_, _| {
                                                resume_summary(&row, !project)
                                            })
                                            .checked(open)
                                            .disabled(busy)
                                            .on_click(move |_, window, cx| {
                                                let item = item.clone();
                                                let _ = view.update(cx, |this, cx| {
                                                    this.rcli_resume_open(item, window, cx)
                                                });
                                            }),
                                        );
                                    }
                                    if project {
                                        let view = view.clone();
                                        menu = menu.separator().item(
                                            PopupMenuItem::new("All conversations…").on_click(
                                                move |_, window, cx| {
                                                    let _ = view.update(cx, |this, cx| {
                                                        this.rcli_open_at(
                                                            crate::rcli_view::Section::Conversations,
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            ),
                                        );
                                    }
                                    menu
                                }
                            })
                            .separator();
                        if !project {
                            return menu.label("Open a project to start an agent").item(
                                PopupMenuItem::new("rcli settings…").on_click(|_, window, cx| {
                                    crate::settings_view::open_rcli(window, cx)
                                }),
                            );
                        }
                        if approval_sessions {
                            menu = menu.item(PopupMenuItem::new("Session approvals…").on_click(act(Self::manage_approvals)));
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

    /// The start screen's `rcli resume` of the recent projects: click a
    /// conversation to open its project and continue it; one with a session on the
    /// VPS can also go to the background or stop in place.
    pub(super) fn rcli_welcome_resume(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.rcli.binary.as_ref()?;
        let theme = theme::current();
        let p = &theme.colors;
        let resume = self.rcli_resumables();
        let state = &self.rcli;
        let loaded = state.resume_for.is_some();
        if resume.is_empty() && loaded && state.resume_error.is_none() {
            return None;
        }
        let busy = state.operation.is_some() || self.opening;
        let mut list = div().flex().flex_col().gap_0p5();
        for (index, item) in resume.iter().take(RESUME_SHOWN).enumerate() {
            let conversation = &item.conversation;
            let (open, background, stop) = (item.clone(), item.clone(), item.clone());
            list = list.child(
                div()
                    .id(("welcome-resume", index))
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(5.))
                    .hover(|el| el.bg(rgb(p.surface)))
                    .child(
                        div()
                            .id(("welcome-resume-open", index))
                            .debug_selector(|| "welcome-resume".into())
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_1p5()
                            .when(!busy, |el| el.cursor_pointer())
                            .when(busy, |el| el.opacity(0.6))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.rcli.operation.is_none() {
                                    this.rcli_resume_open(open.clone(), window, cx);
                                }
                            }))
                            .child(resume_summary(item, true)),
                    )
                    .when(conversation.can_background(), |el| {
                        el.child(
                            Button::new(("welcome-resume-background", index))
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
                    .when(conversation.live(), |el| {
                        el.child(
                            div().pr_2().child(
                                Button::new(("welcome-resume-stop", index))
                                    .ghost()
                                    .xsmall()
                                    .label(if conversation.running() {
                                        "Stop"
                                    } else {
                                        "Remove"
                                    })
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.rcli_session_stop(&stop, window, cx)
                                    })),
                            ),
                        )
                    }),
            );
        }
        let note = match (&state.resume_error, &state.operation) {
            (_, Some(operation)) => Some((operation.clone(), p.muted)),
            (Some(error), _) => Some((format!("Conversations were not read: {error}"), p.red)),
            _ if !loaded => Some(("Reading conversations from your VPS…".to_owned(), p.muted)),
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
                        .child(div().flex().items_center().gap_1p5().child("Resume").when(
                            state.resume_loading,
                            |el| {
                                el.child(rcli_pulse::spinner(
                                    "welcome-resume-spinner",
                                    11.,
                                    p.muted,
                                ))
                            },
                        ))
                        .child(
                            Button::new("welcome-resume-refresh")
                                .ghost()
                                .xsmall()
                                .label(if state.resume_loading {
                                    "Reading…"
                                } else {
                                    "Refresh"
                                })
                                .disabled(state.resume_loading)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.rcli_resume_refresh(cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("welcome-resume-list")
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

/// The color a project folder keeps in every list, so conversations of one
/// project read as a group at a glance.
fn folder_color(folder: &str) -> u32 {
    let p = &theme::current().colors;
    let hues = [p.accent, p.green, p.yellow, p.rust, p.go, p.markdown];
    let hash = folder.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    hues[hash as usize % hues.len()]
}

/// A conversation as a dot for the state of its session, its title and a line
/// with the project folder as a colored chip when `folder` asks for it, the
/// agent, the state and how long ago it was written.
pub(crate) fn resume_summary(item: &Resumable, folder: bool) -> Div {
    let theme = theme::current();
    let p = &theme.colors;
    let conversation = &item.conversation;
    let mut detail = vec![conversation.agent_label().to_owned()];
    let folder = folder.then(|| item.folder());
    detail.extend(conversation.state_label().map(str::to_owned));
    detail.extend(conversation.age(rcli::now()));
    if conversation.dangerous && !conversation.running() {
        detail.push("-y".into());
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
                .map(|dot| match conversation.live() {
                    true => dot.bg(rgb(state_color(conversation.state))),
                    // A saved conversation has no agent: an empty ring.
                    false => dot.border_1().border_color(rgb(p.border)),
                }),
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
                        .child(conversation.headline()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .text_size(px(10.))
                        .children(folder.map(|folder| {
                            let color = folder_color(&folder);
                            div()
                                .debug_selector(|| "resume-folder".into())
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(3.))
                                .bg(rgba((color << 8) | 0x29))
                                .text_color(rgb(color))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(folder)
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .text_color(rgb(p.muted))
                                .truncate()
                                .child(detail.join(" · ")),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::Root;
    // The GPUI glob also exports a `test` macro; the generated attribute needs Rust's.
    use std::prelude::v1::test;

    fn resumable(root: &Path, id: &str, session: &str, state: SessionState) -> Resumable {
        Resumable {
            root: root.into(),
            conversation: Conversation {
                agent: "claude".into(),
                id: id.into(),
                title: format!("Conversation {id}"),
                updated: format!("2026-11-2{}T10:00:00Z", id.len()),
                session: session.into(),
                state,
                ..Default::default()
            },
        }
    }

    #[gpui::test]
    fn approval_dialog_submits_the_selected_option_to_its_run(cx: &mut TestAppContext) {
        use gpui_component::WindowExt;
        use std::{fs, os::unix::fs::PermissionsExt};
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let binary = root.join("rcli");
        fs::write(&binary, r#"#!/bin/sh
case "$2 $3" in
"sessions ")
    printf '[{"name":"session","agent":"codex","root":"%s","approval_run":"run"}]\n' "$PWD"
    ;;
"approvals watch")
    echo '{"v":1,"seq":0,"run_id":"run","event":"approvals.snapshot","mode":"ask","pending":[{"id":"q","agent":"codex","cwd":"/work","tool":"exec","input":"make test","options":[{"id":"allow","label":"Allow once"}]}]}'
    while [ ! -f answer ]; do sleep 0.05; done
    echo '{"v":1,"seq":1,"run_id":"run","event":"approval.closed","request_id":"q"}'
    exec sleep 30
    ;;
"approvals respond")
    printf '%s\n' "$@" > answer
    echo '{"run_id":"run","request_id":"q","option":"allow","status":"submitted"}'
    ;;
esac
"#).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut owner = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Give::new(None, None, window, cx));
            view.update(cx, |give, cx| {
                give.repo = Some(give::git::Repository {
                    root: root.canonicalize().unwrap(),
                });
                give.rcli.binary = Some(binary);
                give.terminal_visible = true;
                give.approval_discover(cx);
            });
            owner = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = owner.unwrap();
        for open in [true, false] {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    view.update(cx, |give, cx| {
                        give.approval_events(cx);
                        give.approval_dialog(window, cx);
                    })
                });
                cx.refresh().unwrap();
                if cx.update(|window, cx| window.has_active_dialog(cx)) == open {
                    break;
                }
                assert!(
                    Instant::now() < end,
                    "waiting for approval dialog open={open}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            if open {
                let button = cx.debug_bounds("approval-run-q-allow").unwrap();
                cx.simulate_click(button.center(), Modifiers::default());
            }
        }
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.update(|window, cx| {
            view.update(cx, |give, cx| {
                give.manage_approvals(window, cx);
                give.approval_dialog(window, cx);
            })
        });
        cx.refresh().unwrap();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert_eq!(
            fs::read_to_string(root.join("answer"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "--json",
                "approvals",
                "respond",
                "session",
                "--run",
                "run",
                "--request",
                "q",
                "--option",
                "allow"
            ]
        );
    }

    #[gpui::test]
    fn returning_to_an_attached_session_reopens_its_collapsed_prompt(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::terminal_view::init(cx);
            crate::find_view::init(cx);
        });
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_owned();
        let mut entities = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let give = cx.new(|cx| Give::new(None, None, window, cx));
            let terminal =
                cx.new(|cx| crate::terminal_view::TerminalView::new(root.clone(), window, cx));
            give.update(cx, |give, _| {
                give.repo = Some(give::git::Repository { root: root.clone() });
                give.terminals.insert(root, terminal.clone());
                give.rcli.binary = Some("/nonexistent/rcli".into());
            });
            terminal.update(cx, |terminal, cx| {
                assert!(terminal.run_line("sleep 20", cx))
            });
            entities = Some((give.clone(), terminal));
            Root::new(give, window, cx)
        });
        let (give, terminal) = entities.unwrap();
        let started = Instant::now();
        let pid = loop {
            cx.run_until_parked();
            if let Some(pid) = terminal.read_with(cx, |view, _| view.foreground()) {
                break pid;
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        };
        cx.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.set_rcli_agent(true, Some(Agent::Claude), cx);
                view.set_prompt_open(false, window, cx);
                assert!(!view.prompt_expanded());
            });
            give.update(cx, |give, cx| {
                let name = "rcli-project-claude".to_owned();
                give.rcli.clients = vec![Client {
                    pid,
                    session: name.clone(),
                    ..Default::default()
                }];
                give.rcli_attach(name, window, cx);
                assert!(give.terminal_visible);
            });
            assert!(terminal.read(cx).prompt_expanded());
            assert_eq!(terminal.read(cx).foreground(), Some(pid));
        });
    }

    #[gpui::test]
    fn start_screen_lists_resume_and_opens_the_project(cx: &mut TestAppContext) {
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

        // Without rcli the start screen has no resume block.
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("welcome-resume").is_none());

        view.update(cx, |give, cx| {
            give.rcli.binary = Some("/nonexistent/rcli".into());
            give.rcli.resume_for = Some(None);
            give.rcli.resume = vec![
                resumable(Path::new("/a"), "newer", "", SessionState::Unknown),
                resumable(Path::new("/a"), "old", "", SessionState::Unknown),
                resumable(
                    &missing,
                    "x",
                    "rcli-gone-2-claude",
                    SessionState::Background,
                ),
            ];
            // A conversation with a running agent leads, then the newest.
            let ids: Vec<String> = give
                .rcli_resumables()
                .into_iter()
                .map(|item| item.conversation.id)
                .collect();
            assert_eq!(ids, ["x", "newer", "old"]);
            assert_eq!(
                Return::to(&give.rcli.resume[2].conversation),
                Return::Attach("rcli-gone-2-claude".into())
            );
            assert_eq!(
                Return::to(&give.rcli.resume[0].conversation),
                Return::Resume("newer".into(), Some(Agent::Claude))
            );
            cx.notify();
        });
        cx.refresh().unwrap();

        // The first row is the background conversation; a click opens its project
        // to return to it.
        let row = cx.debug_bounds("welcome-resume").unwrap();
        cx.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |give, _| {
            assert!(give.error, "the conversation's project folder was opened");
            assert!(give.repo.is_none());
            assert_eq!(
                give.rcli.pending, None,
                "a failed open forgets the conversation"
            );
        });
    }
}
