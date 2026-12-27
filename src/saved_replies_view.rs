//! Saved agent replies: the name dialog used to save or rename one, and the list
//! of all of them, searchable and open with or without a project.
use give::{
    recent,
    saved_replies::{self, SavedReply, Summary},
    theme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogButtonProps,
    input::{Input, InputEvent, InputState},
};
use std::{path::PathBuf, rc::Rc};

/// Saves or renames with the entered name; an error keeps the dialog open.
pub type Submit = Rc<dyn Fn(String, String, &mut App) -> Task<Result<(), String>>>;

pub enum FormMode {
    Title,
    Edit,
    Create(PathBuf),
}

pub struct TitleForm {
    body: Option<Entity<InputState>>,
    project_label: Option<String>,
    pending: bool,
    edit: bool,
    input: Entity<InputState>,
    error: Option<SharedString>,
}

impl Render for TitleForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "saved-reply-title-form".into())
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .when_some(self.project_label.clone(), |el, label| {
                el.child(div().truncate().text_size(px(12.)).child(label))
            })
            .child(
                Input::new(&self.input)
                    .small()
                    .disabled(self.pending)
                    .when(self.edit, |el| el.h(px(300.))),
            )
            .when_some(self.body.as_ref(), |el, body| {
                el.child(
                    div()
                        .debug_selector(|| "response-body".into())
                        .child(Input::new(body).h(px(280.)).disabled(self.pending)),
                )
            })
            .when(self.pending, |el| el.child("Saving…"))
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme::current().colors.red))
                        .child(error),
                )
            })
    }
}

