// SPDX-License-Identifier: AGPL-3.0-only
//! Sound-server control through `pactl` (works on PulseAudio and on
//! PipeWire's `pipewire-pulse`).

use std::process::Command;

use automode::PlayingApp;
use serde_json::Value;

use crate::{CHANNEL_MAP, SINK_DESCRIPTION, SINK_NAME};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PactlError(pub String);

impl std::fmt::Display for PactlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for PactlError {}

fn pactl(args: &[&str]) -> Result<String, PactlError> {
    let out = Command::new("pactl").args(args).output().map_err(|e| {
        PactlError(format!(
            "could not run pactl ({e}); install pulseaudio-utils / pipewire-pulse"
        ))
    })?;
    if !out.status.success() {
        return Err(PactlError(format!(
            "pactl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pactl_json(args: &[&str]) -> Result<Value, PactlError> {
    let mut full = vec!["-f", "json"];
    full.extend_from_slice(args);
    let text = pactl(&full)?;
    serde_json::from_str(&text).map_err(|e| PactlError(format!("unexpected pactl output: {e}")))
}

/// A sink's system volume as a linear gain (0 when muted), e.g. what the
/// volume keys set on the Open Surround device.
pub fn sink_gain(index: u32) -> Result<Option<f32>, PactlError> {
    Ok(parse_sink_gain(&pactl_json(&["list", "sinks"])?, index))
}

/// The sound server's volume scale is cubic: 50 % is 1/8 the amplitude.
pub fn parse_sink_gain(v: &Value, index: u32) -> Option<f32> {
    let sink = v
        .as_array()?
        .iter()
        .find(|s| s.get("index").and_then(Value::as_u64) == Some(u64::from(index)))?;
    if sink.get("mute").and_then(Value::as_bool) == Some(true) {
        return Some(0.0);
    }
    let vols: Vec<f64> = sink
        .get("volume")?
        .as_object()?
        .values()
        .filter_map(|c| c.get("value").and_then(Value::as_f64))
        .collect();
    if vols.is_empty() {
        return None;
    }
    let v = vols.iter().sum::<f64>() / vols.len() as f64 / 65536.0;
    Some(v.powi(3) as f32)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub default_sink: String,
    pub is_pipewire: bool,
}

pub fn server_info() -> Result<ServerInfo, PactlError> {
    let v = pactl_json(&["info"])?;
    let name = v["server_name"].as_str().unwrap_or_default().to_owned();
    Ok(ServerInfo {
        is_pipewire: name.contains("PipeWire"),
        version: v["server_version"].as_str().unwrap_or_default().to_owned(),
        default_sink: v["default_sink_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        name,
    })
}

/// A real output device (sink).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    pub description: String,
    pub channels: u32,
    pub sample_rate: u32,
    pub index: u32,
}

fn parse_sample_spec(spec: &str) -> (u32, u32) {
    // e.g. "s16le 2ch 44100Hz"
    let mut ch = 2;
    let mut rate = 48_000;
    for part in spec.split_whitespace() {
        if let Some(n) = part.strip_suffix("ch") {
            ch = n.parse().unwrap_or(ch);
        } else if let Some(n) = part.strip_suffix("Hz") {
            rate = n.parse().unwrap_or(rate);
        }
    }
    (ch, rate)
}

fn sinks() -> Result<Vec<OutputDevice>, PactlError> {
    let v = pactl_json(&["list", "sinks"])?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|s| {
                    let (channels, sample_rate) =
                        parse_sample_spec(s["sample_specification"].as_str().unwrap_or(""));
                    OutputDevice {
                        name: s["name"].as_str().unwrap_or_default().to_owned(),
                        description: s["description"].as_str().unwrap_or_default().to_owned(),
                        channels,
                        sample_rate,
                        index: s["index"].as_u64().unwrap_or(0) as u32,
                    }
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Real output devices (everything except Open Surround itself).
pub fn list_outputs() -> Result<Vec<OutputDevice>, PactlError> {
    Ok(sinks()?
        .into_iter()
        .filter(|s| s.name != SINK_NAME)
        .collect())
}

/// Pick the real device to play processed audio on. `requested` is the
/// user's choice (`None` = follow the system default). Never returns
/// Open Surround's own sink.
pub fn resolve_output(requested: Option<&str>) -> Result<String, PactlError> {
    let outputs = list_outputs()?;
    let pick = |name: &str| {
        outputs
            .iter()
            .find(|o| o.name == name)
            .map(|o| o.name.clone())
    };
    if let Some(n) = requested
        .filter(|r| !r.is_empty() && *r != SINK_NAME)
        .and_then(pick)
    {
        return Ok(n);
    }
    let default = server_info()?.default_sink;
    if let Some(n) = pick(&default) {
        // Remember the user's real default: once they make Open Surround the
        // default, this is where its sound should go.
        remember_real_output(&n);
        return Ok(n);
    }
    // The default is Open Surround itself: use the last real default.
    if let Some(n) = last_real_output().as_deref().and_then(pick) {
        return Ok(n);
    }
    outputs.first().map(|o| o.name.clone()).ok_or_else(|| {
        PactlError("no speakers or headphones found to send processed audio to".into())
    })
}

fn last_output_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/state"))
        })?;
    Some(base.join("opensurround").join("last-real-output"))
}

fn remember_real_output(name: &str) {
    if let Some(f) = last_output_file() {
        if std::fs::read_to_string(&f).ok().as_deref() == Some(name) {
            return;
        }
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, name);
    }
}

fn last_real_output() -> Option<String> {
    std::fs::read_to_string(last_output_file()?)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// The 12-channel "Open Surround" device.
#[derive(Debug)]
pub struct VirtualSink {
    pub index: u32,
    /// Module we loaded (unloaded on drop); `None` when reusing an existing one.
    module: Option<u32>,
    pub sample_rate: u32,
}

impl VirtualSink {
    /// Create the device at `sample_rate`, or reuse an existing one.
    pub fn ensure(sample_rate: u32) -> Result<Self, PactlError> {
        if let Some(existing) = sinks()?.into_iter().find(|s| s.name == SINK_NAME) {
            if existing.channels == 12 && existing.sample_rate == sample_rate {
                return Ok(Self {
                    index: existing.index,
                    module: None,
                    sample_rate,
                });
            }
            // Left over from an older run with other settings: replace it.
            remove_stale_sinks()?;
        }
        let rate = format!("rate={sample_rate}");
        let map = format!("channel_map={CHANNEL_MAP}");
        let props = format!(
            "sink_properties='device.description=\"{SINK_DESCRIPTION}\" device.icon_name=audio-speakers-symbolic application.id=org.bennas.opensurround'"
        );
        let module: u32 = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            &rate,
            "channels=12",
            &map,
            &props,
        ])?
        .trim()
        .parse()
        .map_err(|_| PactlError("load-module returned no index".into()))?;
        let index = sinks()?
            .into_iter()
            .find(|s| s.name == SINK_NAME)
            .map(|s| s.index)
            .ok_or_else(|| PactlError("virtual sink did not appear".into()))?;
        Ok(Self {
            index,
            module: Some(module),
            sample_rate,
        })
    }

    /// Monitor source name to capture from.
    pub fn monitor(&self) -> String {
        format!("{SINK_NAME}.monitor")
    }

    /// Make Open Surround the default output (optional, user choice).
    pub fn make_default(&self) -> Result<(), PactlError> {
        pactl(&["set-default-sink", SINK_NAME]).map(|_| ())
    }
}

impl Drop for VirtualSink {
    fn drop(&mut self) {
        if let Some(m) = self.module {
            let _ = pactl(&["unload-module", &m.to_string()]);
        }
    }
}

fn remove_stale_sinks() -> Result<(), PactlError> {
    let v = pactl_json(&["list", "modules"])?;
    for m in v.as_array().into_iter().flatten() {
        let is_ours = m["name"].as_str() == Some("module-null-sink")
            && m["argument"]
                .as_str()
                .is_some_and(|a| a.contains(&format!("sink_name={SINK_NAME}")));
        if is_ours && let Some(i) = m["index"].as_u64() {
            pactl(&["unload-module", &i.to_string()])?;
        }
    }
    Ok(())
}

/// Apps currently playing to Open Surround (for Auto mode).
/// An app's playback stream on Open Surround (one app may have several).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppStream {
    /// Sink-input index (unique while the stream exists).
    pub index: u32,
    pub app: PlayingApp,
    /// Process that plays it (to find its windows).
    pub pid: Option<u32>,
}

