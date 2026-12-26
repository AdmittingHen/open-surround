// SPDX-License-Identifier: AGPL-3.0-only
//! Live audio runtime (plan sections 3, 12, 13).
//!
//! ```text
//!  GUI / control thread ──Controller──► command ring ──► audio thread
//!         ▲                                               │  Backend::read (12 ch)
//!         │                                               │  Engine::process
//!         └──── Status (atomics) ◄────────────────────────┘  Backend::write
//!                worker thread: builds filters, drops garbage
//! ```
//!
//! The audio thread never allocates: heavy work (HRTF filters) happens on a
//! worker thread, and anything replaced on the audio thread is sent back to
//! be dropped elsewhere.

pub mod backend;
mod feed;
pub mod host;
pub mod insight;
pub mod multi;
pub mod status;
mod stretch;

pub use backend::{Backend, BackendError, NullBackend, TestBackend};
pub use host::{Controller, Host, HostConfig};
pub use insight::{Insight, InsightSnapshot};
pub use multi::{
    AppKey, AppMeter, AppStatus, EngineBuilder, MAX_APPS, Mix, MultiConfig, MultiController,
    MultiHost,
};
pub use status::{Status, StatusSnapshot};
