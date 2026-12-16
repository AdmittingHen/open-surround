// SPDX-License-Identifier: AGPL-3.0-only
//! macOS per-app capture: a Core Audio process tap (macOS 14.2+) on one
//! app's audio to the Open Surround device, read through a private
//! aggregate device. Needs the "System Audio Recording" permission.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};

use dsp_core::DEVICE_CHANNELS;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectID,
    CATapDescription, CATapMuteBehavior,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use crate::macos_procs;

/// What the IOProc needs; freed after the IOProc is destroyed.
struct Callback {
    prod: rtrb::Producer<f32>,
    /// Device channel → our slot.
    map: Vec<usize>,
}

/// One app's capture; stops when dropped.
pub struct TapCapture {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    callback: *mut Callback,
}

// SAFETY: the raw pointer is only freed in Drop, after Core Audio has
// stopped calling the IOProc that uses it.
unsafe impl Send for TapCapture {}

impl std::fmt::Debug for TapCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TapCapture")
            .field("tap", &self.tap)
            .finish_non_exhaustive()
    }
}

impl Drop for TapCapture {
    fn drop(&mut self) {
        // SAFETY: the IDs came from the create calls in `start`; after the
        // IOProc is destroyed nothing references `callback` any more.
        unsafe {
            if self.proc_id.is_some() {
                AudioDeviceStop(self.aggregate, self.proc_id);
                AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
            }
            if self.aggregate != 0 {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if self.tap != 0 {
                AudioHardwareDestroyProcessTap(self.tap);
            }
            if !self.callback.is_null() {
                drop(Box::from_raw(self.callback));
            }
        }
    }
}

static NEXT: AtomicU32 = AtomicU32::new(1);

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    data: *mut c_void,
) -> i32 {
    // SAFETY: `data` is the Callback registered with this IOProc; Core
    // Audio calls it from one thread at a time.
    let cb = unsafe { &mut *data.cast::<Callback>() };
    // SAFETY: Core Audio hands a valid buffer list for this call; its
    // buffers array has `mNumberBuffers` entries.
    let list = unsafe { input.as_ref() };
    let n = list.mNumberBuffers as usize;
    let first = list.mBuffers.as_ptr();
    // Interleaved: one buffer with every channel. Non-interleaved: one
    // buffer per channel. Both: channel index runs across the buffers.
    let mut frames = usize::MAX;
    for i in 0..n {
        // SAFETY: i < mNumberBuffers.
        let b: &AudioBuffer = unsafe { &*first.add(i) };
        let ch = b.mNumberChannels.max(1) as usize;
        frames = frames.min(b.mDataByteSize as usize / 4 / ch);
    }
    if n == 0 || frames == usize::MAX {
        return 0;
    }
    let mut frame = [0.0f32; DEVICE_CHANNELS];
    for f in 0..frames {
        frame.fill(0.0);
        let mut c0 = 0usize;
        for i in 0..n {
            // SAFETY: i < mNumberBuffers; the buffer holds `frames` frames
            // of `ch` f32 samples.
            let b: &AudioBuffer = unsafe { &*first.add(i) };
            let ch = b.mNumberChannels.max(1) as usize;
            if !b.mData.is_null() {
                let samples =
                    unsafe { std::slice::from_raw_parts(b.mData.cast::<f32>(), frames * ch) };
                for c in 0..ch {
                    if let Some(&slot) = cb.map.get(c0 + c) {
                        frame[slot] = samples[f * ch + c];
                    }
                }
            }
            c0 += ch;
        }
        if cb.prod.slots() >= DEVICE_CHANNELS {
            for &v in &frame {
                let _ = cb.prod.push(v);
            }
        }
    }
    0
}

fn any<T: AsRef<AnyObject> + ?Sized>(x: &T) -> &AnyObject {
    x.as_ref()
}

fn ns(s: &std::ffi::CStr) -> Retained<NSString> {
    NSString::from_str(&s.to_string_lossy())
}

