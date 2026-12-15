# Third-party notices

Open Surround's own code is AGPL-3.0-only. This file lists third-party components that keep their own licenses. It is updated whenever a component is added.

| Component | Where | License | Status |
|---|---|---|---|
| Rust crate dependencies | `Cargo.lock` | Various AGPL-compatible licenses, enforced by `deny.toml` | In use |
| Fira Sans font (bundled by iced) | app binary | SIL Open Font License 1.1 | In use |
| BlackHole (Existential Audio) | `drivers/macos-hal` | GPL-3.0 | Planned (M5) |
| Virtual Audio Driver (VirtualDrivers) / Microsoft SYSVAD sample | `drivers/windows-opensurround` | MIT / MS-PL — separate program, never linked into the app | Planned (M6c) |
| Scream | user-installed or shipped as separate binary | MS-PL | Planned (M6c) |
| SADIE II HRTF database (University of York) | `data/hrtf` | To be verified before bundling | Planned (M0/M8) |
| AutoEq profiles | import only | MIT | Planned (M3) |
| MIT KEMAR HRTF (via libmysofa test data) | downloaded by CI for tests only | Not redistributed | CI only |
| Built-in HRTF model | `crates/hrtf` | Our own implementation of the published Brown & Duda (1998) spherical-head model | In use |
