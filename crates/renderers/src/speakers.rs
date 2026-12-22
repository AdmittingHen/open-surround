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
    let mut out = [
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
    ];
    // Speakers moved by hand.
    for (o, s) in out.iter_mut().zip(&p.spots) {
        if let Some(s) = s {
            *o = pos(s.azimuth_deg, s.elevation_deg);
        }
    }
    out
}

/// Which virtual speakers a layout uses (for showing them to move).
/// Upmixed stereo/3.0 uses the fronts, centre and the side pair (plus the
/// front heights when height synthesis is on); real layouts use their own
/// channels (for beds whose surrounds may arrive on side or back channels,
/// the side pair stands for both: see [`twin_slot`]).
pub fn used_slots(layout: Layout, p: &LayoutParams) -> [bool; SLOTS] {
    let mut used = [false; SLOTS];
    match layout {
        Layout::Stereo | Layout::Stereo21 | Layout::Surround30 => {
            for s in [FL, FR, FC, SL, SR] {
                used[s] = true;
            }
            if p.height_synthesis > 0.0 {
                used[TFL] = true;
                used[TFR] = true;
            }
        }
        _ => {
            let set = layout.channel_sets()[0];
            for (u, ch) in used.iter_mut().zip(SLOT_CHANNELS) {
                *u = set.contains(ch);
            }
            if twin_slot(layout, SL).is_some() {
                // Show the side pair (their twins move with them).
                used[SL] = true;
                used[SR] = true;
                used[BL] = false;
                used[BR] = false;
            }
        }
    }
    used
}

/// For beds whose surround pair may arrive on side or back channels (both
/// rendered at one spot): the other slot of the pair, which moves with it.
pub fn twin_slot(layout: Layout, slot: usize) -> Option<usize> {
    let bed = matches!(
        layout,
        Layout::Quad40
            | Layout::Surround50
            | Layout::Surround51
            | Layout::Atmos512
            | Layout::Atmos514
    );
    match (bed, slot) {
        (true, SL) => Some(BL),
        (true, BL) => Some(SL),
        (true, SR) => Some(BR),
        (true, BR) => Some(SR),
        _ => None,
    }
}

/// Level of each virtual speaker from its distance (1 unless moved nearer
/// or farther by hand).
pub fn levels(p: &LayoutParams) -> [f32; SLOTS] {
    p.spots.map(|s| s.map_or(1.0, |s| s.clamped().level()))
}

/// Where each slot should sound from on real speakers: its standard spot,
/// unless moved by hand.
pub fn speaker_targets(p: &LayoutParams) -> [Position; SLOTS] {
    let mut out = SLOT_CHANNELS.map(nominal_position);
    for (o, s) in out.iter_mut().zip(&p.spots) {
        if let Some(s) = s {
            *o = pos(s.azimuth_deg, s.elevation_deg);
        }
    }
    out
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
mod placement_tests {
    use super::*;
    use crate::params::SpeakerSpot;

    #[test]
    fn moved_speakers_keep_their_new_spot_and_level() {
        let mut p = LayoutParams::default_for(Layout::Surround71);
        p.spots[SL] = Some(SpeakerSpot {
            azimuth_deg: 70.0,
            elevation_deg: 10.0,
            distance_m: 1.0,
        });
        let ps = positions(Layout::Surround71, &p);
        assert_eq!(ps[SL], pos(70.0, 10.0));
        assert_eq!(ps[SR], pos(-90.0, 0.0), "others stay on the sliders");
        let lv = levels(&p);
        assert!((lv[SL] - 2.0).abs() < 1e-6 && lv[SR] == 1.0);
        let t = speaker_targets(&p);
        assert_eq!(t[SL], pos(70.0, 10.0));
        assert_eq!(t[FL], nominal_position(Channel::FrontLeft));
    }

    #[test]
    fn each_layout_shows_the_speakers_it_uses() {
        let p = LayoutParams::default_for(Layout::Stereo);
        let u = used_slots(Layout::Stereo, &p);
        assert!(u[FL] && u[FR] && u[FC] && u[SL] && u[SR] && u[TFL] && !u[BL]);
        let p = LayoutParams::default_for(Layout::Surround51);
        let u = used_slots(Layout::Surround51, &p);
        assert!(u[FL] && u[FC] && u[SL] && u[SR] && !u[BL] && !u[BR] && !u[TFL]);
        assert_eq!(twin_slot(Layout::Surround51, SL), Some(BL));
        let p = LayoutParams::default_for(Layout::Atmos714);
        let u = used_slots(Layout::Atmos714, &p);
        assert!(u.iter().all(|x| *x), "7.1.4 uses every slot");
        assert_eq!(twin_slot(Layout::Surround71, SL), None);
    }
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
