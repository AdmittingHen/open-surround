// SPDX-License-Identifier: AGPL-3.0-only
//! Drive the APO the way the Windows audio engine does, in-process:
//! class factory → format negotiation → LockForProcess → APOProcess.
//! Needs no audio hardware, so it runs on the Windows CI runner.
#![cfg(windows)]
#![allow(unsafe_code, non_snake_case)]

use std::ffi::c_void;

use opensurround_apo::{CLSID_OPEN_SURROUND_APO, DllGetClassObject};
use windows::Win32::Media::Audio::Apo::{
    APO_CONNECTION_BUFFER_TYPE, APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY, BUFFER_SILENT,
    BUFFER_VALID, IAudioMediaType, IAudioMediaType_Impl, IAudioProcessingObject,
    IAudioProcessingObjectConfiguration, IAudioProcessingObjectRT, UNCOMPRESSEDAUDIOFORMAT,
};
use windows::Win32::Media::Audio::WAVEFORMATEX;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CoTaskMemFree, IClassFactory};
use windows_core::{BOOL, GUID, Interface, Ref, Result, implement};

#[implement(IAudioMediaType)]
struct FakeType(UNCOMPRESSEDAUDIOFORMAT);

impl IAudioMediaType_Impl for FakeType_Impl {
    fn IsCompressedFormat(&self) -> Result<BOOL> {
        Ok(BOOL(0))
    }
    fn IsEqual(&self, _other: Ref<IAudioMediaType>) -> Result<u32> {
        Ok(0)
    }
    fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
        std::ptr::null_mut()
    }
    fn GetUncompressedAudioFormat(&self, out: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
        // SAFETY: caller passes a valid out pointer.
        unsafe { *out = self.0 };
        Ok(())
    }
}

fn media(channels: u32, mask: u32, float: bool) -> IAudioMediaType {
    FakeType(UNCOMPRESSEDAUDIOFORMAT {
        guidFormatType: if float {
            KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            GUID::zeroed()
        },
        dwSamplesPerFrame: channels,
        dwBytesPerSampleContainer: 4,
        dwValidBitsPerSample: 32,
        fFramesPerSecond: 48_000.0,
        dwChannelMask: mask,
    })
    .into()
}

fn create_via_com() -> IAudioProcessingObject {
    let mut factory: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid pointers to our own GUIDs and out pointer.
    let hr =
        unsafe { DllGetClassObject(&CLSID_OPEN_SURROUND_APO, &IClassFactory::IID, &mut factory) };
    hr.ok().expect("DllGetClassObject");
    // SAFETY: DllGetClassObject returned an owned IClassFactory.
    let factory = unsafe { IClassFactory::from_raw(factory) };
    // SAFETY: standard CreateInstance call.
    unsafe {
        factory.CreateInstance::<Option<&windows_core::IUnknown>, IAudioProcessingObject>(None)
    }
    .expect("CreateInstance")
}

#[test]
fn unknown_class_is_refused() {
    let mut p: *mut c_void = std::ptr::null_mut();
    let other = GUID::from_u128(1);
    // SAFETY: valid pointers.
    let hr = unsafe { DllGetClassObject(&other, &IClassFactory::IID, &mut p) };
    assert!(hr.is_err());
    assert!(p.is_null());
}

#[test]
fn registration_properties() {
    let apo = create_via_com();
    // SAFETY: returns CoTaskMem memory we free below.
    unsafe {
        let p = apo.GetRegistrationProperties().expect("props");
        assert_eq!((*p).clsid, CLSID_OPEN_SURROUND_APO);
        assert_eq!((*p).u32NumAPOInterfaces, 1);
        CoTaskMemFree(Some(p as *const c_void));
    }
}

#[test]
fn negotiates_float_only() {
    let apo = create_via_com();
    // SAFETY: plain COM calls with valid interfaces.
    unsafe {
        apo.Initialize(&[]).expect("Initialize");
        assert!(
            apo.IsInputFormatSupported(None, &media(2, 0x3, true))
                .is_ok()
        );
        assert!(
            apo.IsInputFormatSupported(None, &media(2, 0x3, false))
                .is_err()
        );
        // Input and output channel counts must match (in place).
        assert!(
            apo.IsOutputFormatSupported(&media(2, 0x3, true), &media(8, 0x63f, true))
                .is_err()
        );
    }
}

fn run(channels: u32, mask: u32) {
    let apo = create_via_com();
    let cfg: IAudioProcessingObjectConfiguration = apo.cast().expect("configuration");
    let rt: IAudioProcessingObjectRT = apo.cast().expect("rt");
    let ch = channels as usize;
    let frames = 480usize;
    let mut buf = vec![0.0f32; frames * ch];
    let desc = APO_CONNECTION_DESCRIPTOR {
        Type: APO_CONNECTION_BUFFER_TYPE(0),
        pBuffer: 0,
        u32MaxFrameCount: frames as u32,
        pFormat: std::mem::ManuallyDrop::new(Some(media(channels, mask, true))),
        u32Signature: 0,
    };
    // SAFETY: descriptors and buffers outlive the calls; one in, one out.
    unsafe {
        apo.Initialize(&[]).expect("Initialize");
        cfg.LockForProcess(&[&desc], &[&desc])
            .expect("LockForProcess");
        assert_eq!(apo.GetInputChannelCount().expect("channels"), channels);
        assert!(apo.GetLatency().expect("latency") > 0);
        let mut energy = 0.0f32;
        for block in 0..200 {
            for f in 0..frames {
                let t = (block * frames + f) as f32;
                for c in 0..ch {
                    buf[f * ch + c] = (t * 0.02 * (c + 1) as f32).sin() * 0.25;
                }
            }
            let mut inp = APO_CONNECTION_PROPERTY {
                pBuffer: buf.as_mut_ptr() as usize,
                u32ValidFrameCount: frames as u32,
                u32BufferFlags: if block == 3 {
                    BUFFER_SILENT
                } else {
                    BUFFER_VALID
                },
                u32Signature: 0,
            };
            let mut out = inp;
            let ins = [&mut inp as *mut APO_CONNECTION_PROPERTY as *const _];
            let mut outs = [&mut out as *mut APO_CONNECTION_PROPERTY];
            rt.APOProcess(1, ins.as_ptr(), 1, outs.as_mut_ptr());
            assert_eq!(out.u32ValidFrameCount, frames as u32);
            assert_eq!(out.u32BufferFlags, BUFFER_VALID);
            assert!(buf.iter().all(|v| v.is_finite()));
            if block > 100 {
                energy += buf.iter().map(|v| v * v).sum::<f32>();
            }
        }
        assert!(energy > 1.0, "processed audio ({channels} ch): {energy}");
        cfg.UnlockForProcess().expect("UnlockForProcess");
        std::mem::ManuallyDrop::into_inner(desc.pFormat);
    }
}

#[test]
fn processes_stereo_endpoint() {
    run(2, 0x3);
}

#[test]
fn processes_71_endpoint() {
    run(8, 0x63f);
}
