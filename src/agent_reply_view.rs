//! The agent's last reply in a preview tab: rendered Markdown for reading, or its
//! source, both selectable. The tab keeps its scroll position while another tab
//! is shown, and takes each new reply as it arrives. A reply can be saved under a
//! name; saved tabs refresh after a background sync.
use give::saved_replies::Store;
use give::{
    saved_replies::{self, Origin, SavedReply},
    settings, theme,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    text::{TextView, TextViewHandle, TextViewStyle},
};
use std::rc::Rc;

/// The widest a line of rendered Markdown gets: about 80 characters of body text.
pub const READING_WIDTH: f32 = 720.;
/// Body text of rendered Markdown, slightly larger than the interface around it.
pub const READING_TEXT_SIZE: f32 = 15.;
/// Line height of rendered Markdown, relative to its text size.
pub const READING_LINE_HEIGHT: f32 = 1.6;

/// The style of rendered Markdown in a reading pane: a centered column of short
/// lines and headings only somewhat larger than the text.
pub fn reading_style(cx: &App) -> TextViewStyle {
    let text = theme::current().colors.text;
    TextViewStyle {
        is_dark: true,
        inline_code_background: Some(Hsla::from(rgb(text)).opacity(0.075)),
        highlight_theme: cx.theme().highlight_theme.clone(),
        max_content_width: Some(px(READING_WIDTH)),
        paragraph_gap: rems(0.9),
        ..TextViewStyle::default()
    }
    .heading_font_size(|level, _| {
        px(match level {
            1 => 23.,
            2 => 20.,
            3 => 17.,
            _ => READING_TEXT_SIZE,
        })
    })
}

/// What the tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The agent's latest reply; `saved` is its id once this text was saved.
    Live { saved: Option<i64> },
    /// A reply from the saved list.
    Saved {
        id: i64,
        title: SharedString,
        created_at: i64,
    },
}

pub struct AgentReply {
    origin: Origin,
    markdown: SharedString,
    kind: Kind,
    /// The saved-replies database, if there is a folder for it.
    store: Option<Store>,
    /// The rendered view's parse and scroll position, kept while the tab is hidden.
    text: TextViewHandle,
    /// The same text in an editor, where the whole source selects and copies as
    /// typed; made when first shown and again after the reply changed.
    source: Option<Entity<InputState>>,
    show_source: bool,
    /// A short note in the header, such as "Copied", and the timer that clears it.
    feedback: Option<(SharedString, Task<()>)>,
}

