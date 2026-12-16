// SPDX-License-Identifier: AGPL-3.0-only
//! Streaming through `libpulse-simple`: capture the virtual sink's monitor
//! (12 channels) and play to the real device.

use libpulse_binding::channelmap::Map;
use libpulse_binding::def::BufferAttr;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;
use runtime::{Backend, BackendError};

use crate::{CHANNEL_MAP, SINK_DESCRIPTION, pa_position};

use crate::APP_NAME;

pub struct PulseBackend {
    rate: u32,
    block: usize,
    out_channels: usize,
    out_map: String,
    monitor: String,
    output_device: Option<String>,
    record: Option<Simple>,
    playback: Option<Simple>,
    in_bytes: Vec<u8>,
    out_bytes: Vec<u8>,
    /// False: playback only (per-app mixing captures each app separately).
    capture: bool,
}

impl PulseBackend {
    /// Playback only, to the real output (per-app mixing).
    pub fn playback_only(
        rate: u32,
        block: usize,
        output_device: Option<String>,
        output_layout: &[layout_detect::Channel],
    ) -> Result<Self, BackendError> {
        Self::open(
            rate,
            block,
            String::new(),
            output_device,
            output_layout,
            false,
        )
    }

    /// `output_layout`: the engine's output channel order.
    pub fn new(
        rate: u32,
        block: usize,
        monitor: String,
        output_device: Option<String>,
        output_layout: &[layout_detect::Channel],
    ) -> Result<Self, BackendError> {
        Self::open(rate, block, monitor, output_device, output_layout, true)
    }

    fn open(
        rate: u32,
        block: usize,
        monitor: String,
        output_device: Option<String>,
        output_layout: &[layout_detect::Channel],
        capture: bool,
    ) -> Result<Self, BackendError> {
        let out_map = output_layout
            .iter()
            .map(|c| pa_position(*c))
            .collect::<Vec<_>>()
            .join(",");
        let mut me = Self {
            rate,
            block,
            out_channels: output_layout.len(),
            out_map,
            monitor,
            output_device,
            record: None,
            playback: None,
            in_bytes: vec![0; block * 12 * 4],
            out_bytes: vec![0; (block + 1) * output_layout.len() * 4],
            capture,
        };
        me.connect()?;
        Ok(me)
    }

    fn connect(&mut self) -> Result<(), BackendError> {
        let frame_in = 12 * 4;
        let frame_out = (self.out_channels * 4) as u32;
        let in_spec = Spec {
            format: Format::F32le,
            rate: self.rate,
            channels: 12,
        };
        let in_map = Map::new_from_string(CHANNEL_MAP)
            .map_err(|()| BackendError::Fatal("bad channel map".into()))?;
        // Capture: a small maximum buffer. If audio ever piles up (start-up,
        // differing device clocks), the server drops the oldest data rather
        // than letting latency grow without limit.
        let in_attr = BufferAttr {
            maxlength: (8 * self.block * frame_in) as u32,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: (self.block * frame_in) as u32,
        };
        let record = if self.capture {
            Some(
                Simple::new(
                    None,
                    APP_NAME,
                    Direction::Record,
                    Some(&self.monitor),
                    &format!("{SINK_DESCRIPTION} capture"),
                    &in_spec,
                    Some(&in_map),
                    Some(&in_attr),
                )
                .map_err(|e| BackendError::Disconnected(format!("capture: {e}")))?,
            )
        } else {
            None
        };

        let out_spec = Spec {
            format: Format::F32le,
            rate: self.rate,
            channels: self.out_channels as u8,
        };
        let out_map = Map::new_from_string(&self.out_map)
            .map_err(|()| BackendError::Fatal("bad output map".into()))?;
        let out_attr = BufferAttr {
            maxlength: u32::MAX,
            tlength: 3 * self.block as u32 * frame_out,
            prebuf: 2 * self.block as u32 * frame_out,
            minreq: self.block as u32 * frame_out,
            fragsize: u32::MAX,
        };
        // Always name a real device explicitly: never the default (which may be
        // Open Surround itself — a feedback loop), and never follow default changes.
        let target = crate::pactl::resolve_output(self.output_device.as_deref())
            .map_err(|e| BackendError::Disconnected(e.to_string()))?;
        let playback = Simple::new(
            None,
            APP_NAME,
            Direction::Playback,
            Some(&target),
            &format!("{SINK_DESCRIPTION} output"),
            &out_spec,
            Some(&out_map),
            Some(&out_attr),
        )
        .map_err(|e| BackendError::Disconnected(format!("playback: {e}")))?;
        self.record = record;
        self.playback = Some(playback);
        Ok(())
    }

    fn ensure_connected(&mut self) -> Result<(), BackendError> {
        if (self.capture && self.record.is_none()) || self.playback.is_none() {
            self.record = None;
            self.playback = None;
            self.connect()?;
        }
        Ok(())
    }
}

impl Backend for PulseBackend {
    fn name(&self) -> String {
        format!(
            "PulseAudio protocol → {}",
            self.output_device.as_deref().unwrap_or("default output")
        )
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn output_channels(&self) -> usize {
        self.out_channels
    }

    fn read(&mut self, buf: &mut [f32]) -> Result<(), BackendError> {
        self.ensure_connected()?;
        let bytes = &mut self.in_bytes[..buf.len() * 4];
        let Some(record) = self.record.as_ref() else {
            // Playback-only backend: there is nothing to capture.
            buf.fill(0.0);
            return Ok(());
        };
        if let Err(e) = record.read(bytes) {
            self.record = None;
            return Err(BackendError::Disconnected(format!("capture: {e}")));
        }
        let (chunks, _) = bytes.as_chunks::<4>();
        for (s, b) in buf.iter_mut().zip(chunks) {
            *s = f32::from_le_bytes(*b);
        }
        Ok(())
    }

    fn write(&mut self, buf: &[f32]) -> Result<(), BackendError> {
        self.ensure_connected()?;
        let bytes = &mut self.out_bytes[..buf.len() * 4];
        let (chunks, _) = bytes.as_chunks_mut::<4>();
        for (b, s) in chunks.iter_mut().zip(buf) {
            *b = s.to_le_bytes();
        }
        if let Err(e) = self.playback.as_ref().expect("connected").write(bytes) {
            self.playback = None;
            return Err(BackendError::Disconnected(format!("playback: {e}")));
        }
        Ok(())
    }

    // No `output_queue_frames`: PulseAudio's latency figure includes the
    // sound card's own buffer (20–50 ms on real hardware), so it can't tell
    // how much *we* have queued, and drift control acting on it muted the
    // output. Blocking writes (tlength = 3 blocks) and the capture buffer
    // limit keep latency bounded without it.

    fn device_latency_us(&mut self) -> Option<u64> {
        let p = self.playback.as_ref()?.get_latency().ok()?.0;
        let r = match &self.record {
            Some(r) => r.get_latency().ok()?.0,
            None => 0,
        };
        Some(p + r)
    }
}
