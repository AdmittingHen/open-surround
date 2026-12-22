// SPDX-License-Identifier: AGPL-3.0-only
//! Head-related impulse responses (HRIRs) for Open Surround (plan section 7.4).
//!
//! Two sources implement [`HrtfSource`]:
//! - [`SphericalHead`]: a built-in analytic model (Brown & Duda, 1998:
//!   spherical-head shadow + Woodworth ITD + pinna echoes). It needs no
//!   measured data, so it carries no third-party license and is always
//!   available. Three head sizes map to the "small / medium / large" HRTF
//!   choices until a measured set (e.g. SADIE II) is license-checked and
//!   bundled.
//! - [`SofaHrtf`]: measured HRTFs loaded from a user `.sofa` file.
//!
//! Coordinate convention (same as SOFA): azimuth 0° = front, **positive =
//! left**, 90° = left, ±180° = behind; elevation 0° = ear level, 90° = above.
//! Interaural delays are baked into the returned impulse responses.

use std::f32::consts::PI;
use std::path::Path;

use realfft::RealFftPlanner;
use realfft::num_complex::Complex32;

/// A left/right impulse-response pair at a given sample rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Hrir {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl Hrir {
    pub fn len(&self) -> usize {
        self.left.len().max(self.right.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Mirror left/right (used to verify symmetry).
    pub fn swapped(&self) -> Hrir {
        Hrir {
            left: self.right.clone(),
            right: self.left.clone(),
        }
    }
}

/// Anything that can produce an HRIR pair for a direction.
pub trait HrtfSource: Send + Sync {
    /// Human-readable name for the UI.
    fn name(&self) -> &str;
    /// Sample rate of the returned impulse responses.
    fn sample_rate(&self) -> f32;
    /// HRIR for a far-field source at `azimuth_deg` / `elevation_deg`.
    fn hrir(&self, azimuth_deg: f32, elevation_deg: f32) -> Hrir;
}

/// Unit direction vector (x front, y left, z up).
pub fn direction(azimuth_deg: f32, elevation_deg: f32) -> [f32; 3] {
    let (az, el) = (azimuth_deg.to_radians(), elevation_deg.to_radians());
    [el.cos() * az.cos(), el.cos() * az.sin(), el.sin()]
}

/// Bundled head sizes (radius in metres).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HeadSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl HeadSize {
    pub const ALL: [HeadSize; 3] = [HeadSize::Small, HeadSize::Medium, HeadSize::Large];

    pub const fn radius_m(self) -> f32 {
        match self {
            HeadSize::Small => 0.080,
            HeadSize::Medium => 0.0875,
            HeadSize::Large => 0.095,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            HeadSize::Small => "Small head",
            HeadSize::Medium => "Medium head",
            HeadSize::Large => "Large head",
        }
    }
}

const SPEED_OF_SOUND: f32 = 343.0;
/// Ears sit slightly behind the head's left/right axis.
const EAR_AZIMUTH_DEG: f32 = 100.0;
/// Pinna echo model (Brown & Duda 1998, Table I): reflection coefficients and
/// delay parameters, delays in samples at 44.1 kHz.
const PINNA_RHO: [f32; 5] = [0.5, -1.0, 0.5, -0.25, 0.25];
const PINNA_A: [f32; 5] = [1.0, 5.0, 5.0, 5.0, 5.0];
const PINNA_B: [f32; 5] = [2.0, 4.0, 7.0, 11.0, 13.0];
const PINNA_D: [f32; 5] = [1.0, 0.5, 0.5, 0.5, 0.5];
/// The stereo pair the built-in HRTF is equalised for (degrees).
const STEREO_PAIR_DEG: f32 = 30.0;
/// Scale of the pinna echoes (1.0 = paper values; lower is smoother).
const PINNA_STRENGTH: f32 = 0.6;

/// Built-in analytic HRTF (Brown & Duda spherical head + pinna model).
#[derive(Debug, Clone)]
pub struct SphericalHead {
    size: HeadSize,
    sample_rate: f32,
    fft_len: usize,
    ir_len: usize,
    name: String,
    /// Equalisation so a stereo pair at ±30° sounds neutral: the inverse of
    /// their average response (both ears, pinna included), smoothed. The
    /// same for every direction, so it keeps every direction cue; it
    /// removes the colouring they share (pinna-echo peaks around 4.5, 8
    /// and 13.5 kHz and the head's treble lift), which made 3–9 kHz harsh.
    eq: Vec<f32>,
}

impl SphericalHead {
    pub fn new(size: HeadSize, sample_rate: f32) -> Self {
        assert!(sample_rate >= 8_000.0, "sample rate too low");
        let ir_len = ((256.0 * sample_rate / 48_000.0).round() as usize).max(64);
        let fft_len = (ir_len * 4).next_power_of_two();
        let mut me = Self {
            size,
            sample_rate,
            fft_len,
            ir_len,
            name: format!("Built-in: {}", size.label()),
            eq: Vec::new(),
        };
        me.eq = me.stereo_pair_eq();
        me
    }

