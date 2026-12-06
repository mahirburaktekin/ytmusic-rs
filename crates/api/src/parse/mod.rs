//! Pure functions turning InnerTube JSON into `ytm_core` models.
//!
//! Every parser is defensive: unknown or malformed items are skipped, never panicked on.

pub mod album;
pub mod artist;
pub mod common;
pub mod home;
pub mod library;
pub mod lyrics;
pub mod playlist;
pub mod search;
pub mod watch;
