// SPDX-License-Identifier: AGPL-3.0-only
//! Sound-server change events (`pactl subscribe`): lets the mixer react to
//! a new app stream within milliseconds instead of polling, so short
//! sounds are not missed and nothing is polled while nothing changes.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Wakes up when app streams appear, change or end.
pub struct StreamEvents {
    child: Option<Child>,
    rx: mpsc::Receiver<()>,
}

impl std::fmt::Debug for StreamEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamEvents").finish_non_exhaustive()
    }
}

impl StreamEvents {
    /// Start listening. Without `pactl` this still works: `wait` then just
    /// times out (polling).
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let child = Command::new("pactl")
            .arg("subscribe")
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()
            .and_then(|mut c| {
                let out = c.stdout.take()?;
                std::thread::Builder::new()
                    .name("opensurround-events".into())
                    .spawn(move || {
                        for line in BufReader::new(out).lines() {
                            let Ok(line) = line else { break };
                            if is_stream_event(&line) && tx.send(()).is_err() {
                                break;
                            }
                        }
                    })
                    .ok()?;
                Some(c)
            });
        Self { child, rx }
    }

    /// Wait until something changed or `timeout` passes. Returns whether an
    /// event arrived.
    pub fn wait(&self, timeout: Duration) -> bool {
        match self.rx.recv_timeout(timeout) {
            Ok(()) => {
                // Bursts of events (a stream appearing sends several):
                // gather them into one wake-up.
                std::thread::sleep(Duration::from_millis(5));
                while self.rx.try_recv().is_ok() {}
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(timeout);
                false
            }
        }
    }
}

impl Drop for StreamEvents {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// `Event 'new' on sink-input #42` and the like.
pub fn is_stream_event(line: &str) -> bool {
    line.contains("sink-input")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_app_stream_events_wake_the_mixer() {
        assert!(is_stream_event("Event 'new' on sink-input #42"));
        assert!(is_stream_event("Event 'remove' on sink-input #42"));
        assert!(!is_stream_event("Event 'change' on source-output #7"));
        assert!(!is_stream_event("Event 'change' on sink #1"));
    }
}
