//! macOS system audio via Core Audio process taps (macOS 14.2+).
//!
//! A global stereo tap of every process except Dint Voice itself
//! (`CATapDescription initStereoGlobalTapButExcludeProcesses:`), wrapped in a
//! private aggregate device that only contains the tap. An IO proc on that
//! aggregate receives the mix, which is converted to mono, resampled and
//! pushed into the sink.
//!
//! Unlike ScreenCaptureKit this needs only the "System Audio Recording Only"
//! permission (TCC service `kTCCServiceAudioCapture`, Info.plist key
//! `NSAudioCaptureUsageDescription`), not screen recording, and the grant
//! applies without restarting the app. macOS has no public API to check that
//! permission; [`permission`] uses the TCC preflight call through `dlopen`
//! and reports "unknown" when it is not available. Creating the tap shows the
//! prompt the first time; while the permission is denied the tap delivers
//! silence.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dint_core::Track;
use dint_plugin::{AudioDevice, AudioSink, AudioStream, PluginError, Result};
use objc2::AnyThread as _;
use objc2::runtime::Bool;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice,
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyNominalSampleRate,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioObjectUnknown,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat, kAudioTapPropertyUID,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsFloat,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSString, NSUUID};

use super::{GuardedSink, MonoPipeline, SYSTEM_DEVICE_NAME, SampleEncoding, accepts_device, system_device};
use crate::source::{OpenedSource, SessionSource, SourceEventSink};

/// Message shown while the System Audio Recording permission is missing.
pub const TAP_PERMISSION_MESSAGE: &str = "System audio needs the System Audio Recording permission. Allow Dint \
     Voice under System Settings > Privacy & Security > Screen & System Audio Recording > System Audio \
     Recording Only.";

/// Fallback when neither the aggregate device nor the tap report a rate.
const FALLBACK_RATE: u32 = 48_000;
/// `kAudioFormatLinearPCM` ('lpcm').
const LINEAR_PCM: u32 = 0x6c70_636d;

fn failed(msg: impl std::fmt::Display) -> PluginError {
    PluginError::Failed(msg.to_string())
}

fn os_failed(what: &str, status: i32) -> PluginError {
    failed(format!("cannot capture system audio: {what} failed ({})", fourcc(status)))
}

/// OSStatus as a four-char code when printable, else the number (pure; tested).
pub(crate) fn fourcc(status: i32) -> String {
    let b = status.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        format!("'{}'", String::from_utf8_lossy(&b))
    } else {
        status.to_string()
    }
}

// ---------------------------------------------------------------------------
// Permission (private TCC calls, loaded at runtime)
// ---------------------------------------------------------------------------

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: c_int = 1;
const TCC_PATH: &std::ffi::CStr = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
const AUDIO_CAPTURE_SERVICE: &str = "kTCCServiceAudioCapture";

type PreflightFn = unsafe extern "C" fn(*const CFString, *const CFDictionary) -> c_int;
type RequestFn = unsafe extern "C" fn(*const CFString, *const CFDictionary, *mut block2::Block<dyn Fn(Bool)>);

fn tcc_symbol(name: &std::ffi::CStr) -> Option<NonNull<c_void>> {
    // SAFETY: plain dlopen/dlsym with NUL-terminated strings; the handle is
    // never closed (the framework stays loaded for the process lifetime).
    unsafe {
        let h = dlopen(TCC_PATH.as_ptr(), RTLD_LAZY);
        if h.is_null() {
            return None;
        }
        NonNull::new(dlsym(h, name.as_ptr()))
    }
}

/// System Audio Recording permission state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TapPermission {
    Granted,
    Denied,
    /// Not asked yet: creating a tap shows the prompt.
    NotAsked,
    /// The TCC preflight call is not available.
    Unknown,
}

/// TCC preflight result → permission (pure; tested): 0 granted, 1 denied,
/// anything else not asked yet.
pub(crate) fn preflight_answer(code: c_int) -> TapPermission {
    match code {
        0 => TapPermission::Granted,
        1 => TapPermission::Denied,
        _ => TapPermission::NotAsked,
    }
}

/// Current System Audio Recording permission (no prompt).
pub(crate) fn permission() -> TapPermission {
    let Some(sym) = tcc_symbol(c"TCCAccessPreflight") else { return TapPermission::Unknown };
    // SAFETY: `TCCAccessPreflight(CFStringRef service, CFDictionaryRef options) -> int`.
    let f: PreflightFn = unsafe { std::mem::transmute(sym.as_ptr()) };
    let service = CFString::from_str(AUDIO_CAPTURE_SERVICE);
    preflight_answer(unsafe { f(&*service, std::ptr::null()) })
}

