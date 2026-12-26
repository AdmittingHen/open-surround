// SPDX-License-Identifier: AGPL-3.0-only
//! The complete Open Surround processing chain for one stream (plan section 3):
//! layout detection → mono bypass → layout interpreter → renderer for the
//! output mode → output gain → limiter.
//!
//! [`Engine::process`] is real-time safe. Methods that change parameters or
//! the HRTF allocate and belong on a control thread (the live app will
//! double-buffer them in M1).

use std::sync::Arc;

use dsp_core::conv::{ConvPlan, FilterSpectra, InputHistory, OutputAccumulator};
use dsp_core::limiter::Limiter;
use dsp_core::{DEVICE_CHANNELS, db_to_gain};
use eq::{DynamicPreset, DynamicProcessor, EqProcessor, ParametricEq};
use hrtf::HrtfSource;
use layout_detect::{Channel, ChannelSet, Detection, DetectorConfig, Layout, LayoutDetector};

use crate::interpreter::{Interpreter, stereo_downmix};
use crate::params::{GlobalParams, LatencyMode, LayoutParams, OutputMode, Placement};
use crate::room::Room;
use crate::speaker_out::SpeakerOut;
use crate::speakers::{SLOTS, positions};
use crate::xtc::Crosstalk;

/// Limiter ceiling (dBFS) and look-ahead (ms), plan section 12.
pub const CEILING_DB: f32 = -1.0;
const LOOKAHEAD_MS: f32 = 1.0;
/// Blocks a switch between surround and untouched mono crossfades over.
const ROUTE_FADE_BLOCKS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineConfig {
    pub sample_rate: f32,
    pub latency: LatencyMode,
    /// Real speaker channels for [`OutputMode::SurroundSpeakers`].
    pub speakers: ChannelSet,
}

impl EngineConfig {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            latency: LatencyMode::LowLatency,
            speakers: ChannelSet::of(&[Channel::FrontLeft, Channel::FrontRight]),
        }
    }
}

/// Current EQ chain settings (kept so processors can be rebuilt when the
/// output channel count changes).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EqSettings {
    /// Applied in headphone mode only.
    pub headphone_correction: Option<ParametricEq>,
    pub user_eq: Option<ParametricEq>,
    pub dynamic: Option<DynamicPreset>,
}

/// Binaural filters for one slot: (left ear, right ear).
pub type EarFilters = [FilterSpectra; 2];
/// Filters for all 11 slots of one layout.
pub type LayoutFilters = Vec<EarFilters>;

/// Longest HRIR the engine accepts, in partitions (64 × block). Histories
/// are sized for this up front so new filters never need reallocation on the
/// audio thread.
pub const MAX_PARTITIONS: usize = 64;

/// Builds binaural filters away from the audio thread (plan section 13).
#[derive(Clone)]
pub struct FilterBuilder {
    hrtf: Arc<dyn HrtfSource>,
    plan: ConvPlan,
}

impl std::fmt::Debug for FilterBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilterBuilder")
            .field("hrtf", &self.hrtf.name())
            .finish()
    }
}

impl FilterBuilder {
    pub fn hrtf(&self) -> &Arc<dyn HrtfSource> {
        &self.hrtf
    }

    /// Same block size, different HRTF. `None` if the sample rates differ.
    pub fn with_hrtf(&self, hrtf: Arc<dyn HrtfSource>) -> Option<FilterBuilder> {
        ((hrtf.sample_rate() - self.hrtf.sample_rate()).abs() < 0.5).then(|| FilterBuilder {
            hrtf,
            plan: self.plan.clone(),
        })
    }

    /// Filters for one layout with the given sliders.
    pub fn build(&self, layout: Layout, params: &LayoutParams) -> LayoutFilters {
        let max_len = MAX_PARTITIONS * self.plan.block();
        positions(layout, params)
            .iter()
            .map(|p| {
                let h = self.hrtf.hrir(p.azimuth_deg, p.elevation_deg);
                let l = &h.left[..h.left.len().min(max_len)];
                let r = &h.right[..h.right.len().min(max_len)];
                [
                    FilterSpectra::new(&self.plan, l),
                    FilterSpectra::new(&self.plan, r),
                ]
            })
            .collect()
    }

    /// Filters for an app placed at a screen (left and right channel).
    pub fn build_placed(&self, placement: Placement) -> [EarFilters; 2] {
        let max_len = MAX_PARTITIONS * self.plan.block();
        placement.ears().map(|p| {
            let h = self.hrtf.hrir(p.azimuth_deg, p.elevation_deg);
            let l = &h.left[..h.left.len().min(max_len)];
            let r = &h.right[..h.right.len().min(max_len)];
            [
                FilterSpectra::new(&self.plan, l),
                FilterSpectra::new(&self.plan, r),
            ]
        })
    }

