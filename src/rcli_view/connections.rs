//! Manage background connections without changing the active repository.
use super::*;
use give::rcli::{ConnectedProject, Session};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Manager {
    queue: Option<QueueView>,
    projects: Vec<ConnectedProject>,
    service: Option<give::rcli::ServiceStatus>,
    registered: Option<Vec<ConnectedProject>>,
    sessions: Vec<Session>,
    reading_projects: bool,
    projects_error: Option<String>,
    reading_agents: Option<Instant>,
    updated: Option<Instant>,
    operation: Option<Busy>,
    epoch: u64,
    expanded: Option<String>,
    show_recent: bool,
    error: Option<String>,
    history: Option<History>,
    history_epoch: u64,
    limit: Option<u32>,
}

struct History {
    project: String,
    agent: Agent,
    rows: Load<Vec<Conversation>>,
    shown: usize,
}

impl Manager {
    fn ready(&self) -> bool {
        self.updated.is_some() && self.error.is_none() && self.projects_error.is_none()
    }

    fn previous(&self, project: &str, agent: Agent) -> Option<&Session> {
        self.sessions
            .iter()
            .find(|s| s.project == project && s.agent() == Some(agent))
            .or_else(|| {
                if self.limit != Some(1) {
                    return None;
                }
                let mut matching = self.sessions.iter().filter(|s| s.agent() == Some(agent));
                let first = matching.next()?;
                matching.next().is_none().then_some(first)
            })
    }
}

