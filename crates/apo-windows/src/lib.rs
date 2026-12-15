// SPDX-License-Identifier: AGPL-3.0-only
//! Open Surround's Audio Processing Object (Windows Direct mode).
//!
//! A COM in-process server loaded by the Windows audio engine
//! (`audiodg.exe`) as an endpoint effect on the real output device. All the
//! audio work happens in `apo-core`; this file only speaks COM:
//!
//! * format negotiation (float32, in place, any channel count),
//! * `LockForProcess` builds the processor and starts a thread that watches
//!   `%ProgramData%\OpenSurround\direct.json` for new settings,
//! * `APOProcess` runs on the engine's real-time thread: it never blocks or
//!   allocates (only `try_lock`, and buffers sized up front),
//! * `DllRegisterServer` / `DllUnregisterServer` for `regsvr32`.
#![cfg(windows)]
#![allow(unsafe_code)]
#![allow(non_snake_case)]
// COM methods take raw pointers by interface definition; they are checked
// for null before use and can't be marked `unsafe` (the trait decides).
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub mod driver;
pub mod endpoint;

use apo_core::{DirectConfig, Format, LiveProcessor, Processor, SharedConfig, Slots};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY,
    E_POINTER, HINSTANCE, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::Media::Audio::Apo::{
    APO_CONNECTION_DESCRIPTOR, APO_CONNECTION_PROPERTY, APO_FLAG,
    APO_FLAG_BITSPERSAMPLE_MUST_MATCH, APO_FLAG_FRAMESPERSECOND_MUST_MATCH, APO_FLAG_INPLACE,
    APO_FLAG_SAMPLESPERFRAME_MUST_MATCH, APO_REG_PROPERTIES, APOERR_FORMAT_NOT_SUPPORTED,
    BUFFER_SILENT, BUFFER_VALID, IAudioMediaType, IAudioProcessingObject,
    IAudioProcessingObject_Impl, IAudioProcessingObjectConfiguration,
    IAudioProcessingObjectConfiguration_Impl, IAudioProcessingObjectRT,
    IAudioProcessingObjectRT_Impl, IAudioSystemEffects_Impl, IAudioSystemEffects2,
    IAudioSystemEffects2_Impl, UNCOMPRESSEDAUDIOFORMAT,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CoTaskMemAlloc, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

/// Our APO's class ID.
pub const CLSID_OPEN_SURROUND_APO: GUID = GUID::from_u128(0x6e2b8f3a_5c1d_4e7f_9a0b_2d4c6e8f1a35);
const FRIENDLY_NAME: &str = "Open Surround";
const COPYRIGHT: &str = "Open Surround contributors, GNU AGPL v3.0";

static MODULE: AtomicUsize = AtomicUsize::new(0);

/// `{6E2B8F3A-…}` form used in the registry.
pub fn clsid_string() -> String {
    format!("{{{CLSID_OPEN_SURROUND_APO:?}}}")
}

fn wide<const N: usize>(s: &str) -> [u16; N] {
    let mut out = [0u16; N];
    for (d, c) in out.iter_mut().zip(s.encode_utf16().take(N - 1)) {
        *d = c;
    }
    out
}

fn flags() -> APO_FLAG {
    APO_FLAG(
        APO_FLAG_INPLACE.0
            | APO_FLAG_SAMPLESPERFRAME_MUST_MATCH.0
            | APO_FLAG_FRAMESPERSECOND_MUST_MATCH.0
            | APO_FLAG_BITSPERSAMPLE_MUST_MATCH.0,
    )
}

fn read_format(t: &IAudioMediaType) -> Result<UNCOMPRESSEDAUDIOFORMAT> {
    let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
    // SAFETY: valid out pointer to a plain struct.
    unsafe { t.GetUncompressedAudioFormat(&mut f)? };
    Ok(f)
}

fn acceptable(f: &UNCOMPRESSEDAUDIOFORMAT) -> bool {
    f.guidFormatType == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        && f.dwBytesPerSampleContainer == 4
        && (1..=18).contains(&f.dwSamplesPerFrame)
        && (8_000.0..=384_000.0).contains(&f.fFramesPerSecond)
}

struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What the real-time thread touches.
struct Rt {
    live: LiveProcessor,
    scratch: Vec<f32>,
    channels: usize,
}

#[implement(
    IAudioProcessingObject,
    IAudioProcessingObjectRT,
    IAudioProcessingObjectConfiguration,
    IAudioSystemEffects2
)]
pub struct Apo {
    rt: Mutex<Option<Rt>>,
    watcher: Mutex<Option<Watcher>>,
    format: Mutex<Option<Format>>,
    /// Channel count for pass-through if the RT lock is ever contended.
    channels: AtomicUsize,
}

