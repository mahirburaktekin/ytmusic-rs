//! Shared building blocks of ytmusic-rs: data models, the play queue and the
//! message types that connect the UI, the API worker and the audio thread.

pub mod model;
pub mod msg;
pub mod queue;

pub use model::*;
pub use msg::*;
pub use queue::{Queue, RepeatMode};