impl AgentReply {
    pub fn new(
        origin: Origin,
        markdown: String,
        store: Option<Store>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            origin,
            markdown: markdown.into(),
            kind: Kind::Live { saved: None },
            store,
            text: TextViewHandle::new(cx),
            source: None,
            show_source: false,
            feedback: None,
        }
    }

    /// A tab for a reply from the saved list.
    pub fn saved(reply: SavedReply, store: Option<Store>, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(reply.origin, reply.markdown, store, cx);
        view.kind = Kind::Saved {
            id: reply.id,
            title: reply.title.into(),
            created_at: reply.created_at,
        };
        view
    }

    #[cfg(test)]
    pub fn kind(&self) -> &Kind {
        &self.kind
    }

    /// The id of the saved reply this tab shows, not of a live one.
    pub fn saved_id(&self) -> Option<i64> {
        match self.kind {
            Kind::Saved { id, .. } => Some(id),
            Kind::Live { .. } => None,
        }
    }

    /// The name on the tab.
    pub fn tab_label(&self) -> SharedString {
        match &self.kind {
            Kind::Saved { title, .. } => title.clone(),
            Kind::Live { .. } => format!("{} reply", self.origin.agent).into(),
        }
    }

    pub fn refresh_saved(&mut self, reply: SavedReply, cx: &mut Context<Self>) {
        if self.saved_id() != Some(reply.id) {
            return;
        }
        self.set_title(reply.title, cx);
        if self.markdown.as_ref() != reply.markdown {
            self.markdown = reply.markdown.into();
            self.source = None;
            self.text.scroll_to_top(cx);
            cx.notify();
        }
    }

    /// The saved copy of this live reply was deleted: it can be saved again.
    pub fn forget_saved(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.kind == (Kind::Live { saved: Some(id) }) {
            self.kind = Kind::Live { saved: None };
            cx.notify();
        }
    }

    /// A saved reply was renamed elsewhere, as in the list.
    pub fn set_title(&mut self, new_title: String, cx: &mut Context<Self>) {
        if let Kind::Saved { title, .. } = &mut self.kind {
            *title = new_title.into();
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn markdown(&self) -> &SharedString {
        &self.markdown
    }

    /// Shows a newer reply from the start. Returns whether the reply changed.
    pub fn set_reply(&mut self, origin: Origin, markdown: String, cx: &mut Context<Self>) -> bool {
        if !matches!(self.kind, Kind::Live { .. }) {
            return false;
        }
        if self.origin != origin {
            self.origin = origin;
            cx.notify();
        }
        if self.markdown.as_ref() == markdown {
            return false;
        }
        self.markdown = markdown.into();
        self.kind = Kind::Live { saved: None };
        self.source = None;
        self.text.scroll_to_top(cx);
        cx.notify();
        true
    }

    fn copy(&mut self, content: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(content.to_owned()));
        self.note("Copied", cx);
    }

    fn note(&mut self, text: &'static str, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.feedback = None;
                cx.notify();
            });
        });
        self.feedback = Some((text.into(), timer));
        cx.notify();
    }

    #[cfg(test)]
    fn store(&self) -> Result<Store, String> {
        self.store
            .clone()
            .ok_or_else(|| "No folder for saved replies".to_owned())
    }

    /// Keeps the reply under `title`, as the save dialog does.
    #[cfg(test)]
    pub fn save_as(&mut self, title: &str, cx: &mut Context<Self>) -> Result<i64, String> {
        let file = self.store()?;
        let id = saved_replies::save(&file, title, &self.origin, &self.markdown)
            .map_err(|error| format!("{error:#}"))?;
        self.kind = Kind::Live { saved: Some(id) };
        self.note("Saved", cx);
        Ok(id)
    }

    fn open_save_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = saved_replies::default_title(&self.origin, chrono::Local::now());
        self.response_dialog(None, false, initial, window, cx);
    }

    fn open_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Kind::Saved { id, title, .. } = &self.kind {
            self.response_dialog(Some(*id), false, title.to_string(), window, cx);
        }
    }

    fn response_dialog(
        &self,
        id: Option<i64>,
        edit: bool,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let store = self.store.clone();
        let origin = self.origin.clone();
        let body = self.markdown.to_string();
        let (heading, button) = match (id, edit) {
            (None, _) => ("Save response", "Save"),
            (_, true) => ("Edit response", "Save"),
            _ => ("Rename response", "Rename"),
        };
        crate::saved_replies_view::open_title_dialog(
            heading,
            button,
            initial,
            if edit {
                crate::saved_replies_view::FormMode::Edit
            } else {
                crate::saved_replies_view::FormMode::Title
            },
            Rc::new(move |value, _, cx| {
                let view = view.clone();
                let origin = origin.clone();
                let body = body.clone();
                let snapshot = body.clone();
                let store = store.clone();
                let task = cx.background_executor().spawn(async move {
                    let file =
                        store.ok_or_else(|| anyhow::anyhow!("No response cache directory"))?;
                    match id {
                        None => saved_replies::save(&file, &value, &origin, &body),
                        Some(id) if edit => saved_replies::update(&file, id, &value).map(|_| id),
                        Some(id) => saved_replies::rename(&file, id, &value).map(|_| id),
                    }
                    .and_then(|key| {
                        saved_replies::get(&file, key)?
                            .ok_or_else(|| anyhow::anyhow!("Response no longer exists"))
                    })
                });
                cx.spawn(async move |cx| {
                    let reply = task.await.map_err(|e| format!("{e:#}"))?;
                    let _ = view.update(cx, |view, cx| {
                        if id.is_some() {
                            view.refresh_saved(reply, cx);
                        } else if view.markdown.as_ref() == snapshot {
                            view.kind = Kind::Live {
                                saved: Some(reply.id),
                            };
                            view.note("Saved", cx);
                        }
                    });
                    Ok(())
                })
            }),
            window,
            cx,
        );
    }

    fn header_label(&self) -> AnyElement {
        let colors = &theme::current().colors;
        match &self.kind {
            Kind::Live { .. } => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(colors.muted))
                .child(format!("Last reply from {}", self.origin.agent))
                .into_any_element(),
            Kind::Saved {
                title, created_at, ..
            } => {
                let mut meta = vec![saved_replies::display_time(*created_at)];
                if !self.origin.agent.is_empty() {
                    meta.push(self.origin.agent.clone());
                }
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .text_size(px(12.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(colors.text))
                            .child(title.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(colors.muted))
                            .child(meta.join(" · ")),
                    )
                    .into_any_element()
            }
        }
    }

    fn source(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let markdown = self.markdown.to_string();
        self.source
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .code_editor("markdown")
                        .soft_wrap(true)
                        .default_value(markdown)
                })
            })
            .clone()
    }
}

