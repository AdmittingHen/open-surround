// SPDX-License-Identifier: AGPL-3.0-only
//! Scream receiver (Windows Advanced mode, plan 5.1).
//!
//! The Scream virtual sound card (MS-PL, installed by the user with test
//! signing) sends whatever Windows plays to it as UDP packets, multicast to
//! 239.255.77.77:4010 by default (unicast optional). Each packet is a 5-byte
//! header — rate, bits per sample, channels, 16-bit WAVEFORMATEXTENSIBLE
//! channel mask — followed by little-endian PCM.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dsp_core::DEVICE_CHANNELS;

pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 77);
pub const PORT: u16 = 4010;
const HEADER: usize = 5;

/// Stream format from a packet header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub sample_rate: u32,
    pub bits: u8,
    pub channels: u8,
    pub mask: u16,
}

impl Format {
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() < HEADER {
            return None;
        }
        let base = if packet[0] & 0x80 != 0 {
            44_100
        } else {
            48_000
        };
        let mult = u32::from(packet[0] & 0x7f).max(1);
        let bits = packet[1];
        let channels = packet[2];
        if !matches!(bits, 16 | 24 | 32) || channels == 0 {
            return None;
        }
        Some(Self {
            sample_rate: base * mult,
            bits,
            channels,
            mask: u16::from_le_bytes([packet[3], packet[4]]),
        })
    }

    /// Header bytes for this format (used by tests and tools).
    pub fn header(&self) -> [u8; HEADER] {
        let (base_bit, base) = if self.sample_rate.is_multiple_of(44_100) {
            (0x80, 44_100)
        } else {
            (0, 48_000)
        };
        let mult = (self.sample_rate / base) as u8 & 0x7f;
        let m = self.mask.to_le_bytes();
        [base_bit | mult, self.bits, self.channels, m[0], m[1]]
    }
}

/// Where each Windows speaker position lands in our 12-channel order,
/// with a gain. Positions we don't carry are folded into neighbours.
fn speaker_targets(bit: u32) -> &'static [(usize, f32)] {
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match bit {
        0 => &[(0, 1.0)],                                  // front left
        1 => &[(1, 1.0)],                                  // front right
        2 => &[(2, 1.0)],                                  // front centre
        3 => &[(3, 1.0)],                                  // LFE
        4 => &[(4, 1.0)],                                  // back left
        5 => &[(5, 1.0)],                                  // back right
        6 => &[(0, H), (2, H)],                            // front left of centre
        7 => &[(1, H), (2, H)],                            // front right of centre
        8 => &[(4, H), (5, H)],                            // back centre
        9 => &[(6, 1.0)],                                  // side left
        10 => &[(7, 1.0)],                                 // side right
        11 => &[(8, 0.5), (9, 0.5), (10, 0.5), (11, 0.5)], // top centre
        12 => &[(8, 1.0)],                                 // top front left
        13 => &[(8, H), (9, H)],                           // top front centre
        14 => &[(9, 1.0)],                                 // top front right
        15 => &[(10, 1.0)],                                // top back left
        _ => &[],
    }
}

/// Mixing rows: for each incoming channel, its targets.
pub fn routing(fmt: &Format) -> Vec<Vec<(usize, f32)>> {
    let n = usize::from(fmt.channels);
    let bits: Vec<u32> = (0..16).filter(|b| fmt.mask & (1 << b) != 0).collect();
    if bits.len() >= n {
        bits.iter()
            .take(n)
            .map(|b| speaker_targets(*b).to_vec())
            .collect()
    } else {
        // No usable mask: assume the usual order for the channel count.
        crate::channel_map(n)
            .into_iter()
            .map(|slot| vec![(slot, 1.0)])
            .chain(std::iter::repeat(Vec::new()))
            .take(n)
            .collect()
    }
}

