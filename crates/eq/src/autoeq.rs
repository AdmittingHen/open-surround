// SPDX-License-Identifier: AGPL-3.0-only
//! AutoEq / Equalizer APO `ParametricEQ.txt` import (plan 8.1).
//!
//! Accepted lines (case-insensitive, extra whitespace ignored):
//! ```text
//! Preamp: -6.2 dB
//! Filter 1: ON PK Fc 105 Hz Gain 3.4 dB Q 0.70
//! Filter 2: ON LSC Fc 105 Hz Gain 4.0 dB Q 0.70
//! Filter 3: ON HS Fc 10000 Hz Gain -2.0 dB
//! Filter 4: OFF PK Fc 2000 Hz Gain 1.0 dB Q 2.00
//! ```
//! Types: PK/PEQ, LS/LSC/LSQ, HS/HSC/HSQ, LP/LPQ, HP/HPQ, NO.

use crate::parametric::{Band, BandType, ParametricEq};

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Parse a `ParametricEQ.txt`. Unknown lines (comments, `Channel:` etc.) are
/// skipped; malformed filter lines are errors.
pub fn parse(text: &str) -> Result<ParametricEq, ParseError> {
    let mut eq = ParametricEq::default();
    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let line = raw.trim();
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("preamp:") {
            eq.preamp_db = number_before(rest, "db").ok_or_else(|| ParseError {
                line: line_no,
                message: format!("bad preamp: {line}"),
            })?;
        } else if lower.starts_with("filter")
            && lower.contains(':')
            && let Some(band) = parse_filter(&lower).map_err(|m| ParseError {
                line: line_no,
                message: m,
            })?
        {
            eq.bands.push(band);
        }
    }
    Ok(eq.clamped())
}

fn parse_filter(line: &str) -> Result<Option<Band>, String> {
    let body = line.split_once(':').map_or("", |(_, b)| b).trim();
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let enabled = match tokens.first() {
        Some(&"on") => true,
        Some(&"off") => false,
        _ => return Err(format!("expected ON/OFF: {line}")),
    };
    let ty = tokens.get(1).ok_or("missing filter type")?;
    let kind = match *ty {
        "pk" | "peq" => BandType::Peak,
        "ls" | "lsc" | "lsq" => BandType::LowShelf,
        "hs" | "hsc" | "hsq" => BandType::HighShelf,
        "lp" | "lpq" => BandType::LowPass,
        "hp" | "hpq" => BandType::HighPass,
        "no" => BandType::Notch,
        "none" => return Ok(None),
        other => return Err(format!("unsupported filter type: {other}")),
    };
    let value_after = |key: &str| -> Option<f32> {
        tokens
            .iter()
            .position(|t| *t == key)
            .and_then(|p| tokens.get(p + 1))
            .and_then(|v| v.parse().ok())
    };
    let freq = value_after("fc").ok_or("missing Fc")?;
    let gain = value_after("gain").unwrap_or(0.0);
    let q = value_after("q").unwrap_or(std::f32::consts::FRAC_1_SQRT_2);
    let mut band = Band::new(kind, freq, gain, q);
    band.enabled = enabled;
    Ok(Some(band))
}

fn number_before(s: &str, unit: &str) -> Option<f32> {
    s.split(unit).next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Preamp: -6.2 dB
Filter 1: ON LSC Fc 105 Hz Gain 5.2 dB Q 0.70
Filter 2: ON PK Fc 220 Hz Gain -3.1 dB Q 0.95
Filter 3: ON PK Fc 2500 Hz Gain 2.8 dB Q 1.80
Filter 4: OFF PK Fc 6000 Hz Gain -4.0 dB Q 3.00
Filter 5: ON HSC Fc 10000 Hz Gain -1.5 dB Q 0.70
Filter 6: ON HS Fc 12000 Hz Gain 1.0 dB
";

    #[test]
    fn parses_autoeq_output() {
        let eq = parse(SAMPLE).expect("parse");
        assert!((eq.preamp_db + 6.2).abs() < 1e-6);
        assert_eq!(eq.bands.len(), 6);
        assert_eq!(eq.bands[0].kind, BandType::LowShelf);
        assert!((eq.bands[1].gain_db + 3.1).abs() < 1e-6);
        assert!(!eq.bands[3].enabled);
        assert_eq!(eq.bands[5].kind, BandType::HighShelf);
        assert!((eq.bands[5].q - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    #[test]
    fn ignores_comments_and_channel_lines() {
        let eq = parse("# comment\nChannel: all\nPreamp: -1 dB\n").expect("parse");
        assert!(eq.bands.is_empty());
    }

    #[test]
    fn reports_bad_lines() {
        let err = parse("Filter 1: ON XYZ Fc 100 Hz").unwrap_err();
        assert_eq!(err.line, 1);
        assert!(err.message.contains("unsupported"));
        assert!(parse("Filter 1: ON PK Gain 3 dB").is_err());
    }

    #[test]
    fn recomputed_for_other_sample_rates() {
        let eq = parse(SAMPLE).expect("parse");
        let a = eq.response_db(2500.0, 44_100.0);
        let b = eq.response_db(2500.0, 96_000.0);
        assert!((a - b).abs() < 0.5, "same response at any rate: {a} vs {b}");
    }
}