impl RcliView {
    fn toggle_history(&mut self, project: &ConnectedProject, agent: Agent, cx: &mut Context<Self>) {
        let m = &mut self.manager;
        m.history_epoch += 1;
        let epoch = m.history_epoch;
        if m.history
            .take()
            .is_some_and(|h| h.project == project.id && h.agent == agent)
        {
            cx.notify();
            return;
        }
        m.history = Some(History {
            project: project.id.clone(),
            agent,
            rows: Load::Loading,
            shown: 6,
        });
        let r = Rcli::new(self.rcli.binary.clone(), project.root.clone()).quiet();
        let task = cx.background_executor().spawn(async move {
            r.json::<Vec<Conversation>>(
                &["resume", "--list", "--agent", agent.id()],
                std::time::Duration::from_secs(90),
            )
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                let m = &mut this.manager;
                if m.history_epoch != epoch {
                    return;
                }
                if let Some(h) = &mut m.history {
                    h.rows = match result {
                        Ok(rows) => Load::Ready(
                            rows.into_iter()
                                .filter(|c| c.agent == agent.id() && !c.id.is_empty())
                                .collect(),
                        ),
                        Err(e) => Load::Failed(format!("{e:#}")),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn history_rows(&self, h: &History, project: &ConnectedProject, cx: &mut Context<Self>) -> Div {
        let m = &self.manager;
        let mut list = div().flex().flex_col().gap_1().pl_3().py_1();
        let rows = match &h.rows {
            Load::Ready(rows) if rows.is_empty() => {
                return list.child(muted("No saved conversations for this agent."));
            }
            Load::Ready(rows) => rows,
            Load::Failed(error) => return list.child(failure(error)),
            _ => return list.child(waiting("Loading conversations…")),
        };
        let agent = h.agent;
        let previous = m.previous(&project.id, agent);
        for (i, c) in rows.iter().take(h.shown).enumerate() {
            let old = previous.cloned();
            let root = project.root.clone();
            let id = c.id.clone();
            let current = c.running() && old.as_ref().is_some_and(|s| s.name == c.session);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(c.headline()))
                    .child(muted(c.age(rcli::now()).unwrap_or_default()))
                    .child(
                        Button::new(("resume-conversation", i))
                            .small()
                            .label(if current { "Running" } else { "Resume" })
                            .disabled(current || m.operation.is_some() || !m.ready())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(
                                    root.clone(),
                                    Action::Start(agent, old.clone(), Some(id.clone())),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }
        if rows.len() > h.shown {
            list = list.child(
                Button::new("more-history")
                    .small()
                    .ghost()
                    .label("Show more")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(h) = &mut this.manager.history {
                            h.shown += 12;
                        }
                        cx.notify();
                    })),
            );
        }
        list
    }

    pub(super) fn refresh_connections(&mut self, cx: &mut Context<Self>) {
        self.read_connections(false, cx);
    }

    fn read_connections(&mut self, force: bool, cx: &mut Context<Self>) {
        let m = &mut self.manager;
        if m.operation.is_some() {
            return;
        }
        if !force && m.projects.is_empty() && m.updated.is_none() {
            if let Ok((projects, cache)) = self.give.read_with(cx, |g, _| {
                (g.cached_projects().to_vec(), g.cached_sessions())
            }) {
                m.projects = projects;
                if let Some((time, sessions)) = cache {
                    m.updated = Some(time);
                    m.limit = sessions.iter().find_map(|s| s.limit);
                    m.sessions = sessions;
                }
            }
        }
        let epoch = m.epoch;
        if !m.reading_projects {
            m.reading_projects = true;
            let r = self.rcli.clone().quiet();
            let task = cx.background_executor().spawn(async move {
                (
                    r.projects(),
                    r.registered_projects().ok(),
                    r.json(&["service", "status"], Duration::from_secs(5)).ok(),
                )
            });
            cx.spawn(async move |view, cx| {
                let (result, registered, service) = task.await;
                let _ = view.update(cx, |this, cx| {
                    let m = &mut this.manager;
                    if epoch != m.epoch {
                        return;
                    }
                    m.registered = registered;
                    m.service = service;
                    m.reading_projects = false;
                    match result {
                        Ok(projects) => {
                            m.projects_error = None;
                            m.projects = projects;
                            if m.limit.is_none() {
                                m.limit = m.projects.first().map(|p| p.limit);
                            }
                        }
                        Err(e) => {
                            m.projects_error = Some(format!("Cannot read connections: {e:#}"))
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        if m.reading_agents.is_some()
            || (!force
                && m.updated
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(15)))
        {
            cx.notify();
            return;
        }
        m.reading_agents = Some(Instant::now());
        let Ok(task) = self
            .give
            .update(cx, |g, cx| g.read_sessions(self.rcli.clone(), cx))
        else {
            m.reading_agents = None;
            return;
        };
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                let m = &mut this.manager;
                if epoch != m.epoch {
                    return;
                }
                m.reading_agents = None;
                match result {
                    Ok(rows) => {
                        m.error = None;
                        m.limit = rows.iter().find_map(|s| s.limit).or(m.limit);
                        m.sessions = rows.into_iter().filter(|s| !s.stopped()).collect();
                        let now = Instant::now();
                        m.updated = Some(now);
                    }
                    Err(e) => m.error = Some(format!("Cannot refresh agents: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn manage(
        &mut self,
        root: PathBuf,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.manager.operation.is_some() {
            return;
        }
        let mut r = self.rcli.clone();
        r.project = root.clone();
        let confirm = match &action {
            Action::Service(true) => Some("Start rcli at login and maintain a connection to the VPS for registered folders?".into()),
            Action::Service(false) => Some("Stop the Mac service and remove it from login items? Registered folders will be kept.".into()),
            Action::Registration(true) => Some(format!(
                "Allow authorized phones to reconnect {} and start agents while the Mac service is running?",
                root.display()
            )),
            Action::Disconnect => Some(format!(
                "Disconnect {}? Sync will stop. Registered folders can reconnect from iPhone. If open here, the project will close.",
                root.display()
            )),
            Action::Stop(s) => Some(format!(
                "Stop {} in {}? Work in progress will be interrupted. Sync stays on.",
                s.agent_label(),
                s.folder()
            )),
            Action::OpenTask(agent, Some(s), _, _) | Action::Start(agent, Some(s), Some(_)) => Some(format!(
                "Stop {} in {} and resume the selected {} conversation in {}? Work in progress will be interrupted. Other agents keep running.",
                s.agent_label(),
                s.folder(),
                agent.label(),
                root.display()
            )),
            Action::Start(agent, Some(s), None) => Some(format!(
                "Stop {} in {} and start {} in {}? Both projects stay connected.",
                s.agent_label(),
                s.folder(),
                agent.label(),
                root.display()
            )),
            _ => None,
        };
        let response = confirm.map(|text| {
            window.prompt(
                PromptLevel::Warning,
                "Confirm project action",
                Some(&text),
                &["Continue", "Cancel"],
                cx,
            )
        });
        let label = match &action {
            Action::Service(_) => "Updating Mac service".into(),
            Action::Registration(_) => "Updating iPhone access".into(),
            Action::Connect => "Connecting folder".into(),
            Action::Disconnect => "Disconnecting project".into(),
            Action::Stop(s) => format!("Stopping {}", s.agent_label()),
            Action::OpenTask(agent, _, _, _) | Action::Start(agent, _, Some(_)) => {
                format!("Resuming {}", agent.label())
            }
            Action::Start(agent, _, _) => format!("Starting {}", agent.label()),
            Action::Limit(_) => "Updating agent limit".into(),
        };
        self.manager.operation = Some(Busy::new(&label, Instant::now()));
        self.message = None;
        cx.notify();
        let auto = give::settings::current().rcli_dangerous;
        cx.spawn_in(window, async move |view, cx| {
            if let Some(response) = response {
                if !matches!(response.await, Ok(0)) {
                    let _ = view.update(cx, |this, cx| {
                        this.manager.operation = None;
                        cx.notify();
                    });
                    return;
                }
            }
            // Invalidate reads started before this write, even if they finish later.
            let _ = view.update(cx, |this, _| {
                this.manager.epoch += 1;
                this.manager.reading_projects = false;
                this.manager.reading_agents = None;
            });
            let removed = match &action {
                Action::OpenTask(_, Some(s), _, _)
                | Action::Stop(s)
                | Action::Start(_, Some(s), _) => Some(s.name.clone()),
                _ => None,
            };
            let open = match &action {
                Action::OpenTask(agent, _, project, _) => {
                    Some(format!("rcli-{project}-{}", agent.id()))
                }
                _ => None,
            };
            let disconnect = matches!(action, Action::Disconnect);
            let limit = if let Action::Limit(n) = action {
                Some(n)
            } else {
                None
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    match action {
                        Action::Service(enable) => r
                            .json_values(
                                &["service", if enable { "install" } else { "uninstall" }],
                                Duration::from_secs(20),
                            )
                            .map(|_| {
                                if enable {
                                    "Mac service installed"
                                } else {
                                    "Mac service removed"
                                }
                            }),
                        Action::Registration(enable) => r
                            .json_values(
                                &["service", if enable { "register" } else { "unregister" }],
                                Duration::from_secs(10),
                            )
                            .map(|_| {
                                if enable {
                                    "Registered for iPhone"
                                } else {
                                    "Removed from automatic connections"
                                }
                            }),
                        Action::Connect => r.ensure_connected().map(|_| "Project connected"),
                        Action::Disconnect => r.disconnect().map(|_| "Project disconnected"),
                        Action::Stop(s) => r.stop_run(&s).map(|_| "Agent stopped · sync stays on"),
                        Action::OpenTask(agent, old, project, id) => r
                            .ensure_connected()
                            .and_then(|connected| {
                                anyhow::ensure!(connected.id == project, "Task project changed");
                                r.start_detached(agent, auto, old.as_ref(), Some(&id))
                            })
                            .map(|_| "Task session resumed"),
                        Action::Start(agent, old, conversation) => r
                            .start_detached(agent, auto, old.as_ref(), conversation.as_deref())
                            .map(|_| "Agent started"),
                        Action::Limit(n) => r.set_agent_limit(n).map(|_| "Agent mode updated"),
                    }
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.manager.operation = None;
                if result.is_ok() {
                    this.manager.history = None;
                    if let Some(name) = removed {
                        this.manager.sessions.retain(|s| s.name != name);
                    }
                    if disconnect {
                        this.manager.projects.retain(|p| p.root != root);
                    }
                    if limit.is_some() {
                        this.manager.limit = limit;
                    }
                    let _ = this.give.update(cx, |give, cx| {
                        if disconnect {
                            give.closed_connection(&root, window, cx);
                        }
                        give.rcli_poll(cx);
                        give.invalidate_sessions();
                    });
                    if let Some(name) = open {
                        this.in_window(window, cx, |give, window, cx| {
                            give.open_connected_agent(root, name, window, cx)
                        });
                        return;
                    }
                }
                match result {
                    Ok(msg) => this.say(msg, false, cx),
                    Err(e) => this.say(format!("{e:#}"), true, cx),
                }
                this.read_connections(true, cx);
            });
        })
        .detach();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Connect project".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = picker.await;
            let _ = view.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(root) = paths.into_iter().next() {
                        this.manage(root, Action::Connect, window, cx)
                    }
                }
                Ok(Err(e)) => this.say(e.to_string(), true, cx),
                _ => {}
            });
        })
        .detach();
    }

    pub(super) fn connections(&self, cx: &mut Context<Self>) -> Div {
        let m = &self.manager;
        let p = &theme::current().colors;
        let busy = m.operation.is_some();
        let current = self
            .give
            .read_with(cx, |g, _| g.connected_project().map(|p| p.id.clone()))
            .ok()
            .flatten();
        let mut page = div()
            .debug_selector(|| "rcli-connections".into())
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(heading(
                        "Connections",
                        "Closing a project keeps its Mac and iPhone sync running.",
                    )))
                    .child(
                        Button::new("refresh-projects")
                            .small()
                            .ghost()
                            .label("Refresh")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.read_connections(true, cx)),
                            ),
                    )
                    .child(
                        Button::new("connect-folder")
                            .primary()
                            .small()
                            .label("Connect folder…")
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    ),
            );
        if let Some(service) = &m.service {
            let loaded = service.loaded;
            let status = if service.online {
                "iPhone reconnect · Online"
            } else if loaded {
                "iPhone reconnect · Waiting for VPS"
            } else {
                "iPhone reconnect · Service off"
            };
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(muted(status))
                    .child(
                        Button::new("mac-service")
                            .small()
                            .ghost()
                            .label(if loaded {
                                "Remove service…"
                            } else {
                                "Install service…"
                            })
                            .disabled(busy || (!loaded && service.online))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(
                                    this.rcli.project.clone(),
                                    Action::Service(!loaded),
                                    window,
                                    cx,
                                )
                            })),
                    ),
            );
        }
        let mut summary = div()
            .flex()
            .items_center()
            .gap_2()
            .child(badge(format!("{} connected", m.projects.len()), p.green));
        if m.updated.is_some() {
            let count = m
                .sessions
                .iter()
                .filter(|s| m.projects.iter().any(|p| p.id == s.project))
                .count();
            summary = summary.child(muted(format!("{count} running agents")));
        }
        summary = summary.child(div().flex_1());
        if let Some(op) = &m.operation {
            summary = summary.child(rcli_pulse::status("connection-operation", op));
        } else if let Some(start) = m.reading_agents {
            summary = summary.child(rcli_pulse::status(
                "agent-refresh",
                &Busy::new(
                    if m.updated.is_some() {
                        "Refreshing agents"
                    } else {
                        "Reading agents"
                    },
                    start,
                ),
            ));
        } else if let Some(t) = m.updated {
            summary = summary.child(muted(format!(
                "Updated {} ago",
                rcli::span(t.elapsed().as_secs() as i64)
            )));
        }
        page = page.child(summary);
        for err in [&m.projects_error, &m.error].into_iter().flatten() {
            page = page.child(failure(err));
        }
        if m.registered.is_some() {
            page = page.child(self.task_panel(cx));
        }
        let mut connected = div().flex().flex_col().gap_2();
        if m.projects.is_empty() && m.projects_error.is_none() {
            connected = connected.child(if m.reading_projects {
                waiting("Reading connections…")
            } else {
                muted("Connect a folder to sync files and run agents on the VPS.")
            });
        }
        for (i, project) in m.projects.iter().enumerate() {
            let root = project.root.clone();
            let open = root.clone();
            let stop = root.clone();
            let sessions = m
                .sessions
                .iter()
                .filter(|s| s.project == project.id)
                .collect::<Vec<_>>();
            let idle = sessions.is_empty();

            let selected = current.as_ref() == Some(&project.id);
            let expanded_project = m.expanded.as_ref() == Some(&project.id);
            let id = project.id.clone();
            let mut row = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if selected { p.accent } else { p.border }))
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(project.name.clone()),
                                )
                                .child(muted(root.display().to_string()).truncate()),
                        )
                        .when(selected, |el| el.child(badge("Current".into(), p.accent)))
                        .when(!selected, |el| {
                            el.child(
                                Button::new(("open-project", i))
                                    .small()
                                    .label("Open")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.in_window(window, cx, |give, window, cx| {
                                            give.request_open(open.clone(), window, cx)
                                        });
                                    })),
                            )
                        })
                        .child(
                            Button::new(("agents", i))
                                .small()
                                .ghost()
                                .label(if expanded_project {
                                    "Less ▴"
                                } else {
                                    "Manage ▾"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.manager.expanded = (!expanded_project).then(|| id.clone());
                                    this.manager.history = None;
                                    this.manager.history_epoch += 1;
                                    cx.notify();
                                })),
                        ),
                );
            if idle && !expanded_project {
                row = row.child(muted(if m.ready() {
                    "Syncing · No agents running"
                } else {
                    "Syncing · Agent status pending"
                }));
            }
            let mut agents = Agent::ALL;
            agents.sort_by_key(|a| !sessions.iter().any(|s| s.agent() == Some(*a)));
            for agent in agents {
                let key = i * Agent::ALL.len() + agent as usize;
                let active = sessions.iter().find(|s| s.agent() == Some(agent)).copied();
                if active.is_none() && !expanded_project {
                    continue;
                }
                let expanded = m
                    .history
                    .as_ref()
                    .filter(|h| h.project == project.id && h.agent == agent);
                let folder = root.clone();
                let project_for_history = project.clone();
                let disabled = busy || !m.ready();
                let mut actions = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(105.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(agent.label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(if active.is_some() { p.green } else { p.muted }))
                            .child(active.map(|s| format!("●  {}", s.title())).unwrap_or_else(
                                || {
                                    if m.ready() {
                                        "Available".into()
                                    } else {
                                        "Status pending".into()
                                    }
                                },
                            )),
                    );
                if let Some(s) = active {
                    let session = s.clone();
                    let name = s.name.clone();
                    let terminal = folder.clone();
                    actions = actions
                        .child(
                            Button::new(("open-agent", key))
                                .small()
                                .label("Open terminal")
                                .primary()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.in_window(window, cx, |give, window, cx| {
                                        give.open_connected_agent(
                                            terminal.clone(),
                                            name.clone(),
                                            window,
                                            cx,
                                        )
                                    })
                                })),
                        )
                        .child(
                            Button::new(("stop-agent", key))
                                .small()
                                .danger()
                                .label("Stop")
                                .disabled(disabled || s.run.is_empty())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.manage(
                                        folder.clone(),
                                        Action::Stop(session.clone()),
                                        window,
                                        cx,
                                    )
                                })),
                        );
                } else if m.ready() {
                    let previous = m.previous(&project.id, agent).cloned();
                    actions = actions.child(
                        Button::new(("connected-start", key))
                            .small()
                            .label(if previous.is_some() {
                                "Switch…"
                            } else {
                                "Start"
                            })
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(
                                    folder.clone(),
                                    Action::Start(agent, previous.clone(), None),
                                    window,
                                    cx,
                                );
                            })),
                    );
                }
                if expanded_project {
                    actions = actions.child(
                        Button::new(("show-history", key))
                            .small()
                            .ghost()
                            .label(if expanded.is_some() {
                                "Hide history"
                            } else {
                                "Resume…"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_history(&project_for_history, agent, cx)
                            })),
                    );
                }
                row = row.child(actions);
                if let Some(history) = expanded {
                    row = row.child(self.history_rows(history, project, cx));
                }
            }
            if expanded_project {
                if let Some(list) = &m.registered {
                    let registered = list.iter().any(|p| p.id == project.id);
                    let folder = root.clone();
                    row = row.child(
                        Button::new(("register-project", i))
                            .small()
                            .ghost()
                            .label(if registered {
                                "Disable iPhone reconnect"
                            } else {
                                "Allow iPhone reconnect…"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(
                                    folder.clone(),
                                    Action::Registration(!registered),
                                    window,
                                    cx,
                                )
                            })),
                    );
                }
                let hint = if !m.ready() {
                    "Agent status required to disconnect"
                } else if !idle {
                    "Stop running agents before disconnecting"
                } else {
                    "Disconnect stops sync"
                };
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(muted(hint))
                        .when(idle && m.ready(), |el| {
                            el.child(
                                Button::new(("disconnect", i))
                                    .small()
                                    .ghost()
                                    .label("Disconnect…")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.manage(stop.clone(), Action::Disconnect, window, cx)
                                    })),
                            )
                        }),
                );
            }
            connected = connected.child(row);
        }
        page = page.child(connected);
        if let Some(list) = &m.registered {
            for (i, project) in list
                .iter()
                .enumerate()
                .filter(|(_, project)| !m.projects.iter().any(|p| p.id == project.id))
            {
                let root = project.root.clone();
                let remove = root.clone();
                page = page.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(project.name.clone())
                                .child(muted("Disconnected · Registered for iPhone")),
                        )
                        .child(
                            Button::new(("registered-connect", i))
                                .small()
                                .label("Connect")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.manage(root.clone(), Action::Connect, window, cx)
                                })),
                        )
                        .child(
                            Button::new(("registered-remove", i))
                                .small()
                                .ghost()
                                .label("Unregister")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.manage(
                                        remove.clone(),
                                        Action::Registration(false),
                                        window,
                                        cx,
                                    )
                                })),
                        ),
                );
            }
        }
        let roots = self
            .give
            .read_with(cx, |give, _| give.connection_roots())
            .unwrap_or_default();
        let mut recent = div().flex().flex_col().gap_1();
        let mut available = 0;
        for (i, root) in roots
            .into_iter()
            .filter(|r| {
                !m.projects
                    .iter()
                    .chain(m.registered.iter().flatten())
                    .any(|p| p.root == *r)
            })
            .enumerate()
        {
            available += 1;
            if !m.show_recent {
                continue;
            }
            recent = recent.child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(root.display().to_string()),
                    )
                    .child(
                        Button::new(("connect-recent", i))
                            .small()
                            .label("Connect")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(root.clone(), Action::Connect, window, cx)
                            })),
                    ),
            );
        }
        if available > 0
            && m.projects_error.is_none()
            && (!m.projects.is_empty() || !m.reading_projects)
        {
            page = page
                .child(
                    Button::new("recent-projects")
                        .small()
                        .ghost()
                        .label(format!(
                            "{} recent folders  {}",
                            available,
                            if m.show_recent { "▴" } else { "▾" }
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.manager.show_recent = !this.manager.show_recent;
                            cx.notify();
                        })),
                )
                .child(recent);
        }
        let mut limits = div().flex().gap_1().items_center().child(
            div()
                .flex_1()
                .child(muted("Agent limit across VPS projects")),
        );
        for (n, label) in [(1, "One per agent"), (0, "Unlimited")] {
            limits = limits.child(
                Button::new(("limit", n as usize))
                    .small()
                    .label(label)
                    .disabled(busy)
                    .when(m.limit == Some(n), |b| b.primary())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.manage(this.rcli.project.clone(), Action::Limit(n), window, cx)
                    })),
            );
        }
        page.child(limits)
    }
}

