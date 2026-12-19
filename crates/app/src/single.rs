// SPDX-License-Identifier: AGPL-3.0-only
//! One copy at a time. Two copies would both create the virtual device and
//! both play every app. A second launch (start at login plus a restored
//! session, a double click…) asks the running copy to open its window and
//! exits.
//!
//! Linux/macOS: a local socket in the runtime folder. Windows: a loopback
//! port with a short handshake, so another program on the port is never
//! mistaken for us.

use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const SHOW_ME: &str = "org.bennas.opensurround show\n";
/// From a launch that starts minimized (at login): just "are you there?".
const HELLO: &str = "org.bennas.opensurround hello\n";
const REPLY: &str = "org.bennas.opensurround ok\n";

/// Requests from later launches to show the window, not yet handled.
static SHOW: AtomicUsize = AtomicUsize::new(0);

/// Whether another launch asked to show the window since the last call.
pub fn take_show_request() -> bool {
    SHOW.swap(0, Ordering::Relaxed) > 0
}

/// Become the running copy, or hand over to the one already running.
/// Returns false if another copy is running (this one should exit); with
/// `show`, that copy is asked to open its window.
pub fn claim(show: bool) -> bool {
    imp::claim(show)
}

fn serve<S: std::io::Read + Write>(stream: S) {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    if r.read_line(&mut line).is_ok() && (line == HELLO || line == SHOW_ME) {
        if line == SHOW_ME {
            SHOW.fetch_add(1, Ordering::Relaxed);
        }
        let _ = r.get_mut().write_all(REPLY.as_bytes());
    }
}

/// Ask a running copy to show itself (or just whether it's there); true
/// if it answered.
fn knock<S: std::io::Read + Write>(mut stream: S, show: bool) -> bool {
    let msg = if show { SHOW_ME } else { HELLO };
    if stream.write_all(msg.as_bytes()).is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).is_ok() && line == REPLY
}

#[cfg(unix)]
mod imp {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use super::*;

    fn path() -> PathBuf {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        // Per user (the temp folder may be shared).
        let user = std::env::var("USER").unwrap_or_default();
        dir.join(format!("org.bennas.opensurround-{user}.sock"))
    }

    pub fn claim(show: bool) -> bool {
        claim_at(&path(), show)
    }

    pub fn claim_at(p: &std::path::Path, show: bool) -> bool {
        let listener = match UnixListener::bind(p) {
            Ok(l) => l,
            Err(_) => {
                if let Ok(s) = UnixStream::connect(p) {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    if knock(s, show) {
                        return false;
                    }
                }
                // Left over from a copy that crashed: take it over.
                let _ = std::fs::remove_file(p);
                match UnixListener::bind(p) {
                    Ok(l) => l,
                    Err(_) => return true,
                }
            }
        };
        let _ = std::thread::Builder::new()
            .name("opensurround-single".into())
            .spawn(move || {
                for s in listener.incoming().flatten() {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    serve(s);
                }
            });
        true
    }
}

#[cfg(windows)]
mod imp {
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

    use super::*;

    const PORT: u16 = 47_613;

    pub fn claim(show: bool) -> bool {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
        let listener = match TcpListener::bind(addr) {
            Ok(l) => l,
            Err(_) => {
                return match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
                    Ok(s) => {
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        // Not us on that port: run anyway.
                        !knock(s, show)
                    }
                    Err(_) => true,
                };
            }
        };
        let _ = std::thread::Builder::new()
            .name("opensurround-single".into())
            .spawn(move || {
                for s in listener.incoming().flatten() {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    serve(s);
                }
            });
        true
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_second_copy_hands_over_to_the_first() {
        // Our own socket, so a real running app isn't involved.
        let p = std::env::temp_dir().join(format!("os-single-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert!(imp::claim_at(&p, true), "first copy runs");
        assert!(!take_show_request());
        // A login launch (minimized) exits quietly: no window.
        assert!(!imp::claim_at(&p, false), "second copy exits");
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !take_show_request(),
            "a minimized launch doesn't open the window"
        );
        assert!(!imp::claim_at(&p, true), "third copy exits");
        let t = std::time::Instant::now();
        while !take_show_request() {
            assert!(t.elapsed() < Duration::from_secs(2), "no show request");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_crashed_copy_does_not_block_the_next() {
        let p = std::env::temp_dir().join(format!("os-single-stale-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&p);
        // A socket file nobody listens on any more.
        drop(std::os::unix::net::UnixListener::bind(&p).expect("bind"));
        assert!(p.exists());
        assert!(imp::claim_at(&p, false), "takes over");
        let _ = std::fs::remove_file(&p);
    }
}
