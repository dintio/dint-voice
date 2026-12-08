use std::rc::Rc;

use gpui_kit::component::sidebar::{
    Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::*;
use gpui_kit::*;

use super::history::HistoryView;
use super::meetings::MeetingsView;
use super::plugins::PluginsView;
use super::settings::SettingsView;
use crate::app::AppState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    History,
    Meetings,
    Plugins,
    Settings,
}

pub struct MainWindow {
    page: Page,
    history: Entity<HistoryView>,
    meetings: Entity<MeetingsView>,
    plugins: Entity<PluginsView>,
    settings: Entity<SettingsView>,
}

impl MainWindow {
    pub fn new(state: Rc<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            page: Page::History,
            history: cx.new(|cx| HistoryView::new(state.clone(), window, cx)),
            meetings: cx.new(|_| MeetingsView::new(state.clone())),
            plugins: cx.new(|_| PluginsView::new(state.clone())),
            settings: cx.new(|_| SettingsView::new(state)),
        }
    }

    fn item(
        &self,
        label: &'static str,
        icon: IconName,
        page: Page,
        cx: &mut Context<Self>,
    ) -> SidebarMenuItem {
        SidebarMenuItem::new(label).icon(icon).active(self.page == page).on_click(cx.listener(
            move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            },
        ))
    }
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyView = match self.page {
            Page::History => self.history.clone().into(),
            Page::Meetings => self.meetings.clone().into(),
            Page::Plugins => self.plugins.clone().into(),
            Page::Settings => self.settings.clone().into(),
        };

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                Sidebar::new("main-sidebar")
                    .w(px(220.))
                    .header(
                        SidebarHeader::new().child(
                            h_flex()
                                .gap_2()
                                .child(Icon::new(IconName::Mic))
                                .child(div().font_semibold().child("Dint Voice")),
                        ),
                    )
                    .child(SidebarGroup::new("Dint Voice").child(SidebarMenu::new().children([
                        self.item("Dictations", IconName::Inbox, Page::History, cx),
                        self.item("Meetings", IconName::Calendar, Page::Meetings, cx),
                        self.item("Plugins", IconName::LayoutDashboard, Page::Plugins, cx),
                        self.item("Settings", IconName::Settings, Page::Settings, cx),
                    ])))
                    .footer(
                        SidebarFooter::new().child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                        ),
                    ),
            )
            .child(div().flex_1().min_w_0().h_full().child(content))
    }
}
