//! The loaders shown while give waits for rcli: a spinner in place of the rcli
//! status dot, a thin line under the title bar, and a line of text saying what
//! is awaited and for how long.
use give::{rcli::activity::Pulse, theme};
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

/// Seconds are counted once a wait is long enough to wonder whether it hangs.
const COUNT_AFTER: Duration = Duration::from_secs(3);

/// What the window waits for from rcli.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    /// Without a trailing ellipsis: `Stopping Claude`.
    pub label: String,
    pub since: Instant,
    /// Periodic housekeeping: only the small spinner shows it.
    pub quiet: bool,
}

impl Busy {
    pub fn new(label: &str, since: Instant) -> Self {
        Self {
            label: label.trim_end_matches(['…', '.', ' ']).to_owned(),
            since,
            quiet: false,
        }
    }

    /// `Reading sessions…`, then `Reading sessions… 12s`.
    pub fn text(&self) -> String {
        self.text_after(self.since.elapsed())
    }

    fn text_after(&self, waited: Duration) -> String {
        if waited < COUNT_AFTER {
            return format!("{}…", self.label);
        }
        let seconds = waited.as_secs();
        if seconds < 60 {
            format!("{}… {seconds}s", self.label)
        } else {
            format!("{}… {}m {:02}s", self.label, seconds / 60, seconds % 60)
        }
    }
}

impl From<Pulse> for Busy {
    fn from(pulse: Pulse) -> Self {
        Self {
            label: pulse.label,
            since: pulse.started,
            quiet: pulse.quiet,
        }
    }
}

/// A turning ring. `id` must differ between spinners of one parent.
pub fn spinner(id: impl Into<ElementId>, side: f32, color: u32) -> impl IntoElement {
    svg()
        .path("icons/loader.svg")
        .size(px(side))
        .flex_shrink_0()
        .text_color(rgb(color))
        .with_animation(
            id,
            Animation::new(Duration::from_millis(900)).repeat(),
            |ring, turn| ring.with_transformation(Transformation::rotate(percentage(turn))),
        )
}

/// A two pixel line with a segment sliding across it, for the edge of a bar.
pub fn line(id: impl Into<ElementId>) -> Div {
    let accent = theme::current().colors.accent;
    div().relative().w_full().h(px(2.)).overflow_hidden().child(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(relative(0.3))
            .rounded_full()
            .bg(rgb(accent))
            .with_animation(
                id,
                Animation::new(Duration::from_millis(1400))
                    .repeat()
                    .with_easing(ease_in_out),
                |segment, across| segment.left(relative(-0.3 + 1.3 * across)),
            ),
    )
}

/// A spinner with muted text, where content will appear once rcli answers.
pub fn waiting(text: impl Into<SharedString>) -> Div {
    let text = text.into();
    let muted = theme::current().colors.muted;
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_color(rgb(muted))
        .child(spinner(ElementId::Name(text.clone()), 12., muted))
        .child(text)
}

/// The awaited call as a spinner and its text, for a status line.
pub fn status(id: impl Into<ElementId>, busy: &Busy) -> Div {
    let theme = theme::current();
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .min_w_0()
        .text_color(rgb(theme.colors.text))
        .child(spinner(id, 11., theme.colors.accent))
        .child(div().min_w_0().truncate().child(busy.text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    // The GPUI glob also exports a `test` macro; the generated attribute needs Rust's.
    use std::prelude::v1::test;

    #[test]
    fn counts_seconds_only_for_a_noticeable_wait() {
        let busy = Busy::new("Stopping Claude…", Instant::now());
        assert_eq!(busy.text_after(Duration::from_secs(1)), "Stopping Claude…");
        assert_eq!(
            busy.text_after(Duration::from_secs(12)),
            "Stopping Claude… 12s"
        );
        assert_eq!(
            busy.text_after(Duration::from_secs(125)),
            "Stopping Claude… 2m 05s"
        );
    }
}
