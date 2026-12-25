//! mastomini-bots: many Mastodon bots on one ESP32-S3.
//!
//! - [`bot`]: what a bot is; [`bots`]: the bots in this build.
//! - [`schedule`] and [`tz`]: when they run, in local time.
//! - [`service`]: the state and scheduling rules; [`api`]: the admin site.
//! - [`mastodon`]: the client bots post with, over any [`mastodon::HttpClient`].
//! - [`nanacoin`]: the NanaCoin client the news and trader bots use.
//!
//! The binaries (`src/bin/desktop.rs`, `src/bin/esp32.rs`) add the network,
//! storage and the scheduler thread.
#![forbid(unsafe_code)]

pub mod api;
pub mod auth;
pub use miniframework::rgb_status as board_status;
pub mod bot;
pub mod bots;
#[cfg(feature = "desktop")]
pub mod desktop_client;
pub mod enrollment;
pub mod household_trust;
pub mod http;
pub mod mastodon;
mod model_profile;
pub mod nanacoin;
pub mod notify;
pub mod openrouter;
pub mod preview;
pub mod profiles;
pub mod record_store;
pub mod recovery;
pub mod rss;
pub mod runner;
pub mod schedule;
pub mod server;
pub mod service;
pub mod settings;
mod spending;
pub mod store;
pub mod template;
pub mod text;
pub mod tz;
pub mod web;

pub mod scheduler;

pub mod status;
