# Third-party notices

Open Surround's own code is AGPL-3.0-only. This file lists third-party components that keep their own licenses. It is updated whenever a component is added.

| Component | Where | License | Status |
|---|---|---|---|
| Rust crate dependencies | `Cargo.lock` | Various AGPL-compatible licenses, enforced by `deny.toml` | In use |
| Fira Sans font (bundled by iced) | app binary | SIL Open Font License 1.1 | In use |
| BlackHole (Existential Audio) | macOS installer: `OpenSurround.driver`, built by `packaging/macos/build-driver.sh` from the pinned upstream tag (renamed, 12 channels, own factory UUID). A separate program, never linked into the app; its source and license ship inside the driver bundle | GPL-3.0 | In use |
| Virtual Audio Driver (VirtualDrivers), based on Microsoft's SYSVAD sample | Windows installer `driver\` folder: "Open Surround (Advanced)" driver built by `packaging/windows/driver/build.ps1` from a pinned commit, changed by `patch.py` (12 channels, renamed). A separate program, never linked into the app | MIT | In use |
| Scream | user-installed; Open Surround only receives its network stream | MS-PL | In use (receiver only) |
| SADIE II HRTF database (University of York) | `data/hrtf` | To be verified before bundling | Planned (M0/M8) |
| AutoEq profiles | import only (user files) | MIT | In use |
| MIT KEMAR HRTF (via libmysofa test data) | downloaded by CI for tests only | Not redistributed | CI only |
| Built-in HRTF model | `crates/hrtf` | Our own implementation of the published Brown & Duda (1998) spherical-head model | In use |

## Notable crates

Every crate in `Cargo.lock` is checked against the allow list in `deny.toml` on each CI run. Some that ship inside the app binary:

| Crate | Used for | License |
|---|---|---|
| iced | user interface | MIT |
| cpal | audio streaming on Windows and macOS | Apache-2.0 |
| libpulse-binding / libpulse-simple-binding | audio streaming on Linux | MIT OR Apache-2.0 |
| realfft / rustfft | FFT convolution | MIT OR Apache-2.0 |
| sofar | SOFA HRTF files | MIT OR Apache-2.0 |
| tray-icon / muda | tray icon on Windows and macOS | MIT OR Apache-2.0 |
| ksni | tray icon on Linux | Unlicense |
| wasapi | Windows audio sessions (Auto mode) | MIT |
| sysinfo | Windows process paths (Auto mode) | MIT |
| auto-launch | start at login | MIT |
| rfd | file dialogs | MIT |
| winresource | Windows icon (build time only) | MIT |
| windows / windows-core / windows-registry | Windows APO, Direct mode and driver install | MIT OR Apache-2.0 |

## Not included

VB-Audio Virtual Cable, Voicemeeter and Virtual Audio Cable are third-party products the user installs themselves for Windows Standard mode; Open Surround only detects them and links to their sites.

