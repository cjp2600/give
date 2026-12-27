//! The rcli panel: project status, conversations, the journal, the VPS, OpenCode
//! providers and cleanup.
//! Reads run as `rcli --json` in the background; agent and terminal actions go
//! through the project window, which owns the terminal.
use crate::{
    rcli_pulse::{self, Busy, waiting},
    ui::Give,
};
use give::{
    rcli::{
        self, Agent, CleanReport, Conversation, OpencodeModel, OpencodeReport, OpencodeSpec,
        PluginChange, PluginReport, Rcli, Status, Upgrade,
    },
    theme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Connections,
    Overview,
    Conversations,
    Logs,
    Server,
    OpenCode,
    Plugins,
    Cleanup,
}

enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}
impl<T> Load<T> {
    fn loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

type LogEvent = serde_json::Map<String, serde_json::Value>;

mod connections;

pub struct RcliView {
    manager: connections::Manager,
    give: WeakEntity<Give>,
    rcli: Rcli,
    section: Section,
    status: Load<Status>,
    conversations: Load<Vec<Conversation>>,
    agent_filter: Option<Agent>,
    logs: Load<Vec<LogEvent>>,
    doctor: Load<Vec<(String, String)>>,
    upgrade: Load<Vec<Upgrade>>,
    config: Load<String>,
    older_than: &'static str,
    clean: Load<CleanReport>,
    plugins: Load<PluginReport>,
    project_plugins: bool,
    opencode: Load<OpencodeReport>,
    opencode_models: Load<Vec<String>>,
    /// A provider change in flight; the list stays visible meanwhile.
    opencode_busy: bool,
    provider_form: ProviderForm,
    message: Option<(String, bool)>,
}

/// Inputs of the OpenCode provider form.
struct ProviderForm {
    id: Entity<InputState>,
    key: Entity<InputState>,
    base_url: Entity<InputState>,
    models: Entity<InputState>,
}
impl ProviderForm {
    fn new(window: &mut Window, cx: &mut App) -> Self {
        let input = |placeholder: &'static str, masked: bool, window: &mut Window, cx: &mut App| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
            })
        };
        Self {
            id: input(
                "openrouter, anthropic, deepseek… or your own id",
                false,
                window,
                cx,
            ),
            key: input("API key", true, window, cx),
            base_url: input(
                "https://… (only for a custom OpenAI-compatible API)",
                false,
                window,
                cx,
            ),
            models: input(
                "model ids, comma separated (custom API only)",
                false,
                window,
                cx,
            ),
        }
    }

    fn spec(&self, cx: &App) -> OpencodeSpec {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        OpencodeSpec {
            id: value(&self.id).to_lowercase(),
            key: value(&self.key),
            base_url: value(&self.base_url),
            models: value(&self.models)
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(|id| OpencodeModel {
                    id: id.to_owned(),
                    name: String::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn clear(&self, window: &mut Window, cx: &mut App) {
        for input in [&self.id, &self.key, &self.base_url, &self.models] {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }
}

pub fn open(
    give: WeakEntity<Give>,
    rcli: Rcli,
    section: Section,
    window: &mut Window,
    cx: &mut App,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    let provider_form = ProviderForm::new(window, cx);
    let view = cx.new(|cx: &mut Context<RcliView>| {
        let view = RcliView {
            manager: Default::default(),
            give,
            rcli,
            section,
            status: Load::Idle,
            conversations: Load::Idle,
            agent_filter: None,
            logs: Load::Idle,
            doctor: Load::Idle,
            upgrade: Load::Idle,
            config: Load::Idle,
            older_than: "24h",
            clean: Load::Idle,
            plugins: Load::Idle,
            project_plugins: true,
            opencode: Load::Idle,
            opencode_models: Load::Idle,
            opencode_busy: false,
            provider_form,
            message: None,
        };
        if let Some(give) = view.give.upgrade() {
            cx.observe(&give, |_, _, cx| cx.notify()).detach();
        }
        // Give may still be borrowed by the handler opening the dialog.
        cx.defer_in(window, move |view, _, cx| view.show(section, cx));
        // The VPS decides the states of sessions: read the list again while in view.
        cx.spawn(async move |view, cx| {
            let mut ticks = 0u64;
            loop {
                ticks += 1;
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let alive = view.update(cx, |this: &mut RcliView, cx| {
                    if this.section == Section::Connections {
                        if ticks.is_multiple_of(15) {
                            this.refresh_connections(cx);
                        }
                        cx.notify();
                    }
                    if ticks.is_multiple_of(15) && this.section == Section::Conversations {
                        this.reload_conversations(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(div().px_5().py_4().child("rcli"))
            .width(px(880.))
            .margin_top(px(24.))
            .p_0()
            .gap_0()
            .child(view.clone())
    });
}

/// Loads `run` in the background into the field `slot` picks.
fn load<T: Send + 'static>(
    this: &mut RcliView,
    cx: &mut Context<RcliView>,
    slot: fn(&mut RcliView) -> &mut Load<T>,
    run: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) {
    *slot(this) = Load::Loading;
    let task = cx.background_executor().spawn(async move { run() });
    cx.spawn(async move |view, cx| {
        let result = task.await;
        let _ = view.update(cx, |this, cx| {
            *slot(this) = match result {
                Ok(value) => Load::Ready(value),
                Err(error) => Load::Failed(format!("{error:#}")),
            };
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

impl RcliView {
    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        match section {
            Section::Connections => self.refresh_connections(cx),
            Section::Overview if matches!(self.status, Load::Idle) => self.load_status(cx),
            Section::Conversations if matches!(self.conversations, Load::Idle) => {
                self.load_conversations(cx)
            }
            Section::Logs if matches!(self.logs, Load::Idle) => self.load_logs(cx),
            Section::Server if matches!(self.config, Load::Idle) => self.load_config(cx),
            Section::Plugins => self.load_plugins(None, cx),
            Section::OpenCode if matches!(self.opencode, Load::Idle) => self.load_opencode(cx),
            _ => {}
        }
        cx.notify();
    }

    fn load_status(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        load(self, cx, |this| &mut this.status, move || rcli.status());
    }
    fn load_conversations(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        load(
            self,
            cx,
            |this| &mut this.conversations,
            move || rcli.conversations(),
        );
    }
    fn load_logs(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        load(
            self,
            cx,
            |this| &mut this.logs,
            move || {
                let mut logs = rcli.logs(200)?;
                logs.reverse();
                Ok(logs)
            },
        );
    }
    /// Reads the conversations again, keeping the shown list until the answer arrives.
    fn reload_conversations(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.conversations, Load::Ready(_)) {
            if !self.conversations.loading() {
                self.load_conversations(cx);
            }
            return;
        }
        let rcli = self.rcli.clone().quiet();
        let task = cx
            .background_executor()
            .spawn(async move { rcli.conversations() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                // A failed quiet read keeps the last list; Refresh reports errors.
                if let (Ok(list), Load::Ready(_)) = (result, &this.conversations) {
                    this.conversations = Load::Ready(list);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn load_config(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        load(
            self,
            cx,
            |this| &mut this.config,
            move || Ok(serde_json::to_string_pretty(&rcli.config()?)?),
        );
    }
    fn load_clean(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        let older_than = self.older_than;
        load(
            self,
            cx,
            |this| &mut this.clean,
            move || rcli.clean(older_than, true),
        );
    }

    fn load_plugins(&mut self, change: Option<PluginChange>, cx: &mut Context<Self>) {
        if self.plugins.loading() {
            return;
        }
        let rcli = self.rcli.clone();
        let project = self.project_plugins;
        load(
            self,
            cx,
            |this| &mut this.plugins,
            move || rcli.plugins(project, change),
        );
    }

    fn plugins(&self, cx: &mut Context<Self>) -> Div {
        let project = self.project_plugins;
        let busy = self.plugins.loading();
        let colors = theme::current();
        let p = &colors.colors;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(heading(
                "Plugins",
                "Changes apply to new agent processes. Existing sessions keep their settings.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(
                        [(true, "This project"), (false, "Global")]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (scope, label))| {
                                Button::new(("plugin-scope", i))
                                    .small()
                                    .label(label)
                                    .when(scope == project, |b| b.primary())
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.project_plugins = scope;
                                        this.load_plugins(None, cx);
                                    }))
                            }),
                    )
                    .child(
                        Button::new("plugins-refresh")
                            .small()
                            .ghost()
                            .label("Refresh")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.load_plugins(None, cx))),
                    ),
            );
        let report = match &self.plugins {
            Load::Idle | Load::Loading => return body.child(waiting("Reading plugin settings…")),
            Load::Failed(error) => return body.child(failure(error)),
            Load::Ready(report) => report,
        };
        if !project && !report.marketplaces.is_empty() {
            let mut markets = section_box("Marketplaces");
            for (i, market) in report.marketplaces.iter().enumerate() {
                let change = PluginChange::Marketplace(market.name.clone(), !market.enabled);
                markets = markets.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(market.name.clone()))
                        .child(
                            Button::new(("market-toggle", i))
                                .small()
                                .label(if market.enabled { "Disable" } else { "Enable" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_plugins(Some(change.clone()), cx)
                                })),
                        ),
                );
            }
            body = body.child(markets);
        }
        if report.plugins.is_empty() {
            return body.child(muted("No managed plugins installed. Run rcli plugin install NAME@MARKETPLACE in the terminal."));
        }
        for (i, plugin) in report.plugins.iter().enumerate() {
            let active = report
                .marketplaces
                .iter()
                .any(|m| m.name == plugin.marketplace && m.enabled);
            let row = div()
                .flex()
                .flex_col()
                .gap_2()
                .py_2()
                .border_t_1()
                .border_color(rgb(p.border))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(plugin.id.clone()),
                );
            if !active {
                body =
                    body.child(row.child(muted("Marketplace disabled. Enable it under Global.")));
                continue;
            }
            let mut controls = div().flex().items_center().gap_2();
            for (j, agent) in [Agent::Claude, Agent::Codex].into_iter().enumerate() {
                let on = plugin.enabled.get(&agent).copied().unwrap_or(false);
                let change = PluginChange::Toggle(plugin.id.clone(), agent, !on);
                let inherited = project && !plugin.overrides.contains_key(&agent);
                controls = controls.child(
                    Button::new(("plugin-toggle", 2 * i + j))
                        .small()
                        .label(format!(
                            "{} · {}",
                            agent.label(),
                            if on { "On" } else { "Off" }
                        ))
                        .when(on, |b| b.primary())
                        .tooltip(if inherited {
                            "Using global setting"
                        } else if on {
                            "Disable"
                        } else {
                            "Enable"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_plugins(Some(change.clone()), cx)
                        })),
                );
            }
            if project && !plugin.overrides.is_empty() {
                let change = PluginChange::Inherit(plugin.id.clone());
                controls = controls.child(
                    Button::new(("plugin-reset", i))
                        .small()
                        .ghost()
                        .label("Use global settings")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.load_plugins(Some(change.clone()), cx)
                        })),
                );
            }
            body = body.child(row.child(controls));
        }
        body
    }

    fn load_opencode(&mut self, cx: &mut Context<Self>) {
        let rcli = self.rcli.clone();
        load(
            self,
            cx,
            |this| &mut this.opencode,
            move || rcli.opencode_providers(),
        );
    }

    /// Runs a provider change; its result is the new provider list.
    fn opencode_change(
        &mut self,
        label: &str,
        run: impl FnOnce(Rcli) -> anyhow::Result<OpencodeReport> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.opencode_busy {
            return;
        }
        self.opencode_busy = true;
        self.say(label, false, cx);
        let rcli = self.rcli.clone();
        let task = cx.background_executor().spawn(async move { run(rcli) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.opencode_busy = false;
                match result {
                    Ok(report) => {
                        this.opencode = Load::Ready(report);
                        this.say("OpenCode providers saved on the VPS", false, cx);
                        done(this, window, cx);
                    }
                    Err(error) => this.say(format!("{error:#}"), true, cx),
                }
            });
        })
        .detach();
    }

    fn save_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spec = self.provider_form.spec(cx);
        if spec.id.is_empty() {
            return self.say("Enter a provider id", true, cx);
        }
        if spec.key.is_empty() && spec.base_url.is_empty() {
            return self.say("Enter an API key, a base URL, or both", true, cx);
        }
        let label = format!("Saving {}…", spec.id);
        self.opencode_change(
            &label,
            move |rcli| rcli.opencode_add(&spec),
            |this, window, cx| {
                this.provider_form.clear(window, cx);
                this.opencode_models = Load::Idle;
            },
            window,
            cx,
        );
    }

    fn confirm_remove_provider(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove the OpenCode provider {id}?"),
            Some("Its API key and custom definition are deleted on the VPS. A default model of this provider is cleared."),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update_in(cx, |this, window, cx| {
                    let label = format!("Removing {id}…");
                    this.opencode_change(
                        &label,
                        move |rcli| rcli.opencode_remove(&id),
                        |this, _, _| this.opencode_models = Load::Idle,
                        window,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn say(&mut self, message: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.message = Some((message.into(), error));
        cx.notify();
    }

    /// What rcli is awaited for, here or in the project window behind the panel.
    fn busy(&self, cx: &App) -> Option<Busy> {
        match self.give.upgrade() {
            Some(give) => give.read(cx).rcli_busy(),
            None => rcli::activity::current().map(Busy::from),
        }
        .filter(|busy| !busy.quiet)
    }

    /// Hands an action to the project window and closes the panel.
    fn in_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Give, &mut Window, &mut Context<Give>),
    ) {
        window.close_dialog(cx);
        let _ = self.give.update(cx, |give, cx| action(give, window, cx));
    }

    /// A non-interactive command that refreshes status when it finishes.
    fn command<T: Send + 'static>(
        &mut self,
        label: &str,
        run: impl FnOnce(Rcli) -> anyhow::Result<T> + Send + 'static,
        report: impl FnOnce(T) -> String + 'static,
        cx: &mut Context<Self>,
    ) {
        self.say(label, false, cx);
        let rcli = self.rcli.clone();
        let task = cx.background_executor().spawn(async move { run(rcli) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(value) => this.say(report(value), false, cx),
                    Err(error) => this.say(format!("{error:#}"), true, cx),
                }
                this.load_status(cx);
                if !matches!(this.conversations, Load::Idle) {
                    this.reload_conversations(cx);
                }
                let _ = this.give.update(cx, |give, cx| {
                    give.rcli_poll(cx);
                    give.rcli_resume_refresh(cx);
                });
            });
        })
        .detach();
    }

    fn overview(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let running = self
            .give
            .read_with(cx, |give, cx| {
                (
                    give.rcli_running(cx),
                    give.rcli_operation().map(str::to_owned),
                )
            })
            .unwrap_or((crate::ui::Running::None, None));
        let (running, operation) = running;
        let busy = operation.is_some();
        let connected = self
            .give
            .read_with(cx, |give, _| give.connected_project().is_some())
            .unwrap_or(false);
        let remotes = match &self.status {
            Load::Ready(status) if connected => status
                .sessions
                .iter()
                .filter(|s| !s.stopped())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mut agents = div().flex().flex_wrap().gap_2().child(
            Button::new("manage-connections")
                .small()
                .label("Connections…")
                .on_click(cx.listener(|this, _, _, cx| this.show(Section::Connections, cx))),
        );
        for (index, session) in remotes.iter().enumerate() {
            let name = session.name.clone();
            agents = agents.child(
                Button::new(("open-connected", index))
                    .small()
                    .label(format!("Open {}", session.agent_label()))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let name = name.clone();
                        this.in_window(window, cx, move |give, window, cx| {
                            give.rcli_attach(name, window, cx)
                        })
                    })),
            );
        }
        match running.agent() {
            None if running == crate::ui::Running::None => {
                for agent in Agent::ALL {
                    agents = agents.child(
                        Button::new(("rcli-start", agent as usize))
                            .small()
                            .primary()
                            .label(format!("Start {}", agent.label()))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.in_window(window, cx, |give, window, cx| {
                                    give.rcli_start(agent, window, cx)
                                })
                            })),
                    );
                }
            }
            current => {
                for agent in Agent::ALL.into_iter().filter(|a| Some(*a) != current) {
                    agents = agents.child(
                        Button::new(("rcli-switch", agent as usize))
                            .small()
                            .primary()
                            .label(format!("Start {}", agent.label()))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.in_window(window, cx, |give, window, cx| {
                                    give.rcli_start(agent, window, cx)
                                })
                            })),
                    );
                }
                if matches!(running, crate::ui::Running::Elsewhere(_)) {
                    agents = agents.child(
                        Button::new("rcli-takeover")
                            .small()
                            .label("Take over here")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.in_window(window, cx, Give::rcli_takeover)
                            })),
                    );
                }
                agents = agents.child(
                    Button::new("rcli-stop")
                        .small()
                        .danger()
                        .label("Stop agent")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.in_window(window, cx, Give::rcli_stop)
                        })),
                );
            }
        }
        let summary = match running {
            crate::ui::Running::None if connected && !remotes.is_empty() => {
                "Project connected · agent running on VPS".to_owned()
            }
            crate::ui::Running::None if connected => {
                "Connected to Mac · no agent running".to_owned()
            }
            crate::ui::Running::None => "No agent is running for this project.".to_owned(),
            crate::ui::Running::Here(agent) => format!(
                "{} is running in this window's terminal.",
                agent.map_or("An agent", Agent::label)
            ),
            crate::ui::Running::Elsewhere(agent) => format!(
                "{} is running in another rcli client.",
                agent.map_or("An agent", Agent::label)
            ),
        };
        let status = match &self.status {
            Load::Idle | Load::Loading => waiting("Reading status from the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(status) => {
                let mut table = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(kv("Local", status.local.clone()))
                    .child(kv("VPS", status.remote.clone()))
                    .child(kv(
                        "Client",
                        if status.client_active {
                            "connected and syncing"
                        } else {
                            "not running"
                        },
                    ))
                    .child(kv(
                        "Pending",
                        format!(
                            "{} to upload · {} to download",
                            status.upload_pending, status.download_pending
                        ),
                    ))
                    .child(kv(
                        "Sessions",
                        if status.sessions.is_empty() {
                            "none".to_owned()
                        } else {
                            status
                                .sessions
                                .iter()
                                .map(|session| {
                                    format!(
                                        "{}{}",
                                        session
                                            .agent()
                                            .map_or(session.name.as_str(), |a| a.label()),
                                        if session.attached { " (attached)" } else { "" }
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                    ));
                if !status.conflicts.is_empty() {
                    table = table.child(
                        div()
                            .mt_2()
                            .p_3()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(p.red))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(rgb(p.red))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!(
                                        "{} conflicting files — edited on both sides",
                                        status.conflicts.len()
                                    )),
                            )
                            .children(status.conflicts.iter().take(12).map(|path| {
                                div()
                                    .font_family(give::settings::font_family())
                                    .text_size(px(11.))
                                    .child(path.clone())
                            }))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        Button::new("prefer-local")
                                            .small()
                                            .label("Keep Mac versions")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.resolve("local", cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("prefer-remote")
                                            .small()
                                            .label("Keep VPS versions")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.resolve("remote", cx)
                                            })),
                                    ),
                            ),
                    );
                }
                table
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading(
                "Project",
                "Agent session and sync state of this project.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().child(operation.unwrap_or(summary)))
                    .child(agents),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("Sync"))
                            .child(
                                Button::new("status-refresh")
                                    .ghost()
                                    .xsmall()
                                    .label("Refresh")
                                    .disabled(self.status.loading())
                                    .on_click(cx.listener(|this, _, _, cx| this.load_status(cx))),
                            ),
                    )
                    .child(status),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("sync-now")
                            .small()
                            .label("Sync now")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.command(
                                    "Syncing…",
                                    |rcli| rcli.sync(None),
                                    |stats| {
                                        format!(
                                            "Synced: {} uploaded, {} downloaded",
                                            stats.uploaded, stats.downloaded
                                        )
                                    },
                                    cx,
                                )
                            })),
                    )
                    .child(
                        Button::new("vps-shell")
                            .small()
                            .label("Open VPS shell")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let line = this.rcli.shell_line();
                                this.in_window(window, cx, move |give, window, cx| {
                                    give.rcli_interactive(line, window, cx)
                                })
                            })),
                    )
                    .child(
                        Button::new("watch")
                            .small()
                            .label("Sync without agent")
                            .tooltip("rcli watch: live sync in the terminal, no agent")
                            .disabled(running != crate::ui::Running::None)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let line = this.rcli.watch_line();
                                this.in_window(window, cx, move |give, window, cx| {
                                    give.rcli_interactive(line, window, cx)
                                })
                            })),
                    )
                    .child(
                        Button::new("remove-workspace")
                            .small()
                            .danger()
                            .label("Remove VPS copy…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_remove(window, cx)),
                            ),
                    ),
            )
    }

    fn resolve(&mut self, side: &'static str, cx: &mut Context<Self>) {
        self.command(
            "Resolving conflicts…",
            move |rcli| rcli.sync(Some(side)),
            move |_| {
                format!(
                    "Conflicts resolved with the {} versions",
                    if side == "local" { "Mac" } else { "VPS" }
                )
            },
            cx,
        );
    }

    fn confirm_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Remove this project's VPS copy?",
            Some(
                "Deletes the VPS workspace, its backups and agent sessions. Files on this Mac stay. The next rcli start copies the project again.",
            ),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |this, cx| {
                    this.command(
                        "Removing the VPS copy…",
                        |rcli| rcli.remove(),
                        |_| "VPS copy removed".into(),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn confirm_stop_session(
        &mut self,
        conversation: Conversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Stop {}?", conversation.agent_label()),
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
                    let name = conversation.session.clone();
                    this.command(
                        "Stopping the session…",
                        move |rcli| rcli.stop_sessions(&[name]),
                        |_| "Session stopped".into(),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn conversations(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let filter = self.agent_filter;
        let here = self
            .give
            .read_with(cx, |give, cx| give.rcli_here_session(cx))
            .ok()
            .flatten();
        let list = match &self.conversations {
            Load::Idle | Load::Loading => waiting("Reading conversations from the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(list) => {
                let rows: Vec<_> = list
                    .iter()
                    .filter(|c| filter.is_none_or(|agent| agent.id() == c.agent))
                    .take(100)
                    .cloned()
                    .collect();
                if rows.is_empty() {
                    muted("No saved conversations.")
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .children(rows.into_iter().enumerate().map(|(i, conversation)| {
                            let agent = Agent::parse(&conversation.agent);
                            let id = conversation.id.clone();
                            let session = conversation.session.clone();
                            let control = self.give.read_with(cx, |give, _| give.approval_control(&session)).ok().flatten();
                            let live = conversation.live();
                            let open_here = live && here.as_ref() == Some(&session);
                            let (background, stop) = (session.clone(), conversation.clone());
                            div()
                                .id(("conversation", i))
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_2()
                                .py_2()
                                .border_b_1()
                                .border_color(rgb(p.border))
                                .hover(|el| el.bg(rgb(p.surface)))
                                .child(badge(
                                    Agent::parse(&conversation.agent)
                                        .map_or(conversation.agent.as_str(), |a| a.label())
                                        .to_owned(),
                                    p.accent,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div().truncate().child(conversation.headline()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(rgb(p.muted))
                                                .child(format!(
                                                    "{} · {}{}",
                                                    short_time(&conversation.updated),
                                                    &conversation.id
                                                        [..conversation.id.len().min(8)],
                                                    if conversation.dangerous && !conversation.running() {
                                                        " · -y"
                                                    } else {
                                                        ""
                                                    }
                                                )),
                                        ),
                                )
                                .when_some(conversation.state_label(), |el, state| {
                                    el.child(badge(
                                        if open_here { "in this window" } else { state }.into(),
                                        if conversation.running() { p.green } else { p.muted },
                                    ))
                                })
                                .when_some(control, |el, control| el.child(control.button(("conversation-approvals", i))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.give.update(cx, |give, cx| control.toggle(give,cx));
                                    }))))
                                // A conversation open in a session is returned to, so
                                // its agent keeps running instead of restarting.
                                .when(!open_here, |el| el.child(
                                    Button::new(("resume", i))
                                        .small()
                                        .label(if live { "Return" } else { "Resume" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let (id, session) = (id.clone(), session.clone());
                                            this.in_window(window, cx, move |give, window, cx| {
                                                if session.is_empty() {
                                                    give.rcli_resume(id, agent, window, cx)
                                                } else {
                                                    give.rcli_attach(session, window, cx)
                                                }
                                            })
                                        })),
                                ))
                                .when(conversation.can_background(), |el| {
                                    el.child(
                                        Button::new(("session-background", i))
                                            .small()
                                            .label("To background")
                                            .tooltip("rcli detach: keeps working on the VPS without this Mac. Ctrl+B b does the same inside the session")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let name = background.clone();
                                                this.command(
                                                    "Leaving the session in the background…",
                                                    move |rcli| rcli.detach(&[name]),
                                                    |_| "Session works in the background".into(),
                                                    cx,
                                                )
                                            })),
                                    )
                                })
                                .when(live, |el| {
                                    el.child(
                                        Button::new(("session-stop", i))
                                            .small()
                                            .danger()
                                            .label(if conversation.running() { "Stop" } else { "Remove" })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if stop.running() {
                                                    this.confirm_stop_session(stop.clone(), window, cx)
                                                } else {
                                                    let name = stop.session.clone();
                                                    this.command(
                                                        "Removing the stopped session…",
                                                        move |rcli| rcli.stop_sessions(&[name]),
                                                        |_| "Session removed; its conversation stays in the list".into(),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    )
                                })
                        }))
                }
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(heading(
                "Resume",
                "This project's conversations, as rcli resume lists them. One with an agent on the VPS is returned to; in the background it works without this Mac.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(
                        [
                            (None, "All"),
                            (Some(Agent::Claude), "Claude"),
                            (Some(Agent::Codex), "Codex"),
                            (Some(Agent::Antigravity), "Antigravity"),
                        ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (agent, label))| {
                                Button::new(("agent-filter", i))
                                    .small()
                                    .label(label)
                                    .when(filter == agent, |b| b.primary())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.agent_filter = agent;
                                        cx.notify();
                                    }))
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("conversations-refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh")
                            .disabled(self.conversations.loading())
                            .on_click(cx.listener(|this, _, _, cx| this.load_conversations(cx))),
                    )
                    .child(
                        Button::new("stop-all")
                            .xsmall()
                            .danger()
                            .label("Stop all…")
                            .tooltip("Stops the agents of every project on the VPS")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_stop_all(window, cx)),
                            ),
                    ),
            )
            .child(list)
    }

    fn logs(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let list = match &self.logs {
            Load::Idle | Load::Loading => waiting("Reading the journal…"),
            Load::Failed(error) => failure(error),
            Load::Ready(events) if events.is_empty() => muted("The journal is empty."),
            Load::Ready(events) => {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(events.iter().map(|event| {
                        let field = |key: &str| event.get(key).map(rcli::plain).unwrap_or_default();
                        let level = field("level");
                        let details = event
                            .iter()
                            .filter(|(key, _)| !["time", "level", "msg"].contains(&key.as_str()))
                            .map(|(key, value)| format!("{key}={}", rcli::plain(value)))
                            .collect::<Vec<_>>()
                            .join("  ");
                        div()
                            .flex()
                            .gap_3()
                            .font_family(give::settings::font_family())
                            .text_size(px(11.))
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_shrink_0()
                                    .text_color(rgb(p.muted))
                                    .child(field("time")),
                            )
                            .child(
                                div()
                                    .w(px(44.))
                                    .flex_shrink_0()
                                    .text_color(rgb(match level.as_str() {
                                        "ERROR" => p.red,
                                        "WARN" => p.yellow,
                                        _ => p.muted,
                                    }))
                                    .child(level),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(field("msg"))
                                    .when(!details.is_empty(), |el| {
                                        el.child(div().text_color(rgb(p.muted)).child(details))
                                    }),
                            )
                    }))
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .child(heading(
                        "Journal",
                        "Sessions, transfers, conflicts and connection changes, newest first.",
                    ))
                    .child(
                        Button::new("logs-refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh")
                            .disabled(self.logs.loading())
                            .on_click(cx.listener(|this, _, _, cx| this.load_logs(cx))),
                    ),
            )
            .child(list)
    }

    fn server(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let doctor = match &self.doctor {
            Load::Idle => {
                muted("Checks SSH, rsync, tmux, curl, the browser and the agents on the VPS.")
            }
            Load::Loading => waiting("Checking the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(checks) => div().flex().flex_col().gap_2().children(
                checks
                    .iter()
                    .map(|(key, value)| kv_owned(key.clone(), value.clone())),
            ),
        };
        let upgrade = match &self.upgrade {
            Load::Idle => div(),
            Load::Loading => waiting("Updating agents on the VPS… this can take a few minutes."),
            Load::Failed(error) => failure(error),
            Load::Ready(results) => {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(results.iter().map(|result| {
                        kv_owned(
                            result.agent.clone(),
                            if !result.error.is_empty() {
                                format!("failed: {}", result.error)
                            } else if result.changed {
                                format!("{} → {}", result.before, result.after)
                            } else {
                                format!("{} (up to date)", result.after)
                            },
                        )
                    }))
            }
        };
        let upgrading = self.upgrade.loading();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading("VPS", "The server rcli runs agents on."))
            .child(
                section_box("Health").child(doctor).child(
                    div().child(
                        Button::new("doctor")
                            .small()
                            .label(if self.doctor.loading() {
                                "Checking…"
                            } else {
                                "Run checks"
                            })
                            .disabled(self.doctor.loading())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let rcli = this.rcli.clone();
                                load(this, cx, |this| &mut this.doctor, move || rcli.doctor());
                            })),
                    ),
                ),
            )
            .child(
                section_box("Agents").child(upgrade).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(upgrade_button(
                            "upgrade-all",
                            "Update all",
                            None,
                            upgrading,
                            cx,
                        ))
                        .child(upgrade_button(
                            "upgrade-claude",
                            "Update Claude",
                            Some(Agent::Claude),
                            upgrading,
                            cx,
                        ))
                        .child(upgrade_button(
                            "upgrade-codex",
                            "Update Codex",
                            Some(Agent::Codex),
                            upgrading,
                            cx,
                        ))
                        .child(upgrade_button(
                            "upgrade-agy",
                            "Install or update Antigravity",
                            Some(Agent::Antigravity),
                            upgrading,
                            cx,
                        ))
                        .child(upgrade_button(
                            "upgrade-opencode",
                            "Install or update OpenCode",
                            Some(Agent::OpenCode),
                            upgrading,
                            cx,
                        ))
                        .children(Agent::ALL.into_iter().map(|agent| {
                            Button::new(("login", agent as usize))
                                .small()
                                .label(format!("Sign in to {}…", agent.label()))
                                .tooltip(
                                    "Runs rcli login in a terminal; the browser opens from the VPS",
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let line = this.rcli.login_line(agent);
                                    this.in_window(window, cx, move |give, window, cx| {
                                        give.rcli_interactive(line, window, cx)
                                    })
                                }))
                        })),
                ),
            )
            .child(
                section_box("Configuration").child(match &self.config {
                    Load::Idle | Load::Loading => waiting("Reading configuration…"),
                    Load::Failed(error) => failure(error),
                    Load::Ready(text) => div()
                        .p_3()
                        .rounded(px(5.))
                        .bg(rgb(p.panel))
                        .font_family(give::settings::font_family())
                        .text_size(px(11.))
                        .child(text.clone()),
                }),
            )
    }

    fn opencode(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let busy = self.opencode_busy;
        let providers = match &self.opencode {
            Load::Idle | Load::Loading => waiting("Reading OpenCode providers from the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(report) if report.providers.is_empty() => muted(
                "No providers yet. Add an API key below, or sign in with rcli login opencode.",
            ),
            Load::Ready(report) => {
                div()
                    .flex()
                    .flex_col()
                    .children(report.providers.iter().enumerate().map(|(i, provider)| {
                        let id = provider.id.clone();
                        let enable = provider.disabled;
                        let split = provider.reasoning_split;
                        let can_split = provider.custom && !provider.models.is_empty();
                        let mut badges = div().flex().gap_1();
                        if !provider.auth.is_empty() {
                            badges = badges.child(badge(provider.auth.clone(), p.green));
                        }
                        if provider.custom {
                            badges = badges.child(badge("custom".into(), p.accent));
                        }
                        if split {
                            badges = badges.child(badge("reasoning split".into(), p.accent));
                        }
                        if provider.disabled {
                            badges = badges.child(badge("disabled".into(), p.muted));
                        }
                        let models = provider
                            .models
                            .iter()
                            .map(|model| model.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        let detail = [provider.key_hint.clone(), provider.base_url.clone(), models]
                            .into_iter()
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(p.border))
                            .text_color(rgb(if provider.disabled { p.muted } else { p.text }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(div().font_weight(FontWeight::SEMIBOLD).child(
                                                if provider.name.is_empty() {
                                                    provider.id.clone()
                                                } else {
                                                    format!("{} ({})", provider.name, provider.id)
                                                },
                                            ))
                                            .child(badges),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(rgb(p.muted))
                                            .font_family(give::settings::font_family())
                                            .truncate()
                                            .child(detail),
                                    ),
                            )
                            .when(can_split, |row| {
                                row.child(
                                    Button::new(("provider-split", i))
                                        .small()
                                        .ghost()
                                        .label(if split {
                                            "Split reasoning: On"
                                        } else {
                                            "Split reasoning: Off"
                                        })
                                        .tooltip("Sends reasoning_split with every model, so APIs such as MiniMax return <think> text apart from the answer")
                                        .disabled(busy)
                                        .on_click(cx.listener({
                                            let id = id.clone();
                                            move |this, _, window, cx| {
                                                let id = id.clone();
                                                let label = format!(
                                                    "Turning reasoning split {} for {id}…",
                                                    if split { "off" } else { "on" }
                                                );
                                                this.opencode_change(
                                                    &label,
                                                    move |rcli| {
                                                        rcli.opencode_reasoning_split(&id, !split)
                                                    },
                                                    |_, _, _| {},
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                            })
                            .child(
                                Button::new(("provider-toggle", i))
                                    .small()
                                    .ghost()
                                    .label(if enable { "Enable" } else { "Disable" })
                                    .disabled(busy)
                                    .on_click(cx.listener({
                                        let id = id.clone();
                                        move |this, _, window, cx| {
                                            let id = id.clone();
                                            let label = format!(
                                                "{} {id}…",
                                                if enable { "Enabling" } else { "Disabling" }
                                            );
                                            this.opencode_change(
                                                &label,
                                                move |rcli| rcli.opencode_enable(&id, enable),
                                                |_, _, _| {},
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("provider-remove", i))
                                    .small()
                                    .danger()
                                    .label("Remove…")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_remove_provider(id.clone(), window, cx)
                                    })),
                            )
                    }))
            }
        };
        let report = match &self.opencode {
            Load::Ready(report) => Some(report),
            _ => None,
        };
        let default_model = report
            .map(|report| report.model.clone())
            .filter(|model| !model.is_empty());
        let form = &self.provider_form;
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(90.))
                        .flex_shrink_0()
                        .text_color(rgb(p.muted))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
        };
        let models = match &self.opencode_models {
            Load::Idle => muted("Load the models OpenCode can use with these providers."),
            Load::Loading => waiting("Asking OpenCode on the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(list) if list.is_empty() => muted("OpenCode found no models."),
            Load::Ready(list) => {
                div()
                    .flex()
                    .flex_col()
                    .children(list.iter().take(300).enumerate().map(|(i, model)| {
                        let current = default_model.as_deref() == Some(model.as_str());
                        let model = model.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .py_0p5()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(give::settings::font_family())
                                    .text_size(px(11.))
                                    .child(model.clone()),
                            )
                            .child(if current {
                                badge("default".into(), p.green).into_any_element()
                            } else {
                                Button::new(("model-default", i))
                                    .xsmall()
                                    .ghost()
                                    .label("Make default")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let model = model.clone();
                                        let label = format!("Setting {model} as default…");
                                        this.opencode_change(
                                            &label,
                                            move |rcli| rcli.opencode_set_model(Some(&model)),
                                            |_, _, _| {},
                                            window,
                                            cx,
                                        );
                                    }))
                                    .into_any_element()
                            })
                    }))
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading(
                "OpenCode",
                "Providers and API keys OpenCode uses on the VPS. Keys are stored on the VPS only; give shows their last characters.",
            ))
            .when_some(
                report.filter(|report| !report.warning.is_empty()),
                |el, report| el.child(failure(&report.warning)),
            )
            .child(
                section_box("Providers").child(providers).child(
                    div().flex().gap_2().child(
                        Button::new("opencode-refresh")
                            .small()
                            .label("Refresh")
                            .disabled(busy || self.opencode.loading())
                            .on_click(cx.listener(|this, _, _, cx| this.load_opencode(cx))),
                    ),
                ),
            )
            .child(
                section_box("Add or update a provider")
                    .child(muted(
                        "A key alone signs in to a built-in provider. A base URL adds your own OpenAI-compatible API, such as Ollama, vLLM or LM Studio.",
                    ))
                    .child(field("Provider id", &form.id))
                    .child(field("API key", &form.key))
                    .child(field("Base URL", &form.base_url))
                    .child(field("Models", &form.models))
                    .child(
                        div().flex().gap_2().child(
                            Button::new("provider-save")
                                .small()
                                .primary()
                                .label(if busy { "Saving…" } else { "Save provider" })
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_provider(window, cx)
                                })),
                        ),
                    ),
            )
            .child(
                section_box("Default model")
                    .child(kv_owned(
                        "Default".into(),
                        default_model
                            .clone()
                            .unwrap_or_else(|| "chosen by OpenCode".into()),
                    ))
                    .child(models)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("opencode-models")
                                    .small()
                                    .label(if self.opencode_models.loading() {
                                        "Loading…"
                                    } else {
                                        "Load models"
                                    })
                                    .disabled(self.opencode_models.loading())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let rcli = this.rcli.clone();
                                        load(
                                            this,
                                            cx,
                                            |this| &mut this.opencode_models,
                                            move || rcli.opencode_models(),
                                        );
                                    })),
                            )
                            .when(default_model.is_some(), |el| {
                                el.child(
                                    Button::new("model-clear")
                                        .small()
                                        .ghost()
                                        .label("Clear default")
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.opencode_change(
                                                "Clearing the default model…",
                                                |rcli| rcli.opencode_set_model(None),
                                                |_, _, _| {},
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                section_box("On the VPS")
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(upgrade_button(
                                "opencode-install",
                                "Install or update OpenCode",
                                Some(Agent::OpenCode),
                                self.upgrade.loading(),
                                cx,
                            ))
                            .child(
                                Button::new("opencode-login")
                                    .small()
                                    .label("Sign in with an account…")
                                    .tooltip("Runs rcli login opencode in a terminal")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let line = this.rcli.login_line(Agent::OpenCode);
                                        this.in_window(window, cx, move |give, window, cx| {
                                            give.rcli_interactive(line, window, cx)
                                        })
                                    })),
                            ),
                    )
                    .when_some(report, |el, report| {
                        el.child(kv_owned("Config".into(), report.config_path.clone()))
                            .child(kv_owned("Keys".into(), report.auth_path.clone()))
                    }),
            )
    }

    fn confirm_stop_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Stop every project's rcli sessions?",
            Some("Agents of all projects stop on the VPS. Their conversations stay available to resume."),
            &["Stop All", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |this, cx| {
                    this.command(
                        "Stopping all sessions…",
                        |rcli| rcli.stop(true),
                        |stopped| format!("Stopped {} sessions", stopped.len()),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn cleanup(&self, cx: &mut Context<Self>) -> Div {
        let theme = theme::current();
        let p = &theme.colors;
        let plan = match &self.clean {
            Load::Idle => muted("Preview what would be removed before cleaning."),
            Load::Loading => waiting("Inspecting the VPS…"),
            Load::Failed(error) => failure(error),
            Load::Ready(report) => {
                let removing: Vec<_> = report.items.iter().filter(|item| item.remove).collect();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(kv_owned(
                        "Disk".into(),
                        format!(
                            "{} of {} used · rcli storage {}",
                            rcli::format_bytes(report.disk_used_bytes),
                            rcli::format_bytes(report.disk_total_bytes),
                            rcli::format_bytes(report.storage_bytes)
                        ),
                    ))
                    .when(report.failed.is_some(), |el| {
                        el.child(kv_owned(
                            "Freed".into(),
                            format!(
                                "{}{}",
                                rcli::format_bytes(report.freed_bytes),
                                match report.failed {
                                    Some(failed) if failed > 0 => format!(" · {failed} failed"),
                                    _ => String::new(),
                                }
                            ),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .children(report.items.iter().map(|item| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .py_1p5()
                                    .border_b_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(if item.remove { p.text } else { p.muted }))
                                    .child(
                                        div()
                                            .w(px(16.))
                                            .text_color(rgb(p.red))
                                            .child(if item.remove { "✕" } else { "" }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(div().truncate().child(item.name.clone()))
                                            .child(
                                                div()
                                                    .text_size(px(10.))
                                                    .text_color(rgb(p.muted))
                                                    .truncate()
                                                    .child(if item.root.is_empty() {
                                                        item.kind.clone()
                                                    } else {
                                                        item.root.clone()
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(140.))
                                            .text_size(px(10.))
                                            .child(format!("{} · {}", item.when, item.reason)),
                                    )
                                    .child(
                                        div()
                                            .w(px(70.))
                                            .text_right()
                                            .child(rcli::format_bytes(item.bytes)),
                                    )
                            })),
                    )
                    .when(report.failed.is_none(), |el| {
                        el.child(
                            div().child(
                                Button::new("clean-run")
                                    .small()
                                    .danger()
                                    .label(format!(
                                        "Remove {} items · {}",
                                        removing.len(),
                                        rcli::format_bytes(report.planned_bytes)
                                    ))
                                    .disabled(removing.is_empty())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_clean(window, cx)
                                    })),
                            ),
                        )
                    })
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(heading(
                "Cleanup",
                "Free VPS space: copies of projects unused for a while and old helper builds. Running projects are kept; Mac files never change.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().mr_2().child("Unused for"))
                    .children(["6h", "24h", "72h", "168h"].into_iter().enumerate().map(|(i, age)| {
                        Button::new(("older-than", i))
                            .small()
                            .label(if age == "168h" { "7d" } else { age })
                            .when(self.older_than == age, |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.older_than = age;
                                this.load_clean(cx);
                            }))
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("clean-preview")
                            .small()
                            .label("Preview")
                            .disabled(self.clean.loading())
                            .on_click(cx.listener(|this, _, _, cx| this.load_clean(cx))),
                    ),
            )
            .child(plan)
    }

    fn confirm_clean(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Remove the marked VPS copies?",
            Some(
                "Their next rcli start copies them again. Conversations stay available to resume.",
            ),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |this, cx| {
                    let rcli = this.rcli.clone();
                    let older_than = this.older_than;
                    load(
                        this,
                        cx,
                        |this| &mut this.clean,
                        move || rcli.clean(older_than, false),
                    );
                });
            }
        })
        .detach();
    }
}

fn upgrade_button(
    id: &'static str,
    label: &'static str,
    agent: Option<Agent>,
    upgrading: bool,
    cx: &mut Context<RcliView>,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .disabled(upgrading)
        .on_click(cx.listener(move |this, _, _, cx| {
            let rcli = this.rcli.clone();
            load(
                this,
                cx,
                |this| &mut this.upgrade,
                move || rcli.upgrade(agent),
            );
        }))
}

impl Render for RcliView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::current();
        let p = &theme.colors;
        let height = (f32::from(window.viewport_size().height) - 180.).clamp(320., 560.);
        let busy = self.busy(cx);
        let content = match self.section {
            Section::Connections => self.connections(cx),
            Section::Overview => self.overview(cx),
            Section::Conversations => self.conversations(cx),
            Section::Logs => self.logs(cx),
            Section::Server => self.server(cx),
            Section::Plugins => self.plugins(cx),
            Section::OpenCode => self.opencode(cx),
            Section::Cleanup => self.cleanup(cx),
        };
        div()
            .debug_selector(|| "rcli-dialog".into())
            .flex()
            .flex_col()
            .text_size(px(12.))
            .text_color(rgb(p.text))
            .child(
                div()
                    .relative()
                    .flex()
                    .h(px(height))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .when(busy.is_some(), |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .child(rcli_pulse::line("rcli-dialog-line")),
                        )
                    })
                    .child(
                        div()
                            .w(px(160.))
                            .flex_shrink_0()
                            .p_3()
                            .bg(rgb(p.panel))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(
                                [
                                    (Section::Connections, "Connections"),
                                    (Section::Overview, "Project"),
                                    (Section::Conversations, "Resume"),
                                    (Section::Logs, "Journal"),
                                    (Section::Server, "VPS"),
                                    (Section::OpenCode, "OpenCode"),
                                    (Section::Cleanup, "Cleanup"),
                                    (Section::Plugins, "Plugins"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (section, label))| {
                                    div()
                                        .id(("rcli-section", i))
                                        .debug_selector(move || format!("rcli-section-{i}"))
                                        .px_3()
                                        .py_2()
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(rgb(if self.section == section {
                                            p.selected
                                        } else {
                                            p.panel
                                        }))
                                        .hover(|el| el.bg(rgb(p.surface)))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.show(section, cx)
                                            }),
                                        )
                                        .child(if section == Section::Connections {
                                            self.give
                                                .read_with(cx, |give, _| give.connections_label())
                                                .unwrap_or_else(|_| label.to_owned())
                                        } else {
                                            label.to_owned()
                                        })
                                }),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .px_2()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .truncate()
                                    .child(self.rcli.binary.display().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id("rcli-scroll")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .p_5()
                            .bg(rgb(p.background))
                            .child(content),
                    ),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .px_5()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            // The awaited call with its seconds stands in for the
                            // message that announced it; the result follows.
                            .child(match (&busy, self.message.clone()) {
                                (Some(busy), _) => rcli_pulse::status("rcli-dialog-status", busy),
                                (None, Some((message, error))) => div()
                                    .truncate()
                                    .text_color(rgb(if error { p.red } else { p.muted }))
                                    .child(message),
                                (None, None) => div(),
                            }),
                    )
                    .child(
                        Button::new("rcli-settings")
                            .ghost()
                            .small()
                            .label("Settings…")
                            .on_click(|_, window, cx| {
                                window.close_dialog(cx);
                                crate::settings_view::open_rcli(window, cx);
                            }),
                    )
                    .child(
                        Button::new("rcli-close")
                            .small()
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}

fn heading(title: &'static str, detail: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(theme::current().colors.muted))
                .child(detail),
        )
}
fn section_box(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}
fn kv(key: &'static str, value: impl Into<SharedString>) -> Div {
    kv_owned(key.into(), value.into().to_string())
}
fn kv_owned(key: String, value: String) -> Div {
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(90.))
                .flex_shrink_0()
                .text_color(rgb(theme::current().colors.muted))
                .child(key),
        )
        .child(div().flex_1().min_w_0().child(value))
}
fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(theme::current().colors.muted))
        .child(text.into())
}
fn failure(text: &str) -> Div {
    div()
        .text_color(rgb(theme::current().colors.red))
        .child(text.to_owned())
}
fn badge(text: String, color: u32) -> Div {
    div()
        .px_1p5()
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(color))
        .text_size(px(10.))
        .text_color(rgb(color))
        .flex_shrink_0()
        .child(text)
}
/// `2026-10-28T05:37:01.18Z` as `2026-10-28 05:37`.
fn short_time(time: &str) -> String {
    time.get(..16).unwrap_or(time).replace('T', " ")
}