/// Ask for the System Audio Recording permission (shows the prompt once) and
/// wait for the answer. Returns whether it is granted. Call from a user action.
pub(crate) fn request_permission() -> bool {
    match permission() {
        TapPermission::Granted => return true,
        TapPermission::Denied => return false,
        TapPermission::NotAsked | TapPermission::Unknown => {}
    }
    let Some(sym) = tcc_symbol(c"TCCAccessRequest") else {
        // No TCC entry point: creating a tap shows the prompt instead.
        return probe_tap();
    };
    // SAFETY: `TCCAccessRequest(CFStringRef, CFDictionaryRef, void (^)(BOOL))`.
    let f: RequestFn = unsafe { std::mem::transmute(sym.as_ptr()) };
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    let service = CFString::from_str(AUDIO_CAPTURE_SERVICE);
    unsafe { f(&*service, std::ptr::null(), RcBlock::as_ptr(&block)) };
    rx.recv_timeout(Duration::from_secs(120)).unwrap_or(false)
}

/// Create and destroy a tap (triggers the permission prompt).
fn probe_tap() -> bool {
    match Tap::create() {
        Ok(_) => permission() != TapPermission::Denied,
        Err(e) => {
            tracing::warn!("system audio tap probe failed: {e}");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Process-tap entry points (macOS 14.2+, loaded at runtime)
// ---------------------------------------------------------------------------

const CORE_AUDIO_PATH: &std::ffi::CStr = c"/System/Library/Frameworks/CoreAudio.framework/CoreAudio";

type CreateTapFn = unsafe extern "C" fn(*const CATapDescription, *mut AudioObjectID) -> i32;
type DestroyTapFn = unsafe extern "C" fn(AudioObjectID) -> i32;

/// `AudioHardwareCreateProcessTap` / `AudioHardwareDestroyProcessTap`.
/// Looked up at runtime so the binary still launches on macOS 13–14.1,
/// where these symbols do not exist (a static import would make dyld refuse
/// to start the app).
struct TapApi {
    create: CreateTapFn,
    destroy: DestroyTapFn,
}

fn tap_api() -> Option<&'static TapApi> {
    static API: std::sync::OnceLock<Option<TapApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: dlopen/dlsym with NUL-terminated strings; the handle is never closed.
        unsafe {
            let h = dlopen(CORE_AUDIO_PATH.as_ptr(), RTLD_LAZY);
            if h.is_null() {
                return None;
            }
            let create = NonNull::new(dlsym(h, c"AudioHardwareCreateProcessTap".as_ptr()))?;
            let destroy = NonNull::new(dlsym(h, c"AudioHardwareDestroyProcessTap".as_ptr()))?;
            Some(TapApi {
                create: std::mem::transmute::<*mut c_void, CreateTapFn>(create.as_ptr()),
                destroy: std::mem::transmute::<*mut c_void, DestroyTapFn>(destroy.as_ptr()),
            })
        }
    })
    .as_ref()
}

/// Whether this macOS has process taps.
pub(crate) fn available() -> bool {
    tap_api().is_some()
}

// ---------------------------------------------------------------------------
// Core Audio helpers
// ---------------------------------------------------------------------------

fn address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Read a fixed-size property.
///
/// # Safety
/// `T` must be the property's C type.
unsafe fn get_property<T>(object: AudioObjectID, selector: u32, qualifier: Option<&[u8]>) -> Result<T> {
    let addr = address(selector);
    let mut size = size_of::<T>() as u32;
    let mut out = std::mem::MaybeUninit::<T>::zeroed();
    let (qsize, qptr) = qualifier.map_or((0, std::ptr::null()), |q| (q.len() as u32, q.as_ptr().cast()));
    // SAFETY: `out` has room for `size` bytes; the address lives on the stack.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&addr),
            qsize,
            qptr,
            NonNull::from(&mut size),
            NonNull::new_unchecked(out.as_mut_ptr().cast()),
        )
    };
    if status != 0 {
        return Err(os_failed("reading an audio property", status));
    }
    // SAFETY: Core Audio filled the value (zeroed is valid for the plain C types used here).
    Ok(unsafe { out.assume_init() })
}

