//! `dint-shell`: framework-neutral desktop shell services for Dint Voice.
//!
//! Pure logic and small OS backends that the Tauri app (`apps/desktop`) wires
//! to windows, the tray and the event loop. Nothing here depends on Tauri or
//! any UI framework (ARCHITECTURE.md rule 2). Specs: `docs/plan/01-tauri-shell.md`
//! and `docs/plan/05-windows.md`.
//!
//! | Module | Purpose |
//! |---|---|
//! | [`geometry`] | `Rect`, `Point`, `Size`, `Monitor` in logical pixels |
//! | [`placement`] | `place()` for the overlay: caret → cursor → edge → tray |
//! | [`window_state`] | Saved window geometry + `clamp()` back on screen |
//! | [`tray`] | UI-free tray menu model, `build_menu()` (Dutch/English) |
//! | [`lifecycle`] | `ShutdownCoordinator`: ordered, deadline-aware shutdown/restart |
//! | [`autostart`] | `Autostart` trait: LaunchAgent (macOS), XDG (Linux), Run key (Windows) |
//! | [`overlay`] | `OverlayModel` state machine → `OverlayView` |
//! | [`power`] | Sleep/wake events and keep-awake assertions |

pub mod autostart;
mod error;
pub mod geometry;
pub mod lifecycle;
pub mod overlay;
pub mod placement;
pub mod power;
pub mod tray;
pub mod window_state;

pub use error::{Result, ShellError};
pub use geometry::{Monitor, PhysicalRect, Point, Rect, Size};
pub use placement::{Anchor, AnchorMode, EdgePosition, Placement, PlacementPrefs, place};
pub use window_state::{WindowState, clamp};
