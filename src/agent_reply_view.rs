//! The agent's last reply in a modal: rendered Markdown, or its source, both selectable.
use give::{settings, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme as _, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    text::{TextView, TextViewStyle},
};

pub struct AgentReply {
    markdown: SharedString,
    /// The same text in an editor, where the whole source selects and copies as typed.
    source: Entity<InputState>,
    show_source: bool,
    copy_feedback: Option<Task<()>>,
    height: f32,
}

impl AgentReply {
    pub fn new(markdown: String, height: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("markdown")
                .soft_wrap(true)
                .default_value(markdown.clone())
        });
        Self {
            markdown: markdown.into(),
            source,
            show_source: false,
            copy_feedback: None,
            height,
        }
    }

    fn copy(&mut self, content: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(content.to_owned()));
        self.copy_feedback = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.copy_feedback = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for AgentReply {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &theme::current().colors;
        let (text, muted, border) = (colors.text, colors.muted, colors.border);
        let style = TextViewStyle {
            is_dark: true,
            inline_code_background: Some(Hsla::from(rgb(text)).opacity(0.075)),
            // Leave the first line clear of the overlaid copy button.
            code_block: StyleRefinement::default().text_size(px(13.)).pt(px(36.)),
            highlight_theme: cx.theme().highlight_theme.clone(),
            ..TextViewStyle::default()
        };
        let body = if self.show_source {
            div()
                .size_full()
                .child(
                    Input::new(&self.source)
                        .h_full()
                        .appearance(false)
                        .font_family(settings::font_family())
                        .text_size(px(12.)),
                )
                .into_any_element()
        } else {
            let reply = cx.weak_entity();
            TextView::markdown("agent-reply-markdown", self.markdown.clone(), window, cx)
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
                .px_6()
                .py_4()
                .into_any_element()
        };
        div()
            .debug_selector(|| "agent-reply-content".into())
            .w_full()
            .h(px(self.height))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(border))
                    .child(
                        Button::new("agent-reply-rendered")
                            .xsmall()
                            .label("Rendered")
                            .when(!self.show_source, |button| button.primary())
                            .when(self.show_source, |button| button.ghost())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_source = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div().debug_selector(|| "agent-reply-source".into()).child(
                            Button::new("agent-reply-source")
                                .xsmall()
                                .label("Source")
                                .when(self.show_source, |button| button.primary())
                                .when(!self.show_source, |button| button.ghost())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_source = true;
                                    this.source.update(cx, |input, cx| input.focus(window, cx));
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(div().flex_1())
                    .when(self.copy_feedback.is_some(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(muted))
                                .child("Copied"),
                        )
                    })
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
                    .text_size(px(14.))
                    .text_color(rgb(text))
                    .child(body),
            )
    }
}