/// Core Audio process object of this app (to exclude its own playback).
fn own_process_object() -> Option<AudioObjectID> {
    let pid = std::process::id() as i32;
    // SAFETY: the property is an AudioObjectID, the qualifier a pid_t.
    let obj: AudioObjectID = unsafe {
        get_property(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyTranslatePIDToProcessObject,
            Some(&pid.to_ne_bytes()),
        )
    }
    .ok()?;
    (obj != kAudioObjectUnknown).then_some(obj)
}

/// A process tap plus the private aggregate device that exposes it.
struct Tap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    format: AudioStreamBasicDescription,
    rate: u32,
}

impl Tap {
    fn create() -> Result<Self> {
        let api = tap_api().ok_or_else(|| failed("system audio capture needs macOS 14.2 or later"))?;
        let own = own_process_object();
        if own.is_none() {
            tracing::warn!("no Core Audio process object for Dint Voice; its own sounds may be recorded");
        }
        let exclude: Vec<objc2::rc::Retained<NSNumber>> = own.into_iter().map(NSNumber::new_u32).collect();
        let exclude = NSArray::from_retained_slice(&exclude);
        // SAFETY: plain Objective-C object creation and setters.
        let desc = unsafe {
            let d =
                CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &exclude);
            d.setName(&NSString::from_str("Dint Voice system audio"));
            d.setUUID(&NSUUID::new());
            d.setPrivate(true);
            d.setMuteBehavior(CATapMuteBehavior(0)); // CATapUnmuted: keep playing to the speakers
            d
        };
        let mut tap: AudioObjectID = kAudioObjectUnknown;
        // SAFETY: valid description and out pointer.
        let status = unsafe { (api.create)(&*desc, &mut tap) };
        if status != 0 || tap == kAudioObjectUnknown {
            return Err(os_failed("creating the audio tap", status));
        }
        let mut me =
            Self { tap, aggregate: kAudioObjectUnknown, format: unsafe { std::mem::zeroed() }, rate: 0 };

        // SAFETY: kAudioTapPropertyFormat is an AudioStreamBasicDescription.
        me.format = unsafe { get_property(tap, kAudioTapPropertyFormat, None)? };
        // SAFETY: kAudioTapPropertyUID is a retained CFStringRef.
        let uid_ptr: *const CFString = unsafe { get_property(tap, kAudioTapPropertyUID, None)? };
        let tap_uid = NonNull::new(uid_ptr.cast_mut())
            .map(|p| unsafe { CFRetained::from_raw(p) })
            .ok_or_else(|| failed("cannot capture system audio: the tap has no UID"))?;

        let key = |k: &std::ffi::CStr| CFString::from_str(k.to_str().unwrap_or_default());
        let sub_tap: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
            &[&*key(kAudioSubTapUIDKey), &*key(kAudioSubTapDriftCompensationKey)],
            &[&**tap_uid as &CFType, CFBoolean::new(true) as &CFType],
        );
        let taps = CFArray::from_objects(&[&*sub_tap]);
        let agg_uid = CFString::from_str(&NSUUID::new().UUIDString().to_string());
        let name = CFString::from_str("Dint Voice System Audio");
        let yes = CFBoolean::new(true);
        let no = CFBoolean::new(false);
        let description: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(
            &[
                &*key(kAudioAggregateDeviceUIDKey),
                &*key(kAudioAggregateDeviceNameKey),
                &*key(kAudioAggregateDeviceIsPrivateKey),
                &*key(kAudioAggregateDeviceIsStackedKey),
                &*key(kAudioAggregateDeviceTapAutoStartKey),
                &*key(kAudioAggregateDeviceTapListKey),
            ],
            &[&*agg_uid as &CFType, &*name, yes, no, yes, &*taps],
        );
        let mut aggregate: AudioObjectID = kAudioObjectUnknown;
        // SAFETY: valid dictionary and out pointer.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(description.as_opaque(), NonNull::from(&mut aggregate))
        };
        if status != 0 || aggregate == kAudioObjectUnknown {
            return Err(os_failed("creating the aggregate device", status));
        }
        me.aggregate = aggregate;
        // SAFETY: nominal sample rate is an f64.
        let device_rate: f64 =
            unsafe { get_property(aggregate, kAudioDevicePropertyNominalSampleRate, None) }.unwrap_or(0.0);
        me.rate = native_rate(device_rate, me.format.mSampleRate);
        Ok(me)
    }

    fn encoding(&self) -> Result<SampleEncoding> {
        tap_encoding(&self.format)
            .ok_or_else(|| failed(format!("unsupported system audio format: {:?}", self.format)))
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: ids came from the create calls above.
        unsafe {
            if self.aggregate != kAudioObjectUnknown {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            if let Some(api) = tap_api() {
                (api.destroy)(self.tap);
            }
        }
    }
}

