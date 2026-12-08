//! Domain model shared by the desktop app, the (future) server and the mobile core.
//!
//! This crate has no I/O. It only defines identifiers, value types and the
//! small amount of logic that must behave identically everywhere.

mod id;
mod model;
mod transcript;

pub use id::Id;
pub use model::*;
pub use transcript::{Segment, SegmentState, Transcript};

/// Current time in UTC. Kept here so every crate stamps rows the same way.
pub fn now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}
