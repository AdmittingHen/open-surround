// SPDX-License-Identifier: AGPL-3.0-only
//! Layout interpreters and renderers for Open Surround (plan section 7).
//!
//! Entry point: [`Engine`]. Feed it interleaved 12-channel blocks from the
//! virtual device; it detects the layout, interprets it into virtual speakers
//! and renders them for headphones, stereo speakers or a real speaker system.

pub mod engine;
pub mod interpreter;
pub mod params;
pub mod room;
pub mod speaker_out;
pub mod speakers;
pub mod split;
pub mod xtc;

pub use engine::{
    EarFilters, Engine, EngineConfig, EqSettings, FilterBuilder, LayoutFilters, StageView,
};
pub use params::{
    Bypass, GlobalParams, LatencyMode, LayoutField, LayoutParams, OutputMode, Placement,
    SpeakerSpot,
};

#[cfg(test)]
mod tests;