    /// Inverse of the power response of a ±30° pair (both ears), smoothed
    /// over a third of an octave so the correction never follows a single
    /// narrow notch.
    fn stereo_pair_eq(&self) -> Vec<f32> {
        let bins = self.fft_len / 2 + 1;
        let pinna_norm = self.pinna_norm();
        let mut avg = vec![0.0f32; bins];
        for az in [STEREO_PAIR_DEG, -STEREO_PAIR_DEG] {
            let dir = direction(az, 0.0);
            for left in [true, false] {
                let theta = self.incidence(dir, left);
                for (k, p) in avg.iter_mut().enumerate() {
                    let w = self.bin_omega(k);
                    let h = self.shadow(w, theta) * self.pinna(w, az, 0.0) * pinna_norm;
                    *p += h.norm_sqr() / 4.0;
                }
            }
        }
        let hz = |k: usize| k as f32 * self.sample_rate / self.fft_len as f32;
        (0..bins)
            .map(|k| {
                let f = hz(k).max(20.0);
                let (lo, hi) = (f / 2f32.powf(1.0 / 6.0), f * 2f32.powf(1.0 / 6.0));
                let (mut sum, mut n) = (0.0f32, 0usize);
                for (j, a) in avg.iter().enumerate() {
                    let fj = hz(j);
                    if fj >= lo && fj <= hi {
                        sum += a;
                        n += 1;
                    }
                }
                let smooth = if n == 0 { avg[k] } else { sum / n as f32 };
                1.0 / smooth.sqrt().max(1e-3)
            })
            .collect()
    }

    /// Keeps the pinna echoes from changing the overall level.
    fn pinna_norm(&self) -> f32 {
        1.0 / (1.0 + PINNA_RHO.iter().sum::<f32>() * PINNA_STRENGTH)
            .abs()
            .max(0.5)
    }

    pub fn size(&self) -> HeadSize {
        self.size
    }

    fn radius(&self) -> f32 {
        self.size.radius_m()
    }

    fn bin_omega(&self, k: usize) -> f32 {
        2.0 * PI * k as f32 * self.sample_rate / self.fft_len as f32
    }

    /// Angle (radians) between the source direction and the given ear's axis.
    fn incidence(&self, dir: [f32; 3], left: bool) -> f32 {
        let a = EAR_AZIMUTH_DEG.to_radians();
        let ear = [a.cos(), if left { a.sin() } else { -a.sin() }, 0.0];
        let dot = dir[0] * ear[0] + dir[1] * ear[1] + dir[2] * ear[2];
        dot.clamp(-1.0, 1.0).acos()
    }

    /// Head-shadow filter H(ω, θ) (one pole, one zero).
    fn shadow(&self, omega: f32, theta: f32) -> Complex32 {
        const ALPHA_MIN: f32 = 0.1;
        const THETA_MIN_DEG: f32 = 150.0;
        let w0 = SPEED_OF_SOUND / self.radius();
        let alpha = (1.0 + ALPHA_MIN / 2.0)
            + (1.0 - ALPHA_MIN / 2.0) * (theta.to_degrees() / THETA_MIN_DEG * PI).cos();
        let x = omega / (2.0 * w0);
        Complex32::new(1.0, alpha * x) / Complex32::new(1.0, x)
    }

    /// Woodworth ITD for one ear, seconds, offset to be ≥ 0.
    fn ear_delay(&self, theta: f32) -> f32 {
        let t = self.radius() / SPEED_OF_SOUND;
        let d = if theta < PI / 2.0 {
            -t * theta.cos()
        } else {
            t * (theta - PI / 2.0)
        };
        d + t
    }

    /// Pinna response for a source azimuth/elevation (same model for both ears).
    fn pinna(&self, omega: f32, azimuth_deg: f32, elevation_deg: f32) -> Complex32 {
        let az = wrap_deg(azimuth_deg).to_radians();
        let el = elevation_deg.clamp(-90.0, 90.0);
        let mut h = Complex32::new(1.0, 0.0);
        for n in 0..5 {
            let tau_samples_44k =
                PINNA_A[n] * (az / 2.0).cos() * (PINNA_D[n] * (90.0 - el)).to_radians().sin()
                    + PINNA_B[n];
            let tau = tau_samples_44k / 44_100.0;
            h += Complex32::from_polar(PINNA_RHO[n] * PINNA_STRENGTH, -omega * tau);
        }
        h
    }
}

fn wrap_deg(d: f32) -> f32 {
    let mut x = (d + 180.0) % 360.0;
    if x < 0.0 {
        x += 360.0;
    }
    x - 180.0
}