    /// Filters for every layout.
    pub fn build_all(&self, params: &[LayoutParams; 12]) -> Vec<LayoutFilters> {
        Layout::ALL
            .iter()
            .enumerate()
            .map(|(i, l)| self.build(*l, &params[i]))
            .collect()
    }
}

pub fn layout_index(layout: Layout) -> usize {
    Layout::ALL
        .iter()
        .position(|l| *l == layout)
        .expect("every layout is in Layout::ALL")
}

/// What the stages did in the last block, for an app's info view. Filled
/// only while that view is open (see [`Engine::set_inspect`]).
#[derive(Debug, Clone, Default)]
pub struct StageView {
    pub on: bool,
    /// Mean square of each slot's sound as it came in, and as surround sent
    /// it to the virtual speakers (same order as [`crate::speakers::SLOT_CHANNELS`]).
    pub slot_in: [f32; SLOTS],
    pub slot_out: [f32; SLOTS],
    /// The surround path ran (not bypassed).
    pub surround: bool,
    /// Placed at a side screen.
    pub placed: bool,
    /// The output (mono mix) just before and just after the dynamic EQ.
    pub pre_dynamic: Vec<f32>,
    pub post_dynamic: Vec<f32>,
}

pub struct Engine {
    cfg: EngineConfig,
    block: usize,
    global: GlobalParams,
    layout_params: [LayoutParams; 12],
    hrtf: Arc<dyn HrtfSource>,
    detector: LayoutDetector,
    interpreter: Interpreter,
    room: Room,
    xtc: Crosstalk,
    speaker_out: SpeakerOut,
    limiter: Limiter,
    headphone_eq: EqProcessor,
    user_eq: EqProcessor,
    dynamic: DynamicProcessor,
    eq_settings: EqSettings,
    plan: ConvPlan,
    history: Vec<InputHistory>,
    /// `filters[layout][slot]`
    filters: Vec<Vec<EarFilters>>,
    acc: [OutputAccumulator; 2],
    silent_blocks: [usize; SLOTS],
    // Scratch (allocated once).
    inputs: [Vec<f32>; DEVICE_CHANNELS],
    feeds: [Vec<f32>; SLOTS],
    lfe: Vec<f32>,
    send: Vec<f32>,
    wet: [Vec<f32>; 2],
    ears: [Vec<f32>; 2],
    downmix: [Vec<f32>; 2],
    crossfeed_state: [f32; 2],
    /// Output volume as applied now (glides to a new setting, so moving
    /// the slider doesn't crackle).
    out_gain: f32,
    /// Last block went the untouched-mono way; blocks left of the
    /// crossfade after that changed; scratch for the other route.
    mono_route: bool,
    route_fade: usize,
    alt: Vec<f32>,
    stopped: Option<ChannelSet>,
    /// Side-monitor placement: stereo rendered at these positions.
    placement: Option<Placement>,
    /// Stages this app skips.
    bypass: crate::params::Bypass,
    placed_filters: Option<[EarFilters; 2]>,
    view: StageView,
    /// Layout changes crossfade: the interpreter and convolution history
    /// that rendered the previous layout keep running on it for
    /// `layout_fade` more blocks, and the two are blended. (Switching
    /// at once changed the whole treatment between two samples.)
    rendered_layout: Option<Layout>,
    old_layout: Layout,
    layout_fade: usize,
    layout_fade_total: usize,
    old_interpreter: Interpreter,
    old_history: Vec<InputHistory>,
    old_silent: [usize; SLOTS],
    old_feeds: [Vec<f32>; SLOTS],
    old_lfe: Vec<f32>,
    old_ears: [Vec<f32>; 2],
}

