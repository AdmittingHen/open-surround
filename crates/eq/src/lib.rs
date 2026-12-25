// SPDX-License-Identifier: AGPL-3.0-only
//! EQ for Open Surround (plan section 8):
//! - [`ParametricEq`] — user EQ slots and headphone correction,
//! - [`DynamicPreset`] — level-dependent EQ (Music / Game / Movie),
//! - [`autoeq::parse`] — AutoEq / Equalizer APO `ParametricEQ.txt` import.
//!
//! Processors are real-time safe after construction: band counts are capped
//! at [`MAX_BANDS`] and all state is preallocated.

pub mod autoeq;
pub mod dynamic;
pub mod parametric;

pub use dynamic::{
    DEFAULT_CHANGE_SPEED, DynamicBand, DynamicDirection, DynamicPreset, DynamicProcessor,
    PresetKind, detect_window_ms,
};
pub use parametric::{Band, BandType, EqProcessor, ParametricEq};

/// Most bands one EQ can hold (keeps processing allocation-free).
pub const MAX_BANDS: usize = 64;
/// Most channels an EQ processor handles (12-channel device + spare).
pub const MAX_CHANNELS: usize = 16;
