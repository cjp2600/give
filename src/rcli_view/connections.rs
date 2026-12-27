//! Manage background connections without changing the active repository.
use super::*;
use give::rcli::{ConnectedProject, Session};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Manager {
    projects: Vec<ConnectedProject>,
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
            let task = cx.background_executor().spawn(async move { r.projects() });
            cx.spawn(async move |view, cx| {
                let result = task.await;
                let _ = view.update(cx, |this, cx| {
                    let m = &mut this.manager;
                    if epoch != m.epoch {
                        return;
                    }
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
            Action::Disconnect => Some(format!(
                "Disconnect {}? Sync and iPhone access will end. If open here, the project will close.",
                root.display()
            )),
            Action::Stop(s) => Some(format!(
                "Stop {} in {}? Work in progress will be interrupted. Sync stays on.",
                s.agent_label(),
                s.folder()
            )),
            Action::Start(agent, Some(s), Some(_)) => Some(format!(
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
            Action::Connect => "Connecting folder".into(),
            Action::Disconnect => "Disconnecting project".into(),
            Action::Stop(s) => format!("Stopping {}", s.agent_label()),
            Action::Start(agent, _, Some(_)) => format!("Resuming {}", agent.label()),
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
                Action::Stop(s) | Action::Start(_, Some(s), _) => Some(s.name.clone()),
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
                        Action::Connect => r.ensure_connected().map(|_| "Project connected"),
                        Action::Disconnect => r.disconnect().map(|_| "Project disconnected"),
                        Action::Stop(s) => r.stop_run(&s).map(|_| "Agent stopped · sync stays on"),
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
                let hint = if !m.ready() {
                    "Agent status required to disconnect"
                } else if !idle {
                    "Stop running agents before disconnecting"
                } else {
                    "Disconnect ends sync and iPhone access"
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
        let roots = self
            .give
            .read_with(cx, |give, _| give.connection_roots())
            .unwrap_or_default();
        let mut recent = div().flex().flex_col().gap_1();
        let mut available = 0;
        for (i, root) in roots
            .into_iter()
            .filter(|r| !m.projects.iter().any(|p| p.root == *r))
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
    Connect,
    Disconnect,
    Limit(u32),
    Start(Agent, Option<Session>, Option<String>),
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
