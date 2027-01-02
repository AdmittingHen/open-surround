// SPDX-License-Identifier: AGPL-3.0-only
//! One copy at a time. Two copies would both create the virtual device and
//! both play every app. A second launch (start at login plus a restored
//! session, a double click…) asks the running copy to open its window and
//! exits.
//!
//! After an update the new copy *takes over*: it asks the running (old)
//! copy to quit, waits until it has, and only then starts its audio.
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
/// From the new copy after an update: "please quit".
const TAKE_OVER: &str = "org.bennas.opensurround take-over\n";
const REPLY: &str = "org.bennas.opensurround ok\n";

/// How a launch knocks on a running copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Knock {
    Hello,
    Show,
    TakeOver,
}

impl Knock {
    fn message(self) -> &'static str {
        match self {
            Self::Hello => HELLO,
            Self::Show => SHOW_ME,
            Self::TakeOver => TAKE_OVER,
        }
    }
}

/// Requests from later launches to show the window, not yet handled.
static SHOW: AtomicUsize = AtomicUsize::new(0);
/// A newer copy asked this one to quit.
static QUIT: AtomicUsize = AtomicUsize::new(0);

/// Whether a newer copy (after an update) asked this one to quit.
pub fn take_quit_request() -> bool {
    QUIT.swap(0, Ordering::Relaxed) > 0
}

/// Whether another launch asked to show the window since the last call.
pub fn take_show_request() -> bool {
    SHOW.swap(0, Ordering::Relaxed) > 0
}

/// Become the running copy, or hand over to the one already running.
/// Returns false if another copy is running (this one should exit); with
/// `show`, that copy is asked to open its window.
pub fn claim(show: bool) -> bool {
    imp::claim(if show { Knock::Show } else { Knock::Hello })
}

/// After an update: ask the running copy to quit and become the running
/// copy once it has. False if it didn't hand over within `wait`.
pub fn take_over(wait: Duration) -> bool {
    let t = std::time::Instant::now();
    loop {
        if imp::claim(Knock::TakeOver) {
            return true;
        }
        if t.elapsed() > wait {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn serve<S: std::io::Read + Write>(stream: S) {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    if r.read_line(&mut line).is_ok() && (line == HELLO || line == SHOW_ME || line == TAKE_OVER) {
        if line == SHOW_ME {
            SHOW.fetch_add(1, Ordering::Relaxed);
        }
        if line == TAKE_OVER {
            QUIT.fetch_add(1, Ordering::Relaxed);
        }
        let _ = r.get_mut().write_all(REPLY.as_bytes());
    }
}

/// Ask a running copy to show itself (or just whether it's there); true
/// if it answered.
fn knock<S: std::io::Read + Write>(mut stream: S, k: Knock) -> bool {
    if stream.write_all(k.message().as_bytes()).is_err() {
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

    pub fn claim(k: Knock) -> bool {
        claim_at(&path(), k)
    }

    pub fn claim_at(p: &std::path::Path, k: Knock) -> bool {
        let listener = match UnixListener::bind(p) {
            Ok(l) => l,
            Err(_) => {
                if let Ok(s) = UnixStream::connect(p) {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    if knock(s, k) {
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

    pub fn claim(k: Knock) -> bool {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
        let listener = match TcpListener::bind(addr) {
            Ok(l) => l,
            Err(_) => {
                return match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
                    Ok(s) => {
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        // Not us on that port: run anyway.
                        !knock(s, k)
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
        assert!(imp::claim_at(&p, Knock::Show), "first copy runs");
        assert!(!take_show_request());
        // A login launch (minimized) exits quietly: no window.
        assert!(!imp::claim_at(&p, Knock::Hello), "second copy exits");
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !take_show_request(),
            "a minimized launch doesn't open the window"
        );
        assert!(!imp::claim_at(&p, Knock::Show), "third copy exits");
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
        assert!(imp::claim_at(&p, Knock::Hello), "takes over");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_new_version_takes_over_once_the_old_one_quits() {
        let p = std::env::temp_dir().join(format!("os-single-take-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert!(imp::claim_at(&p, Knock::Show), "old copy runs");
        // The new copy knocks: the old one is asked to quit…
        assert!(!imp::claim_at(&p, Knock::TakeOver), "old copy still there");
        let t = std::time::Instant::now();
        while !take_quit_request() {
            assert!(t.elapsed() < Duration::from_secs(2), "no quit request");
            std::thread::sleep(Duration::from_millis(10));
        }
        // …and once it has gone (its socket no longer answers), the new
        // one takes its place.
        let _ = std::fs::remove_file(&p);
        drop(std::os::unix::net::UnixListener::bind(&p).expect("bind"));
        assert!(imp::claim_at(&p, Knock::TakeOver), "new copy runs");
        let _ = std::fs::remove_file(&p);
    }
}