impl Apo {
    pub fn new() -> Self {
        Self {
            rt: Mutex::new(None),
            watcher: Mutex::new(None),
            format: Mutex::new(None),
            channels: AtomicUsize::new(0),
        }
    }
}

impl Default for Apo {
    fn default() -> Self {
        Self::new()
    }
}

/// Registration data Windows asks the APO for.
pub fn registration() -> APO_REG_PROPERTIES {
    APO_REG_PROPERTIES {
        clsid: CLSID_OPEN_SURROUND_APO,
        Flags: flags(),
        szFriendlyName: wide(FRIENDLY_NAME),
        szCopyrightInfo: wide(COPYRIGHT),
        u32MajorVersion: 1,
        u32MinorVersion: 0,
        u32MinInputConnections: 1,
        u32MaxInputConnections: 1,
        u32MinOutputConnections: 1,
        u32MaxOutputConnections: 1,
        u32MaxInstances: u32::MAX,
        u32NumAPOInterfaces: 1,
        iidAPOInterfaceList: [IAudioProcessingObject::IID],
    }
}

/// Poll the settings file and hand new processors to the RT thread.
fn spawn_watcher(fmt: Format, slots: Arc<Slots>, mut revision: u64) -> Watcher {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("opensurround-apo-config".into())
        .spawn(move || {
            let shared = SharedConfig::default_location();
            let mut stamp = shared.stamp();
            let mut waiting: Option<Processor> = None;
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                // A processor the audio thread hasn't taken yet: retry.
                if let Some(p) = waiting.take()
                    && let Err(p) = slots.offer_or_return(p)
                {
                    waiting = Some(*p);
                    continue;
                }
                let now = shared.stamp();
                if now == stamp {
                    continue;
                }
                stamp = now;
                let cfg: DirectConfig = shared.read();
                if cfg.revision == revision {
                    continue;
                }
                revision = cfg.revision;
                let p = Processor::new(&cfg, fmt);
                if let Err(p) = slots.offer_or_return(p) {
                    waiting = Some(*p);
                }
            }
        })
        .ok();
    Watcher { stop, thread }
}

impl IAudioProcessingObject_Impl for Apo_Impl {
    fn Reset(&self) -> Result<()> {
        Ok(())
    }

    fn GetLatency(&self) -> Result<i64> {
        let rt = self
            .rt
            .lock()
            .map_err(|_| windows_core::Error::from(E_FAIL))?;
        Ok(rt.as_ref().map_or(0, |r| {
            let p = r.live.processor();
            let rate = f64::from(p.format().sample_rate.max(1));
            // 100-nanosecond units.
            (p.latency_frames() as f64 / rate * 1e7) as i64
        }))
    }

    fn GetRegistrationProperties(&self) -> Result<*mut APO_REG_PROPERTIES> {
        // SAFETY: caller frees with CoTaskMemFree; we write a whole struct.
        unsafe {
            let p = CoTaskMemAlloc(std::mem::size_of::<APO_REG_PROPERTIES>())
                as *mut APO_REG_PROPERTIES;
            if p.is_null() {
                return Err(E_OUTOFMEMORY.into());
            }
            p.write(registration());
            Ok(p)
        }
    }

    fn Initialize(&self, _cbdatasize: u32, _pbydata: *const u8) -> Result<()> {
        // Endpoint/system-effects init data isn't needed: settings come
        // from the shared config file.
        Ok(())
    }

    fn IsInputFormatSupported(
        &self,
        opposite: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        negotiate(opposite, requested)
    }

    fn IsOutputFormatSupported(
        &self,
        opposite: Ref<IAudioMediaType>,
        requested: Ref<IAudioMediaType>,
    ) -> Result<IAudioMediaType> {
        negotiate(opposite, requested)
    }

    fn GetInputChannelCount(&self) -> Result<u32> {
        Ok(self.channels.load(Ordering::Relaxed) as u32)
    }
}

/// Accept float32 in any layout; input and output must match (in place).
fn negotiate(
    opposite: Ref<IAudioMediaType>,
    requested: Ref<IAudioMediaType>,
) -> Result<IAudioMediaType> {
    let req = requested
        .ok()
        .map_err(|_| windows_core::Error::from(E_POINTER))?;
    let rf = read_format(req)?;
    if !acceptable(&rf) {
        return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
    }
    if let Some(opp) = opposite.as_ref() {
        let of = read_format(opp)?;
        if of.dwSamplesPerFrame != rf.dwSamplesPerFrame
            || of.fFramesPerSecond != rf.fFramesPerSecond
        {
            return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
        }
    }
    Ok(req.clone())
}