enum Action {
    Service(bool),
    Registration(bool),
    Connect,
    Disconnect,
    Limit(u32),
    Start(Agent, Option<Session>, Option<String>),
    OpenTask(Agent, Option<Session>, String, String),
    Stop(Session),
}

#[cfg(test)]
mod tests {
    use super::{Agent, Manager, Session};

    #[test]
    fn periodic_reads_keep_actions_available_after_first_snapshot() {
        let mut manager = Manager {
            reading_projects: true,
            reading_agents: Some(std::time::Instant::now()),
            ..Default::default()
        };
        assert!(!manager.ready());
        manager.updated = manager.reading_agents;
        assert!(manager.ready());
        manager.error = Some("offline".into());
        assert!(!manager.ready());
    }

    #[test]
    fn running_agent_only_occupies_its_own_slot() {
        let mut manager = Manager::default();
        for (project, agent) in [
            ("subscriptions", "codex"),
            ("subscriptions", "claude"),
            ("benefits", "codex"),
        ] {
            manager.sessions.push(Session {
                project: project.into(),
                agent_id: agent.into(),
                ..Default::default()
            });
        }
        assert!(manager.previous("subscriptions", Agent::OpenCode).is_none());
        assert!(manager.previous("benefits", Agent::Claude).is_none());
        assert_eq!(
            manager
                .previous("subscriptions", Agent::Claude)
                .unwrap()
                .agent_id,
            "claude"
        );
        manager.limit = Some(1);
        assert!(manager.previous("third", Agent::OpenCode).is_none());
        assert!(manager.previous("third", Agent::Codex).is_none());
        assert_eq!(
            manager.previous("third", Agent::Claude).unwrap().project,
            "subscriptions"
        );
        manager.limit = Some(0);
        manager.sessions.truncate(1);
        assert!(manager.previous("subscriptions", Agent::Claude).is_none());
        manager.limit = Some(1);
        assert!(manager.previous("benefits", Agent::Claude).is_none());
        assert_eq!(
            manager.previous("benefits", Agent::Codex).unwrap().project,
            "subscriptions"
        );
    }
}

