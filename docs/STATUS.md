# Status

| Milestone | State | Notes |
|---|---|---|
| Repo, CI, license (AGPLv3) | ✅ Done | Linux, Windows and macOS CI; license check; UI screenshots published to `ui-snapshots/<os>` branches |
| M0 — DSP core offline | ✅ Done | Layout detection, FFT convolution, built-in + SOFA HRTF, per-layout interpreters and sliders, headphone / stereo-speaker / surround-speaker outputs, room, crossfeed, limiter, `opensurround-render` CLI, 36 golden files, allocation-free audio path |
| M1 — Linux backend | ✅ Done | 12-channel "Open Surround" device on PulseAudio / PipeWire-Pulse, live runtime (audio thread, filter worker, status), drift control, upmix prevention (asks before restarting the sound server), feedback-loop guard. Live CI test: 9.7 ms latency, 0 dropouts |
| M2 — GUI | ✅ Done | All seven screens, banners, tray (Linux ksni; Windows/macOS tray-icon), start at login, daemon mode, headless screenshot tests including per-OS Device screens |
| M3 — EQ | ✅ Done | Unlimited parametric slots, AutoEq import, headphone correction, Music/Game/Movie dynamic EQ with intensity |
| M4 — Auto mode | ✅ Done | Known-app database + overrides, priority, fallback; app detection on Linux (PulseAudio), Windows (cable audio sessions) and macOS (Core Audio process objects, 14.4+) |
| M5 — macOS | ✅ Built and smoke-tested | cpal capture from the "Open Surround" driver (BlackHole fork built in CI, 12 ch, own UUID); Auto mode via Core Audio process objects. On a clean runner the .pkg installs and the device appears as "Open Surround — 12 ch @ 48000 Hz"; uninstall removes it |
| M6a — Windows Standard | ✅ Built | WASAPI loopback of VB-Cable / Hi-Fi Cable / Voicemeeter / VAC with capability display and setup steps |
| M6b — Windows Direct (APO) | ✅ Built, CI-tested in-process | COM APO (endpoint effect) wrapping the engine; settings handed over via `%ProgramData%\OpenSurround\direct.json`; per-device on/off with backup and restore of the device's own effects; tested on Windows CI by driving the COM interfaces and a real attach/detach. Needs a listening test on real hardware |
| M6c — Windows Advanced | ✅ Built | Scream receiver (UDP, up to 7.1); "Open Surround (Advanced)" 12-channel test-signed driver (Virtual Audio Driver fork built and signed in CI), installed by the app (SetupAPI root device + pnputil), removed on uninstall. Loading it needs test signing, which CI can't enable, so it needs a run on real hardware |
| M7 — Installers & releases | ✅ Built | Windows NSIS .exe + .msi + portable zip; macOS .pkg + .dmg; Linux .deb, .rpm, AppImage, Flatpak (with its own pactl), tarball, Arch PKGBUILD; every package is installed, checked and removed on a clean CI runner; pushing a `v*` tag publishes a GitHub release with all of them |
| M8 — Tuning | ⏳ | |

## How to publish a release
Push a version tag, e.g. `git tag v0.1.0 && git push origin v0.1.0`. The Installers workflow builds everything, smoke-tests it and creates the GitHub release.

## Needs the owner's hardware
- Listening tests on real headphones/speakers (CI has no audio hardware).
- Windows Standard: a run with VB-Cable installed to confirm loopback capture end to end.
- Windows Direct: turning it on for real headphones/speakers (CI only drives the APO in-process).
- Windows Advanced: the test-signed driver needs test signing on, which CI can't enable.
- macOS: first launch of the unsigned app (right-click → Open) and the microphone permission prompt.

## Known gaps (tracked)
- HRTF: the built-in analytic head model is the default until a measured set (SADIE II) is license-checked and bundled; users can load their own `.sofa` files.
- Quality-mode upmix uses the same time-domain matrix as low-latency mode; the frequency-domain upmix comes later.
- Scream mode probes the stream for up to 1.5 s when audio starts.
