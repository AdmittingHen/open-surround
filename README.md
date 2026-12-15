# Open Surround

Open-source, cross-platform (Windows, macOS, Linux) spatial audio in Rust: an "Atmos-like" virtual surround soundscape for headphones and speakers, with layout-aware processing for stereo up to 7.1.4, unlimited parametric EQ, Music / Game / Movie dynamic EQ and an Auto mode.

> **Status: early development (milestone M0).** Not usable yet. See [`docs/PLAN.md`](docs/PLAN.md) for the full specification and [`docs/STATUS.md`](docs/STATUS.md) for progress.

Open Surround is **not** Dolby Atmos and does not decode Dolby or DTS bitstreams. It spatializes decoded multichannel audio sent to its virtual output device.

## Building

```sh
cargo build --release
cargo test --workspace      # unit, layout-detection and headless UI tests
cargo run -p open-surround  # launch the app
```

Linux needs `libxkbcommon`, `libwayland` and `libx11` development packages.

UI screenshots from the headless tests are written to `target/ui-snapshots/`; CI uploads them for every OS on every push.

## License

Open Surround is licensed under the **GNU Affero General Public License v3.0 only** (`AGPL-3.0-only`) — see [`LICENSE`](LICENSE). It is provided without any warranty; see sections 15 and 16 of the license.

Driver components in `drivers/` are separate programs that keep their upstream licenses; see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