/// A playback stream's channel map ("mono", "front-left,front-right"…).
pub fn stream_channel_map(index: u32) -> Option<String> {
    let v = pactl_json(&["list", "sink-inputs"]).ok()?;
    v.as_array()?
        .iter()
        .find(|s| s["index"].as_u64() == Some(u64::from(index)))?["channel_map"]
        .as_str()
        .map(str::to_owned)
}

/// Apps playing to the Open Surround sink, one entry per stream.
pub fn app_streams(sink_index: u32) -> Result<Vec<AppStream>, PactlError> {
    let v = pactl_json(&["list", "sink-inputs"])?;
    Ok(parse_app_streams(&v, sink_index))
}

/// App streams on sink `sink_index` from `pactl -f json list sink-inputs`.
pub fn parse_app_streams(v: &serde_json::Value, sink_index: u32) -> Vec<AppStream> {
    let mut out = Vec::new();
    for s in v.as_array().into_iter().flatten() {
        if s["sink"].as_u64() != Some(u64::from(sink_index)) {
            continue;
        }
        let Some(index) = s["index"].as_u64().and_then(|i| u32::try_from(i).ok()) else {
            continue;
        };
        let props = &s["properties"];
        let get = |k: &str| props[k].as_str().map(str::to_owned);
        // Every stream on our sink must be captured, or it is not heard:
        // streams without app details (PipeWire-native routes such as a
        // player's own EQ path, ALSA plug-in streams) are named from what
        // they do have.
        let binary = [
            "application.process.binary",
            "application.id",
            "application.name",
            "node.name",
            "media.name",
        ]
        .iter()
        .find_map(|k| get(k).filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| format!("stream-{index}"));
        // Our own capture/playback streams are not "apps playing".
        let own = get("application.process.id")
            .is_some_and(|pid| pid == std::process::id().to_string())
            && get("application.name").as_deref() == Some(crate::APP_NAME);
        if own {
            continue;
        }
        let path = get("application.process.id")
            .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).ok())
            .map(|p| p.to_string_lossy().into_owned());
        out.push(AppStream {
            index,
            pid: get("application.process.id").and_then(|p| p.parse().ok()),
            app: PlayingApp {
                display_name: get("application.name")
                    .or_else(|| get("media.name"))
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| binary.clone()),
                id: binary,
                path,
                active: !s["corked"].as_bool().unwrap_or(false),
            },
        });
    }
    out
}