struct QueueView {
    prompt: Entity<InputState>,
    delay: Entity<InputState>,
    project: Option<PathBuf>,
    rows: Vec<rcli::QueueItem>,
    pending: bool,
    error: Option<String>,
    expanded: Option<i64>,
    composing: bool,
}

enum QueueAction {
    Refresh,
    Submit(&'static str),
    Cancel(i64),
    Show(i64),
}

impl RcliView {
    fn queue_action(&mut self, action: QueueAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.manager.queue.as_mut() else {
            return;
        };
        if q.pending {
            return;
        }
        if let QueueAction::Show(id) = action
            && q.expanded == Some(id)
        {
            q.expanded = None;
            cx.notify();
            return;
        }
        let mut r = self.rcli.clone();
        let mut input = None;
        let delay = q.delay.read(cx).value().trim().to_string();
        let mut id = String::new();
        let args = match action {
            QueueAction::Refresh => vec!["tasks", "list", "--all"],
            QueueAction::Submit(agent) => {
                let Some(project) = &q.project else { return };
                r.project = project.clone();
                let prompt = q.prompt.read(cx).value().trim().to_string();
                if prompt.is_empty() || prompt.len() > 32768 {
                    q.error = Some("Enter a task up to 32 KiB.".into());
                    cx.notify();
                    return;
                }
                input = Some(prompt.into_bytes());
                vec![
                    "tasks",
                    "add",
                    "--agent",
                    agent,
                    "--after",
                    if delay.is_empty() { "0" } else { &delay },
                ]
            }
            QueueAction::Cancel(n) | QueueAction::Show(n) => {
                id.push_str(&n.to_string());
                vec![
                    "tasks",
                    if matches!(action, QueueAction::Cancel(_)) {
                        "cancel"
                    } else {
                        "show"
                    },
                    &id,
                ]
            }
        };
        let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
        q.pending = true;
        q.error = None;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move {
                    r.queue_request(&args.iter().map(String::as_str).collect::<Vec<_>>(), input)
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                let Some(q) = this.manager.queue.as_mut() else {
                    return;
                };
                q.pending = false;
                match reply {
                    Err(e) => q.error = Some(format!("{e:#}")),
                    Ok(rows) => match action {
                        QueueAction::Refresh => {
                            q.rows = rows;
                            q.expanded = None;
                        }
                        _ => {
                            if let Some(row) = rows.into_iter().next() {
                                if matches!(action, QueueAction::Submit(_)) {
                                    q.composing = false;
                                    q.prompt
                                        .update(cx, |state, cx| state.set_value("", window, cx));
                                }
                                q.expanded = Some(row.id);
                                if let Some(old) = q.rows.iter_mut().find(|item| item.id == row.id)
                                {
                                    *old = row
                                } else {
                                    q.rows.insert(0, row)
                                }
                            }
                        }
                    },
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn task_panel(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = div().flex().flex_col().gap_2().child(
            Button::new("queue-toggle")
                .small()
                .label(if self.manager.queue.is_none() {
                    "Tasks ▾"
                } else {
                    "Hide tasks ▴"
                })
                .disabled(self.manager.queue.as_ref().is_some_and(|q| q.pending))
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.manager.queue.take().is_none() {
                        this.manager.queue = Some(QueueView {
                            prompt: cx.new(|cx| {
                                InputState::new(window, cx).placeholder("Describe a one-shot task")
                            }),
                            delay: cx.new(|cx| {
                                InputState::new(window, cx)
                                    .placeholder("Delay e.g. 15m or 2h · blank starts now")
                            }),
                            project: None,
                            rows: vec![],
                            pending: false,
                            error: None,
                            expanded: None,
                            composing: false,
                        });
                        this.queue_action(QueueAction::Refresh, window, cx);
                    }
                    cx.notify();
                })),
        );
        let Some(q) = &self.manager.queue else {
            return panel;
        };
        let p = &theme::current().colors;
        let active = q
            .rows
            .iter()
            .filter(|r| matches!(r.state.as_str(), "queued" | "running"))
            .count();
        let mut tools = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!(
                        "Tasks  ·  {active} active  ·  {} closed",
                        q.rows.len() - active
                    )),
            )
            .child(
                Button::new("compose-task")
                    .small()
                    .label(if q.composing {
                        "Hide form"
                    } else {
                        "+ New task"
                    })
                    .disabled(q.pending)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(q) = this.manager.queue.as_mut() {
                            q.composing = !q.composing;
                        }
                        cx.notify();
                    })),
            );
        tools = tools.child(
            Button::new("task-refresh")
                .small()
                .ghost()
                .label(if q.pending { "Loading…" } else { "Refresh" })
                .disabled(q.pending)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.queue_action(QueueAction::Refresh, window, cx)
                })),
        );
        panel = panel.child(tools);
        if q.composing {
            panel = panel.child(muted(
                "Select a registered project. Tasks wait for the Mac and a free project.",
            ));
            for (i, p) in self.manager.registered.iter().flatten().enumerate() {
                let root = p.root.clone();
                panel = panel.child(
                    Button::new(("task-folder", i))
                        .small()
                        .label(format!(
                            "{} {}",
                            if q.project.as_ref() == Some(&root) {
                                "✓"
                            } else {
                                "○"
                            },
                            p.name
                        ))
                        .disabled(q.pending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(q) = this.manager.queue.as_mut() {
                                q.project = Some(root.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            if q.project.is_some() {
                panel = panel
                    .child(Input::new(&q.prompt).disabled(q.pending))
                    .child(Input::new(&q.delay).disabled(q.pending));
                let mut buttons = div().flex().gap_2();
                for agent in ["codex", "claude"] {
                    buttons = buttons.child(
                        Button::new(agent)
                            .small()
                            .label(format!("Queue · {agent}"))
                            .disabled(q.pending)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.queue_action(QueueAction::Submit(agent), window, cx)
                            })),
                    );
                }
                panel = panel.child(buttons);
            }
        }
        if q.rows.is_empty() && !q.pending && q.error.is_none() {
            panel = panel.child(muted("No tasks yet. Choose + New task to schedule a run."));
        }
        if let Some(error) = &q.error {
            panel = panel.child(failure(error))
        }
        for (i, row) in q.rows.iter().enumerate() {
            let id = row.id;
            let due = chrono::DateTime::from_timestamp(row.due, 0)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%d %b %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            let expanded = q.expanded == Some(id);
            let project = self
                .manager
                .projects
                .iter()
                .chain(self.manager.registered.iter().flatten())
                .find(|p| p.id == row.project);
            let name = project.map(|v| v.name.as_str()).unwrap_or(&row.project);
            let (status, color) = match row.state.as_str() {
                "queued" if row.due > rcli::now() => ("Scheduled", p.muted),
                "queued" => ("Waiting", p.accent),
                "running" => ("Running", p.accent),
                "completed" => ("Reply ready", p.green),
                "failed" => ("Failed", p.red),
                "interrupted" => ("Interrupted", p.red),
                "cancelled" => ("Cancelled", p.muted),
                other => (other, p.muted),
            };
            let preview = row.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut line = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if expanded { p.accent } else { p.border }))
                .bg(rgb(p.panel))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(badge(status.into(), color))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("#{id}  {name}")),
                        )
                        .child(muted(format!("{} · Scheduled {due}", row.agent))),
                )
                .child(if expanded {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(muted("Task"))
                        .child(row.prompt.clone())
                } else {
                    div().truncate().child(preview)
                });
            let mut buttons = div().flex().flex_wrap().gap_2().child(
                Button::new(("task-detail", i))
                    .small()
                    .label(if expanded {
                        "Collapse"
                    } else if row.state == "completed" {
                        "View reply"
                    } else {
                        "View task"
                    })
                    .disabled(q.pending)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.queue_action(QueueAction::Show(id), window, cx)
                    })),
            );
            if !row.conversation.is_empty()
                && let Some(agent) = Agent::parse(&row.agent)
                && let Some(project) = project
            {
                let root = project.root.clone();
                let project_id = project.id.clone();
                let conversation = row.conversation.clone();
                let old = self.manager.previous(&project_id, agent).cloned();
                let current = old
                    .as_ref()
                    .filter(|s| {
                        s.project == project_id
                            && s.conversation
                                .as_ref()
                                .is_some_and(|c| c.id == conversation)
                    })
                    .map(|s| s.name.clone());
                buttons = buttons.child(
                    Button::new(("task-session", i))
                        .small()
                        .primary()
                        .label("Open session")
                        .disabled(
                            q.pending || self.manager.operation.is_some() || !self.manager.ready(),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(name) = current.clone() {
                                this.in_window(window, cx, |give, window, cx| {
                                    give.open_connected_agent(root.clone(), name, window, cx)
                                });
                            } else {
                                this.manage(
                                    root.clone(),
                                    Action::OpenTask(
                                        agent,
                                        old.clone(),
                                        project_id.clone(),
                                        conversation.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            }
                        })),
                );
            }
            if row.state == "queued" {
                buttons = buttons.child(
                    Button::new(("cancel-task", i))
                        .small()
                        .label("Cancel task")
                        .disabled(q.pending)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.queue_action(QueueAction::Cancel(id), window, cx)
                        })),
                );
            }
            line = line.child(buttons);
            if expanded {
                let (label, empty) = match row.state.as_str() {
                    "queued" => (
                        "Waiting for start",
                        "The task needs a free project and an online Mac.",
                    ),
                    "running" => ("In progress", "Refresh to check for a reply."),
                    "cancelled" => ("Cancelled", "This task did not run."),
                    "completed" => ("Agent reply", "No reply recorded."),
                    _ => ("Run details", "No details recorded."),
                };
                line = line.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .pt_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(if row.result.is_empty() {
                            empty.to_owned()
                        } else {
                            row.result.clone()
                        }),
                );
            }
            panel = panel.child(line);
        }
        panel
    }
}