/// How long a layout change crossfades (seconds).
const LAYOUT_FADE_SECS: f32 = 0.04;

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("cfg", &self.cfg)
            .field("hrtf", &self.hrtf.name())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// # Panics
    /// If the HRTF's sample rate differs from `cfg.sample_rate`.
    pub fn new(cfg: EngineConfig, hrtf: Arc<dyn HrtfSource>, global: GlobalParams) -> Self {
        let block = cfg.latency.block_frames();
        let sr = cfg.sample_rate;
        let global = global.clamped();
        let plan = ConvPlan::new(block);
        let out_channels = Self::channel_count(&cfg, &global);
        let mut me = Self {
            block,
            layout_params: Layout::ALL.map(LayoutParams::default_for),
            hrtf: hrtf.clone(),
            detector: LayoutDetector::new(DetectorConfig::default(), sr),
            interpreter: Interpreter::new(sr),
            room: Room::new(sr),
            xtc: Crosstalk::new(sr),
            speaker_out: SpeakerOut::new(sr, cfg.speakers, &global),
            limiter: Limiter::new(out_channels, sr, CEILING_DB, LOOKAHEAD_MS, 80.0),
            headphone_eq: EqProcessor::new(sr, out_channels),
            user_eq: EqProcessor::new(sr, out_channels),
            dynamic: DynamicProcessor::new(sr, out_channels),
            eq_settings: EqSettings::default(),
            acc: [OutputAccumulator::new(&plan), OutputAccumulator::new(&plan)],
            history: Vec::new(),
            filters: Vec::new(),
            plan,
            silent_blocks: [usize::MAX / 2; SLOTS],
            inputs: std::array::from_fn(|_| vec![0.0; block]),
            feeds: std::array::from_fn(|_| vec![0.0; block]),
            lfe: vec![0.0; block],
            send: vec![0.0; block],
            wet: [vec![0.0; block], vec![0.0; block]],
            ears: [vec![0.0; block], vec![0.0; block]],
            downmix: [vec![0.0; block], vec![0.0; block]],
            crossfeed_state: [0.0; 2],
            out_gain: db_to_gain(global.clamped().output_gain_db),
            mono_route: false,
            route_fade: 0,
            alt: vec![0.0; block * 16],
            stopped: None,
            placement: None,
            bypass: crate::params::Bypass::default(),
            placed_filters: None,
            view: StageView {
                pre_dynamic: vec![0.0; block],
                post_dynamic: vec![0.0; block],
                ..StageView::default()
            },
            rendered_layout: None,
            old_layout: Layout::Stereo,
            layout_fade: 0,
            layout_fade_total: 0,
            old_interpreter: Interpreter::new(sr),
            old_history: Vec::new(),
            old_silent: [usize::MAX / 2; SLOTS],
            old_feeds: std::array::from_fn(|_| vec![0.0; block]),
            old_lfe: vec![0.0; block],
            old_ears: [vec![0.0; block], vec![0.0; block]],
            global,
            cfg,
        };
        me.set_hrtf(hrtf);
        me.apply_global();
        me
    }

    fn channel_count(cfg: &EngineConfig, g: &GlobalParams) -> usize {
        match g.output_mode {
            OutputMode::Headphones | OutputMode::StereoSpeakers => 2,
            OutputMode::SurroundSpeakers => cfg.speakers.len() as usize,
        }
    }

    /// Frames per call to [`Engine::process`].
    pub fn block_frames(&self) -> usize {
        self.block
    }

    pub fn sample_rate(&self) -> f32 {
        self.cfg.sample_rate
    }

    /// Interleaved output channels per frame.
    pub fn output_channels(&self) -> usize {
        Self::channel_count(&self.cfg, &self.global)
    }

    /// Output channel order (device order).
    pub fn output_layout(&self) -> Vec<Channel> {
        match self.global.output_mode {
            OutputMode::SurroundSpeakers => self.speaker_out.channels().to_vec(),
            _ => vec![Channel::FrontLeft, Channel::FrontRight],
        }
    }

    /// Added latency in frames (block buffering + limiter look-ahead).
    pub fn latency_frames(&self) -> usize {
        self.block + self.limiter.latency()
    }

    pub fn hrtf_name(&self) -> &str {
        self.hrtf.name()
    }

    pub fn global(&self) -> &GlobalParams {
        &self.global
    }

    pub fn layout_params(&self, layout: Layout) -> &LayoutParams {
        &self.layout_params[layout_index(layout)]
    }

    /// A builder for filters matching this engine (block size, sample rate).
    pub fn filter_builder(&self) -> FilterBuilder {
        FilterBuilder {
            hrtf: self.hrtf.clone(),
            plan: self.plan.clone(),
        }
    }

    /// A builder for a different HRTF (e.g. one the user just picked).
    ///
    /// # Panics
    /// If the HRTF's sample rate differs from the engine's.
    pub fn filter_builder_for(&self, hrtf: Arc<dyn HrtfSource>) -> FilterBuilder {
        assert!(
            (hrtf.sample_rate() - self.cfg.sample_rate).abs() < 0.5,
            "HRTF sample rate {} must match engine rate {}",
            hrtf.sample_rate(),
            self.cfg.sample_rate
        );
        FilterBuilder {
            hrtf,
            plan: self.plan.clone(),
        }
    }

    /// All layouts' sliders (for building filters elsewhere).
    pub fn all_layout_params(&self) -> [LayoutParams; 12] {
        self.layout_params
    }

    /// Replace the HRTF (rebuilds every filter on this thread). Not
    /// real-time safe — the live app uses [`Engine::install_hrtf`].
    pub fn set_hrtf(&mut self, hrtf: Arc<dyn HrtfSource>) {
        let builder = self.filter_builder_for(hrtf);
        let filters = builder.build_all(&self.layout_params);
        self.hrtf = builder.hrtf;
        self.filters = filters;
        self.ensure_histories();
    }

    /// Swap in prebuilt filters for a new HRTF. Real-time safe; returns the
    /// old HRTF and filters so they can be dropped off the audio thread.
    pub fn install_hrtf(
        &mut self,
        hrtf: Arc<dyn HrtfSource>,
        filters: Vec<LayoutFilters>,
    ) -> (Arc<dyn HrtfSource>, Vec<LayoutFilters>) {
        assert_eq!(filters.len(), 12, "filters for every layout");
        let old_h = std::mem::replace(&mut self.hrtf, hrtf);
        let old_f = std::mem::replace(&mut self.filters, filters);
        (old_h, old_f)
    }

    /// Change one layout's sliders, building filters on this thread.
    pub fn set_layout_params(&mut self, layout: Layout, params: LayoutParams) {
        let params = params.clamped();
        let filters = self.filter_builder().build(layout, &params);
        drop(self.install_layout(layout, params, filters));
    }

    /// Swap in one layout's sliders + prebuilt filters. Real-time safe;
    /// returns the old filters for dropping off the audio thread.
    pub fn install_layout(
        &mut self,
        layout: Layout,
        params: LayoutParams,
        filters: LayoutFilters,
    ) -> LayoutFilters {
        let idx = layout_index(layout);
        self.layout_params[idx] = params.clamped();
        std::mem::replace(&mut self.filters[idx], filters)
    }

    /// Place this engine's audio at a screen (`None` = normal surround),
    /// building filters on this thread.
    pub fn set_placement(&mut self, placement: Option<Placement>) {
        let built = placement.map(|p| {
            let p = p.clamped();
            (p, self.filter_builder().build_placed(p))
        });
        drop(self.install_placement(built));
    }

    /// Swap in a placement with prebuilt filters. Real-time safe; returns
    /// the old filters for dropping off the audio thread.
    pub fn install_placement(
        &mut self,
        placed: Option<(Placement, [EarFilters; 2])>,
    ) -> Option<[EarFilters; 2]> {
        let (placement, filters) = match placed {
            Some((p, f)) => (Some(p), Some(f)),
            None => (None, None),
        };
        self.placement = placement;
        self.speaker_out.set_placement(placement.map(|p| p.ears()));
        // New directions: the slot histories restart cleanly.
        self.silent_blocks = [0; SLOTS];
        std::mem::replace(&mut self.placed_filters, filters)
    }

    pub fn placement(&self) -> Option<Placement> {
        self.placement
    }

    /// Skip parts of the processing (real-time safe).
    pub fn set_bypass(&mut self, bypass: crate::params::Bypass) {
        self.bypass = bypass;
    }

    pub fn bypass(&self) -> crate::params::Bypass {
        self.bypass
    }

    /// Change global sliders. Changing the output mode or speaker set changes
    /// [`Engine::output_channels`].
    pub fn set_global(&mut self, global: GlobalParams) {
        let old_channels = self.output_channels();
        self.global = global.clamped();
        if self.output_channels() != old_channels {
            let (n, sr) = (self.output_channels(), self.cfg.sample_rate);
            self.limiter = Limiter::new(n, sr, CEILING_DB, LOOKAHEAD_MS, 80.0);
            self.headphone_eq = EqProcessor::new(sr, n);
            self.user_eq = EqProcessor::new(sr, n);
            self.dynamic = DynamicProcessor::new(sr, n);
            let eq = self.eq_settings.clone();
            self.set_eq(eq);
        }
        self.apply_global();
    }

    /// Swap the EQ chain and return the previous settings (so they can be
    /// dropped off the audio thread). Real-time safe.
    pub fn swap_eq(&mut self, settings: EqSettings) -> EqSettings {
        let empty = ParametricEq::default();
        self.headphone_eq
            .set(settings.headphone_correction.as_ref().unwrap_or(&empty));
        self.user_eq
            .set(settings.user_eq.as_ref().unwrap_or(&empty));
        self.dynamic.set(settings.dynamic.as_ref());
        std::mem::replace(&mut self.eq_settings, settings)
    }

    /// Current limiter gain reduction (dB, ≤ 0) for the UI.
    pub fn limiter_reduction_db(&self) -> f32 {
        self.limiter.gain_reduction_db()
    }

    /// Output channel count `global` would produce with this engine's
    /// speaker configuration (a change needs a new output stream).
    pub fn channels_for(&self, global: &GlobalParams) -> usize {
        Self::channel_count(&self.cfg, global)
    }

    /// Replace the EQ chain (headphone correction → user EQ → dynamic).
    /// Real-time safe apart from cloning the settings.
    pub fn set_eq(&mut self, settings: EqSettings) {
        let empty = ParametricEq::default();
        self.headphone_eq
            .set(settings.headphone_correction.as_ref().unwrap_or(&empty));
        self.user_eq
            .set(settings.user_eq.as_ref().unwrap_or(&empty));
        self.dynamic.set(settings.dynamic.as_ref());
        self.eq_settings = settings;
    }

    pub fn eq_settings(&self) -> &EqSettings {
        &self.eq_settings
    }

    /// Live gain (dB) of each dynamic-EQ band, for UI meters.
    pub fn dynamic_band_gains_db(&self) -> impl Iterator<Item = f32> + '_ {
        self.dynamic.band_gains_db()
    }

    /// Centre frequency of each dynamic EQ band (same order as the gains).
    pub fn dynamic_band_freqs(&self) -> impl Iterator<Item = f32> + '_ {
        self.dynamic.band_freqs()
    }

    /// Collect [`StageView`] figures each block (an app's info view is
    /// open). Costs a few sums per block; off by default.
    pub fn set_inspect(&mut self, on: bool) {
        self.view.on = on;
    }

    /// What the stages did in the last block (see [`Engine::set_inspect`]).
    pub fn stage_view(&self) -> &StageView {
        &self.view
    }

    /// The figures for surround, after the slots were filled.
    fn view_slots(&mut self, surround: bool) {
        if !self.view.on {
            return;
        }
        let b = self.block.max(1) as f32;
        let ms = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>() / b;
        for (slot, ch) in crate::speakers::SLOT_CHANNELS.iter().enumerate() {
            self.view.slot_in[slot] = ms(&self.inputs[*ch as usize]);
            self.view.slot_out[slot] = if surround {
                ms(&self.feeds[slot])
            } else {
                self.view.slot_in[slot]
            };
        }
        self.view.surround = surround;
        self.view.placed = self.placement.is_some();
    }

    /// The output as one mono signal into `which` of the view.
    fn view_mono(&mut self, output: &[f32], post: bool) {
        if !self.view.on {
            return;
        }
        let n = self.output_channels().max(1);
        let dst = if post {
            &mut self.view.post_dynamic
        } else {
            &mut self.view.pre_dynamic
        };
        for (d, frame) in dst.iter_mut().zip(output.chunks_exact(n)) {
            *d = frame.iter().sum::<f32>() / n as f32;
        }
    }

    fn apply_global(&mut self) {
        self.room.set_size(self.global.room_size);
        self.xtc
            .configure(self.global.speaker_angle_deg, self.global.xtc_strength);
        self.speaker_out.configure(&self.global);
    }

    /// Mute output until the active-channel pattern changes (the
    /// "Stop until format changes" button).
    pub fn stop_until_format_changes(&mut self, current: ChannelSet) {
        self.stopped = Some(current);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// Clear all audio state (after a device change or stream restart).
    pub fn reset(&mut self) {
        self.detector.reset();
        self.interpreter.reset();
        self.room.reset();
        self.xtc.reset();
        self.speaker_out.reset();
        self.limiter.reset();
        self.headphone_eq.reset();
        self.user_eq.reset();
        self.dynamic.reset();
        self.history.iter_mut().for_each(InputHistory::reset);
        self.silent_blocks = [usize::MAX / 2; SLOTS];
        self.crossfeed_state = [0.0; 2];
        self.stopped = None;
        self.mono_route = false;
        self.route_fade = 0;
        self.rendered_layout = None;
        self.layout_fade = 0;
        self.old_interpreter.reset();
        self.old_history.iter_mut().for_each(InputHistory::reset);
        self.old_silent = [usize::MAX / 2; SLOTS];
    }

    fn ensure_histories(&mut self) {
        if self.history.is_empty() {
            self.history = (0..SLOTS)
                .map(|_| InputHistory::new(&self.plan, MAX_PARTITIONS))
                .collect();
            self.silent_blocks = [usize::MAX / 2; SLOTS];
        }
        if self.old_history.is_empty() {
            self.old_history = (0..SLOTS)
                .map(|_| InputHistory::new(&self.plan, MAX_PARTITIONS))
                .collect();
            self.old_silent = [usize::MAX / 2; SLOTS];
        }
    }

    /// Swap the running interpreter/history with the spare one (and the
    /// scratch they write), so the same code renders either.
    fn swap_pass(&mut self) {
        std::mem::swap(&mut self.interpreter, &mut self.old_interpreter);
        std::mem::swap(&mut self.history, &mut self.old_history);
        std::mem::swap(&mut self.silent_blocks, &mut self.old_silent);
        std::mem::swap(&mut self.feeds, &mut self.old_feeds);
        std::mem::swap(&mut self.lfe, &mut self.old_lfe);
        std::mem::swap(&mut self.ears, &mut self.old_ears);
    }

    /// A new layout is to be rendered: the pass that rendered the last one
    /// carries on with it while the new one fades in.
    fn note_layout(&mut self, layout: Layout) {
        if self.rendered_layout == Some(layout) {
            return;
        }
        if let Some(prev) = self.rendered_layout {
            // The running pass becomes the outgoing one; the spare starts
            // clean for the new layout.
            self.swap_pass();
            self.interpreter.reset();
            self.history.iter_mut().for_each(InputHistory::reset);
            self.silent_blocks = [usize::MAX / 2; SLOTS];
            self.old_layout = prev;
            let blocks = (LAYOUT_FADE_SECS * self.cfg.sample_rate / self.block.max(1) as f32).ceil()
                as usize;
            self.layout_fade = blocks.max(1);
            self.layout_fade_total = self.layout_fade;
        }
        self.rendered_layout = Some(layout);
    }

    /// Fade weights (new layout) at the start and end of this block.
    fn fade_span(&self) -> (f32, f32) {
        let t = self.layout_fade_total.max(1) as f32;
        let done = (self.layout_fade_total - self.layout_fade) as f32;
        (done / t, (done + 1.0) / t)
    }

    /// Process one block: `input` is interleaved 12-channel audio
    /// (`block_frames() × 12` samples), `output` is interleaved
    /// (`block_frames() × output_channels()` samples).
    ///
    /// # Panics
    /// If buffer lengths do not match.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Detection {
        let b = self.block;
        let out_ch = self.output_channels();
        assert_eq!(
            input.len(),
            b * DEVICE_CHANNELS,
            "input must be one block of 12 channels"
        );
        assert_eq!(output.len(), b * out_ch, "output must be one block");

        let (frames, _) = input.as_chunks::<DEVICE_CHANNELS>();
        for (f, frame) in frames.iter().enumerate() {
            for (c, &s) in frame.iter().enumerate() {
                self.inputs[c][f] = s;
            }
        }
        let det = self.detector.process_block(input);

        if let Some(pattern) = self.stopped {
            if det.active != pattern && !det.active.is_empty() {
                self.stopped = None;
            } else {
                output.iter_mut().for_each(|s| *s = 0.0);
                return det;
            }
        }

        // Mono isn't interpreted as surround: it passes through untouched,
        // unless it plays on a side screen, where it is placed there like
        // any other app (both channels carry it), or the user asked for
        // mono to get the full treatment: then it plays from both front
        // channels into the surround path.
        let spread = det.mono && self.global.process_mono && self.placement.is_none();
        if spread {
            self.spread_mono(det.active);
        }
        let layout = if spread {
            Layout::Stereo
        } else {
            det.layout.unwrap_or(Layout::Stereo)
        };
        let mono_route = det.mono && self.placement.is_none() && !self.global.process_mono;
        if mono_route != self.mono_route {
            // Switching between surround and untouched mono: crossfade
            // (reversing one already under way) instead of jumping.
            self.mono_route = mono_route;
            self.route_fade = ROUTE_FADE_BLOCKS - self.route_fade;
        }
        if self.route_fade == 0 {
            if mono_route {
                // Keep the surround path running underneath (unheard), so
                // a switch back to it starts warm instead of from silence.
                let mut alt = std::mem::take(&mut self.alt);
                let n = output.len();
                self.render(layout, &mut alt[..n]);
                self.alt = alt;
                self.passthrough(output);
            } else {
                self.render(layout, output);
            }
            return det;
        }
        self.render(layout, output);
        let mut alt = std::mem::take(&mut self.alt);
        let n = output.len();
        self.passthrough(&mut alt[..n]);
        // w: how far toward the new route (1 = all new).
        let total = (ROUTE_FADE_BLOCKS * b) as f32;
        let done = (ROUTE_FADE_BLOCKS - self.route_fade) * b;
        for f in 0..b {
            let w = (done + f + 1) as f32 / total;
            let (surround, mono) = if mono_route {
                (1.0 - w, w)
            } else {
                (w, 1.0 - w)
            };
            for c in 0..out_ch {
                let k = f * out_ch + c;
                output[k] = output[k] * surround + alt[k] * mono;
            }
        }
        self.alt = alt;
        self.route_fade -= 1;
        det
    }

    /// Mono (one channel, or the same on left and right) onto both front
    /// channels at equal power, everything else silent, so surround treats
    /// it as a centred stereo sound.
    fn spread_mono(&mut self, active: ChannelSet) {
        let b = self.block;
        let single = (active.len() == 1)
            .then(|| Channel::ALL.into_iter().find(|c| active.contains(*c)))
            .flatten();
        let (l, r) = (Channel::FrontLeft as usize, Channel::FrontRight as usize);
        match single {
            Some(ch) => {
                let src = ch as usize;
                for f in 0..b {
                    let v = self.inputs[src][f] * std::f32::consts::FRAC_1_SQRT_2;
                    self.inputs[l][f] = v;
                    self.inputs[r][f] = v;
                }
                for (c, x) in self.inputs.iter_mut().enumerate() {
                    if c != l && c != r {
                        x[..b].iter_mut().for_each(|s| *s = 0.0);
                    }
                }
            }
            _ => {
                // Dual mono: already the same on both sides.
            }
        }
    }

    /// The surround path (or placement / surround bypass), then the EQ
    /// stages and the limiter.
    fn render(&mut self, layout: Layout, output: &mut [f32]) {
        let b = self.block;
        if self.bypass.surround && self.placement.is_none() {
            // Surround bypassed: the app's own channels, then EQ below.
            self.passthrough(output);
        } else if self.placement.is_some() {
            // Placed at a screen: the app's sound as a stereo pair there.
            let [l, r] = &mut self.feeds[..2] else {
                unreachable!("at least two slots")
            };
            stereo_downmix(&self.inputs, b, l, r);
            let level = self.placement.map_or(1.0, |p| p.clamped().level);
            if (level - 1.0).abs() > 1e-4 {
                l.iter_mut().chain(r.iter_mut()).for_each(|s| *s *= level);
            }
            for f in &mut self.feeds[2..] {
                f.iter_mut().for_each(|s| *s = 0.0);
            }
            self.lfe.iter_mut().for_each(|s| *s = 0.0);
        } else {
            self.note_layout(layout);
            self.interpret(layout);
            if self.layout_fade > 0 {
                self.swap_pass();
                self.interpret(self.old_layout);
                self.swap_pass();
            }
            // Real speakers: where each slot should sound from.
            let lp = self.layout_params[layout_index(layout)];
            self.speaker_out
                .set_targets(crate::speakers::speaker_targets(&lp));
        }
        let fading = self.layout_fade > 0
            && !(self.bypass.surround && self.placement.is_none())
            && self.placement.is_none();
        if !fading {
            self.layout_fade = 0;
        }

        let rendered = !(self.bypass.surround && self.placement.is_none());
        self.view_slots(rendered);
        match self.global.output_mode {
            _ if !rendered => {}
            OutputMode::Headphones | OutputMode::StereoSpeakers => {
                self.convolve(layout);
                if fading {
                    self.swap_pass();
                    self.convolve(self.old_layout);
                    self.swap_pass();
                    self.blend_old(true);
                }
                self.render_binaural();
                let [l, r] = &mut self.ears;
                if self.global.output_mode == OutputMode::StereoSpeakers {
                    self.xtc.process(l, r);
                }
                let (to, k) = self.out_gain_target();
                for f in 0..b {
                    self.out_gain = to + (self.out_gain - to) * k;
                    output[2 * f] = self.ears[0][f] * self.out_gain;
                    output[2 * f + 1] = self.ears[1][f] * self.out_gain;
                }
            }
            OutputMode::SurroundSpeakers => {
                if fading {
                    self.blend_old(false);
                }
                self.speaker_out.process(&self.feeds, &self.lfe, output);
                let (to, k) = self.out_gain_target();
                let n = output.len() / b.max(1);
                for frame in output.chunks_mut(n.max(1)) {
                    self.out_gain = to + (self.out_gain - to) * k;
                    let g = self.out_gain;
                    frame.iter_mut().for_each(|s| *s *= g);
                }
            }
        }
        if self.global.output_mode == OutputMode::Headphones {
            self.headphone_eq.process(output);
        }
        if !self.bypass.eq {
            self.user_eq.process(output);
        }
        self.view_mono(output, false);
        if !self.bypass.dynamic {
            self.dynamic.process(output);
        }
        self.view_mono(output, true);
        self.limiter.process_interleaved(output);
    }

    /// Output volume setting and the per-frame glide toward it (~10 ms).
    fn out_gain_target(&self) -> (f32, f32) {
        let k = (-1.0 / (0.01 * self.cfg.sample_rate)).exp();
        (db_to_gain(self.global.output_gain_db), k)
    }

    /// Mono content: pass through unprocessed (plan section 6).
    fn passthrough(&mut self, output: &mut [f32]) {
        let b = self.block;
        let fl = &self.inputs[Channel::FrontLeft as usize];
        let fr = &self.inputs[Channel::FrontRight as usize];
        let fc = &self.inputs[Channel::FrontCenter as usize];
        match self.global.output_mode {
            OutputMode::Headphones | OutputMode::StereoSpeakers => {
                for f in 0..b {
                    output[2 * f] = fl[f] + fc[f];
                    output[2 * f + 1] = fr[f] + fc[f];
                }
            }
            OutputMode::SurroundSpeakers => {
                let chans = self.speaker_out.channels();
                let n = chans.len();
                for f in 0..b {
                    for (i, ch) in chans.iter().enumerate() {
                        output[f * n + i] = self.inputs[*ch as usize][f];
                    }
                }
            }
        }
    }

    /// Interpret the input for `layout` into `feeds`/`lfe`.
    fn interpret(&mut self, layout: Layout) {
        let lp = self.layout_params[layout_index(layout)];
        self.interpreter.process(
            layout,
            &lp,
            &self.global,
            &self.inputs,
            &mut self.feeds,
            &mut self.lfe,
        );
        // Virtual speakers moved nearer or farther by hand.
        for (feed, level) in self.feeds.iter_mut().zip(crate::speakers::levels(&lp)) {
            if (level - 1.0).abs() > 1e-4 {
                feed.iter_mut().for_each(|s| *s *= level);
            }
        }
    }

    /// Mix the outgoing layout's feeds (and ears) into the new one's,
    /// sample by sample along the fade, and count the block down.
    fn blend_old(&mut self, ears: bool) {
        let b = self.block;
        let (w0, w1) = self.fade_span();
        let w = |s: usize| w0 + (w1 - w0) * (s as f32 + 1.0) / b as f32;
        for (new, old) in self.feeds.iter_mut().zip(&self.old_feeds) {
            for (s, (n, o)) in new.iter_mut().zip(old).enumerate() {
                let k = w(s);
                *n = *n * k + *o * (1.0 - k);
            }
        }
        for (s, (n, o)) in self.lfe.iter_mut().zip(&self.old_lfe).enumerate() {
            let k = w(s);
            *n = *n * k + *o * (1.0 - k);
        }
        if ears {
            for (new, old) in self.ears.iter_mut().zip(&self.old_ears) {
                for (s, (n, o)) in new.iter_mut().zip(old).enumerate() {
                    let k = w(s);
                    *n = *n * k + *o * (1.0 - k);
                }
            }
        }
        self.layout_fade -= 1;
    }

    /// Feeds through the ear filters of `layout` into `ears` (direct sound
    /// only; the room and the rest follow in `render_binaural`).
    fn convolve(&mut self, layout: Layout) {
        let idx = layout_index(layout);

        for slot in 0..SLOTS {
            let feed = &self.feeds[slot];
            let silent = feed.iter().all(|s| *s == 0.0);
            if silent {
                self.silent_blocks[slot] = self.silent_blocks[slot].saturating_add(1);
                if self.silent_blocks[slot] > MAX_PARTITIONS {
                    continue; // history is all zeros: nothing to add
                }
            } else {
                self.silent_blocks[slot] = 0;
            }
            self.history[slot].push(feed);
            let [fl, fr] = match (&self.placed_filters, slot) {
                (Some(p), 0 | 1) => &p[slot],
                _ => &self.filters[idx][slot],
            };
            self.history[slot].mac(fl, 1.0, &mut self.acc[0]);
            self.history[slot].mac(fr, 1.0, &mut self.acc[1]);
        }
        for (ear, acc) in self.ears.iter_mut().zip(self.acc.iter_mut()) {
            ear.iter_mut().for_each(|s| *s = 0.0);
            acc.finish_add(ear);
        }
    }

    fn render_binaural(&mut self) {
        let b = self.block;
        let g = self.global;

        // Distance: further away = quieter direct sound, relatively more room.
        let dist = g.virtual_distance_m;
        let direct = 1.0 / (1.0 + 0.35 * (dist - 1.0));
        let wet_gain = g.room_mix * (0.6 + 0.1 * dist);
        for s in 0..b {
            self.send[s] = 0.3 * self.feeds.iter().map(|f| f[s]).sum::<f32>();
        }
        let [wl, wr] = &mut self.wet;
        self.room.process(&self.send, wl, wr);

        const LFE_TO_EARS: f32 = std::f32::consts::FRAC_1_SQRT_2;
        for s in 0..b {
            let lfe = self.lfe[s] * LFE_TO_EARS;
            self.ears[0][s] = self.ears[0][s] * direct + self.wet[0][s] * wet_gain + lfe;
            self.ears[1][s] = self.ears[1][s] * direct + self.wet[1][s] * wet_gain + lfe;
        }

        // Surround intensity: blend toward a plain stereo downmix (not for a
        // placed app, whose position is the point).
        if g.surround_intensity < 1.0 && self.placement.is_none() {
            let [dl, dr] = &mut self.downmix;
            stereo_downmix(&self.inputs, b, dl, dr);
            let k = g.surround_intensity;
            for s in 0..b {
                self.ears[0][s] = k * self.ears[0][s] + (1.0 - k) * 0.7 * self.downmix[0][s];
                self.ears[1][s] = k * self.ears[1][s] + (1.0 - k) * 0.7 * self.downmix[1][s];
            }
        }

        // Headphone crossfeed: low-passed opposite ear (one-pole, ~700 Hz).
        if g.output_mode == OutputMode::Headphones && g.crossfeed > 0.0 {
            let a = (-2.0 * std::f32::consts::PI * 700.0 / self.cfg.sample_rate).exp();
            let norm = 1.0 / (1.0 + 0.5 * g.crossfeed);
            for s in 0..b {
                let (l, r) = (self.ears[0][s], self.ears[1][s]);
                self.crossfeed_state[0] = a * self.crossfeed_state[0] + (1.0 - a) * r;
                self.crossfeed_state[1] = a * self.crossfeed_state[1] + (1.0 - a) * l;
                self.ears[0][s] = (l + g.crossfeed * 0.5 * self.crossfeed_state[0]) * norm;
                self.ears[1][s] = (r + g.crossfeed * 0.5 * self.crossfeed_state[1]) * norm;
            }
        }
    }
}
