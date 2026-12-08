use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;

use crate::app::AppState;

pub struct MeetingsView {
    state: Rc<AppState>,
}

impl MeetingsView {
    pub fn new(state: Rc<AppState>) -> Self {
        Self { state }
    }
}

impl Render for MeetingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let meetings = self.state.store.recent_meetings(100).unwrap_or_default();
        let body = if meetings.is_empty() {
            v_flex().gap_2().child(div().font_semibold().child("No meetings yet")).child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Meeting recording (microphone + system audio) arrives in phase 4."),
            )
        } else {
            v_flex().children(meetings.into_iter().map(|m| {
                v_flex()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(if m.title.is_empty() { "Untitled meeting".to_string() } else { m.title })
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!(
                        "{} · {}",
                        super::short_time(m.started_at),
                        m.status.as_str()
                    )))
            }))
        };
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(div().text_xl().font_semibold().child("Meetings"))
            .child(body)
    }
}