/// Sample rate to resample from: the aggregate's rate, else the tap's (pure; tested).
pub(crate) fn native_rate(device: f64, tap: f64) -> u32 {
    [device, tap].into_iter().find(|r| r.is_finite() && *r >= 1.0).map_or(FALLBACK_RATE, |r| r.round() as u32)
}

/// Sample encoding of the tap's format (pure; tested).
pub(crate) fn tap_encoding(f: &AudioStreamBasicDescription) -> Option<SampleEncoding> {
    if f.mFormatID != LINEAR_PCM {
        return None;
    }
    SampleEncoding::from_format(f.mFormatFlags & kAudioFormatFlagIsFloat != 0, f.mBitsPerChannel)
}

// ---------------------------------------------------------------------------
// Source
// ---------------------------------------------------------------------------

/// System audio through a Core Audio process tap.
#[derive(Debug, Clone, Copy, Default)]
pub struct TapSystemAudio;

impl SessionSource for TapSystemAudio {
    fn name(&self) -> &str {
        SYSTEM_DEVICE_NAME
    }

    fn track(&self) -> Track {
        Track::System
    }

    fn devices(&self) -> Result<Vec<AudioDevice>> {
        Ok(vec![system_device()])
    }

    fn open(
        &self,
        device: Option<&str>,
        sample_rate: u32,
        sink: AudioSink,
        _events: SourceEventSink,
    ) -> Result<OpenedSource> {
        if !accepts_device(device) {
            return Err(failed(format!("unknown system audio device: {}", device.unwrap_or_default())));
        }
        if sample_rate == 0 {
            return Err(failed("sample rate must be > 0"));
        }
        // Not asked yet: creating the tap shows the prompt (the track records
        // silence until the user answers).
        if permission() == TapPermission::Denied {
            return Err(failed(TAP_PERMISSION_MESSAGE));
        }
        let stream = TapStream::start(sample_rate, sink)?;
        Ok(OpenedSource { stream: Box::new(stream), device: Some(system_device()) })
    }
}

/// Conversion state, owned by the IO proc while the device runs.
struct IoState {
    pipeline: MonoPipeline,
    sink: GuardedSink,
    enc: SampleEncoding,
    buffers: Vec<(&'static [u8], usize)>,
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    // SAFETY: `client` is the `Mutex<IoState>` owned by the running TapStream;
    // it outlives the IO proc (destroyed only after AudioDeviceStop).
    let state = unsafe { &*client.cast::<Mutex<IoState>>() };
    // Never unwind into Core Audio's thread.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process_input(state, input)));
    0
}

fn process_input(state: &Mutex<IoState>, input: NonNull<AudioBufferList>) {
    // A poisoned lock (earlier panic) is fine: the buffers are cleared below.
    let mut st = match state.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    let st = &mut *st;
    // SAFETY: Core Audio hands a valid buffer list for this callback.
    let list = unsafe { input.as_ref() };
    let n = list.mNumberBuffers as usize;
    let first = list.mBuffers.as_ptr();
    st.buffers.clear();
    for i in 0..n {
        // SAFETY: `mBuffers` is a C flexible array with `mNumberBuffers` entries.
        let b = unsafe { &*first.add(i) };
        if b.mData.is_null() || b.mDataByteSize == 0 {
            continue;
        }
        // SAFETY: valid for this callback only; `buffers` is cleared before returning.
        let bytes: &'static [u8] =
            unsafe { std::slice::from_raw_parts(b.mData.cast::<u8>(), b.mDataByteSize as usize) };
        st.buffers.push((bytes, (b.mNumberChannels as usize).max(1)));
    }
    if !st.buffers.is_empty() {
        let out = st.pipeline.push_buffers(&st.buffers, st.enc);
        st.sink.push(out);
    }
    st.buffers.clear();
}

struct TapStream {
    tap: Option<Tap>,
    proc_id: AudioDeviceIOProcID,
    state: Option<Arc<Mutex<IoState>>>,
}

// SAFETY: the IO proc id is an opaque handle Core Audio allows to be used
// from any thread; the shared state is behind a Mutex.
unsafe impl Send for TapStream {}

impl TapStream {
    fn start(sample_rate: u32, sink: AudioSink) -> Result<Self> {
        let tap = Tap::create()?;
        let enc = tap.encoding()?;
        let state = Arc::new(Mutex::new(IoState {
            pipeline: MonoPipeline::new(tap.rate, sample_rate),
            sink: GuardedSink::new(sink),
            enc,
            buffers: Vec::with_capacity(4),
        }));
        let mut me = Self { tap: Some(tap), proc_id: None, state: Some(state.clone()) };
        let aggregate = me.tap.as_ref().map_or(kAudioObjectUnknown, |t| t.aggregate);
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: the client pointer stays valid until `stop` destroys the proc.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate,
                Some(io_proc),
                Arc::as_ptr(&state).cast_mut().cast(),
                NonNull::from(&mut proc_id),
            )
        };
        if status != 0 {
            return Err(os_failed("creating the audio callback", status));
        }
        me.proc_id = proc_id;
        // SAFETY: device and proc id are valid.
        let status = unsafe { AudioDeviceStart(aggregate, me.proc_id) };
        if status != 0 {
            return Err(os_failed("starting system audio", status));
        }
        tracing::info!(
            native_rate = me.tap.as_ref().map_or(0, |t| t.rate),
            target_rate = sample_rate,
            "system audio capture started (Core Audio process tap)"
        );
        Ok(me)
    }

    fn shutdown(&mut self) {
        if let Some(tap) = self.tap.take() {
            if self.proc_id.is_some() {
                // SAFETY: valid device/proc; Stop waits for a running callback to finish.
                unsafe {
                    AudioDeviceStop(tap.aggregate, self.proc_id);
                    AudioDeviceDestroyIOProcID(tap.aggregate, self.proc_id);
                }
                self.proc_id = None;
            }
            drop(tap);
        }
        self.state = None;
    }
}

