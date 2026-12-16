// SPDX-License-Identifier: AGPL-3.0-only
//! Windows speaker positions (`WAVEFORMATEXTENSIBLE::dwChannelMask`) mapped
//! into Open Surround's 12-channel order. Used by the Scream receiver and
//! the Windows APO.

use crate::{Channel, DEVICE_CHANNELS};

/// `SPEAKER_*` bit for each of our channels.
pub const fn bit_for(ch: Channel) -> u32 {
    match ch {
        Channel::FrontLeft => 0,
        Channel::FrontRight => 1,
        Channel::FrontCenter => 2,
        Channel::Lfe => 3,
        Channel::BackLeft => 4,
        Channel::BackRight => 5,
        Channel::SideLeft => 9,
        Channel::SideRight => 10,
        Channel::TopFrontLeft => 12,
        Channel::TopFrontRight => 14,
        Channel::TopBackLeft => 15,
        Channel::TopBackRight => 17,
    }
}

/// Where a Windows speaker position lands in our order, with gains.
/// Positions we don't carry are folded into their neighbours.
pub fn targets(bit: u32) -> &'static [(usize, f32)] {
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match bit {
        0 => &[(0, 1.0)],
        1 => &[(1, 1.0)],
        2 => &[(2, 1.0)],
        3 => &[(3, 1.0)],
        4 => &[(4, 1.0)],
        5 => &[(5, 1.0)],
        6 => &[(0, H), (2, H)], // front left of centre
        7 => &[(1, H), (2, H)], // front right of centre
        8 => &[(4, H), (5, H)], // back centre
        9 => &[(6, 1.0)],
        10 => &[(7, 1.0)],
        11 => &[(8, 0.5), (9, 0.5), (10, 0.5), (11, 0.5)], // top centre
        12 => &[(8, 1.0)],
        13 => &[(8, H), (9, H)], // top front centre
        14 => &[(9, 1.0)],
        15 => &[(10, 1.0)],
        16 => &[(10, H), (11, H)], // top back centre
        17 => &[(11, 1.0)],
        _ => &[],
    }
}

/// Our slots for a channel count when no usable mask is given.
pub fn default_slots(channels: usize) -> Vec<usize> {
    match channels {
        1 => vec![0],
        2 => vec![0, 1],
        3 => vec![0, 1, 2],
        4 => vec![0, 1, 4, 5],
        5 => vec![0, 1, 2, 4, 5],
        n => (0..n.min(DEVICE_CHANNELS)).collect(),
    }
}

/// The standard mask for a channel count (stereo, quad, 5.1, 7.1, 7.1.4…).
pub fn mask_for(channels: usize) -> u32 {
    default_slots(channels)
        .into_iter()
        .map(|slot| 1u32 << bit_for(Channel::ALL[slot]))
        .fold(0, |m, b| m | b)
}

/// For each interleaved device channel, where it goes in our order.
pub fn input_routes(mask: u32, channels: usize) -> Vec<Vec<(usize, f32)>> {
    let bits: Vec<u32> = (0..18).filter(|b| mask & (1 << b) != 0).collect();
    if bits.len() >= channels && channels > 0 {
        bits.iter()
            .take(channels)
            .map(|b| targets(*b).to_vec())
            .collect()
    } else {
        default_slots(channels)
            .into_iter()
            .map(|slot| vec![(slot, 1.0)])
            .chain(std::iter::repeat(Vec::new()))
            .take(channels)
            .collect()
    }
}

/// The device channel index that carries `ch`, if any.
pub fn device_index(mask: u32, channels: usize, ch: Channel) -> Option<usize> {
    let bits: Vec<u32> = (0..18).filter(|b| mask & (1 << b) != 0).collect();
    if bits.len() >= channels && channels > 0 {
        bits.iter().take(channels).position(|b| *b == bit_for(ch))
    } else {
        default_slots(channels)
            .iter()
            .position(|s| *s == ch as usize)
    }
}

/// Our channels a device with this mask carries.
pub fn channels_of(mask: u32, channels: usize) -> Vec<Channel> {
    Channel::ALL
        .into_iter()
        .filter(|c| device_index(mask, channels, *c).is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn standard_masks_round_trip() {
        assert_eq!(mask_for(2), 0x3);
        assert_eq!(mask_for(6), 0x3f, "5.1 (back)");
        assert_eq!(mask_for(8), 0x63f, "7.1 surround");
        for n in [2, 6, 8, 12] {
            let routes = input_routes(mask_for(n), n);
            for (i, r) in routes.iter().enumerate() {
                assert_eq!(r, &vec![(default_slots(n)[i], 1.0)], "{n} ch, channel {i}");
            }
        }
    }

    use super::*;

    const STEREO: u32 = 0x3;
    const S51: u32 = 0x60f; // FL FR FC LFE SL SR
    const S714: u32 = 0x2d63f; // 7.1 + TFL TFR TBL TBR

    #[test]
    fn routes_follow_the_mask() {
        let r = input_routes(S51, 6);
        let slots: Vec<usize> = r.iter().map(|t| t[0].0).collect();
        assert_eq!(slots, vec![0, 1, 2, 3, 6, 7]);
        let r = input_routes(S714, 12);
        let slots: Vec<usize> = r.iter().map(|t| t[0].0).collect();
        assert_eq!(slots, (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn device_index_round_trip() {
        for (mask, n) in [(STEREO, 2), (S51, 6), (S714, 12)] {
            for c in channels_of(mask, n) {
                let i = device_index(mask, n, c).expect("present");
                assert_eq!(input_routes(mask, n)[i][0].0, c as usize);
            }
        }
        assert_eq!(device_index(STEREO, 2, Channel::FrontCenter), None);
        assert_eq!(channels_of(S51, 6).len(), 6);
    }

    #[test]
    fn no_mask_uses_count_order() {
        assert_eq!(input_routes(0, 2), vec![vec![(0, 1.0)], vec![(1, 1.0)]]);
        assert_eq!(device_index(0, 4, Channel::BackLeft), Some(2));
    }
}
