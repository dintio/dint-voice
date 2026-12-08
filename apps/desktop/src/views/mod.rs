mod history;
mod main_window;
mod meetings;
mod plugins;
mod settings;

pub use main_window::MainWindow;

/// Short local timestamp for list rows, e.g. "9 dec 14:05".
pub fn short_time(t: time::OffsetDateTime) -> String {
    let t = time::UtcOffset::current_local_offset().map(|o| t.to_offset(o)).unwrap_or(t);
    const MONTHS: [&str; 12] =
        ["jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec"];
    format!("{} {} {:02}:{:02}", t.day(), MONTHS[u8::from(t.month()) as usize - 1], t.hour(), t.minute())
}