impl TapCapture {
    /// Capture what process object `process` plays to the Open Surround
    /// device, as interleaved 12-channel f32 at the device's rate.
    pub fn start(
        process: AudioObjectID,
        block: usize,
    ) -> Result<(Self, rtrb::Consumer<f32>, u32), String> {
        let uid = macos_procs::device_uid(macos_procs::DEVICE_UID_PREFIX)
            .ok_or("the Open Surround device isn't installed")?;
        let mut me = Self {
            tap: 0,
            aggregate: 0,
            proc_id: None,
            callback: std::ptr::null_mut(),
        };
        // SAFETY: Objective-C calls with valid, retained arguments; the
        // C calls get valid out pointers.
        unsafe {
            let procs = NSArray::from_retained_slice(&[NSNumber::new_u32(process)]);
            let desc = CATapDescription::initWithProcesses_andDeviceUID_withStream(
                CATapDescription::alloc(),
                &procs,
                &NSString::from_str(&uid),
                0,
            );
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
            desc.setName(&NSString::from_str("Open Surround"));
            let st = AudioHardwareCreateProcessTap(Some(&desc), &raw mut me.tap);
            if st != 0 || me.tap == 0 {
                return Err(format!(
                    "could not tap the app (status {st}); allow Open Surround under System Settings → Privacy & Security → Screen & System Audio Recording"
                ));
            }
            let tap_uid = desc.UUID().UUIDString();

            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let agg_uid = NSString::from_str(&format!(
                "org.bennas.opensurround.tap.{}.{n}",
                std::process::id()
            ));
            let agg_name = NSString::from_str("Open Surround app tap");
            let yes = NSNumber::new_bool(true);
            let no = NSNumber::new_bool(false);
            let sub_uid = NSString::from_str(&uid);
            let sub = NSDictionary::<NSString, AnyObject>::from_slices(
                &[&*ns(objc2_core_audio::kAudioSubDeviceUIDKey)],
                &[any(&*sub_uid)],
            );
            let tap_entry = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    &*ns(objc2_core_audio::kAudioSubTapUIDKey),
                    &*NSString::from_str("drift"),
                ],
                &[any(&*tap_uid), any(&*yes)],
            );
            let subs = NSArray::from_retained_slice(&[sub]);
            let taps = NSArray::from_retained_slice(&[tap_entry]);
            let keys = [
                ns(objc2_core_audio::kAudioAggregateDeviceUIDKey),
                ns(objc2_core_audio::kAudioAggregateDeviceNameKey),
                ns(objc2_core_audio::kAudioAggregateDeviceMainSubDeviceKey),
                ns(objc2_core_audio::kAudioAggregateDeviceIsPrivateKey),
                ns(objc2_core_audio::kAudioAggregateDeviceIsStackedKey),
                ns(objc2_core_audio::kAudioAggregateDeviceTapAutoStartKey),
                ns(objc2_core_audio::kAudioAggregateDeviceSubDeviceListKey),
                ns(objc2_core_audio::kAudioAggregateDeviceTapListKey),
            ];
            let values: [&AnyObject; 8] = [
                any(&*agg_uid),
                any(&*agg_name),
                any(&*sub_uid),
                any(&*yes),
                any(&*no),
                any(&*yes),
                any(&*subs),
                any(&*taps),
            ];
            let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
            let dict = NSDictionary::<NSString, AnyObject>::from_slices(&key_refs, &values);
            // NSDictionary and CFDictionary are toll-free bridged.
            let cf = &*(Retained::as_ptr(&dict).cast::<CFDictionary>());
            let st = AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut me.aggregate));
            if st != 0 || me.aggregate == 0 {
                return Err(format!("could not create the tap device (status {st})"));
            }

            let (rate, channels, _planar) =
                macos_procs::tap_format(me.tap).ok_or("could not read the tap's format")?;
            let ring = ((rate as usize * 7 / 10).max(8 * block)) * DEVICE_CHANNELS;
            let (prod, cons) = rtrb::RingBuffer::new(ring);
            me.callback = Box::into_raw(Box::new(Callback {
                prod,
                map: layout_detect::winmask::default_slots(channels as usize),
            }));
            let st = AudioDeviceCreateIOProcID(
                me.aggregate,
                Some(io_proc),
                me.callback.cast(),
                NonNull::from(&mut me.proc_id),
            );
            if st != 0 || me.proc_id.is_none() {
                return Err(format!("could not read the tap (status {st})"));
            }
            let st = AudioDeviceStart(me.aggregate, me.proc_id);
            if st != 0 {
                return Err(format!("could not start the tap (status {st})"));
            }
            Ok((me, cons, rate.round() as u32))
        }
    }
}