impl IAudioProcessingObjectConfiguration_Impl for Apo_Impl {
    fn LockForProcess(
        &self,
        num_in: u32,
        inputs: *const *const APO_CONNECTION_DESCRIPTOR,
        num_out: u32,
        outputs: *const *const APO_CONNECTION_DESCRIPTOR,
    ) -> Result<()> {
        if num_in != 1 || num_out != 1 || inputs.is_null() || outputs.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: the engine passes `num_in` valid descriptor pointers.
        let desc = unsafe { &**inputs };
        let Some(media) = (*desc.pFormat).as_ref() else {
            return Err(E_POINTER.into());
        };
        let f = read_format(media)?;
        if !acceptable(&f) {
            return Err(APOERR_FORMAT_NOT_SUPPORTED.into());
        }
        let fmt = Format {
            sample_rate: f.fFramesPerSecond.round() as u32,
            channels: f.dwSamplesPerFrame as usize,
            mask: f.dwChannelMask,
        };
        let max_frames = desc.u32MaxFrameCount.max(1) as usize;

        let cfg = SharedConfig::default_location().read();
        let processor = Processor::new(&cfg, fmt);
        let (live, slots) = LiveProcessor::new(processor);
        *self
            .rt
            .lock()
            .map_err(|_| windows_core::Error::from(E_FAIL))? = Some(Rt {
            live,
            scratch: vec![0.0; max_frames * fmt.channels],
            channels: fmt.channels,
        });
        self.channels.store(fmt.channels, Ordering::Relaxed);
        *self
            .format
            .lock()
            .map_err(|_| windows_core::Error::from(E_FAIL))? = Some(fmt);
        *self
            .watcher
            .lock()
            .map_err(|_| windows_core::Error::from(E_FAIL))? =
            Some(spawn_watcher(fmt, slots, cfg.revision));
        Ok(())
    }

    fn UnlockForProcess(&self) -> Result<()> {
        // Stop the watcher first (joins its thread), then free the engine.
        let w = self.watcher.lock().ok().and_then(|mut w| w.take());
        drop(w);
        let rt = self.rt.lock().ok().and_then(|mut r| r.take());
        drop(rt);
        Ok(())
    }
}

impl IAudioProcessingObjectRT_Impl for Apo_Impl {
    fn APOProcess(
        &self,
        num_in: u32,
        inputs: *const *const APO_CONNECTION_PROPERTY,
        num_out: u32,
        outputs: *mut *mut APO_CONNECTION_PROPERTY,
    ) {
        if num_in != 1 || num_out != 1 || inputs.is_null() || outputs.is_null() {
            return;
        }
        // SAFETY: the engine passes one valid input and one valid output
        // connection whose buffers hold `u32ValidFrameCount` frames of the
        // format negotiated in LockForProcess.
        unsafe {
            let inp = &**inputs;
            let out = &mut **outputs;
            let mut frames = inp.u32ValidFrameCount as usize;
            let Ok(mut guard) = self.rt.try_lock() else {
                pass_through(inp, out, frames, self.channels.load(Ordering::Relaxed));
                return;
            };
            let Some(rt) = guard.as_mut() else {
                pass_through(inp, out, frames, self.channels.load(Ordering::Relaxed));
                return;
            };
            let Rt {
                live,
                scratch,
                channels,
            } = rt;
            let ch = *channels;
            frames = frames.min(scratch.len() / ch.max(1));
            let n = frames * ch;
            let src = inp.pBuffer as *const f32;
            if inp.u32BufferFlags == BUFFER_SILENT || src.is_null() {
                scratch[..n].fill(0.0);
            } else {
                // Copy first: input and output are usually the same buffer.
                std::ptr::copy_nonoverlapping(src, scratch.as_mut_ptr(), n);
            }
            let dst = out.pBuffer as *mut f32;
            if dst.is_null() {
                return;
            }
            let dst = std::slice::from_raw_parts_mut(dst, n);
            live.process(&scratch[..n], dst, frames);
            out.u32ValidFrameCount = frames as u32;
            out.u32BufferFlags = BUFFER_VALID;
        }
    }

    fn CalcInputFrames(&self, output_frames: u32) -> u32 {
        output_frames
    }

    fn CalcOutputFrames(&self, input_frames: u32) -> u32 {
        input_frames
    }
}

