# Open Surround — Implementation Plan

> **For the AI implementing this:** This document is the complete, agreed specification. Every decision in section 2 was made by the project owner — do not change them without asking. Items marked **(proposed, tunable)** are starting values you may adjust during listening tests. Items marked **(verify)** must be checked against current documentation before relying on them. Work milestone by milestone (section 14) and meet each milestone's acceptance criteria before moving on.

---

## 1. Overview

**Open Surround** is an open-source, cross-platform (Windows, macOS, Linux) desktop app written in Rust that creates a "Dolby Atmos–like" spatial soundscape.

- It appears to the OS as **its own output device** ("Open Surround"). Apps that send audio to it are processed; everything else is untouched.
- It accepts **stereo and multichannel input up to 7.1.4**, detects the layout, and applies a **layout-specific interpretation method with its own sliders**.
- It renders to **headphones (binaural HRTF)**, **stereo speakers (crosstalk cancellation)**, or **real surround speakers** (user setting).
- It has **unlimited parametric EQ slots**, **Music / Game / Movie dynamic EQ presets**, and an **Auto mode** that switches presets based on which app is playing.
- **Mono input is not supported**: the app shows an error and passes audio through unprocessed.

### 1.1 Important limits (state these honestly in the README and UI)

1. This is **not** Dolby Atmos. Atmos object metadata and TrueHD/E-AC-3 JOC decoding are proprietary. Open Surround spatializes **decoded PCM channel layouts**.
2. The app never sees codecs — the OS/player decodes before audio reaches any device. "Higher codec" support therefore means **higher channel layouts** (2.0 → 7.1.4).
3. OS mixers mix all apps into the device's single fixed format, so **layout is detected from channel activity**, not stream format (section 6).

### 1.2 Non-goals

- No head tracking.
- No decoding of Dolby/DTS bitstreams.
- No processing of audio not sent to the Open Surround device (except Windows "Direct" mode, section 5.1.2, which processes a chosen real device).

---

## 2. Locked decisions (owner-approved)

