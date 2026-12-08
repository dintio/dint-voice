use std::rc::Rc;

use dint_core::{Dictation, SearchHit};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::AppState;

/// Dictation history with full-text search across dictations and meetings.
pub struct HistoryView {
    state: Rc<AppState>,
    search: Entity<InputState>,
    dictations: Vec<Dictation>,
    hits: Option<Vec<SearchHit>>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryView {
    pub fn new(state: Rc<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search dictations and meetings…"));
        let _subscriptions = vec![cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                let q = input.read(cx).value().to_string();
                this.run_search(&q);
                cx.notify();
            }
        })];
        let mut this =
            Self { state, search, dictations: Vec::new(), hits: None, error: None, _subscriptions };
        this.reload();
        this
    }

    fn reload(&mut self) {
        match self.state.store.recent_dictations(200) {
            Ok(d) => self.dictations = d,
            Err(e) => self.error = Some(e.to_string().into()),
        }
    }

    fn run_search(&mut self, q: &str) {
        if q.trim().is_empty() {
            self.hits = None;
            return;
        }
        match self.state.store.search(q, 50) {
            Ok(h) => self.hits = Some(h),
            Err(e) => self.error = Some(e.to_string().into()),
        }
    }
}

fn row(title: impl Into<SharedString>, meta: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(div().child(title.into()))
        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(meta.into()))
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = match &self.hits {
            Some(hits) if hits.is_empty() => v_flex().p_4().child("No results."),
            Some(hits) => v_flex().children(hits.iter().map(|h| match h {
                SearchHit::Dictation { snippet, .. } => row(snippet.clone(), "Dictation", cx),
                SearchHit::Segment { start_ms, snippet, .. } => {
                    let s = start_ms / 1000;
                    row(snippet.clone(), format!("Meeting · {:02}:{:02}", s / 60, s % 60), cx)
                }
            })),
            None if self.dictations.is_empty() => {
                v_flex().p_4().gap_2().child(div().font_semibold().child("No dictations yet")).child(
                    div().text_sm().text_color(cx.theme().muted_foreground).child(
                        "Hold the dictation hotkey and start speaking. Everything you dictate shows up here.",
                    ),
                )
            }
            None => v_flex().children(self.dictations.iter().map(|d| {
                let mut meta = super::short_time(d.created_at);
                if let Some(app) = &d.target_app {
                    meta.push_str(" · ");
                    meta.push_str(app);
                }
                row(d.final_text.clone(), meta, cx)
            })),
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(div().text_xl().font_semibold().child("Dictations"))
            .child(Input::new(&self.search))
            .when_some(self.error.clone(), |el, e| el.child(div().text_color(cx.theme().danger).child(e)))
            .child(div().id("history-list").flex_1().overflow_y_scroll().child(list))
    }
}
