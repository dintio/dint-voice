use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;

use crate::app::AppState;

pub struct SettingsView {
    state: Rc<AppState>,
}

impl SettingsView {
    pub fn new(state: Rc<AppState>) -> Self {
        Self { state }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = |label: &'static str, value: String| {
            h_flex()
                .gap_4()
                .py_1()
                .child(div().w(px(160.)).text_color(cx.theme().muted_foreground).child(label))
                .child(div().child(value))
        };
        let schema =
            self.state.store.schema_version().map(|v| v.to_string()).unwrap_or_else(|e| e.to_string());
        v_flex().size_full().p_4().gap_3().child(div().text_xl().font_semibold().child("Settings")).child(
            v_flex()
                .child(line("Data folder", self.state.dirs.root().display().to_string()))
                .child(line("Database", self.state.dirs.database().display().to_string()))
                .child(line("Schema version", schema))
                .child(line("Audio folder", self.state.dirs.audio().display().to_string())),
        )
    }
}