impl AudioStream for TapStream {
    fn stop(mut self: Box<Self>) -> Result<()> {
        self.shutdown();
        Ok(())
    }
}

impl Drop for TapStream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::rms_level;

    #[test]
    fn helpers() {
        assert_eq!(fourcc(0x6e6f_7065), "'nope'");
        assert_eq!(fourcc(-50), "-50");
        assert_eq!(preflight_answer(0), TapPermission::Granted);
        assert_eq!(preflight_answer(1), TapPermission::Denied);
        assert_eq!(preflight_answer(2), TapPermission::NotAsked);
        assert_eq!(native_rate(44_100.0, 48_000.0), 44_100);
        assert_eq!(native_rate(0.0, 48_000.0), 48_000);
        assert_eq!(native_rate(f64::NAN, 0.0), FALLBACK_RATE);
        let mut f: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        f.mFormatID = LINEAR_PCM;
        f.mFormatFlags = kAudioFormatFlagIsFloat;
        f.mBitsPerChannel = 32;
        assert_eq!(tap_encoding(&f), Some(SampleEncoding::F32));
        f.mFormatFlags = 0;
        f.mBitsPerChannel = 16;
        assert_eq!(tap_encoding(&f), Some(SampleEncoding::I16));
        f.mFormatID = 0x6161_6320; // 'aac '
        assert_eq!(tap_encoding(&f), None);
    }

    #[test]
    fn rejects_bad_arguments() {
        let src = TapSystemAudio;
        assert!(src.open(Some("usb-mic"), 16_000, Box::new(|_| {}), Box::new(|_| {})).is_err());
        assert!(src.open(None, 0, Box::new(|_| {}), Box::new(|_| {})).is_err());
    }

    /// Opens a real tap for two seconds; play audio while it runs.
    /// `cargo test -p dint-capture tap -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the System Audio Recording permission"]
    fn captures_two_seconds_through_a_tap() {
        println!("permission: {:?}", permission());
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let opened = TapSystemAudio
            .open(
                None,
                16_000,
                Box::new(move |s: &[f32]| g.lock().unwrap().extend_from_slice(s)),
                Box::new(|_| {}),
            )
            .unwrap();
        std::thread::sleep(Duration::from_secs(2));
        opened.stream.stop().unwrap();
        let samples = std::mem::take(&mut *got.lock().unwrap());
        println!("captured {} samples, rms {}", samples.len(), rms_level(&samples));
        assert!(samples.len() > 24_000, "got {}", samples.len());
    }
}
