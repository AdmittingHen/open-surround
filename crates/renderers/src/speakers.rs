// SPDX-License-Identifier: AGPL-3.0-only
//! Virtual speaker slots and their positions for each layout.

use layout_detect::{Channel, Layout};

use crate::params::LayoutParams;

/// Number of virtual (full-range) speakers: every device channel except LFE.
pub const SLOTS: usize = 11;

/// Device channel rendered by each slot, in slot order.
pub const SLOT_CHANNELS: [Channel; SLOTS] = [
    Channel::FrontLeft,
    Channel::FrontRight,
    Channel::FrontCenter,
    Channel::BackLeft,
    Channel::BackRight,
    Channel::SideLeft,
    Channel::SideRight,
    Channel::TopFrontLeft,
    Channel::TopFrontRight,
    Channel::TopBackLeft,
    Channel::TopBackRight,
];

pub const FL: usize = 0;
pub const FR: usize = 1;
pub const FC: usize = 2;
pub const BL: usize = 3;
pub const BR: usize = 4;
pub const SL: usize = 5;
pub const SR: usize = 6;
pub const TFL: usize = 7;
pub const TFR: usize = 8;
pub const TBL: usize = 9;
pub const TBR: usize = 10;

/// Position of a virtual speaker (SOFA convention: azimuth positive = left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
}

const fn pos(azimuth_deg: f32, elevation_deg: f32) -> Position {
    Position {
        azimuth_deg,
        elevation_deg,
    }
}

/// Positions of all 11 slots for a layout and its sliders. Every slot gets a
/// position even if the layout leaves it silent, so switching layouts never
/// needs new filters.
pub fn positions(layout: Layout, p: &LayoutParams) -> [Position; SLOTS] {
    let front = p.front_angle_deg;
    let surround = lerp(p.surround_angle_deg, 150.0, p.side_vs_rear);
    let (side, rear) = match layout {
        // 5-channel beds: the surround pair may arrive on side or back
        // channels; both render at the surround position.
        Layout::Quad40
        | Layout::Surround50
        | Layout::Surround51
        | Layout::Atmos512
        | Layout::Atmos514 => (surround, surround),
        Layout::Surround61 => {
            // BL/BR carry a split back-centre: narrow them around 180°.
            (p.side_angle_deg, 180.0 - p.back_center_width_deg / 2.0)
        }
        Layout::Surround71 | Layout::Atmos712 | Layout::Atmos714 => {
            let rear = 180.0 - (180.0 - p.rear_angle_deg) * p.rear_spread;
            (p.side_angle_deg, rear)
        }
        // Upmixed layouts: synthesized surrounds sit on the side slots.
        Layout::Stereo | Layout::Stereo21 | Layout::Surround30 => {
            (p.surround_angle_deg, p.rear_angle_deg)
        }
    };
    let el = p.height_elevation_deg;
    let h_front = 30.0 + 30.0 * p.height_spread;
    let h_back = 180.0 - h_front;
    [
        pos(front, 0.0),
        pos(-front, 0.0),
        pos(0.0, 0.0),
        pos(rear, 0.0),
        pos(-rear, 0.0),
        pos(side, 0.0),
        pos(-side, 0.0),
        pos(h_front, el),
        pos(-h_front, el),
        pos(h_back, el),
        pos(-h_back, el),
    ]
}

/// Nominal positions of a real speaker system's channels (for panning
/// missing channels in real-speaker mode). ITU-R BS.775 / Dolby guidance.
pub fn nominal_position(ch: Channel) -> Position {
    match ch {
        Channel::FrontLeft => pos(30.0, 0.0),
        Channel::FrontRight => pos(-30.0, 0.0),
        Channel::FrontCenter | Channel::Lfe => pos(0.0, 0.0),
        Channel::SideLeft => pos(100.0, 0.0),
        Channel::SideRight => pos(-100.0, 0.0),
        Channel::BackLeft => pos(145.0, 0.0),
        Channel::BackRight => pos(-145.0, 0.0),
        Channel::TopFrontLeft => pos(45.0, 45.0),
        Channel::TopFrontRight => pos(-45.0, 45.0),
        Channel::TopBackLeft => pos(135.0, 45.0),
        Channel::TopBackRight => pos(-135.0, 45.0),
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_symmetric() {
        for layout in Layout::ALL {
            let ps = positions(layout, &LayoutParams::default_for(layout));
            for (l, r) in [(FL, FR), (BL, BR), (SL, SR), (TFL, TFR), (TBL, TBR)] {
                assert_eq!(ps[l].azimuth_deg, -ps[r].azimuth_deg, "{}", layout.name());
                assert_eq!(ps[l].elevation_deg, ps[r].elevation_deg);
                assert!(ps[l].azimuth_deg >= 0.0, "left slots are on the left");
            }
            assert_eq!(ps[FC].azimuth_deg, 0.0);
        }
    }

    #[test]
    fn sliders_move_speakers() {
        let p = LayoutParams {
            front_angle_deg: 45.0,
            side_vs_rear: 1.0,
            ..LayoutParams::default()
        };
        let ps = positions(Layout::Surround51, &p);
        assert_eq!(ps[FL].azimuth_deg, 45.0);
        assert_eq!(ps[SL].azimuth_deg, 150.0);
        assert_eq!(ps[BL].azimuth_deg, 150.0);
    }

    #[test]
    fn back_center_width_for_61() {
        let p = LayoutParams {
            back_center_width_deg: 20.0,
            ..LayoutParams::default()
        };
        let ps = positions(Layout::Surround61, &p);
        assert_eq!(ps[BL].azimuth_deg, 170.0);
        assert_eq!(ps[BR].azimuth_deg, -170.0);
    }
}