/// Decode one packet's PCM into 12-channel frames.
pub fn decode(
    fmt: &Format,
    routes: &[Vec<(usize, f32)>],
    pcm: &[u8],
    mut emit: impl FnMut(&[f32; DEVICE_CHANNELS]),
) {
    let bytes = usize::from(fmt.bits / 8);
    let frame_bytes = bytes * usize::from(fmt.channels);
    if frame_bytes == 0 {
        return;
    }
    let mut frame = [0.0f32; DEVICE_CHANNELS];
    for f in pcm.chunks_exact(frame_bytes) {
        frame.fill(0.0);
        for (c, route) in routes.iter().enumerate() {
            let s = &f[c * bytes..(c + 1) * bytes];
            let v = match bytes {
                2 => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0,
                3 => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
                _ => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            };
            for &(slot, g) in route {
                frame[slot] += v * g;
            }
        }
        emit(&frame);
    }
}

fn open_socket(port: u16) -> std::io::Result<UdpSocket> {
    let sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
    // Multicast is the default; unicast packets arrive on the same socket.
    let _ = sock.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED);
    sock.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(sock)
}

/// Listen briefly for the stream's format (to pick the engine's rate).
pub fn probe(port: u16, wait: Duration) -> Option<Format> {
    let sock = open_socket(port).ok()?;
    let mut buf = [0u8; 2048];
    let end = Instant::now() + wait;
    while Instant::now() < end {
        if let Some(f) = sock
            .recv(&mut buf)
            .ok()
            .and_then(|n| Format::parse(&buf[..n]))
        {
            return Some(f);
        }
    }
    None
}

/// What the receiver thread reports back.
#[derive(Debug, Default)]
pub struct ReceiverState {
    pub stop: AtomicBool,
    /// Set when the stream's rate no longer matches the engine's.
    pub rate_changed: AtomicBool,
    pub packets: std::sync::atomic::AtomicU64,
    pub overflows: std::sync::atomic::AtomicU64,
}

