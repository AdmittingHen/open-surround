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
use hrtf::HrtfSource;
use layout_detect::{Channel, ChannelSet, Detection, DetectorConfig, Layout, LayoutDetector};

use crate::interpreter::{Interpreter, stereo_downmix};
use crate::params::{GlobalParams, LatencyMode, LayoutParams, OutputMode};
use crate::room::Room;
use crate::speaker_out::SpeakerOut;
use crate::speakers::{SLOTS, positions};
use crate::xtc::Crosstalk;

/// Limiter ceiling (dBFS) and look-ahead (ms), plan section 12.
pub const CEILING_DB: f32 = -1.0;
const LOOKAHEAD_MS: f32 = 1.0;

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

/// Binaural filters for one slot: (left ear, right ear).
type EarFilters = [FilterSpectra; 2];

pub fn layout_index(layout: Layout) -> usize {
    Layout::ALL
        .iter()
        .position(|l| *l == layout)
        .expect("every layout is in Layout::ALL")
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
    plan: ConvPlan,
    history: Vec<InputHistory>,
    /// `filters[layout][slot]`
    filters: Vec<Vec<EarFilters>>,
    acc: [OutputAccumulator; 2],
    silent_blocks: [usize; SLOTS],
    max_partitions: usize,
    // Scratch (allocated once).
    inputs: [Vec<f32>; DEVICE_CHANNELS],
    feeds: [Vec<f32>; SLOTS],
    lfe: Vec<f32>,
    send: Vec<f32>,
    wet: [Vec<f32>; 2],
    ears: [Vec<f32>; 2],
    downmix: [Vec<f32>; 2],
    crossfeed_state: [f32; 2],
    stopped: Option<ChannelSet>,
}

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
            acc: [OutputAccumulator::new(&plan), OutputAccumulator::new(&plan)],
            history: Vec::new(),
            filters: Vec::new(),
            plan,
            silent_blocks: [usize::MAX / 2; SLOTS],
            max_partitions: 1,
            inputs: std::array::from_fn(|_| vec![0.0; block]),
            feeds: std::array::from_fn(|_| vec![0.0; block]),
            lfe: vec![0.0; block],
            send: vec![0.0; block],
            wet: [vec![0.0; block], vec![0.0; block]],
            ears: [vec![0.0; block], vec![0.0; block]],
            downmix: [vec![0.0; block], vec![0.0; block]],
            crossfeed_state: [0.0; 2],
            stopped: None,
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

    /// Replace the HRTF (rebuilds every filter). Not real-time safe.
    ///
    /// # Panics
    /// If the HRTF's sample rate differs from the engine's.
    pub fn set_hrtf(&mut self, hrtf: Arc<dyn HrtfSource>) {
        assert!(
            (hrtf.sample_rate() - self.cfg.sample_rate).abs() < 0.5,
            "HRTF sample rate {} must match engine rate {}",
            hrtf.sample_rate(),
            self.cfg.sample_rate
        );
        self.hrtf = hrtf;
        self.filters = Layout::ALL.iter().map(|&l| self.build_filters(l)).collect();
        self.rebuild_histories();
    }

    /// Change one layout's sliders (rebuilds that layout's filters).
    pub fn set_layout_params(&mut self, layout: Layout, params: LayoutParams) {
        let idx = layout_index(layout);
        let params = params.clamped();
        let moved = positions(layout, &params) != positions(layout, &self.layout_params[idx]);
        self.layout_params[idx] = params;
        if moved {
            self.filters[idx] = self.build_filters(layout);
            self.rebuild_histories();
        }
    }

    /// Change global sliders. Changing the output mode or speaker set changes
    /// [`Engine::output_channels`].
    pub fn set_global(&mut self, global: GlobalParams) {
        let old_channels = self.output_channels();
        self.global = global.clamped();
        if self.output_channels() != old_channels {
            self.limiter = Limiter::new(
                self.output_channels(),
                self.cfg.sample_rate,
                CEILING_DB,
                LOOKAHEAD_MS,
                80.0,
            );
        }
        self.apply_global();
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
        self.history.iter_mut().for_each(InputHistory::reset);
        self.silent_blocks = [usize::MAX / 2; SLOTS];
        self.crossfeed_state = [0.0; 2];
        self.stopped = None;
    }

    fn build_filters(&self, layout: Layout) -> Vec<EarFilters> {
        let params = &self.layout_params[layout_index(layout)];
        positions(layout, params)
            .iter()
            .map(|p| {
                let h = self.hrtf.hrir(p.azimuth_deg, p.elevation_deg);
                [
                    FilterSpectra::new(&self.plan, &h.left),
                    FilterSpectra::new(&self.plan, &h.right),
                ]
            })
            .collect()
    }

    fn rebuild_histories(&mut self) {
        let max = self
            .filters
            .iter()
            .flatten()
            .flat_map(|f| f.iter().map(FilterSpectra::partitions))
            .max()
            .unwrap_or(1);
        if max != self.max_partitions || self.history.is_empty() {
            self.max_partitions = max;
            self.history = (0..SLOTS)
                .map(|_| InputHistory::new(&self.plan, max))
                .collect();
            self.silent_blocks = [usize::MAX / 2; SLOTS];
        }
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

        if det.mono {
            self.passthrough(output);
            return det;
        }

        let layout = det.layout.unwrap_or(Layout::Stereo);
        let lp = self.layout_params[layout_index(layout)];
        self.interpreter.process(
            layout,
            &lp,
            &self.global,
            &self.inputs,
            &mut self.feeds,
            &mut self.lfe,
        );

        match self.global.output_mode {
            OutputMode::Headphones | OutputMode::StereoSpeakers => {
                self.render_binaural(layout);
                let [l, r] = &mut self.ears;
                if self.global.output_mode == OutputMode::StereoSpeakers {
                    self.xtc.process(l, r);
                }
                let gain = db_to_gain(self.global.output_gain_db);
                for f in 0..b {
                    output[2 * f] = self.ears[0][f] * gain;
                    output[2 * f + 1] = self.ears[1][f] * gain;
                }
            }
            OutputMode::SurroundSpeakers => {
                self.speaker_out.process(&self.feeds, &self.lfe, output);
                let gain = db_to_gain(self.global.output_gain_db);
                output.iter_mut().for_each(|s| *s *= gain);
            }
        }
        self.limiter.process_interleaved(output);
        det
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

    fn render_binaural(&mut self, layout: Layout) {
        let b = self.block;
        let idx = layout_index(layout);
        let g = self.global;

        for slot in 0..SLOTS {
            let feed = &self.feeds[slot];
            let silent = feed.iter().all(|s| *s == 0.0);
            if silent {
                self.silent_blocks[slot] = self.silent_blocks[slot].saturating_add(1);
                if self.silent_blocks[slot] > self.max_partitions {
                    continue; // history is all zeros: nothing to add
                }
            } else {
                self.silent_blocks[slot] = 0;
            }
            self.history[slot].push(feed);
            let [fl, fr] = &self.filters[idx][slot];
            self.history[slot].mac(fl, 1.0, &mut self.acc[0]);
            self.history[slot].mac(fr, 1.0, &mut self.acc[1]);
        }
        for (ear, acc) in self.ears.iter_mut().zip(self.acc.iter_mut()) {
            ear.iter_mut().for_each(|s| *s = 0.0);
            acc.finish_add(ear);
        }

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

        // Surround intensity: blend toward a plain stereo downmix.
        if g.surround_intensity < 1.0 {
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