/// Copy input to output unchanged (only if the RT state is unavailable).
///
/// # Safety
/// Buffers must hold `frames * channels` floats, as in `APOProcess`.
unsafe fn pass_through(
    inp: &APO_CONNECTION_PROPERTY,
    out: &mut APO_CONNECTION_PROPERTY,
    frames: usize,
    channels: usize,
) {
    let n = frames * channels;
    if inp.pBuffer != out.pBuffer && inp.pBuffer != 0 && out.pBuffer != 0 && n > 0 {
        // SAFETY: see function contract.
        unsafe { std::ptr::copy(inp.pBuffer as *const f32, out.pBuffer as *mut f32, n) };
    }
    out.u32ValidFrameCount = frames as u32;
    out.u32BufferFlags = inp.u32BufferFlags;
}

impl IAudioSystemEffects_Impl for Apo_Impl {}

impl IAudioSystemEffects2_Impl for Apo_Impl {
    fn GetEffectsList(
        &self,
        ids: *mut *mut GUID,
        count: *mut u32,
        _event: windows::Win32::Foundation::HANDLE,
    ) -> Result<()> {
        if ids.is_null() || count.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked non-null out pointers.
        unsafe {
            *ids = std::ptr::null_mut();
            *count = 0;
        }
        Ok(())
    }
}

// ------------------------------------------------------------- class factory

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if ppv.is_null() {
            return Err(E_POINTER.into());
        }
        let unk: IUnknown = Apo::new().into();
        // SAFETY: valid IID pointer and out pointer from the caller.
        unsafe { unk.query(riid, ppv).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Create an APO directly (tests).
pub fn create() -> IAudioProcessingObject {
    Apo::new().into()
}

/// COM entry point.
///
/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || rclsid.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe {
        *ppv = std::ptr::null_mut();
        if *rclsid != CLSID_OPEN_SURROUND_APO {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory.into();
        factory.query(riid, ppv)
    }
}

/// The DLL stays loaded while the audio engine runs.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

/// Remember our module handle (for the registration path).
///
/// # Safety
/// Called by the loader.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(hinst.0 as usize, Ordering::Relaxed);
    }
    BOOL(1)
}

fn module_path() -> Option<String> {
    let h = MODULE.load(Ordering::Relaxed);
    if h == 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    // SAFETY: valid module handle and buffer.
    let n = unsafe { GetModuleFileNameW(Some(HMODULE(h as *mut c_void)), &mut buf) } as usize;
    (n > 0 && n < buf.len()).then(|| String::from_utf16_lossy(&buf[..n]))
}

/// Registry key of the APO registration.
pub fn apo_registry_path() -> String {
    format!(
        r"SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{}",
        clsid_string()
    )
}

/// Write the COM class and APO registration for `dll_path`.
pub fn register(dll_path: &str) -> windows_core::Result<()> {
    use windows_registry::{CLASSES_ROOT, LOCAL_MACHINE};
    let clsid = clsid_string();
    let class = CLASSES_ROOT.create(format!(r"CLSID\{clsid}"))?;
    class.set_string("", "Open Surround APO")?;
    let server = class.create("InprocServer32")?;
    server.set_string("", dll_path)?;
    server.set_string("ThreadingModel", "Both")?;

    let r = registration();
    let apo = LOCAL_MACHINE.create(apo_registry_path())?;
    apo.set_string("FriendlyName", FRIENDLY_NAME)?;
    apo.set_string("Copyright", COPYRIGHT)?;
    apo.set_u32("MajorVersion", r.u32MajorVersion)?;
    apo.set_u32("MinorVersion", r.u32MinorVersion)?;
    apo.set_u32("Flags", r.Flags.0 as u32)?;
    apo.set_u32("MinInputConnections", r.u32MinInputConnections)?;
    apo.set_u32("MaxInputConnections", r.u32MaxInputConnections)?;
    apo.set_u32("MinOutputConnections", r.u32MinOutputConnections)?;
    apo.set_u32("MaxOutputConnections", r.u32MaxOutputConnections)?;
    apo.set_u32("MaxInstances", r.u32MaxInstances)?;
    apo.set_u32("NumAPOInterfaces", 1)?;
    apo.set_string(
        "APOInterface0",
        format!("{{{:?}}}", IAudioProcessingObject::IID),
    )?;
    Ok(())
}

/// Remove what [`register`] wrote.
pub fn unregister() -> windows_core::Result<()> {
    use windows_registry::{CLASSES_ROOT, LOCAL_MACHINE};
    let _ = CLASSES_ROOT.remove_tree(format!(r"CLSID\{}", clsid_string()));
    let _ = LOCAL_MACHINE.remove_tree(apo_registry_path());
    Ok(())
}

/// `regsvr32 opensurround_apo.dll`
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    match module_path() {
        Some(p) => match register(&p) {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        },
        None => E_FAIL,
    }
}

/// `regsvr32 /u opensurround_apo.dll`
#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    match unregister() {
        Ok(()) => S_OK,
        Err(e) => e.code(),
    }
}
