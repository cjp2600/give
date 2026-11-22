//! Project-scoped rcli approval streams and their live request cards.
use super::Give;
use give::{rcli::Rcli, theme};
use gpui::{prelude::*, *};
use gpui_component::{Disableable, Sizable, WindowExt, button::Button};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    io::{BufRead, BufReader},
    path::Path,
    process::Child,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Clone, Deserialize)]
struct Choice {
    id: String,
    label: String,
}

#[derive(Clone, Deserialize)]
struct Request {
    id: String,
    agent: String,
    tool: String,
    cwd: String,
    input: serde_json::Value,
    options: Vec<Choice>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Ask,
    Auto,
}

#[derive(Deserialize)]
struct Event {
    v: u8,
    run_id: String,
    seq: u64,
    #[serde(flatten)]
    body: Body,
}

#[derive(Deserialize)]
#[serde(tag = "event")]
enum Body {
    #[serde(rename = "approvals.snapshot")]
    Snapshot { mode: Mode, pending: Vec<Request> },
    #[serde(rename = "approval.requested")]
    Requested { request: Request },
    #[serde(rename = "approval.closed")]
    Closed { request_id: String },
    #[serde(rename = "approvals.mode_changed")]
    ModeChanged { mode: Mode },
}

#[derive(Default)]
struct Snapshot {
    seq: Option<u64>,
    mode: Option<Mode>,
    pending: Vec<Request>,
}

impl Snapshot {
    fn apply(&mut self, run: &str, event: Event) -> bool {
        if event.v != 1 || event.run_id != run {
            return false;
        }
        if !matches!(event.body, Body::Snapshot { .. })
            && self.seq.and_then(|seq| seq.checked_add(1)) != Some(event.seq)
        {
            return false;
        }
        self.seq = Some(event.seq);
        match event.body {
            Body::Snapshot { mode, pending } => {
                self.mode = Some(mode);
                self.pending = pending;
            }
            Body::Requested { request } => {
                self.pending.retain(|p| p.id != request.id);
                self.pending.push(request);
            }
            Body::Closed { request_id } => self.pending.retain(|p| p.id != request_id),
            Body::ModeChanged { mode } => self.mode = Some(mode),
        }
        true
    }
}

struct Watch {
    child: Child,
    events: Receiver<Event>,
    snapshot: Snapshot,
    started: Instant,
    changing_mode: bool,
    submitted: HashSet<String>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Watch {
    fn start(cli: &Rcli, session: &str) -> anyhow::Result<Self> {
        let mut child = cli.approval_watch(session)?;
        let stdout = child.stdout.take().expect("piped approval watch");
        let (send, events) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str(&line) else {
                    break;
                };
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            events,
            started: Instant::now(),
            snapshot: Snapshot::default(),
            changing_mode: false,
            submitted: HashSet::new(),
        })
    }
}

struct Session {
    run: String,
    agent: String,
    watch: Option<Watch>,
}

#[derive(Default)]
pub(super) struct State {
    scope: Option<Rcli>,
    reading: bool,
    sessions: BTreeMap<String, Session>,
    presented: HashSet<(String, String)>,
}

impl Give {
    pub(super) fn approval_needs_discovery(&self, clients: &[give::rcli::Client]) -> bool {
        self.approvals.scope != self.rcli()
            || self.approvals.sessions.values().any(|s| s.watch.is_none())
            || clients
                .iter()
                .any(|c| !c.session.is_empty() && !self.approvals.sessions.contains_key(&c.session))
    }

