// SPDX-License-Identifier: AGPL-3.0-only
//! Direct mode helper (run as administrator by the app or installer):
//!
//!   opensurround-direct list
//!   opensurround-direct attach <endpoint-id>
//!   opensurround-direct detach <endpoint-id>
//!   opensurround-direct detach-all
//!   opensurround-direct register <path-to-opensurround_apo.dll>
//!   opensurround-direct unregister
//!   opensurround-direct driver-install <OpenSurroundAudio.inf> | driver-uninstall | driver-status
//!
//! `attach`/`detach` restart the Windows audio service afterwards.

#[cfg(windows)]
fn main() {
    use opensurround_apo::endpoint;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fail = |msg: String| -> ! {
        eprintln!("error: {msg}");
        std::process::exit(1)
    };
    match args.first().map(String::as_str) {
        Some("list") => {
            for e in endpoint::list() {
                println!(
                    "{}\t{}\t{}\t{}",
                    e.id,
                    if e.active { "active" } else { "inactive" },
                    if e.attached { "attached" } else { "-" },
                    e.name
                );
            }
        }
        Some("attach") | Some("detach") => {
            let Some(id) = args.get(1) else {
                fail("missing endpoint id".into())
            };
            let r = if args[0] == "attach" {
                // Make sure the APO next to this helper is registered.
                let dll = std::env::current_exe()
                    .map(|p| p.with_file_name("opensurround_apo.dll"))
                    .map_err(|e| e.to_string());
                match dll {
                    Ok(dll) if dll.exists() => {
                        if let Err(e) = opensurround_apo::register(&dll.to_string_lossy()) {
                            fail(format!("register: {e}"));
                        }
                    }
                    _ => fail("opensurround_apo.dll not found next to the helper".into()),
                }
                endpoint::attach(id)
            } else {
                endpoint::detach(id)
            };
            if let Err(e) = r {
                fail(format!("{e}"));
            }
            if args.iter().all(|a| a != "--no-restart") {
                let _ = endpoint::restart_audio_service();
            }
        }
        Some("detach-all") => {
            for e in endpoint::list().into_iter().filter(|e| e.attached) {
                if let Err(err) = endpoint::detach(&e.id) {
                    eprintln!("{}: {err}", e.name);
                }
            }
            if args.iter().all(|a| a != "--no-restart") {
                let _ = endpoint::restart_audio_service();
            }
        }
        Some("register") => {
            let Some(path) = args.get(1) else {
                fail("missing DLL path".into())
            };
            if let Err(e) = opensurround_apo::register(path) {
                fail(format!("{e}"));
            }
        }
        Some("unregister") => {
            let _ = opensurround_apo::unregister();
        }
        Some("driver-install") => {
            let Some(inf) = args.get(1) else {
                fail("missing INF path".into())
            };
            if let Err(e) = opensurround_apo::driver::install(inf) {
                fail(format!("{e}"));
            }
        }
        Some("driver-uninstall") => {
            if let Err(e) = opensurround_apo::driver::uninstall() {
                fail(format!("{e}"));
            }
        }
        Some("driver-status") => {
            println!(
                "{}",
                if opensurround_apo::driver::installed() {
                    "installed"
                } else {
                    "not installed"
                }
            );
        }
        _ => {
            eprintln!(
                "usage: opensurround-direct list | attach <id> | detach <id> | detach-all | register <dll> | unregister"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("opensurround-direct is for Windows only");
}