impl HrtfSource for SphericalHead {
    fn name(&self) -> &str {
        &self.name
    }

    fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    fn hrir(&self, azimuth_deg: f32, elevation_deg: f32) -> Hrir {
        let dir = direction(azimuth_deg, elevation_deg);
        let mut planner = RealFftPlanner::<f32>::new();
        let c2r = planner.plan_fft_inverse(self.fft_len);
        let bins = self.fft_len / 2 + 1;
        // Pinna echoes scale with the measured 44.1 kHz delays; normalise the
        // overall level so the pinna does not change loudness on average.
        let pinna_norm = self.pinna_norm();

        let make_ear = |left: bool| -> Vec<f32> {
            let theta = self.incidence(dir, left);
            let delay = self.ear_delay(theta);
            let mut spec: Vec<Complex32> = (0..bins)
                .map(|k| {
                    let w = self.bin_omega(k);
                    self.shadow(w, theta)
                        * self.pinna(w, azimuth_deg, elevation_deg)
                        * pinna_norm
                        * Complex32::from_polar(self.eq[k], -w * delay)
                })
                .collect();
            spec[0].im = 0.0;
            spec[bins - 1].im = 0.0;
            let mut time = vec![0.0f32; self.fft_len];
            c2r.process(&mut spec, &mut time)
                .expect("buffer sizes match plan");
            let scale = 1.0 / self.fft_len as f32;
            let mut ir: Vec<f32> = time[..self.ir_len].iter().map(|s| s * scale).collect();
            // Fade out the last quarter to avoid truncation clicks.
            let fade = self.ir_len / 4;
            for i in 0..fade {
                let g = 0.5 * (1.0 + (PI * i as f32 / fade as f32).cos());
                ir[self.ir_len - fade + i] *= g;
            }
            ir
        };

        let left = make_ear(true);
        let right = make_ear(false);
        Hrir { left, right }
    }
}

/// Error loading a SOFA file.
#[derive(Debug)]
pub struct SofaError(pub String);

impl std::fmt::Display for SofaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not load SOFA file: {}", self.0)
    }
}

impl std::error::Error for SofaError {}

/// Measured HRTFs from a SOFA file, resampled to the engine rate.
pub struct SofaHrtf {
    sofa: sofar::reader::Sofar,
    name: String,
    radius: f32,
}

impl std::fmt::Debug for SofaHrtf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SofaHrtf")
            .field("name", &self.name)
            .finish()
    }
}

impl SofaHrtf {
    pub fn open(path: impl AsRef<Path>, sample_rate: f32) -> Result<Self, SofaError> {
        let path = path.as_ref();
        let sofa = sofar::reader::OpenOptions::new()
            .sample_rate(sample_rate)
            .normalized(true)
            .open(path)
            .map_err(|e| SofaError(format!("{e:?}")))?;
        let name = path
            .file_name()
            .map_or_else(|| "SOFA".to_owned(), |n| n.to_string_lossy().into_owned());
        Self::from_sofar(sofa, name)
    }

    pub fn from_bytes(bytes: &[u8], sample_rate: f32, name: &str) -> Result<Self, SofaError> {
        let sofa = sofar::reader::OpenOptions::new()
            .sample_rate(sample_rate)
            .normalized(true)
            .open_data(bytes)
            .map_err(|e| SofaError(format!("{e:?}")))?;
        Self::from_sofar(sofa, name.to_owned())
    }

    fn from_sofar(sofa: sofar::reader::Sofar, name: String) -> Result<Self, SofaError> {
        if sofa.filter_len() == 0 {
            return Err(SofaError("file contains no impulse responses".into()));
        }
        let lookup = sofa.lookup();
        let radius = ((lookup.radius_min + lookup.radius_max) * 0.5).max(0.1);
        Ok(Self { sofa, name, radius })
    }
}

impl HrtfSource for SofaHrtf {
    fn name(&self) -> &str {
        &self.name
    }

    fn sample_rate(&self) -> f32 {
        self.sofa.sample_rate()
    }

    fn hrir(&self, azimuth_deg: f32, elevation_deg: f32) -> Hrir {
        let [x, y, z] = direction(azimuth_deg, elevation_deg);
        let mut f = sofar::reader::Filter::new(self.sofa.filter_len());
        self.sofa
            .filter(x * self.radius, y * self.radius, z * self.radius, &mut f);
        let sr = self.sample_rate();
        let bake = |ir: &[f32], delay_s: f32| -> Vec<f32> {
            let d = (delay_s * sr).round().max(0.0) as usize;
            let mut out = vec![0.0; d];
            out.extend_from_slice(ir);
            out
        };
        Hrir {
            left: bake(&f.left, f.ldelay),
            right: bake(&f.right, f.rdelay),
        }
    }
}

#[cfg(test)]
mod tests;