/// A small dialog asking for a name, filled with `initial`.
pub fn open_title_dialog(
    heading: &'static str,
    ok_text: &'static str,
    initial: String,
    mode: FormMode,
    submit: Submit,
    window: &mut Window,
    cx: &mut App,
) {
    let edit = matches!(mode, FormMode::Edit);
    let wide = !matches!(mode, FormMode::Title);
    let form = cx.new(|cx| {
        let (body, project_label) = match mode {
            FormMode::Create(path) => (
                Some(cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor("markdown")
                        .soft_wrap(true)
                        .placeholder("Write your response in Markdown…")
                })),
                Some(format!("Project · {}", recent::display(&path))),
            ),
            _ => (None, None),
        };
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx);
            (if edit {
                input.code_editor("markdown").soft_wrap(true)
            } else {
                input
            })
            .placeholder(if edit { "Markdown" } else { "Name" })
            .default_value(initial)
        });
        cx.observe(&input, |this: &mut TitleForm, _, cx| {
            if this.error.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        TitleForm {
            body,
            project_label,
            input,
            error: None,
            pending: false,
            edit,
        }
    });
    let input = form
        .read(cx)
        .body
        .clone()
        .unwrap_or_else(|| form.read(cx).input.clone());
    window.open_dialog(cx, move |dialog, _, _| {
        let form = form.clone();
        let submit = submit.clone();
        dialog
            .title(div().px_3().py_2().text_size(px(12.)).child(heading))
            .width(px(if wide { 720. } else { 480. }))
            .p_0()
            .pb_3()
            .gap_2()
            .child(form.clone())
            .button_props(DialogButtonProps::default().ok_text(ok_text))
            .footer(|ok, cancel, window, cx| {
                vec![
                    div()
                        .flex()
                        .gap_2()
                        .px_3()
                        .child(cancel(window, cx))
                        .child(
                            div()
                                .debug_selector(|| "response-submit".into())
                                .child(ok(window, cx)),
                        )
                        .into_any_element(),
                ]
            })
            .on_ok(move |_, window, cx| {
                let name = form.read(cx).input.read(cx).value().to_string();
                if form.read(cx).pending {
                    return false;
                }
                let body = form
                    .read(cx)
                    .body
                    .as_ref()
                    .map(|input| input.read(cx).value().to_string())
                    .unwrap_or_default();
                let task = submit(name, body, cx);
                form.update(cx, |form, cx| {
                    form.pending = true;
                    cx.notify();
                    cx.spawn_in(window, async move |form, cx| {
                        let result = task.await;
                        let _ = form.update_in(cx, |form, window, cx| {
                            form.pending = false;
                            match result {
                                Ok(()) => window.close_dialog(cx),
                                Err(message) => form.error = Some(message.into()),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                });
                false
            })
    });
    input.update(cx, |input, cx| {
        input.focus(window, cx);
    });
}

/// Opens a saved reply where the list was opened from.
pub type OpenReply = Rc<dyn Fn(SavedReply, &mut Window, &mut App)>;
/// Tells open tabs that a reply was renamed (`Some`) or deleted (`None`).
pub type Changed = Rc<dyn Fn(i64, Option<String>, &mut Window, &mut App)>;

pub type RefreshLibrary = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct SavedLibrary {
    file: Option<saved_replies::Store>,
    search: Entity<InputState>,
    rows: Vec<Summary>,
    loaded: bool,
    project: Option<String>,
    root: Option<PathBuf>,
    all: bool,
    busy: bool,
    syncing: bool,
    sync_error: Option<SharedString>,
    refresh: RefreshLibrary,
    error: Option<SharedString>,
    request: u64,
    renaming: Option<(i64, Entity<InputState>)>,
    /// The row whose Delete was pressed once; a second press deletes it.
    confirm_delete: Option<i64>,
    open_reply: OpenReply,
    changed: Changed,
    _subscriptions: Vec<Subscription>,
}

/// The list of saved replies in a dialog.
pub fn open_library(
    project: Option<PathBuf>,
    refresh: RefreshLibrary,
    file: Option<saved_replies::Store>,
    open_reply: OpenReply,
    changed: Changed,
    window: &mut Window,
    cx: &mut App,
) -> Option<WeakEntity<SavedLibrary>> {
    if window.has_active_dialog(cx) {
        return None;
    }
    let view =
        cx.new(|cx| SavedLibrary::new(project, refresh, file, open_reply, changed, window, cx));
    let weak = view.downgrade();
    let height = (f32::from(window.viewport_size().height) - 220.).clamp(240., 640.);
    let search = view.read(cx).search.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(div().px_5().py_4().child("Responses"))
            .width(px(760.))
            .margin_top(px(48.))
            .p_0()
            .gap_0()
            .child(div().h(px(height)).child(view.clone()))
    });
    search.update(cx, |input, cx| input.focus(window, cx));
    Some(weak)
}

impl SavedLibrary {
    fn new(
        project: Option<PathBuf>,
        refresh: RefreshLibrary,
        file: Option<saved_replies::Store>,
        open_reply: OpenReply,
        changed: Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search names and text…"));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.confirm_delete = None;
                this.reload(cx);
            }
        });
        let view = Self {
            file,
            search,
            rows: Vec::new(),
            loaded: false,
            root: project.clone(),
            all: project.is_none(),
            project: None,
            busy: false,
            syncing: false,
            sync_error: None,
            refresh,
            error: None,
            request: 0,
            renaming: None,
            confirm_delete: None,
            open_reply,
            changed,
            _subscriptions: vec![subscription],
        };
        if let Some(file) = view.file.clone() {
            let task = cx.background_executor().spawn(async move {
                file.resolve(project.as_deref())
                    .map(|id| project.map(|_| id))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(project) => {
                        this.project = project;
                        this.reload(cx);
                    }
                    Err(e) => {
                        this.error = Some(format!("{e:#}").into());
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        view
    }

    fn file(&self) -> Result<saved_replies::Store, String> {
        self.file
            .clone()
            .ok_or_else(|| "No folder for saved replies".to_owned())
    }

    pub fn sync_status(&mut self, running: bool, error: Option<String>, cx: &mut Context<Self>) {
        self.syncing = running;
        self.sync_error = error.map(Into::into);
        if !running {
            self.reload(cx);
        }
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.all && self.project.is_none() {
            return;
        }
        let project = if self.all { None } else { self.project.clone() };
        self.request += 1;
        let request = self.request;
        let file = self.file.clone();
        let query = self.search.read(cx).value().to_string();
        let task = cx.background_executor().spawn(async move {
            match file {
                Some(file) => saved_replies::list_project(&file, &query, project.as_deref()),
                _ => Ok(Vec::new()),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                this.loaded = true;
                match result {
                    Ok(rows) => {
                        this.rows = rows;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn new_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            self.compose(root, window, cx);
            return;
        }
        let folders = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose response project".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = folders.await;
            let _ = view.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.compose(path, window, cx);
                    }
                }
                Ok(Err(error)) => {
                    this.error = Some(error.to_string().into());
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    fn compose(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(file) = self.file() else {
            return;
        };
        let origin = saved_replies::Origin {
            project: root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let project = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy();
        let title = format!(
            "{} · {project}",
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        );
        let library = cx.weak_entity();
        let handle = window.window_handle();
        open_title_dialog(
            "New response",
            "Save",
            title,
            FormMode::Create(root),
            Rc::new(move |title, body, cx| {
                let file = file.clone();
                let origin = origin.clone();
                let library = library.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { saved_replies::save(&file, &title, &origin, &body) });
                cx.spawn(async move |cx| {
                    task.await.map_err(|e| format!("{e:#}"))?;
                    let _ = cx.update_window(handle, |_, window, cx| {
                        let _ = library.update(cx, |this, cx| {
                            this.search
                                .update(cx, |search, cx| search.set_value("", window, cx));
                            this.confirm_delete = None;
                            this.renaming = None;
                            this.reload(cx);
                        });
                    });
                    Ok(())
                })
            }),
            window,
            cx,
        );
    }

    fn open(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self
            .file()
            .and_then(|file| saved_replies::get(&file, id).map_err(|e| format!("{e:#}")));
        match reply {
            Ok(Some(reply)) => {
                window.close_dialog(cx);
                (self.open_reply)(reply, window, cx);
            }
            Ok(None) => {
                self.error = Some("The reply is no longer saved".into());
                self.reload(cx);
            }
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }

    fn start_rename(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|row| row.id == id) else {
            return;
        };
        let title = row.title.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let subscription = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.commit_rename(window, cx);
            }
        });
        self._subscriptions.truncate(1);
        self._subscriptions.push(subscription);
        input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
        self.renaming = Some((id, input));
        self.confirm_delete = None;
        cx.notify();
    }

    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self._subscriptions.truncate(1);
        self.search.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, input)) = self.renaming.clone() else {
            return;
        };
        let title = input.read(cx).value().to_string();
        self.mutate(id, Some(title), window, cx);
    }

    fn delete(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_delete != Some(id) {
            self.confirm_delete = Some(id);
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        self.mutate(id, None, window, cx);
    }

    fn mutate(
        &mut self,
        id: i64,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Ok(file) = self.file() else {
            return;
        };
        self.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match title {
                Some(name) => saved_replies::rename(&file, id, &name).map(Some),
                None => saved_replies::delete(&file, id).map(|_| None),
            }
        });
        let changed = self.changed.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                if let Ok(title) = &result {
                    changed(id, title.clone(), window, cx);
                }
                let _ = this.update(cx, |this, cx| {
                    this.busy = false;
                    match result {
                        Ok(_) => {
                            this.cancel_rename(window, cx);
                            this.reload(cx);
                        }
                        Err(e) => this.error = Some(format!("{e:#}").into()),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn row(&self, index: usize, row: &Summary, cx: &mut Context<Self>) -> AnyElement {
        let colors = &theme::current().colors;
        let id = row.id;
        let mut meta = vec![saved_replies::list_time(row.created_at)];
        for part in [&row.origin.agent, &row.origin.session] {
            if !part.is_empty() && !meta.contains(part) {
                meta.push(part.clone());
            }
        }
        if !row.origin.project.is_empty() {
            meta.push(recent::display(std::path::Path::new(&row.origin.project)));
        }
        let renaming = self
            .renaming
            .as_ref()
            .filter(|(renaming, _)| *renaming == id)
            .map(|(_, input)| input.clone());
        let confirming = self.confirm_delete == Some(id);
        div()
            .id(("saved-reply", index))
            .debug_selector(move || format!("saved-reply-row-{index}"))
            .px_5()
            .py_2p5()
            .flex()
            .items_start()
            .gap_3()
            .border_b_1()
            .border_color(rgb(colors.border))
            .when(renaming.is_none(), |el| {
                el.cursor_pointer()
                    .hover(|el| el.bg(rgb(theme::current().colors.surface)))
                    .on_click(cx.listener(move |this, _, window, cx| this.open(id, window, cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(match renaming {
                        Some(input) => div()
                            .flex()
                            .gap_1()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(div().flex_1().child(Input::new(&input).small()))
                            .child(
                                Button::new(("saved-rename-ok", index))
                                    .xsmall()
                                    .primary()
                                    .label("Rename")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.commit_rename(window, cx)
                                    })),
                            )
                            .child(
                                Button::new(("saved-rename-cancel", index))
                                    .xsmall()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.cancel_rename(window, cx)
                                    })),
                            )
                            .into_any_element(),
                        None => div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(colors.text))
                            .child(row.title.clone())
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(colors.muted))
                            .child(meta.join(" · ")),
                    )
                    .when(!row.excerpt.is_empty(), |el| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(colors.muted))
                                .child(row.excerpt.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .debug_selector(move || format!("saved-reply-rename-{index}"))
                            .child(
                                Button::new(("saved-rename", index))
                                    .xsmall()
                                    .ghost()
                                    .label("Rename")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.start_rename(id, window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("saved-reply-delete-{index}"))
                            .child(
                                Button::new(("saved-delete", index))
                                    .xsmall()
                                    .when(confirming, |button| button.danger())
                                    .when(!confirming, |button| button.ghost())
                                    .label(if confirming { "Delete?" } else { "Delete" })
                                    .tooltip(if confirming {
                                        "Press again to delete"
                                    } else {
                                        "Delete this saved reply"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.delete(id, window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SavedLibrary {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &theme::current().colors;
        let searching = !self.search.read(cx).value().trim().is_empty();
        let mut rows = Vec::with_capacity(self.rows.len());
        for group in saved_replies::day_groups(&self.rows, chrono::Local::now().date_naive()) {
            let start = group.range.start;
            rows.push(
                div()
                    .debug_selector(move || format!("response-day-{start}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_5()
                    .py_2()
                    .bg(rgb(colors.surface))
                    .border_b_1()
                    .border_color(rgb(colors.border))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(colors.text))
                    .child(group.title)
                    .child(
                        div()
                            .text_color(rgb(colors.muted))
                            .child(group.range.len().to_string()),
                    )
                    .into_any_element(),
            );
            for index in group.range {
                rows.push(self.row(index, &self.rows[index], cx));
            }
        }
        let empty = match (self.loaded, searching) {
            (false, _) => None,
            (true, true) => Some("Nothing matches"),
            (true, false) => Some("No responses yet. Create one or save an agent’s reply."),
        };
        div()
            .debug_selector(|| "saved-replies".into())
            .size_full()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .px_5()
                    .py_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().debug_selector(|| "new-response".into()).child(
                            Button::new("new-response")
                                .small()
                                .primary()
                                .label("New response")
                                .disabled(self.busy)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.new_response(window, cx)
                                    }),
                                ),
                        ),
                    )
                    .child(
                        Button::new("response-refresh")
                            .small()
                            .label(if self.syncing {
                                "Syncing…"
                            } else {
                                "Refresh"
                            })
                            .disabled(self.syncing || self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| (this.refresh)(window, cx)),
                            ),
                    )
                    .when(self.project.is_some(), |el| {
                        el.child(
                            Button::new("response-scope")
                                .small()
                                .label(if self.all {
                                    "All projects ▾"
                                } else {
                                    "This project ▾"
                                })
                                .tooltip("Switch between this project and all projects")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.all = !this.all;
                                    this.rows.clear();
                                    this.confirm_delete = None;
                                    this.cancel_rename(window, cx);
                                    this.reload(cx)
                                })),
                        )
                    })
                    .child(
                        div().flex_1().child(
                            Input::new(&self.search)
                                .small()
                                .prefix(gpui_component::Icon::empty().path("icons/search.svg"))
                                .cleanable(true),
                        ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(colors.muted))
                            .child(match self.rows.len() {
                                1 => "1 response".to_owned(),
                                count => format!("{count} responses"),
                            }),
                    ),
            )
            .when_some(
                self.error.clone().or(self.sync_error.clone()),
                |el, error| {
                    el.child(
                        div()
                            .px_5()
                            .pb_2()
                            .text_size(px(12.))
                            .text_color(rgb(colors.red))
                            .child(error),
                    )
                },
            )
            .child(
                div()
                    .id("saved-replies-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(rgb(colors.border))
                    .children(rows)
                    .when(self.rows.is_empty(), |el| {
                        el.children(empty.map(|empty| {
                            div()
                                .p_8()
                                .flex()
                                .justify_center()
                                .text_size(px(13.))
                                .text_color(rgb(colors.muted))
                                .child(empty)
                        }))
                    }),
            )
    }
}
