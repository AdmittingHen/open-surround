// SPDX-License-Identifier: AGPL-3.0-only
//! Picks the audio backend cfg; on Windows also embeds the app icon and
//! version info in open-surround.exe.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/open-surround.ico");

    // Which audio backend the app compiles in. `cpal-check` builds the
    // Windows/macOS (cpal) code path on Linux so it can be checked locally.
    println!("cargo::rustc-check-cfg=cfg(cpal_backend)");
    println!("cargo::rustc-check-cfg=cfg(pulse_backend)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let check = std::env::var_os("CARGO_FEATURE_CPAL_CHECK").is_some();
    if os == "windows" || os == "macos" || check {
        println!("cargo::rustc-cfg=cpal_backend");
    } else if os == "linux" {
        println!("cargo::rustc-cfg=pulse_backend");
    }
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/windows/open-surround.ico")
            .set("ProductName", "Open Surround")
            .set("FileDescription", "Open Surround")
            .set("LegalCopyright", "GNU AGPL v3.0");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}
