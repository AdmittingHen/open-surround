// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

const SR: f32 = 48_000.0;

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|s| s * s).sum()
}

/// Index of the first sample reaching 50 % of the absolute peak.
fn onset(x: &[f32]) -> usize {
    let peak = x.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    x.iter().position(|s| s.abs() >= 0.5 * peak).unwrap_or(0)
}

/// Magnitude (dB) of `x` at `freq` via a single-bin DFT.
fn mag_db(x: &[f32], freq: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (n, &s) in x.iter().enumerate() {
        let ph = -2.0 * std::f64::consts::PI * f64::from(freq) * n as f64 / f64::from(SR);
        re += f64::from(s) * ph.cos();
        im += f64::from(s) * ph.sin();
    }
    (20.0 * (re * re + im * im).sqrt().max(1e-12).log10()) as f32
}

#[test]
fn front_source_is_identical_in_both_ears() {
    let h = SphericalHead::new(HeadSize::Medium, SR).hrir(0.0, 0.0);
    for (l, r) in h.left.iter().zip(&h.right) {
        assert!((l - r).abs() < 1e-6);
    }
}

#[test]
fn left_right_symmetry() {
    let head = SphericalHead::new(HeadSize::Medium, SR);
    for (az, el) in [
        (30.0, 0.0),
        (110.0, 0.0),
        (150.0, 0.0),
        (45.0, 45.0),
        (135.0, 30.0),
    ] {
        let l = head.hrir(az, el);
        let r = head.hrir(-az, el).swapped();
        let err = l
            .left
            .iter()
            .zip(&r.left)
            .chain(l.right.iter().zip(&r.right))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-5, "az {az} el {el}: {err}");
    }
}

#[test]
fn lateral_source_has_realistic_itd_and_ild() {
    for size in HeadSize::ALL {
        let h = SphericalHead::new(size, SR).hrir(90.0, 0.0);
        let itd_us = (onset(&h.right) as f32 - onset(&h.left) as f32) / SR * 1e6;
        assert!(
            (450.0..800.0).contains(&itd_us),
            "{size:?}: ITD {itd_us} µs"
        );
        let ild = mag_db(&h.left, 4000.0) - mag_db(&h.right, 4000.0);
        assert!(ild > 6.0, "{size:?}: ILD at 4 kHz only {ild} dB");
        assert!(energy(&h.left) > energy(&h.right));
    }
}

#[test]
fn bigger_heads_have_bigger_itd() {
    let itd = |size| {
        let h = SphericalHead::new(size, SR).hrir(90.0, 0.0);
        onset(&h.right) as i32 - onset(&h.left) as i32
    };
    assert!(itd(HeadSize::Small) < itd(HeadSize::Large));
}

#[test]
fn front_is_roughly_flat_through_the_mids() {
    let h = SphericalHead::new(HeadSize::Medium, SR).hrir(0.0, 0.0);
    for f in [200.0, 500.0, 1000.0, 2000.0] {
        let db = mag_db(&h.left, f);
        assert!(db.abs() < 3.0, "{f} Hz: {db} dB");
    }
}

#[test]
fn front_back_and_elevation_differ() {
    let head = SphericalHead::new(HeadSize::Medium, SR);
    let diff = |a: &Hrir, b: &Hrir| {
        [3000.0, 6000.0, 9000.0, 12000.0]
            .iter()
            .map(|&f| (mag_db(&a.left, f) - mag_db(&b.left, f)).abs())
            .fold(0.0f32, f32::max)
    };
    let front = head.hrir(30.0, 0.0);
    let back = head.hrir(150.0, 0.0);
    let up = head.hrir(30.0, 45.0);
    assert!(diff(&front, &back) > 1.5, "front/back too similar");
    assert!(diff(&front, &up) > 1.5, "elevation too similar");
}

#[test]
fn all_supported_rates_produce_finite_irs() {
    for sr in [44_100.0, 48_000.0, 88_200.0, 96_000.0] {
        let head = SphericalHead::new(HeadSize::Medium, sr);
        let h = head.hrir(-120.0, 30.0);
        assert!(!h.is_empty());
        assert!(h.left.iter().chain(&h.right).all(|s| s.is_finite()));
        assert!((head.sample_rate() - sr).abs() < f32::EPSILON);
        // Same duration (~5.3 ms) at every rate.
        let ms = h.len() as f32 / sr * 1000.0;
        assert!((ms - 5.33).abs() < 0.1, "{sr}: {ms} ms");
    }
}

#[test]
fn invalid_sofa_is_rejected() {
    let err = SofaHrtf::from_bytes(b"not a sofa file", SR, "bad.sofa").unwrap_err();
    assert!(err.to_string().contains("SOFA"));
}

#[test]
fn optional_real_sofa_file() {
    // CI or developers can point this at a real file; skipped otherwise.
    let Ok(path) = std::env::var("OPENSURROUND_TEST_SOFA") else {
        return;
    };
    let sofa = SofaHrtf::open(&path, SR).expect("open SOFA");
    let h = sofa.hrir(90.0, 0.0);
    assert!(
        energy(&h.left) > energy(&h.right),
        "left source louder in left ear"
    );
}
