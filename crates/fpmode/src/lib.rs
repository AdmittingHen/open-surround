// SPDX-License-Identifier: AGPL-3.0-only
//! Flush-to-zero for audio threads.
//!
//! When sound stops, filter states, reverb tails and level detectors decay
//! towards zero and pass through "subnormal" floats. On x86 CPUs every
//! operation on those takes a slow microcode path (tens to a hundred times
//! slower), so an idle engine can need more than real time and the output
//! crackles. Values that small (below about 1e-38, i.e. -760 dB) are far
//! below anything audible, so treating them as zero changes nothing you can
//! hear.
//!
//! * [`flush_denormals_on_this_thread`] is for threads Open Surround owns.
//! * [`NoDenormals`] sets the mode for a scope and restores it afterwards,
//!   for code running on somebody else's thread (the Windows audio engine).

/// FTZ (bit 15) and DAZ (bit 6) in MXCSR.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const X86_MASK: u32 = 0x8040;
/// FZ (bit 24) in FPCR.
#[cfg(target_arch = "aarch64")]
const ARM_MASK: u64 = 1 << 24;

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[allow(unsafe_code)]
fn read() -> u64 {
    let mut csr: u32 = 0;
    // SAFETY: stores MXCSR into a valid, writable u32.
    unsafe {
        std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack, preserves_flags));
    }
    u64::from(csr)
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[allow(unsafe_code)]
fn write(v: u64) {
    let csr = v as u32;
    // SAFETY: loads MXCSR from a valid u32; only the FTZ/DAZ bits differ
    // from the value read, which affects no Rust invariant beyond the
    // results of operations on values below ~1e-38.
    unsafe {
        std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const csr, options(nostack, preserves_flags, readonly));
    }
}

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
fn read() -> u64 {
    let v: u64;
    // SAFETY: reading FPCR has no side effects.
    unsafe {
        std::arch::asm!("mrs {}, fpcr", out(reg) v, options(nomem, nostack, preserves_flags))
    };
    v
}

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
fn write(v: u64) {
    // SAFETY: only the FZ bit differs from the value read.
    unsafe { std::arch::asm!("msr fpcr, {}", in(reg) v, options(nomem, nostack, preserves_flags)) };
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const MASK: u64 = X86_MASK as u64;
#[cfg(target_arch = "aarch64")]
const MASK: u64 = ARM_MASK;

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
fn read() -> u64 {
    0
}
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
fn write(_: u64) {}
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
const MASK: u64 = 0;

/// Treat tiny floats as zero on the calling thread from now on. Call it
/// once at the top of an audio thread Open Surround spawned.
pub fn flush_denormals_on_this_thread() {
    let v = read();
    if v & MASK != MASK {
        write(v | MASK);
    }
}

/// Flush-to-zero for a scope; the previous mode comes back on drop.
#[must_use = "the mode is restored when the guard is dropped"]
pub struct NoDenormals {
    previous: u64,
    // The mode belongs to one thread: keep the guard on it.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl NoDenormals {
    /// Switch to flush-to-zero until the guard is dropped.
    pub fn new() -> Self {
        let previous = read();
        if previous & MASK != MASK {
            write(previous | MASK);
        }
        Self {
            previous,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Default for NoDenormals {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NoDenormals {
    fn drop(&mut self) {
        if self.previous & MASK != MASK {
            write(self.previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    fn tiny_product() -> f32 {
        black_box(1e-30f32) * black_box(1e-10f32)
    }

    #[test]
    fn guard_flushes_and_restores() {
        if MASK == 0 {
            return;
        }
        assert!(tiny_product() != 0.0, "default mode keeps subnormals");
        {
            let _g = NoDenormals::new();
            assert_eq!(tiny_product(), 0.0);
        }
        assert!(tiny_product() != 0.0, "mode restored");
    }

    #[test]
    fn thread_mode_sticks() {
        std::thread::spawn(|| {
            flush_denormals_on_this_thread();
            if MASK != 0 {
                assert_eq!(tiny_product(), 0.0);
            }
        })
        .join()
        .unwrap();
    }
}