impl Render for AgentReply {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &theme::current().colors;
        let (text, muted, border, header) = (
            colors.text,
            colors.muted,
            colors.border,
            colors.preview_header,
        );
        let body = if self.show_source {
            let source = self.source(window, cx);
            div()
                .size_full()
                .px_4()
                .py_2()
                .child(
                    Input::new(&source)
                        .h_full()
                        .appearance(false)
                        .font_family(settings::font_family())
                        .text_size(px(12.)),
                )
                .into_any_element()
        } else {
            let reply = cx.weak_entity();
            let style = reading_style(cx)
                // Leave the first line clear of the overlaid copy button.
                .code_block(StyleRefinement::default().text_size(px(13.)).pt(px(36.)));
            TextView::markdown_with(
                &self.text,
                "agent-reply-markdown",
                self.markdown.clone(),
                cx,
            )
            .style(style)
            .code_block_actions(move |block, _, _| {
                let code = block.code();
                let reply = reply.clone();
                div()
                    .debug_selector(|| "agent-reply-copy-code".into())
                    .child(
                        Button::new("copy-code")
                            .xsmall()
                            .ghost()
                            .label("Copy code")
                            .on_click(move |_, _, cx| {
                                let _ = reply.update(cx, |this, cx| this.copy(&code, cx));
                            }),
                    )
            })
            .selectable(true)
            .scrollable(true)
            .size_full()
            .px_8()
            .py_6()
            .into_any_element()
        };
        div()
            .debug_selector(|| "agent-reply-content".into())
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(36.))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(rgb(header))
                    .border_b_1()
                    .border_color(rgb(border))
                    .child(self.header_label())
                    .when_some(self.feedback.as_ref(), |el, (note, _)| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(muted))
                                .child(note.clone()),
                        )
                    })
                    .child(match self.kind {
                        Kind::Live { saved } => {
                            div().debug_selector(|| "agent-reply-save".into()).child(
                                Button::new("agent-reply-save")
                                    .xsmall()
                                    .ghost()
                                    .label(if saved.is_some() { "Saved" } else { "Save" })
                                    .tooltip(if saved.is_some() {
                                        "This reply is in Responses"
                                    } else {
                                        "Keep this reply in Responses"
                                    })
                                    .disabled(saved.is_some())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_save_dialog(window, cx)
                                    })),
                            )
                        }
                        Kind::Saved { .. } => {
                            div().debug_selector(|| "agent-reply-rename".into()).child(
                                Button::new("agent-reply-rename")
                                    .xsmall()
                                    .ghost()
                                    .label("Rename")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_rename_dialog(window, cx)
                                    })),
                            )
                        }
                    })
                    .when_some(self.saved_id(), |el, id| {
                        el.child(
                            Button::new("edit-response")
                                .xsmall()
                                .ghost()
                                .label("Edit")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.response_dialog(
                                        Some(id),
                                        true,
                                        this.markdown.to_string(),
                                        window,
                                        cx,
                                    )
                                })),
                        )
                    })
                    // One quiet toggle, as for Markdown files: reading is the default.
                    .child(
                        div().debug_selector(|| "agent-reply-source".into()).child(
                            Button::new("agent-reply-source")
                                .xsmall()
                                .ghost()
                                .label(if self.show_source {
                                    "Rendered"
                                } else {
                                    "Source"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_source = !this.show_source;
                                    if this.show_source {
                                        let source = this.source(window, cx);
                                        source.update(cx, |input, cx| input.focus(window, cx));
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "agent-reply-copy".into()).child(
                            Button::new("agent-reply-copy")
                                .xsmall()
                                .ghost()
                                .label("Copy all")
                                .tooltip("Copy the whole reply as Markdown")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.copy(&this.markdown.clone(), cx)
                                })),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .text_size(px(READING_TEXT_SIZE))
                    .line_height(relative(READING_LINE_HEIGHT))
                    .text_color(rgb(text))
                    .child(body),
            )
    }
}