/// Apps playing to the Open Surround sink.
pub fn playing_apps(sink_index: u32) -> Result<Vec<PlayingApp>, PactlError> {
    Ok(app_streams(sink_index)?
        .into_iter()
        .map(|s| s.app)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stream_on_our_sink_is_listed() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[
            {"index": 10, "sink": 5, "corked": false, "properties": {
                "application.name": "Firefox", "application.process.binary": "firefox",
                "application.process.id": "4242"}},
            {"index": 11, "sink": 5, "corked": false, "properties": {
                "node.name": "spotifast-eq", "media.name": "Spotifast output",
                "media.class": "Stream/Output/Audio"}},
            {"index": 12, "sink": 5, "corked": true, "properties": {}},
            {"index": 13, "sink": 7, "corked": false, "properties": {
                "application.name": "Elsewhere"}}
        ]"#,
        )
        .expect("json");
        let s = parse_app_streams(&v, 5);
        assert_eq!(s.len(), 3, "streams on other sinks are skipped");
        assert_eq!((s[0].app.id.as_str(), s[0].pid), ("firefox", Some(4242)));
        assert_eq!(s[1].app.id, "spotifast-eq");
        assert_eq!(s[1].app.display_name, "Spotifast output");
        assert_eq!(s[2].app.id, "stream-12");
        assert!(!s[2].app.active);
    }

    #[test]
    fn parses_sample_specs() {
        assert_eq!(parse_sample_spec("s16le 2ch 44100Hz"), (2, 44_100));
        assert_eq!(parse_sample_spec("float32le 12ch 96000Hz"), (12, 96_000));
        assert_eq!(parse_sample_spec(""), (2, 48_000));
    }

    #[test]
    fn the_device_volume_is_read_as_a_gain() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"index":3,"mute":false,"volume":{"front-left":{"value":65536},"front-right":{"value":65536}}},
                {"index":7,"mute":false,"volume":{"front-left":{"value":32768},"front-right":{"value":32768}}},
                {"index":9,"mute":true,"volume":{"front-left":{"value":65536}}}]"#,
        )
        .expect("json");
        assert_eq!(parse_sink_gain(&v, 3), Some(1.0));
        assert_eq!(parse_sink_gain(&v, 7), Some(0.125));
        assert_eq!(parse_sink_gain(&v, 9), Some(0.0));
        assert_eq!(parse_sink_gain(&v, 4), None);
    }
}
