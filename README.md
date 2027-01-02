# Open Surround

Open-source, cross-platform (Windows, macOS, Linux) spatial audio in Rust: an "Atmos-like" virtual surround soundscape for headphones and speakers, with layout-aware processing for stereo up to 7.1.4, unlimited parametric EQ, Music / Game / Movie dynamic EQ and an Auto mode, a per-app mixer with named profiles, and screen placement (apps on a side monitor sound from that side).

> **Status: pre-release.** Live audio works on Linux (PulseAudio / PipeWire), Windows (Standard, Direct and Advanced modes) and macOS (Open Surround driver). Installers for all three are built by CI. See [`docs/STATUS.md`](docs/STATUS.md) for progress and [`docs/PLAN.md`](docs/PLAN.md) for the full specification.

## Installing

Download from the [Releases](https://github.com/AdmittingHen/open-surround/releases) page (or the latest **Installers** workflow run):

| OS | Files | First steps |
|---|---|---|
| Windows 10/11 | `…-Windows-Setup.exe`, `.msi`, or portable `.zip` | Three modes on the Device screen: **Standard** (free [VB-Audio Virtual Cable](https://vb-audio.com/Cable/), up to 7.1), **Direct** (runs inside Windows on your headphones/speakers, no cable), **Advanced** (12-channel test-signed driver, or Scream). SmartScreen may warn: the build isn't signed |
| macOS 15+ | `…-macOS.dmg` (contains the `.pkg`) | Right-click → Open the first time (unsigned). Choose **Open Surround** as the output in System Settings → Sound |
| Linux | `.deb`, `.rpm`, `.flatpak`, `.AppImage`, tarball, or `packaging/linux/arch/PKGBUILD` | Start the app; choose **Open Surround** as the output (or use the button on the Device screen) |

**Beta:** the `beta` branch gets newer builds first. Its installers are on the rolling [beta pre-release](https://github.com/AdmittingHen/open-surround/releases/tag/beta); on Arch use `packaging/linux/arch-beta/PKGBUILD` (`open-surround-beta`). Installers from `main` stay as the stable builds.

**Updates:** Settings → Updates shows this version, the newest one and what's new, and updates with one click: the new version installs beside the running one while the sound keeps playing, takes over, then the old one is removed. Windows asks for admin permission once; .deb/.rpm and macOS ask for your password; Arch builds from the PKGBUILD, so the app shows the command to run. It checks every six hours (turn that off in the same section); nothing installs without you.

The beta installs as **Open Surround Beta** everywhere: the app, menu entry, Apps list and packages (`open-surround-beta` deb/rpm/Arch, `Open-Surround-Beta-…` AppImage, Windows and macOS installers, Flatpak branch `beta`). It shares settings with the regular version. On Linux and Windows installing one replaces the other, since they share the audio device; on macOS and Flatpak the two can sit side by side, but run only one at a time.

Open Surround is **not** Dolby Atmos and does not decode Dolby or DTS bitstreams. It spatializes decoded multichannel audio sent to its virtual output device.

## Building

```sh
cargo build --release
cargo test --workspace      # unit, layout-detection and headless UI tests
cargo run -p open-surround  # launch the app
```

Linux needs `libxkbcommon`, `libwayland` and `libx11` development packages.

Try the DSP offline on any WAV file (stereo up to 12 channels, 44.1–96 kHz):

```sh
cargo run --release -p render-cli -- input.wav output.wav                 # headphones
cargo run --release -p render-cli -- input.wav out.wav --mode speakers     # 2 speakers
cargo run --release -p render-cli -- input.wav out.wav --mode surround --speakers 7.1
cargo run --release -p render-cli -- --help
```

UI screenshots from the headless tests are written to `target/ui-snapshots/`; CI uploads them for every OS on every push.

## License

Open Surround is licensed under the **GNU Affero General Public License v3.0 only** (`AGPL-3.0-only`) — see [`LICENSE`](LICENSE). It is provided without any warranty; see sections 15 and 16 of the license.

The macOS audio driver is built from BlackHole (GPL-3.0) and is a separate program; see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
