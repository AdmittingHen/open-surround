// SPDX-License-Identifier: AGPL-3.0-only
//! Telling Windows that Open Surround does real-time audio.
//!
//! Open Surround mostly lives in the tray with no visible window. Windows
//! 11 then treats it as a background process: it may run it at a lower
//! quality of service (slower, on efficiency cores) and stop honouring
//! fine timer resolution. The mixer then finishes its blocks late, the
//! headphones run dry (crackles) and every app's queue backs up. Pro audio
//! software avoids this the same way: opt out of power throttling, and
//! register the audio thread with the Multimedia Class Scheduler ("Pro
//! Audio"), which schedules it ahead of ordinary work.

/// Opt the whole process out of power throttling (execution speed and
/// timer resolution). Once, at start-up; harmless if it fails.
pub fn keep_process_responsive() {
    #[cfg(windows)]
    imp::keep_process_responsive();
}

/// Register the calling thread as a "Pro Audio" thread for the rest of its
/// life (once per thread; cheap to call every block). Windows removes the
/// registration itself when the thread ends; undoing it from a thread-local
/// destructor (during thread teardown) is not safe, so it never is.
pub fn ensure_pro_audio_thread() {
    #[cfg(windows)]
    {
        thread_local! {
            static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        DONE.with(|d| {
            if !d.get() {
                d.set(true);
                imp::pro_audio_thread();
            }
        });
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows::Win32::System::Threading::{
        AvSetMmThreadCharacteristicsW, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };
    use windows::core::w;

    pub(super) fn keep_process_responsive() {
        // Control both policies, enable neither: high quality of service,
        // and timer resolution honoured even with no visible window.
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        // SAFETY: a correctly sized, initialised struct for this class.
        let _ = unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const state).cast(),
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
    }

    pub(super) fn pro_audio_thread() -> Option<super::ProAudioThread> {
        let mut index = 0u32;
        // SAFETY: a static wide string and a valid out pointer.
        let handle =
            unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut index) }.ok()?;
        Some(super::ProAudioThread { handle })
    }

    pub(super) fn revert(handle: HANDLE) {
        // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on
        // this thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
    }
}
