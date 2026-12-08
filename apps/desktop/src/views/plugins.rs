use std::rc::Rc;

use dint_plugin::{Permission, PluginInfo};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::app::AppState;

/// Settings → Plugins: built-in and installed plugins, permissions, on/off.
pub struct PluginsView {
    state: Rc<AppState>,
}

impl PluginsView {
    pub fn new(state: Rc<AppState>) -> Self {
        Self { state }
    }

    fn toggle(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        self.state.plugins.borrow_mut().registry.set_enabled(&id, enabled);
        cx.notify();
    }
}

fn permissions(perms: &[Permission]) -> String {
    perms.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
}

impl Render for PluginsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plugins = self.state.plugins.borrow();
        let loaded: Vec<PluginInfo> = plugins.registry.plugins().cloned().collect();
        let skipped = plugins.skipped.clone();
        drop(plugins);

        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;

        let loaded_rows = loaded.into_iter().enumerate().map(|(i, info)| {
            let id = info.manifest.id.clone();
            h_flex()
                .gap_3()
                .py_2()
                .border_b_1()
                .border_color(border)
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().font_semibold().child(info.manifest.name.clone()))
                                .child(if info.builtin {
                                    Tag::secondary().child("built-in")
                                } else {
                                    Tag::primary().child("installed")
                                }),
                        )
                        .child(div().text_xs().text_color(muted).child(format!(
                            "{} · v{} · {}",
                            info.manifest.id,
                            info.manifest.version,
                            info.capabilities.join(", ")
                        )))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("Permissions: {}", permissions(&info.manifest.permissions))),
                        ),
                )
                .child(Switch::new(("plugin", i)).checked(info.enabled).on_change(
                    cx.listener(move |this, checked: &bool, _, cx| this.toggle(id.clone(), *checked, cx)),
                ))
        });

        let skipped_rows = skipped.into_iter().map(|s| {
            let name =
                s.manifest.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| s.path.display().to_string());
            v_flex()
                .gap_1()
                .py_2()
                .border_b_1()
                .border_color(border)
                .child(div().child(name))
                .child(div().text_xs().text_color(muted).child(s.reason))
        });

        v_flex()
            .id("plugins-page")
            .size_full()
            .p_4()
            .gap_3()
            .overflow_y_scroll()
            .child(div().text_xl().font_semibold().child("Plugins"))
            .child(div().text_sm().text_color(muted).child(format!(
                "Install a plugin by placing its folder in {}. See docs/PLUGINS.md.",
                self.state.dirs.plugins().display()
            )))
            .child(v_flex().children(loaded_rows))
            .child(div().pt_2().font_semibold().child("Not loaded"))
            .child(v_flex().children(skipped_rows))
    }
}
