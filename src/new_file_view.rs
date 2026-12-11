//! The "New file" modal: a name above, the file's contents below.
use give::{settings, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{Input, InputState},
};

pub struct NewFileForm {
    pub name: Entity<InputState>,
    pub content: Entity<InputState>,
    pub error: Option<SharedString>,
    height: f32,
}

impl NewFileForm {
    pub fn new(height: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("File name, e.g. notes.md"));
        let content = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .soft_wrap(false)
                .placeholder("File contents…")
        });
        // A new name or text clears the previous error.
        for input in [&name, &content] {
            cx.observe(input, |this: &mut Self, _, cx| {
                if this.error.take().is_some() {
                    cx.notify();
                }
            })
            .detach();
        }
        Self {
            name,
            content,
            error: None,
            height,
        }
    }

    pub fn focus_name(&self, window: &mut Window, cx: &mut App) {
        self.name.update(cx, |input, cx| input.focus(window, cx));
    }
}

impl Render for NewFileForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let red = theme::current().colors.red;
        div()
            .debug_selector(|| "new-file-content".into())
            .w_full()
            .h(px(self.height))
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_3()
            .child(Input::new(&self.name).small())
            .child(
                div().flex_1().min_h_0().child(
                    Input::new(&self.content)
                        .h_full()
                        .font_family(settings::font_family())
                        .text_size(px(12.)),
                ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(div().text_size(px(12.)).text_color(rgb(red)).child(error))
            })
    }
}
