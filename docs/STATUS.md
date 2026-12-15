# Status

| Milestone | State | Notes |
|---|---|---|
| Repo, CI, license (AGPLv3) | ✅ Done | CI green on Linux, Windows and macOS; license check passes; UI screenshots published to `ui-snapshots/<os>` branches and reviewed on all three OSes |
| M0 — DSP core offline | ✅ Done | Layout detection (12 layouts, mono/dual-mono/center-only, 6.1); partitioned FFT convolution; built-in spherical-head HRTF (S/M/L) + SOFA loading (verified with MIT KEMAR); per-layout interpreters with all sliders; headphone, stereo-speaker (crosstalk cancellation) and real-speaker (panning, bass management) outputs; room, crossfeed, limiter; `opensurround-render` CLI; 36 golden files; allocation-free audio path. 7.1.4 renders at ~150× real time with 3.7 ms latency |
| M1 — Linux backend | ⏳ Next | |
| M2 — GUI shell | 🟡 Started early | iced window with sidebar, Home cards, mono and unsupported-layout banners; headless screenshot tests (5 tests) |
| M3 — EQ | ⏳ | |
| M4 — Auto mode | ⏳ | |
| M5 — macOS | ⏳ | |
| M6a/b/c — Windows | ⏳ | |
| M7 — Installers & releases | ⏳ | |
| M8 — Tuning | ⏳ | |

## Needs the owner's hardware
Nothing yet.

## Known gaps (tracked)
- HRTF: the built-in analytic head model is the default until a measured set (SADIE II) is license-checked and bundled; users can already load their own `.sofa` files.
- Quality-mode upmix uses the same time-domain matrix as low-latency mode; the frequency-domain upmix comes later.
- Parameter changes rebuild filters on the calling thread; M1 moves this off the audio thread (double-buffered).