/// Receive packets on `port` and push 12-channel frames into `prod`.
pub fn spawn(
    port: u16,
    expected_rate: u32,
    mut prod: rtrb::Producer<f32>,
    state: Arc<ReceiverState>,
) -> std::io::Result<JoinHandle<()>> {
    let sock = open_socket(port)?;
    std::thread::Builder::new()
        .name("opensurround-scream".into())
        .spawn(move || {
            let mut buf = vec![0u8; 65_536];
            let mut fmt: Option<Format> = None;
            let mut routes = Vec::new();
            while !state.stop.load(Ordering::Relaxed) {
                let Ok(n) = sock.recv(&mut buf) else { continue };
                let Some(f) = Format::parse(&buf[..n]) else {
                    continue;
                };
                if f.sample_rate != expected_rate {
                    state.rate_changed.store(true, Ordering::Release);
                    continue;
                }
                if fmt != Some(f) {
                    routes = routing(&f);
                    fmt = Some(f);
                }
                state.packets.fetch_add(1, Ordering::Relaxed);
                decode(&f, &routes, &buf[HEADER..n], |frame| {
                    if prod.slots() < DEVICE_CHANNELS {
                        state.overflows.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    for &v in frame {
                        let _ = prod.push(v);
                    }
                });
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASK_51: u16 = 0x3f; // FL FR FC LFE BL BR
    const MASK_71: u16 = 0x63f; // + SL SR

    #[test]
    fn header_round_trip() {
        for rate in [44_100, 48_000, 96_000] {
            let f = Format {
                sample_rate: rate,
                bits: 16,
                channels: 8,
                mask: MASK_71,
            };
            assert_eq!(Format::parse(&f.header()), Some(f));
        }
        assert!(Format::parse(&[0, 12, 2, 3, 0]).is_none(), "bad width");
    }

    #[test]
    fn surround_71_lands_in_our_slots() {
        let f = Format {
            sample_rate: 48_000,
            bits: 16,
            channels: 8,
            mask: MASK_71,
        };
        let r = routing(&f);
        let slots: Vec<usize> = r.iter().map(|t| t[0].0).collect();
        assert_eq!(slots, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn decodes_16_and_24_bit() {
        for bits in [16u8, 24, 32] {
            let f = Format {
                sample_rate: 48_000,
                bits,
                channels: 6,
                mask: MASK_51,
            };
            let r = routing(&f);
            let bytes = usize::from(bits / 8);
            // One frame: centre at half scale, others silent.
            let mut pcm = vec![0u8; 6 * bytes];
            let half: i32 = 1 << (bits - 2);
            let le = half.to_le_bytes();
            pcm[2 * bytes..3 * bytes].copy_from_slice(&le[..bytes]);
            let mut got = Vec::new();
            decode(&f, &r, &pcm, |fr| got.push(*fr));
            assert_eq!(got.len(), 1);
            assert!(
                (got[0][2] - 0.5).abs() < 1e-3,
                "{bits}-bit centre {}",
                got[0][2]
            );
            assert_eq!(got[0][0], 0.0);
        }
    }

    #[test]
    fn missing_mask_falls_back_to_count_order() {
        let f = Format {
            sample_rate: 48_000,
            bits: 16,
            channels: 2,
            mask: 0,
        };
        let r = routing(&f);
        assert_eq!(r[0], vec![(0, 1.0)]);
        assert_eq!(r[1], vec![(1, 1.0)]);
    }

    #[test]
    fn receives_unicast_packets() {
        // Pick a free port, then send 5.1 packets to it.
        let port = UdpSocket::bind("127.0.0.1:0")
            .and_then(|s| s.local_addr())
            .map(|a| a.port())
            .expect("port");
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(48_000 * DEVICE_CHANNELS);
        let state = Arc::new(ReceiverState::default());
        let handle = spawn(port, 48_000, prod, state.clone()).expect("receiver");
        let fmt = Format {
            sample_rate: 48_000,
            bits: 16,
            channels: 6,
            mask: MASK_51,
        };
        let tx = UdpSocket::bind("127.0.0.1:0").expect("tx");
        // 96 frames per packet (1152 bytes / 12 bytes per frame).
        let mut pkt = fmt.header().to_vec();
        for _ in 0..96 {
            for ch in 0..6i16 {
                pkt.extend_from_slice(&(1000 * (ch + 1)).to_le_bytes());
            }
        }
        for _ in 0..20 {
            tx.send_to(&pkt, ("127.0.0.1", port)).expect("send");
        }
        let start = Instant::now();
        while cons.slots() < 20 * 96 * DEVICE_CHANNELS && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        state.stop.store(true, Ordering::Relaxed);
        handle.join().expect("join");
        assert_eq!(cons.slots(), 20 * 96 * DEVICE_CHANNELS);
        let frame: Vec<f32> = (0..DEVICE_CHANNELS)
            .map(|_| cons.pop().expect("sample"))
            .collect();
        for ch in 0..6 {
            let want = 1000.0 * (ch as f32 + 1.0) / 32_768.0;
            assert!((frame[ch] - want).abs() < 1e-6, "ch {ch}: {}", frame[ch]);
        }
        assert!(frame[6..].iter().all(|v| *v == 0.0));

        // A packet at another rate is flagged, not played.
        let other = Format {
            sample_rate: 44_100,
            ..fmt
        };
        let state2 = Arc::new(ReceiverState::default());
        let (prod2, cons2) = rtrb::RingBuffer::<f32>::new(4096);
        let h2 = spawn(port, 48_000, prod2, state2.clone()).expect("receiver 2");
        let mut p2 = other.header().to_vec();
        p2.extend_from_slice(&[0u8; 1152]);
        let start = Instant::now();
        while !state2.rate_changed.load(Ordering::Acquire)
            && start.elapsed() < Duration::from_secs(3)
        {
            tx.send_to(&p2, ("127.0.0.1", port)).expect("send");
            std::thread::sleep(Duration::from_millis(20));
        }
        state2.stop.store(true, Ordering::Relaxed);
        h2.join().expect("join");
        assert!(state2.rate_changed.load(Ordering::Acquire));
        assert_eq!(cons2.slots(), 0);
    }
}
