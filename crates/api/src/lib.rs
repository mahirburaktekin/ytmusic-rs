//! `ytm-api`: a small, blocking client for YouTube Music's InnerTube web API.
//!
//! * [`YtMusic`] has one method per page or action and returns `ytm_core` models.
//! * [`spawn_workers`] serves core [`ytm_core::Request`]s on background threads.
//! * Audio urls are resolved by shelling out to `yt-dlp` ([`YtMusic::stream`]).
//!
//! No async runtime: plain threads + `ureq`.

#[macro_use]
pub mod nav;
mod client;
mod error;
pub mod parse;
pub mod stream;
mod worker;
mod ytmusic;
pub mod player;
pub mod auth;
pub mod cdp;

pub use client::{Config, CookieSink, CLIENT_VERSION};
pub use error::ApiError;
pub use worker::spawn_workers;
pub use ytmusic::YtMusic;