| Topic | Decision |
|---|---|
| Name | **Open Surround**. Crate prefix `open-surround`, preset format string `opensurround.preset`. App ID (all platforms): **`org.bennas.opensurround`** — macOS app bundle ID, Flatpak/desktop-file ID, Windows AppUserModelID. Sub-components append a suffix: HAL plug-in `org.bennas.opensurround.driver`, Windows APO/driver components `org.bennas.opensurround.apo` / `.driver`. All lowercase. **Never change after first release.** |
| License | **GNU AGPLv3 (`AGPL-3.0-only`)** for the app and all `crates/`. Anyone may use, modify and redistribute; modified versions (including ones offered over a network) must stay open under AGPLv3. Sections 15–16 of the license disclaim warranty and liability, so the owner is not responsible for others' edits. Every source file gets `// SPDX-License-Identifier: AGPL-3.0-only`. Dependencies must be AGPL-compatible (MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0, LGPL, GPLv3, AGPLv3); enforce with `cargo-deny`. Drivers are separate programs with their own licenses (see 3.1). |
| Output modes | User setting: **Headphones (binaural)**, **Stereo speakers (crosstalk cancellation)**, **Real surround speakers (pass-through + bass management + upmix)**. |
| HRTF | Bundled sets (small / medium / large head) **plus** user-loadable `.sofa` files. |
| Head tracking | Off / not implemented. |
| Input path | Only audio sent to the Open Surround output device. |
| Mono | Error shown for true mono, dual-mono (identical L/R), and center-only. Audio **passes through unprocessed** while the error is shown. |
| Layouts | All 12: 2.0, 2.1, 3.0, 4.0, 5.0, 5.1, 6.1, 7.1, 5.1.2, 5.1.4, 7.1.2, 7.1.4. Any layout renders to any output mode (e.g. 7.1.4 → stereo headphones). |
| Unknown layouts | Snap to nearest supported layout; show a notification warning of possibly reduced quality, with buttons **[Stop until format changes]** and **[Dismiss]**. |
| Formats | 44.1 / 48 / 88.2 / 96 kHz; 16-bit, 24-bit, 32-bit float. Internal processing f32. |
| EQ slots | **Unlimited**, **parametric**. |
| Headphone correction | AutoEq parametric profiles (`ParametricEQ.txt`, Equalizer APO format) as a separate stage. |
| Dynamic presets | Music, Game, Movie — **fully editable** plus an **Intensity** slider. |
| Auto mode | Detects the playing app by **known app names** (built-in database) + **user per-app overrides**. **Hard switch** between presets. When multiple categories play at once: **user-selectable priority order**. Unknown apps: **user-selected fallback preset**. |
| Platforms | Windows 10 & 11; **macOS 15 Sequoia and newer** (oldest Apple-supported release as of Dec 2026; raise the minimum when Apple drops Sequoia); Linux with **PipeWire and PulseAudio**. |
| GUI | **iced** (Elm-style). Latest known: iced 0.14 (verify). |
| App shell | Main window **and** tray icon. Tray only indicates "running" and offers **Open** / **Quit**. **Start at login.** |
| Latency | Target ≤ 10 ms (Low-latency mode); hard maximum 20–40 ms (Quality mode). |
| Presets | **JSON**, shareable (import/export). |
| macOS distribution | **Unsigned** (no paid Apple Developer membership). Ad-hoc code signature only. |
| Windows | Three user-selectable modes: **Standard** (third-party virtual cable), **Direct** (APO on real device), **Advanced** (test-signed driver: Open Surround driver **or** Scream — user's choice). See section 5.1. |
| Free driver signing (SignPath Foundation) | **Parked.** Revisit only if the three Windows modes fail in practice. |

---

## 3. Architecture

```
┌──────────── GUI process (iced) ─────────────────────────────────────────┐
│ Layout badge · Mono banner · Unknown-layout notification · EQ slots ·   │
│ Dynamic presets · Auto mode · Global sliders · Per-layout sliders ·     │
│ Device capabilities panel · Settings · Tray icon                        │
└──────────────▲─────────────────────────────────────┬─────────────────────┘
               │ lock-free parameter updates (atomics + rtrb ring buffer) │
┌──────────────┴─────────────────────────────────────▼─────────────────────┐
│ DSP ENGINE (pure Rust, no OS code)                                       │
│ Input (12ch) → Layout detect → [mono? → bypass] → Layout interpreter →  │
│ Spatial renderer (output mode) → Headphone correction → User EQ slot →  │
│ Dynamic preset → Limiter → Drift/SRC → Output                            │
└──────────────▲─────────────────────────────────────┬─────────────────────┘
┌──────────────┴─────────────────────────────────────▼─────────────────────┐
│ PLATFORM I/O (trait AudioBackend; one impl per OS / mode)                │
│ Windows: Standard (cable) | Direct (APO) | Advanced (OS driver / Scream) │
│ macOS:   AudioServerPlugIn virtual device (C) → app → real device        │
│ Linux:   PipeWire Audio/Sink node | PulseAudio null-sink monitor         │
└──────────────────────────────────────────────────────────────────────────┘
```

### 3.1 Repository layout

```
open-surround/
├─ crates/
│  ├─ dsp-core/            # buffers, biquads, FFT helpers, limiter, SRC wrapper
│  ├─ layout-detect/       # channel activity, mono/dual-mono, nearest-layout snapping
│  ├─ renderers/           # per-layout interpreters + binaural / XTC / speaker renderers
│  ├─ eq/                  # parametric EQ, dynamic EQ, presets engine
│  ├─ autoeq-import/       # ParametricEQ.txt parser
│  ├─ automode/            # app detection → category → preset; known-apps DB
│  ├─ presets/             # serde models, JSON import/export, versioning/migration
│  ├─ ipc/                 # shared-memory ring buffers (driver ↔ app), control messages
│  ├─ platform-linux/      # PipeWire + PulseAudio backends
│  ├─ platform-macos/      # HAL plug-in client side, client-PID info
│  ├─ platform-windows/    # Standard / Direct / Advanced backends
│  │  └─ apo/              # Direct-mode APO (Rust COM DLL)
│  └─ app/                 # iced GUI, tray, autostart, settings
├─ drivers/
│  ├─ macos-hal/           # C AudioServerPlugIn, fork of BlackHole (GPLv3)
│  └─ windows-opensurround/# fork of MIT Virtual Audio Driver (SYSVAD-derived)
├─ data/
│  ├─ hrtf/                # bundled .sofa files (license-checked)
│  ├─ known-apps.json
│  └─ default-presets/*.json
├─ tests/golden/           # input WAVs + expected outputs
├─ .github/workflows/      # CI, screenshots, installers, releases (section 19)
├─ packaging/              # installer configs/scripts per OS (section 18)
├─ deny.toml               # cargo-deny license/advisory policy
├─ LICENSE                 # AGPLv3 full text
├─ THIRD_PARTY_NOTICES.md
```

**Licensing of separate components:**
- `crates/` and the app: AGPL-3.0-only.
- `drivers/macos-hal`: GPLv3 (inherited from BlackHole). GPLv3 and AGPLv3 explicitly allow combination (section 13 of each), and the plug-in is a separate program anyway.
- `drivers/windows-opensurround`: MIT + MS-PL (inherited from Virtual Audio Driver / SYSVAD). MS-PL is not GPL-compatible, so this driver must remain a **separate program** that talks to the app only through shared memory / device I/O — never linked into the app. Keep its own LICENSE files in its folder.
- Scream: not redistributed in source form by us; users install it or we ship the upstream signed/unsigned binary with its MS-PL license as a separate program.
- Bundled data (HRTF, AutoEq profiles): keep original licenses and attributions in THIRD_PARTY_NOTICES.


### 3.2 Candidate crates (verify current versions before use)

| Purpose | Crate | Notes |
|---|---|---|
| Device I/O | `cpal` | ~0.18.x at time of planning. |
| HRTF / SOFA | `sofar` | Pure-Rust SOFA reader with uniformly partitioned convolution renderer (0.3.x). |
| Resampling / drift | `rubato` | Adaptive ratio for clock-drift correction. |
| FFT | `realfft` / `rustfft` | Upmix + analysis. |
| Lock-free queues | `rtrb` | GUI ↔ audio thread. |
| RT-safety check | `assert_no_alloc` | In debug/test builds on the audio thread. |
| Serialization | `serde`, `serde_json` | Presets. |
| GUI | `iced` | Elm architecture. |
| Tray | `tray-icon` (or equivalent) | Minimal tray. |
| Autostart | `auto-launch` (or OS-native) | Registry Run key / SMAppService / XDG autostart. |
| Linux audio | `pipewire` (pipewire-rs), `libpulse-binding` | |
| Windows | `windows` (windows-rs), `wasapi` | COM, WASAPI, session enumeration. |
| macOS | `objc2-core-audio` | Device/stream properties. |

---

## 4. Virtual output device — common requirements

On every OS/mode where possible, the device:

- Is named **"Open Surround"** (except third-party cable / Scream modes — see below).
- Advertises **12 channels (7.1.4)** with standard speaker positions: FL, FR, FC, LFE, BL, BR, SL, SR, TFL, TFR, TBL, TBR.
- Supports 44.1 / 48 / 88.2 / 96 kHz and 16 / 24 / 32f bit.
- Hands audio to the app through the lowest-latency path available.

**Clock drift:** the virtual device clock and the real output device clock differ. Use an adaptive resampler (`rubato`) controlled by a PI loop on ring-buffer fill level. The same stage converts sample rate when input and output rates differ (e.g. 96 kHz in, 48 kHz out).

---

## 5. Platform backends

### 5.1 Windows (10 & 11)

Settings → Audio → **Windows device mode**: Standard / Direct / Advanced.

Background (verify): since Windows 10, kernel-mode drivers must be signed through Microsoft's Hardware Dev Center, which requires a paid EV certificate; since April 2026, cross-signed CAs are no longer trusted by default for kernel drivers. The owner chose not to buy an EV certificate, hence the three modes below.

#### 5.1.1 Standard (default) — third-party virtual cable

- **In-app setup wizard:**
  1. List supported third-party virtual cable products with links to their **official** download pages (do not bundle installers — vendor licenses).
  2. Detect installation (enumerate render endpoints, match known names).
  3. Optionally guide the user to set the cable's speaker configuration to 7.1 (open the Sound control panel page).
  4. Guide per-app routing (Windows "App volume and device preferences") or setting the cable as default output.
  5. Guide renaming the cable endpoint in Sound settings (optional).
  6. Pick the real output device in Open Surround.
- **Capture:** WASAPI loopback on the cable's render endpoint, or the cable's paired capture endpoint (prefer whichever gives lower latency; measure).
- **Do not hard-code capabilities per product** — probe them (section 5.4).

#### 5.1.2 Direct — APO on the real device

- Open Surround's processing runs as a system-effect **Audio Processing Object** inside the Windows audio engine (`audiodg.exe`) on the user's chosen real device, the same way Equalizer APO works.
- Implemented in Rust as a COM DLL (`crates/platform-windows/apo`) using `windows-rs`. Strict real-time rules: no allocation, no locks, no blocking, no panics across the FFI boundary in the processing call.
- Zero added latency. EQ and dynamic presets work normally.
- Surround input only if the real device's speaker configuration allows 5.1/7.1; stereo-only headphones fall back to stereo upmix.
- Wizard checks whether the device driver allows third-party APOs; if blocked (common with customized OEM drivers on Windows 11), say so and recommend Standard mode.
- Requires admin once (register COM object, configure endpoint FX properties) and a restart of the Windows Audio service. Provide a full uninstall/revert.
- Settings exchange between GUI and APO via a shared-memory region or named pipe (no registry writes in the audio path).
- **(verify)** current APO registration requirements on Windows 11 24H2+.

#### 5.1.3 Advanced — test-signed driver

- Hidden behind a warning screen the user must acknowledge, listing:
  - Secure Boot must be disabled.
  - Have the BitLocker recovery key ready (boot config changes can trigger recovery).
  - Windows shows a "Test Mode" desktop watermark.
  - Several anti-cheat systems refuse to run in test mode.
  - Reduced system security.
- **One-click enable:** elevate, `bcdedit /set testsigning on`, install driver (pnputil), prompt reboot.
- **One-click revert:** uninstall driver, `bcdedit /set testsigning off`, prompt reboot.
- **User chooses the driver:**
  - **Open Surround driver** (`drivers/windows-opensurround`): fork of the MIT-licensed VirtualDrivers "Virtual Audio Driver" (derived from Microsoft's SYSVAD sample; MS-PL portions noted in THIRD_PARTY_NOTICES). Named "Open Surround", 12 channels (7.1.4 mask), audio handed to the app via a **shared-memory ring buffer** for lowest latency.
  - **Scream** (MS-PL): send to `127.0.0.1` via unicast (registry `UnicastIPv4` / `UnicastPort`). Packets: 5-byte header (byte 0 rate: bit 7 selects 44.1 vs 48 kHz base, other bits multiplier; byte 1 bit width; byte 2 channel count; bytes 3–4 channel mask) + up to 1152 bytes PCM. Receiver buffers ~4 packets. Limited to 7.1; device keeps the Scream name. **(verify packet format against current Scream source.)**

#### 5.1.4 Windows notes

- Height channels: many PC games only emit height via Windows Spatial Sound (Windows Sonic / Dolby Atmos / DTS Headphone:X), which third parties cannot register as a provider. Expect most games to deliver ≤ 7.1 to a normal device. Document this in the UI.
- Auto mode app detection: `IAudioSessionManager2` on the active endpoint → sessions with PIDs, state, and `IAudioMeterInformation` peak levels.

### 5.2 macOS (15 Sequoia+)

- **Driver:** AudioServerPlugIn in C (`drivers/macos-hal`), a **fork of BlackHole** (GPLv3 — now license-compatible because the project is AGPLv3; BlackHole only requires a commercial license for non-GPLv3 projects). Rename device to "Open Surround", bundle ID `org.bennas.opensurround.driver`, configure 12 channels and the supported rates, keep GPLv3 headers and credit Existential Audio.
- Device exposes a 12-channel output stream and a loopback input stream the app reads (shared memory ring buffer).
- The plug-in records each client's **process ID and bundle ID** (from client info on add-client) and publishes them to the app for Auto mode.
- **Unsigned distribution:** ad-hoc sign all binaries (`codesign -s -`; Apple Silicon requires at least ad-hoc). Installer (`.pkg`) needs admin to place the plug-in in `/Library/Audio/Plug-Ins/HAL` and restart `coreaudiod`. Document the Gatekeeper flow: System Settings → Privacy & Security → **Open Anyway**.
- Output: app plays processed audio to the user-selected real device (cpal / Core Audio).

### 5.3 Linux (PipeWire and PulseAudio)

- **PipeWire:** the app registers itself as an `Audio/Sink` node named "Open Surround" with `audio.position = [FL FR FC LFE RL RR SL SR TFL TFR TRL TRR]` and PipeWire channel upmixing disabled for this node. Then outputs to the chosen real sink. App detection via node properties (`application.process.binary`, `application.name`).
- **PulseAudio:** load `module-null-sink` with a 12-channel map and a friendly description "Open Surround"; capture `<sink>.monitor`; app detection via sink-input properties.
- Choose backend at runtime (PipeWire preferred if present).

### 5.4 Device capabilities panel (all OSes, all modes)

Shows:
- Active mode and device; device type (Open Surround driver / third-party cable / Scream / APO / PipeWire / PulseAudio / HAL plug-in); signed/unsigned.
- All 12 layouts with ✔ available / ✖ unavailable + reason (e.g. "cable max 8 channels").
- Supported sample rates and bit depths (probed, e.g. via `IsFormatSupported` for each candidate format; mix format; property stores).
- Current OS speaker configuration.
- Estimated added latency (from buffer sizes) and measured latency when available.
- Warning banner when settings and capabilities conflict (e.g. "7.1.4 selected but this device stops at 7.1").

---

## 6. Layout detection & mono handling

- Device always delivers 12 channels. A channel is **active** when its RMS exceeds **−60 dBFS** **(proposed, tunable)**.
- Detected layout = smallest supported layout covering every channel active within the last **3 s** **(proposed, tunable)** hold window.
- **Unknown patterns** (e.g. rears only) → snap to the nearest supported layout (minimum superset; ties broken toward fewer channels), show notification: "Unsupported channel layout detected — playing as ‹layout›. Quality may be reduced." Buttons **[Stop until format changes]** (mute output until the active-channel pattern changes) and **[Dismiss]**.
- **Mono / dual-mono / center-only** → error when for ≥ **2 s** while signal > −60 dBFS **(proposed, tunable)**:
  - only one channel active, or
  - energy(L−R) ≤ energy(L+R) − **80 dB**, or
  - only FC active.
  - Silence never triggers it.
  - Banner: *"Mono audio isn't supported. Play stereo or multichannel content."*
  - **Audio passes through unprocessed** (no spatial, EQ, dynamic EQ, or limiter). Only drift/SRC still runs.
  - Banner clears 1 s after valid stereo/multichannel content returns.
- UI shows a badge: "Detected: 5.1" etc.

---

## 7. Rendering

### 7.1 Layout interpreters (each has its own slider panel)

| Layout family | Method | Sliders |
|---|---|---|
| 2.0 / 2.1 | Upmix. **Low-latency mode:** time-domain passive matrix. **Quality mode:** STFT center & ambience extraction (correlation-based). | Center extraction, Ambience → rear, Stereo width, Front angle, Rear delay (ms), Height synthesis; 2.1 adds LFE crossover (Hz) & LFE gain |
| 3.0 | Real center + stereo ambience extraction | Center level, Front angle, Ambience → rear |
| 4.0 / 5.0 / 5.1 | Direct virtual speakers | Dialog (center) level, Front angle, Surround angle, Side vs rear placement, LFE gain & crossover, Height synthesis |
| 6.1 / 7.1 | Direct; back-center split to phantom pair | Side angle, Rear angle, Rear spread, Back-center width (+ 5.1 controls) |
| 5.1.2 / 5.1.4 / 7.1.2 / 7.1.4 | Real heights at elevated HRTF positions | Height elevation angle, Height level, Front/rear height spread (+ base layout controls) |

Height synthesis (non-height layouts) = ambience-derived signal placed at elevated virtual speakers — the core of the "Atmos-like" effect.

### 7.2 Global sliders (all layouts)

Surround intensity (0 % = plain downmix, 100 % = full virtualization), Room size, Room mix, Virtual distance, Height strength, Bass-management crossover, Crossfeed, HRTF set, Output gain. Soft limiter always on (except mono bypass).

### 7.3 Output modes

- **Headphones:** each virtual speaker convolved with HRTF pair (`sofar`, uniformly partitioned convolution), summed to L/R.
- **Stereo speakers:** crosstalk cancellation; extra sliders: Speaker angle, XTC strength.
- **Real surround speakers:** map to the real device's channels; per-speaker level & delay; bass management; toggle "Virtualize missing speakers" (render absent channels via phantom/HRTF techniques).

### 7.4 HRTF data

- **Built-in default:** an analytic spherical-head HRTF (Brown & Duda model: head shadow, Woodworth ITD, pinna echoes) in small / medium / large head sizes — no third-party data, always available. Implemented in `crates/hrtf`.
- Primary measured candidate: **SADIE II** database (University of York): SOFA files at 44.1 / 48 / 96 kHz natively (88.2 kHz resampled at load). **Verify SADIE II license before bundling** (original SADIE was Apache-2.0). Include attribution in THIRD_PARTY_NOTICES.
- Bundle three sets mapped to small / medium / large head. User `.sofa` files validated on load; reject malformed files with a clear error.
- Cache HRTF filters per sample rate.

---

## 8. EQ

Signal order: **Headphone correction → User EQ slot → Dynamic preset → Limiter**.

### 8.1 Headphone correction
- Import AutoEq `ParametricEQ.txt` (Equalizer APO syntax: `Preamp: -X dB`, `Filter N: ON PK Fc F Hz Gain G dB Q Q`, plus LSC/HSC shelves).
- AutoEq values assume 48 kHz — recompute biquad coefficients for the actual rate.
- AutoEq is MIT-licensed; optional bundled/searchable profile index later.

### 8.2 User EQ slots (unlimited)
- Band types: peak, low shelf, high shelf, low-pass, high-pass, notch. Per band: frequency, gain, Q, enable. Preamp. No band limit.
- Editor with live frequency-response graph.
- Slot actions: create, rename, duplicate, reorder, delete, import, export.

### 8.3 Dynamic presets (Music / Game / Movie)
- Each band: frequency, Q, threshold, ratio, attack, release, max boost/cut, direction (boost below threshold / cut above).
- **Intensity** slider (0–100 %) scales every band's max boost/cut.
- Fully editable; **Reset to default** always available.
- Default intent **(proposed, tunable)**:
  - **Music:** low-volume loudness compensation (bass/treble lift when quiet); gentle de-harsh 3–6 kHz when loud.
  - **Movie:** dialog lift ~1–4 kHz when masked; dynamic low-mid cut on explosions; optional Night mode compression.
  - **Game:** lift quiet cues ~2–5 kHz (footsteps/reloads) below threshold; duck bass during loud LF events.

---

## 9. Auto mode

- **Inputs:** list of apps currently playing to the Open Surround device (per-OS methods in section 5), with activity/peak where available.
- **Classification:** `known-apps.json` (built-in) → categories `music | game | movie | ignore`. User overrides layer on top and win.
- **Ignore** category (e.g. Discord, system sounds, notification sources) never triggers a switch.
- **Multiple categories active:** user-defined priority order (drag-to-reorder in settings). **Default: Game > Music > Movie.**
- **Unknown apps:** user-selected fallback (Music / Game / Movie / Off).
- **Switching:** hard switch when the winning category changes.
- UI: "Auto: Game (steam.exe)" indicator; per-app override editor.

`known-apps.json` format:

```json
{
  "format": "opensurround.known-apps",
  "version": 1,
  "apps": [
    { "match": { "windows": "spotify.exe", "macos": "com.spotify.client", "linux": "spotify" }, "category": "music" },
    { "match": { "windows": "vlc.exe", "macos": "org.videolan.vlc", "linux": "vlc" }, "category": "movie" },
    { "match": { "windows": "discord.exe", "macos": "com.hnc.Discord", "linux": "discord" }, "category": "ignore" }
  ]
}
```

(Verify identifiers per app/OS when building the database.)

---

## 10. Presets & sharing (JSON)

```json
{
  "format": "opensurround.preset",
  "version": 1,
  "kind": "eq_slot",
  "name": "Warm V-shape",
  "author": "",
  "data": {
    "preamp_db": -4.0,
    "bands": [
      { "type": "low_shelf", "freq_hz": 105, "gain_db": 4.0, "q": 0.7, "enabled": true },
      { "type": "peak", "freq_hz": 3200, "gain_db": -2.5, "q": 1.4, "enabled": true }
    ]
  }
}
```

- `kind`: `eq_slot | dynamic_preset | layout_sliders | global_sliders | app_overrides | bundle`.
- Import: validate `format` + `version`, migrate older versions, **clamp all values to safe ranges**, show a preview before applying, never execute anything from a preset.
- Export single items or a `bundle` of everything.
- Storage: per-user config dir (`directories` crate), one file per item.

---

## 11. GUI (iced)

Screens / panels:
1. **Home:** device status, detected-layout badge, output mode, Auto-mode indicator, master on/off, meters (per input channel + output).
2. **Surround:** global sliders + the current layout's slider panel (tabs to edit any layout's panel).
3. **EQ:** slot list, parametric editor with response graph, headphone correction import.
4. **Dynamic presets:** Music/Game/Movie editors + Intensity.
5. **Auto mode:** on/off, priority order, fallback preset, per-app overrides, known-apps viewer.
6. **Device:** capabilities panel (5.4), real output device picker, Windows mode selector + wizards, latency mode (Low-latency / Quality).
7. **Settings:** start at login, HRTF set / load SOFA, import/export, about/licenses.

Banners/notifications: mono error, unknown-layout notification, capability mismatch, driver/APO blocked.

Tray: icon indicates running; menu **Open**, **Quit**. Closing the window keeps the app running in the tray.

---

## 12. Latency budget (48 kHz, proposed)

| Stage | Low-latency | Quality |
|---|---|---|
| Virtual device → app (shared ring buffer) | 2.7 ms (128 frames) | 5.3 ms |
| Stereo upmix | 0 ms (matrix) | ~10.7 ms (STFT) |
| HRTF partitioned convolution | 1.3 ms (64) | 2.7 ms (128) |
| Limiter look-ahead | 1 ms | 1 ms |
| App → real device | 3–5 ms | 5–10 ms |
| **Total** | **~8–10 ms** | **~25–30 ms** |

Windows Standard mode (cable/loopback) may add engine-period latency; measure and display it. Direct (APO) mode adds ~0. Bluetooth headphones add 100 ms+ outside our control — note this in the UI.

---

## 13. Engineering rules

- **Audio thread:** no allocation, no locks, no syscalls that block, no logging, no panics. Enforce with `assert_no_alloc` in tests.
- Parameter changes: smoothed (e.g. 10–20 ms ramps) to avoid zipper noise; preset/HRTF swaps crossfaded or applied at block boundaries via double-buffered objects built off-thread.
- All DSP in `dsp-core`/`renderers`/`eq` must be platform-independent and testable offline.
- `#![forbid(unsafe_code)]` in pure-DSP crates; `unsafe` confined to platform/FFI crates with safety comments.
- Errors surfaced to the user in plain language; never crash on device loss — recover on hot-plug.
- Optional: build the DSP chain as a CLAP/VST3 plugin via `nih-plug` for DAW testing.

---

## 14. Milestones & acceptance criteria

| # | Milestone | Acceptance criteria |
|---|---|---|
| **M0** | DSP core offline | CLI processes WAV files for all 12 layouts → binaural/XTC/speaker outputs; layout detection, mono/dual-mono/center-only detection, nearest-layout snapping all pass unit + golden-file tests; no allocations on the process path. |
| **M1** | Linux backend | "Open Surround" sink appears on PipeWire and PulseAudio; real-time processing to a chosen sink; drift correction stable for 1 h; latency measured and within budget. |
| **M2** | GUI shell | iced app with all screens stubbed, live meters, global + per-layout sliders wired, tray (Open/Quit), start at login on all OSes. |
| **M3** | EQ | Unlimited parametric slots, editor + graph, AutoEq import (verified against known profiles), dynamic presets with Intensity, JSON import/export with validation. |
| **M4** | Auto mode | known-apps DB, overrides, priority order, fallback, hard switching, Ignore category; tested with ≥ 3 apps per category per OS. |
| **M5** | macOS | HAL plug-in with 12ch output + loopback, client PID/bundle ID reporting, ad-hoc signed `.pkg` installer, Open Anyway instructions, works on macOS 15 Sequoia+. |
| **M6a** | Windows Standard | Wizard, cable detection, capability probing, capture + output, capabilities panel. |
| **M6b** | Windows Direct | Rust APO installs/uninstalls cleanly, processes on a real device, detects blocked drivers, settings IPC. |
| **M6c** | Windows Advanced | Warning screen, enable/revert test signing, Open Surround driver (12ch, shared memory) and Scream receiver both working. |
| **M7** | Installers & releases | Every installer in section 18 builds in CI on every push (as downloadable artifacts) and on version tags (attached to a GitHub Release); each installer passes its automated install/uninstall smoke test (section 19.3). |
| **M8** | Tuning | Listening tests per layout/output mode, CPU < 5 % of one core (proposed target), measured latency report, default preset tuning. |

Linux first because it needs no driver; M0–M5 do not depend on Windows work.

---

## 15. Testing

- Golden-file DSP tests (input WAV → expected output within tolerance) for every layout × output mode.
- Test assets: mono, dual-mono, center-only, silent, 2.0, every multichannel layout, odd patterns (rears only, heights only).
- Fuzz layout patterns, sample rates, block sizes.
- Hot-plug / device-loss / sample-rate-change tests.
- Preset import fuzzing (malformed JSON, out-of-range values).
- Long-run drift test (≥ 1 h) per backend.
- RT-safety: `assert_no_alloc` on audio callbacks.

---

## 16. Risks & items to verify

1. **(verify)** Third-party virtual cable channel limits and licenses for the Standard-mode product list.
2. **(verify)** Windows 11 24H2+ APO registration/loading rules for Direct mode; OEM drivers may block it.
3. **(verify)** Scream packet format and unicast settings against current source.
4. **(verify)** SADIE II license terms before bundling.
5. **(verify)** iced, cpal, sofar, rubato current APIs/versions.
6. **(verify)** macOS HAL plug-in client-info fields (process ID, bundle ID) on macOS 15+.
7. Windows height channels mostly unavailable from games (Spatial Sound limitation).
8. Advanced mode conflicts with anti-cheat and Secure Boot — keep it clearly optional.
9. Parked option: SignPath Foundation free signing — investigate only if all Windows modes fail.

---

## 17. Open items for the owner

None — all decisions are made. Raise the macOS minimum from 15 to 26 when Apple ends Sequoia support (expected fall 2027).

---

## 18. Installers

All installers are built **in GitHub Actions** (section 19), never on the owner's computer. Primary tool: `cargo-packager` (supports .app/.dmg, .deb, AppImage, Pacman PKGBUILD, NSIS .exe, WiX .msi — verify current version). Formats it does not cover use the tools listed below.

### 18.1 Windows
| Artifact | Tool | Contents / behavior |
|---|---|---|
| **`OpenSurround-Setup-x64.exe`** (primary) | NSIS via cargo-packager, with custom NSIS script | App, tray, start-at-login option, Start-menu shortcut, uninstaller. Optional components page: **Direct mode (APO)** — registers the APO COM DLL and restarts Windows Audio; **Advanced mode** — installs nothing at setup time (enabled later from inside the app because it needs the warning screen and reboot). Uninstaller removes APO registration and, if Advanced was enabled, offers to revert test signing. |
| `OpenSurround-x64.msi` | WiX via cargo-packager | Same app payload, for managed/silent installs (`msiexec /qn`). APO and drivers are not included in the MSI. |
| `OpenSurround-x64-portable.zip` | CI zip step | App only, no driver/APO, for quick testing. |
| Driver package (Advanced) | WDK build in CI (`windows-latest` + WDK) | `opensurround.inf/.sys/.cat`, test-signed with a self-generated test certificate; the app installs it with `pnputil` after test signing is enabled. |

Notes: unsigned installers trigger Windows SmartScreen ("More info → Run anyway") — document this in the README.

### 18.2 macOS (15 Sequoia+, Apple Silicon and Intel)
| Artifact | Tool | Contents / behavior |
|---|---|---|
| **`OpenSurround.pkg`** (primary) | `pkgbuild` + `productbuild` (Xcode command-line tools on `macos-latest`) | Installs `Open Surround.app` to `/Applications` and the HAL plug-in to `/Library/Audio/Plug-Ins/HAL/OpenSurround.driver`; `postinstall` script restarts `coreaudiod`. Includes an uninstall script in the app's Help menu. |
| `OpenSurround.dmg` | cargo-packager | Contains the `.pkg` plus a README (the HAL plug-in needs admin install, so a drag-to-Applications DMG alone is not enough). |

- Build a **universal binary** (`aarch64-apple-darwin` + `x86_64-apple-darwin`, merged with `lipo`).
- Ad-hoc sign everything (`codesign -s - --deep`), unsigned/un-notarized per owner's decision. README documents System Settings → Privacy & Security → **Open Anyway**.

### 18.3 Linux (PipeWire and PulseAudio)
| Artifact | Tool | Target distros |
|---|---|---|
| **Flatpak** (`.flatpak` bundle + Flathub-ready manifest `org.bennas.opensurround.yml`) | `flatpak-builder` | Any distro; required for immutable distros (Bazzite, Silverblue). Permissions: `--socket=pulseaudio`, `--filesystem=xdg-run/pipewire-0`, `--socket=wayland`, `--socket=fallback-x11`, `--talk-name=org.kde.StatusNotifierWatcher` (tray). **(verify)** PipeWire node creation works inside the sandbox. |
| AppImage | cargo-packager | Any distro, no install. |
| `.deb` | cargo-packager | Debian, Ubuntu, Mint, Pop!_OS. |
| `.rpm` | `cargo-generate-rpm` | Fedora, openSUSE. |
| PKGBUILD (AUR-ready) | cargo-packager pacman target | Arch, CachyOS, EndeavourOS, Manjaro. |

- Native packages install a desktop file `org.bennas.opensurround.desktop`, icons, and an XDG autostart entry when "start at login" is enabled from the app (not by the package).
- Depend on `pipewire` **or** `pulseaudio` (alternatives), not both.

### 18.4 Common installer requirements
- App ID `org.bennas.opensurround` everywhere; version from the workspace `Cargo.toml`.
- License screen shows AGPLv3; THIRD_PARTY_NOTICES installed alongside.
- Every installer has a matching clean uninstall (app, driver/APO, autostart entry, optional user-data removal prompt).
- Checksums (`SHA256SUMS`) published with every release.

---

## 19. Development on GitHub & automated testing

Goal: **development happens entirely on GitHub and in the AI's cloud workspace**, so the owner's computer does not need to be on. The owner only needs hardware for the checks listed in 19.4.

### 19.1 Repository
- Public repo `AdmittingHen/open-surround` (public ⇒ standard GitHub-hosted runners, including Windows and macOS, are free and unlimited).
- Default branch `main`, protected: changes land through pull requests that must pass CI.
- The AI works on feature branches named `m<milestone>-<topic>`, opens a PR per meaningful unit of work, and links screenshots/artifacts in the PR description.
- Issues/labels per milestone; a `docs/STATUS.md` file tracks milestone progress.

### 19.2 Workflows (`.github/workflows/`)
| Workflow | Trigger | Jobs |
|---|---|---|
| `ci.yml` | push, PR | Matrix `ubuntu-latest`, `windows-latest`, `macos-latest`: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace`, `cargo deny check` (licenses/advisories). On pushes to `main`, UI screenshots are also force-pushed to branches `ui-snapshots/<os>` so they can be fetched with plain git (Windows/macOS render with wgpu, Linux with tiny-skia). |
| `dsp-golden.yml` | push, PR | Runs the offline DSP CLI on `tests/golden/` inputs; uploads output WAVs, spectrogram PNGs and a report as artifacts. |
| `ui-snapshots.yml` | push, PR | Headless UI snapshot tests with `iced_test` (Simulator/snapshot, tiny-skia renderer, no GPU) on all three OSes; uploads every screen as PNG; fails on unexpected visual diffs; PR comment links the images. |
| `linux-audio-e2e.yml` | push, PR | Starts headless PipeWire + WirePlumber (and, separately, PulseAudio) on `ubuntu-latest`, launches the app headless, plays test files into the "Open Surround" sink with `pw-play`/`paplay`, records the output sink with `pw-record`, and compares against golden results; measures latency and drift. |
| `macos-driver-e2e.yml` | push to `main`, manual | Builds the HAL plug-in, installs it with `sudo` on the runner, restarts `coreaudiod`, verifies the device appears with 12 channels, and runs a loopback play/record test. **(verify)** runner permissions allow this; fall back to build-only if not. |
| `windows-build.yml` | push, PR | Builds app, APO DLL and (with WDK) the driver package; runs APO unit tests in-process (loading the DLL in a test harness, not in `audiodg`). |
| `installers.yml` | push to `main`, tags `v*` | Builds every installer in section 18; runs install → launch → uninstall smoke tests on fresh runners (`.exe`/`.msi` silent install on Windows, `.pkg` via `installer -pkg` on macOS, `.deb` in Ubuntu, `.rpm` in a Fedora container, Flatpak install, AppImage `--appimage-extract-and-run`); uploads artifacts. |
| `release.yml` | tags `v*` | Creates a GitHub Release with all installers, `SHA256SUMS`, and generated release notes. |

### 19.3 What the AI verifies on its own
- Compiles on all three OSes and every installer builds (CI).
- Unit, golden-file, fuzz and RT-safety tests.
- **"Looks":** UI screenshots from snapshot tests and from a headless run (Linux: Xvfb + screenshot) — the AI opens the PNGs and reviews layout, readability, light/dark themes and window sizes before merging.
- **"Sounds" (objectively):** null tests, channel-routing tests (impulse into each input channel → expected HRTF response at the output), frequency-response plots of EQ/dynamic EQ, loudness/peak checks, latency and drift numbers on Linux.
- Install/uninstall smoke tests for every installer.

### 19.4 What still needs the owner's hardware (occasional, short sessions)
- **Listening tests** — whether the spatial effect actually sounds good on real headphones/speakers (subjective; can't be automated).
- **Windows Direct (APO) and Advanced (test-signed driver) modes** — cloud runners can't reboot into test-signing mode or reliably load third-party APOs into the real audio engine.
- **Real devices** — Bluetooth/USB headsets, real 5.1/7.1 speaker setups, real games with anti-cheat, multi-app Auto-mode behavior.
- **macOS Gatekeeper first-run experience** on a real Mac.

The AI posts a short "please test" checklist (and the exact installer to download from the latest CI run) in an issue whenever one of these is needed.
