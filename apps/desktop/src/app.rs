use std::rc::Rc;

use dint_store::{DataDirs, Store};
use gpui_kit::assets::Assets;
use gpui_kit::*;

use crate::views::MainWindow;

/// Shared application state, owned by the GPUI main thread.
pub struct AppState {
    pub dirs: DataDirs,
    pub store: Store,
}

pub fn run(dirs: DataDirs, store: Store) {
    let state = Rc::new(AppState { dirs, store });

    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(980.), px(660.)), cx)),
            titlebar: Some(TitlebarOptions { title: Some("Dint Voice".into()), ..Default::default() }),
            ..Default::default()
        };

        let state = state.clone();
        gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| MainWindow::new(state, window, cx)))
            .detach_and_log_err(cx);

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