    pub(super) fn approval_discover(&mut self, cx: &mut Context<Self>) {
        let scope = self.rcli();
        if self.approvals.scope != scope {
            self.approvals = State {
                scope: scope.clone(),
                ..Default::default()
            };
            cx.notify();
        }
        let Some(cli) = scope else { return };
        if self.approvals.reading {
            return;
        }
        self.approvals.reading = true;
        let task = cx.background_executor().spawn({
            let cli = cli.clone().quiet();
            async move { cli.all_sessions() }
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.approvals.scope.as_ref() != Some(&cli) {
                    return;
                }
                this.approvals.reading = false;
                if this.rcli().as_ref() != Some(&cli) {
                    return;
                }
                let Ok(list) = result else { return };
                let mut active = HashSet::new();
                for item in list {
                    if item.stopped() || Path::new(&item.root) != cli.project {
                        continue;
                    }
                    let agent = item.agent_label().to_owned();
                    let Some(run) = item.approval_run.filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    active.insert(item.name.clone());
                    let session = this
                        .approvals
                        .sessions
                        .entry(item.name.clone())
                        .or_insert_with(|| Session {
                            run: run.clone(),
                            agent,
                            watch: None,
                        });
                    if session.run != run {
                        session.watch = None;
                        session.run = run;
                    }
                    if session.watch.is_none() {
                        session.watch = Watch::start(&cli, &item.name).ok();
                    }
                }
                this.approvals
                    .sessions
                    .retain(|name, _| active.contains(name));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn approval_events(&mut self, cx: &mut Context<Self>) {
        for session in self.approvals.sessions.values_mut() {
            let Some(watch) = &mut session.watch else {
                continue;
            };
            loop {
                match watch.events.try_recv() {
                    Ok(event) => {
                        if !watch.snapshot.apply(&session.run, event) {
                            session.watch = None;
                            cx.notify();
                            break;
                        }
                        watch
                            .submitted
                            .retain(|id| watch.snapshot.pending.iter().any(|p| p.id == *id));
                        cx.notify();
                    }
                    Err(TryRecvError::Empty)
                        if watch.snapshot.seq.is_some()
                            || watch.started.elapsed() < Duration::from_secs(45) =>
                    {
                        break;
                    }
                    _ => {
                        session.watch = None;
                        cx.notify();
                        break;
                    }
                }
            }
        }
    }

    fn approval_action(
        &mut self,
        name: String,
        run: String,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        let Some(cli) = self
            .rcli()
            .filter(|cli| Some(cli) == self.approvals.scope.as_ref())
        else {
            return;
        };
        let Some(watch) = self
            .approvals
            .sessions
            .get_mut(&name)
            .filter(|s| s.run == run)
            .and_then(|s| s.watch.as_mut())
        else {
            return;
        };
        let started = watch.started;
        let seq = watch.snapshot.seq;
        match &action {
            Action::Mode(_) if watch.changing_mode || seq.is_none() => return,
            Action::Mode(_) => watch.changing_mode = true,
            Action::Respond { id, option } => {
                if !watch
                    .snapshot
                    .pending
                    .iter()
                    .any(|p| &p.id == id && p.options.iter().any(|o| &o.id == option))
                    || !watch.submitted.insert(id.clone())
                {
                    return;
                }
            }
        }
        cx.notify();
        let task = cx.background_executor().spawn({
            let (name, run, action) = (name.clone(), run.clone(), action.clone());
            async move { action.execute(&cli, &name, &run) }
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                let Some(session) = this
                    .approvals
                    .sessions
                    .get_mut(&name)
                    .filter(|s| s.run == run)
                else {
                    return;
                };
                let Some(watch) = session.watch.as_mut().filter(|w| w.started == started) else {
                    return;
                };
                match result {
                    Ok(Some(mode)) => {
                        watch.changing_mode = false;
                        if watch.snapshot.seq == seq {
                            watch.snapshot.mode = Some(mode);
                        }
                    }
                    Ok(None) => {} // The stream closes the card in every window.
                    Err(error) => {
                        session.watch = None;
                        this.show_error(format!("Approval channel: {error}. Checking the session again. The agent terminal is available."), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[derive(Clone)]
enum Action {
    Mode(Mode),
    Respond { id: String, option: String },
}

impl Action {
    fn execute(&self, cli: &Rcli, session: &str, run: &str) -> anyhow::Result<Option<Mode>> {
        let args = match self {
            Self::Mode(mode) => vec![
                "approvals",
                "mode",
                session,
                if *mode == Mode::Auto { "auto" } else { "ask" },
                "--run",
                run,
            ],
            Self::Respond { id, option } => vec![
                "approvals",
                "respond",
                session,
                "--run",
                run,
                "--request",
                id,
                "--option",
                option,
            ],
        };
        let ack: serde_json::Value = cli.json(&args, Duration::from_secs(30))?;
        anyhow::ensure!(ack["run_id"] == run, "session changed");
        match self {
            Self::Mode(_) => Ok(Some(serde_json::from_value(ack["mode"].clone())?)),
            Self::Respond { id, option } => {
                anyhow::ensure!(
                    ack["request_id"].as_str() == Some(id)
                        && ack["option"].as_str() == Some(option)
                        && ack["status"] == "submitted",
                    "unconfirmed response"
                );
                Ok(None)
            }
        }
    }
}

/// The captured run ID binds the control to the process shown when it was drawn.
#[derive(Clone)]
pub(crate) struct ModeControl {
    name: String,
    run: String,
    mode: Mode,
    busy: bool,
}

impl ModeControl {
    pub(crate) fn button(&self, id: impl Into<ElementId>) -> Button {
        Button::new(id)
            .small()
            .disabled(self.busy)
            .label(if self.mode == Mode::Auto {
                "Auto-approve: On"
            } else {
                "Auto-approve: Off"
            })
            .tooltip("Automatically approve pending and future actions in this session")
    }
    pub(crate) fn toggle(&self, give: &mut Give, cx: &mut Context<Give>) {
        let mode = if self.mode == Mode::Auto {
            Mode::Ask
        } else {
            Mode::Auto
        };
        give.approval_action(self.name.clone(), self.run.clone(), Action::Mode(mode), cx);
    }
}

impl Give {
    pub(crate) fn approval_control(&self, name: &str) -> Option<ModeControl> {
        let session = self.approvals.sessions.get(name)?;
        let watch = session.watch.as_ref()?;
        Some(ModeControl {
            name: name.into(),
            run: session.run.clone(),
            mode: watch.snapshot.mode?,
            busy: watch.changing_mode,
        })
    }

    pub(super) fn approval_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut pending = HashSet::new();
        if self.rcli() == self.approvals.scope {
            for session in self.approvals.sessions.values() {
                if let Some(watch) = &session.watch {
                    pending.extend(
                        watch
                            .snapshot
                            .pending
                            .iter()
                            .map(|p| (session.run.clone(), p.id.clone())),
                    );
                }
            }
        }
        if let Some(close_when_resolved) = self.approval_dialog_token.upgrade() {
            if !self.has_approval_sessions() || (*close_when_resolved && pending.is_empty()) {
                window.close_dialog(cx);
            }
            self.approvals.presented = pending;
            return;
        }
        self.approvals.presented.retain(|id| pending.contains(id));
        if pending.is_subset(&self.approvals.presented) {
            return;
        }
        // Present above the current panel, then restore its focus when resolved.
        self.approvals.presented = pending;
        self.open_approval_dialog(true, window, cx);
    }

    pub(super) fn has_approval_sessions(&self) -> bool {
        !self.approvals.sessions.is_empty() && self.rcli() == self.approvals.scope
    }

    pub(super) fn manage_approvals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_approval_sessions() && self.approval_dialog_token.upgrade().is_none() {
            self.open_approval_dialog(false, window, cx);
        }
    }

    fn open_approval_dialog(
        &mut self,
        close_when_resolved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let token = std::rc::Rc::new(close_when_resolved);
        self.approval_dialog_token = std::rc::Rc::downgrade(&token);
        let owner = cx.entity();
        let panel = cx.new(|cx| {
            cx.observe(&owner, |_, _, cx| cx.notify()).detach();
            ApprovalDialog(owner.downgrade())
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let _keep_open = &token;
            dialog
                .title(if close_when_resolved {
                    "Agent approval"
                } else {
                    "Session approvals"
                })
                .width(px(660.))
                .child(panel.clone())
        });
    }

    fn approval_panel(&self, window: &Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.has_approval_sessions() {
            return None;
        }
        let p = &theme::current().colors;
        let mut panel = div()
            .id("approval-panel")
            .flex_shrink_0()
            .max_h(window.viewport_size().height * 0.5)
            .overflow_y_scroll()
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.border));
        for (i, (name, session)) in self.approvals.sessions.iter().enumerate() {
            let control = self.approval_control(name);
            panel =
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .child(session.agent.clone())
                        .when_some(control.clone(), |el, control| {
                            el.child(control.button(("approval-mode", i)).on_click(
                                cx.listener(move |give, _, _, cx| control.toggle(give, cx)),
                            ))
                        })
                        .when(control.is_none(), |el| {
                            el.child("Connecting to approvals… Agent terminal available.")
                        }),
                );
            let Some(watch) = &session.watch else {
                continue;
            };
            for request in &watch.snapshot.pending {
                let mut buttons = div().flex().flex_wrap().gap_2();
                for option in &request.options {
                    let (name, run) = (name.clone(), session.run.clone());
                    let action = Action::Respond {
                        id: request.id.clone(),
                        option: option.id.clone(),
                    };
                    let key: SharedString =
                        format!("approval-{}-{}-{}", session.run, request.id, option.id).into();
                    buttons = buttons.child(
                        div()
                            .debug_selector({
                                let key = key.clone();
                                move || key.to_string()
                            })
                            .child(
                                Button::new(key)
                                    .small()
                                    .label(option.label.clone())
                                    .disabled(watch.submitted.contains(&request.id))
                                    .on_click(cx.listener(move |give, _, _, cx| {
                                        give.approval_action(
                                            name.clone(),
                                            run.clone(),
                                            action.clone(),
                                            cx,
                                        )
                                    })),
                            ),
                    );
                }
                let input = match &request.input {
                    serde_json::Value::String(text) => text.clone(),
                    value => serde_json::to_string_pretty(value).unwrap_or_default(),
                };
                let key: SharedString =
                    format!("approval-input-{}-{}", session.run, request.id).into();
                panel = panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .child(div().text_color(rgb(p.accent)).child(format!(
                            "{} requests permission to use {}",
                            request.agent, request.tool
                        )))
                        .child(request.cwd.clone())
                        .child(
                            div()
                                .id(key)
                                .max_h(px(180.))
                                .overflow_scroll()
                                .bg(rgb(p.surface))
                                .p_2()
                                .font_family("Menlo")
                                .child(input),
                        )
                        .child(buttons),
                );
            }
        }
        Some(panel)
    }
}

struct ApprovalDialog(WeakEntity<Give>);

impl Render for ApprovalDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "agent-approval-dialog".into())
            .children(
                self.0
                    .update(cx, |give, cx| give.approval_panel(window, cx))
                    .ok()
                    .flatten(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    fn event(seq: u64, fields: serde_json::Value) -> Event {
        let mut object = fields;
        object["v"] = 1.into();
        object["seq"] = seq.into();
        object["run_id"] = "run".into();
        serde_json::from_value(object).unwrap()
    }

    #[test]
    fn snapshots_replace_pending_and_deltas_require_the_same_run_and_next_sequence() {
        use serde_json::json;
        let mut state = Snapshot::default();
        let request = json!({"id":"q","agent":"codex","tool":"exec","cwd":"/","input":{"command":"ls"},"options":[]});
        let snapshot = json!({"event":"approvals.snapshot","mode":"ask","pending":[request]});
        assert!(!state.apply("old", event(4, snapshot.clone())));
        assert!(state.apply("run", event(4, snapshot)));
        let close = json!({"event":"approval.closed","request_id":"q"});
        assert!(!state.apply("run", event(6, close.clone())));
        assert_eq!(state.pending.len(), 1);
        assert!(state.apply("run", event(5, close)));
        assert!(state.pending.is_empty());
        assert!(state.apply(
            "run",
            event(6, json!({"event":"approval.requested","request":request}))
        ));
        assert!(state.apply(
            "run",
            event(
                8,
                json!({"event":"approvals.snapshot","mode":"auto","pending":[]})
            )
        ));
        assert!(state.pending.is_empty() && state.mode == Some(Mode::Auto));
    }
}
