// SPDX-License-Identifier: AGPL-3.0-only
//! Windows: embed the app icon and version info in open-surround.exe.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/open-surround.ico");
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
