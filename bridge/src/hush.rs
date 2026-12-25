//! No sound from the game while it loads for the launcher. The game's song plays from its first second, long before there
//! is a world or a script that could stop it, so what the game hands to Windows is made silent on the way. Neither a
//! setting of the game nor the volume Windows remembers for it is touched, and once the player is in the world the sound
//! comes back and nothing of this is left in its way.
//!
//! The game plays through spatial sound: `ISpatialAudioClient::ActivateSpatialAudioStream` for plain
//! `ISpatialAudioObjectRenderStream`s with fixed speakers only. [rva 0x1E7FB9D | build 1794606036 | disassembly 2026-12-24]
//! Where a machine has no spatial sound its emulator plays the ordinary way, `IAudioRenderClient`. The objects of both
//! come from Windows' AUDIOSES.DLL, where all of one kind share a table of functions; a few entries of those tables are
//! exchanged meanwhile.

use rfo_shared::now_ms;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN,
};
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};

type Raw = *mut c_void;

/// Places in the tables, from audioclient.h and spatialaudioclient.h; the first three are IUnknown's.
const OPEN_STREAM: usize = 10;
const STREAM_BEGIN: usize = 8;
const STREAM_END: usize = 9;
const STREAM_OBJECT: usize = 10;
const OBJECT_BUFFER: usize = 3;
const RENDER_RELEASE: usize = 4;

/// How long the sound takes to come back.
const BACK_MS: u64 = 600;
/// What Windows asks for at a time, about.
const PERIOD_MS: u64 = 10;
const LOOK_AGAIN_MS: u64 = 2_000;
/// What we open is not in the game's session: Windows would take that for one whose volume need not be remembered.
const OWN_SESSION: GUID = GUID::from_u128(0x7b1f_2a55_64c3_4e0b_9d5c_2f1e_80a7_c316);

/// One exchanged entry.
struct Entry {
    at: AtomicUsize,
    real: AtomicUsize,
    ours: AtomicUsize,
}

/// One speaker of one stream, and what the game got to write its sound into.
struct Speaker {
    object: AtomicUsize,
    stream: AtomicUsize,
    data: AtomicUsize,
    bytes: AtomicU32,
}

static ENTRIES: [Entry; 24] =
    [const { Entry { at: AtomicUsize::new(0), real: AtomicUsize::new(0), ours: AtomicUsize::new(0) } }; 24];
/// The game opens each of its streams twice, with a dozen speakers. One that finds no place is silent all the same.
static SPEAKERS: [Speaker; 256] = [const {
    Speaker { object: AtomicUsize::new(0), stream: AtomicUsize::new(0), data: AtomicUsize::new(0), bytes: AtomicU32::new(0) }
}; 256];
static CHANGING: Mutex<()> = Mutex::new(());

static QUIET: AtomicBool = AtomicBool::new(false);
/// When the sound started to come back.
static BACK_AT: AtomicU64 = AtomicU64::new(0);

/// For the log: that there was sound, how loud, and that all of it was held back.
static HEARD: AtomicU32 = AtomicU32::new(0);
static STREAMS: AtomicU32 = AtomicU32::new(0);
static SPATIAL: AtomicU32 = AtomicU32::new(0);
static ORDINARY: AtomicU32 = AtomicU32::new(0);

/// What is left of the sound, 0 to 1.
fn volume(quiet: bool, since_back: u64) -> f32 {
    if quiet { 0.0 } else { (since_back as f32 / BACK_MS as f32).min(1.0) }
}

fn volume_at(now: u64) -> f32 {
    volume(QUIET.load(Ordering::Acquire), now.saturating_sub(BACK_AT.load(Ordering::Acquire)))
}

/// Goes evenly from one volume to the next, and says how loud the sound was before.
fn soften(samples: &mut [f32], from: f32, to: f32) -> f32 {
    let (mut peak, step) = (0f32, (to - from) / samples.len().max(1) as f32);
    for (i, s) in samples.iter_mut().enumerate() {
        peak = peak.max(s.abs());
        *s *= from + step * i as f32;
        // Whatever was in there: silence is silence.
        if to == 0.0 && from == 0.0 {
            *s = 0.0;
        }
    }
    peak
}

unsafe fn write(at: usize, value: usize) -> bool {
    let (at, mut old) = (at as *mut usize, PAGE_PROTECTION_FLAGS(0));
    if VirtualProtect(at as *const c_void, size_of::<usize>(), PAGE_READWRITE, &mut old).is_err() {
        return false;
    }
    // One aligned word: a caller on another thread sees the old function or the new one.
    (*(at as *const AtomicUsize)).store(value, Ordering::SeqCst);
    let _ = VirtualProtect(at as *const c_void, size_of::<usize>(), old, &mut old);
    true
}

/// Puts `ours` in the table of `object`. The real one is known before anybody can end up in ours.
unsafe fn exchange(object: Raw, place: usize, ours: usize) -> bool {
    if object.is_null() {
        return false;
    }
    let at = *(object as *const usize) + place * size_of::<usize>();
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let now = *(at as *const usize);
    if now == ours {
        return true;
    }
    let entry = |at: usize| ENTRIES.iter().find(|e| e.at.load(Ordering::Acquire) == at);
    let Some(entry) = entry(at).or_else(|| entry(0)) else { return false };
    entry.real.store(now, Ordering::Release);
    entry.ours.store(ours, Ordering::Release);
    entry.at.store(at, Ordering::Release);
    write(at, ours)
}

/// The function that belongs in the table the caller went through.
unsafe fn real(object: Raw, place: usize) -> usize {
    let at = *(object as *const usize) + place * size_of::<usize>();
    ENTRIES.iter().find(|e| e.at.load(Ordering::Acquire) == at).map_or(0, |e| e.real.load(Ordering::Acquire))
}

fn at(function: *const ()) -> usize {
    function as usize
}

const E_FAIL: HRESULT = HRESULT(0x8000_4005_u32 as i32);

type OpenStream = unsafe extern "system" fn(Raw, *const c_void, *const GUID, *mut Raw) -> HRESULT;
type Begin = unsafe extern "system" fn(Raw, *mut u32, *mut u32) -> HRESULT;
type End = unsafe extern "system" fn(Raw) -> HRESULT;
type OpenObject = unsafe extern "system" fn(Raw, i32, *mut Raw) -> HRESULT;
type GetBuffer = unsafe extern "system" fn(Raw, *mut *mut u8, *mut u32) -> HRESULT;
type Release = unsafe extern "system" fn(Raw, u32, u32) -> HRESULT;

/// Calls what the table held before, whatever that was.
macro_rules! real_call {
    ($kind:ty, $this:expr, $place:expr $(, $arg:expr)*) => {{
        let real = real($this, $place);
        if real == 0 {
            return E_FAIL;
        }
        std::mem::transmute::<usize, $kind>(real)($this $(, $arg)*)
    }};
}

unsafe extern "system" fn open_stream(this: Raw, params: *const c_void, kind: *const GUID, out: *mut Raw) -> HRESULT {
    let hr = real_call!(OpenStream, this, OPEN_STREAM, params, kind, out);
    // The game asks for no other kind, and another kind may have other places.
    let plain = !kind.is_null() && *kind == ISpatialAudioObjectRenderStream::IID;
    if hr.is_ok() && plain && !out.is_null() && !(*out).is_null() {
        let stream = *out;
        STREAMS.fetch_add(1, Ordering::Relaxed);
        exchange(stream, STREAM_BEGIN, at(begin as *const ()));
        exchange(stream, STREAM_END, at(end as *const ()));
        exchange(stream, STREAM_OBJECT, at(open_object as *const ()));
    }
    hr
}

fn speaker(object: usize) -> Option<&'static Speaker> {
    SPEAKERS.iter().find(|s| s.object.load(Ordering::Acquire) == object)
}

/// Remembers which stream a speaker belongs to. An address used again is a new speaker.
fn know(object: usize, stream: usize) {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = speaker(object).or_else(|| speaker(0)) {
        s.data.store(0, Ordering::Release);
        s.stream.store(stream, Ordering::Release);
        s.object.store(object, Ordering::Release);
    }
}

unsafe extern "system" fn open_object(this: Raw, kind: i32, out: *mut Raw) -> HRESULT {
    let hr = real_call!(OpenObject, this, STREAM_OBJECT, kind, out);
    if hr.is_ok() && !out.is_null() && !(*out).is_null() {
        know(*out as usize, this as usize);
        exchange(*out, OBJECT_BUFFER, at(get_buffer as *const ()));
    }
    hr
}

unsafe extern "system" fn begin(this: Raw, dynamic: *mut u32, frames: *mut u32) -> HRESULT {
    // Buffers of a round that was never ended are no longer the game's to write into, nor ours.
    for s in SPEAKERS.iter().filter(|s| s.stream.load(Ordering::Acquire) == this as usize) {
        s.data.store(0, Ordering::Release);
    }
    real_call!(Begin, this, STREAM_BEGIN, dynamic, frames)
}

unsafe extern "system" fn get_buffer(this: Raw, data: *mut *mut u8, bytes: *mut u32) -> HRESULT {
    let hr = real_call!(GetBuffer, this, OBJECT_BUFFER, data, bytes);
    if hr.is_ok() && !data.is_null() && !bytes.is_null() && !(*data).is_null() {
        if let Some(s) = speaker(this as usize) {
            s.bytes.store(*bytes, Ordering::Release);
            s.data.store(*data as usize, Ordering::Release);
        } else if QUIET.load(Ordering::Acquire) {
            // Nobody knows its stream, so nobody could silence later what the game writes into this one.
            std::ptr::write_bytes(*data, 0, *bytes as usize);
            *data = spare(*bytes).unwrap_or(*data);
        }
    }
    hr
}

/// A buffer nobody plays, for a speaker that was there before us.
fn spare(bytes: u32) -> Option<*mut u8> {
    static SPARE: AtomicUsize = AtomicUsize::new(0);
    const SIZE: usize = 1 << 20;
    let mut at = SPARE.load(Ordering::Acquire);
    if at == 0 {
        let fresh = Box::leak(vec![0f32; SIZE / 4].into_boxed_slice()).as_mut_ptr() as usize;
        at = SPARE.compare_exchange(0, fresh, Ordering::AcqRel, Ordering::Acquire).map_or_else(|there| there, |_| fresh);
    }
    (bytes as usize <= SIZE).then_some(at as *mut u8)
}

unsafe extern "system" fn end(this: Raw) -> HRESULT {
    let now = now_ms();
    let (from, to) = (volume_at(now), volume_at(now + PERIOD_MS));
    for s in SPEAKERS.iter().filter(|s| s.stream.load(Ordering::Acquire) == this as usize) {
        let data = s.data.swap(0, Ordering::AcqRel) as *mut f32;
        if data.is_null() || (from >= 1.0 && to >= 1.0) {
            continue;
        }
        // SAFETY: Windows gave the game this buffer for this round, which ends with the call below. Spatial sound
        // takes one format: one channel of 32-bit floats.
        let samples = std::slice::from_raw_parts_mut(data, s.bytes.load(Ordering::Acquire) as usize / size_of::<f32>());
        let peak = soften(samples, from, to);
        SPATIAL.fetch_add(1, Ordering::Relaxed);
        if peak.is_finite() {
            HEARD.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
    }
    real_call!(End, this, STREAM_END)
}

unsafe extern "system" fn release(this: Raw, frames: u32, flags: u32) -> HRESULT {
    let quiet = QUIET.load(Ordering::Acquire);
    if quiet && frames > 0 {
        ORDINARY.fetch_add(1, Ordering::Relaxed);
    }
    let flags = if quiet { flags | AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 } else { flags };
    real_call!(Release, this, RENDER_RELEASE, frames, flags)
}

/// The table stays where it is for as long as the game runs.
unsafe fn keep_loaded(object: Raw) {
    let mut module = HMODULE::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN;
    let _ = GetModuleHandleExW(flags, PCWSTR(*(object as *const usize) as *const u16), &mut module);
}

unsafe fn find_spatial(device: &IMMDevice) -> windows::core::Result<bool> {
    let client: ISpatialAudioClient = device.Activate(CLSCTX_ALL, None)?;
    keep_loaded(client.as_raw());
    Ok(exchange(client.as_raw(), OPEN_STREAM, at(open_stream as *const ())))
}

unsafe fn find_ordinary(device: &IMMDevice) -> windows::core::Result<bool> {
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let flags = AUDCLNT_STREAMFLAGS_NOPERSIST;
    let opened = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, format, Some(&OWN_SESSION));
    CoTaskMemFree(Some(format as *const c_void));
    opened?;
    let render: IAudioRenderClient = client.GetService()?;
    keep_loaded(render.as_raw());
    Ok(exchange(render.as_raw(), RENDER_RELEASE, at(release as *const ())))
}

/// What has been found so far of the two tables: that of spatial sound and that of the ordinary kind.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Found {
    spatial: bool,
    ordinary: bool,
}

/// Looks through clients of our own, which never play, on one output after the other. All of them share the tables, and
/// the usual one may be without spatial sound: then the game plays on another.
fn look<D>(found: Found, outputs: impl Iterator<Item = D>, spatial: impl Fn(&D) -> bool, ordinary: impl Fn(&D) -> bool) -> Found {
    let mut now = found;
    for output in outputs {
        now.spatial = now.spatial || spatial(&output);
        now.ordinary = now.ordinary || ordinary(&output);
        if now.spatial && now.ordinary {
            break;
        }
    }
    now
}

unsafe fn find(found: Found) -> windows::core::Result<Found> {
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let usual = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    let others = (0..all.GetCount()?).filter_map(|i| all.Item(i).ok());
    let outputs = std::iter::once(usual).chain(others);
    Ok(look(found, outputs, |d| find_spatial(d).unwrap_or(false), |d| find_ordinary(d).unwrap_or(false)))
}

/// Every table as it was, unless somebody else has put something there since.
fn undo() -> usize {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let mut left = 0;
    for e in &ENTRIES {
        let (at, ours) = (e.at.load(Ordering::Acquire), e.ours.load(Ordering::Acquire));
        // SAFETY: the address came from a table of a module that stays loaded.
        if at != 0 && unsafe { (*(at as *const AtomicUsize)).load(Ordering::SeqCst) } == ours {
            left += usize::from(!unsafe { write(at, e.real.load(Ordering::Acquire)) });
        }
    }
    left
}

/// Our functions again, in the tables found before.
fn redo() {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    for e in &ENTRIES {
        let (at, ours) = (e.at.load(Ordering::Acquire), e.ours.load(Ordering::Acquire));
        // SAFETY: as in `undo`.
        unsafe {
            if at != 0 && (*(at as *const AtomicUsize)).load(Ordering::SeqCst) == e.real.load(Ordering::Acquire) {
                write(at, ours);
            }
        }
    }
}

fn report(what: &str) {
    let peak = f32::from_bits(HEARD.swap(0, Ordering::Relaxed));
    let (spatial, ordinary) = (SPATIAL.swap(0, Ordering::Relaxed), ORDINARY.swap(0, Ordering::Relaxed));
    let streams = STREAMS.load(Ordering::Relaxed);
    crate::log_line(&format!("[hush] {what}: {spatial} spatial buffers up to {peak:.3}, {ordinary} ordinary, {streams} streams"));
}

fn run() {
    // SAFETY: this thread is ours and ends with the process.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut found = Found::default();
    let mut said = String::new();
    loop {
        while !crate::cover::hushed() {
            std::thread::sleep(Duration::from_millis(100));
        }
        QUIET.store(true, Ordering::Release);
        redo();
        let (mut try_at, mut tell_at) = (now_ms(), now_ms() + 1000);
        while crate::cover::hushed() {
            // The game plays through spatial sound alone, so the search goes on until that is found. Without any
            // speakers there is nothing to find: perhaps the player plugs some in.
            if !found.spatial && now_ms() >= try_at {
                try_at = now_ms() + LOOK_AGAIN_MS;
                // SAFETY: COM calls, and tables of the objects they return.
                let says = match unsafe { find(found) } {
                    Ok(now) => {
                        found = now;
                        format!("{now:?}")
                    }
                    Err(e) => format!("cannot reach the sound: {e}"),
                };
                if says != said {
                    crate::log_line(&format!("[hush] {says}"));
                    said = says;
                }
            }
            if now_ms() >= tell_at {
                tell_at = now_ms() + 5000;
                report("held back");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        report("held back");
        BACK_AT.store(now_ms(), Ordering::Release);
        QUIET.store(false, Ordering::Release);
        std::thread::sleep(Duration::from_millis(BACK_MS + 200));
        if !crate::cover::hushed() {
            let left = undo();
            crate::log_line(&format!("[hush] the sound is the game's again, {left} entries could not be put back"));
        }
    }
}

pub fn start() {
    std::thread::spawn(run);
}

/// Before this module goes away.
pub fn stop() {
    QUIET.store(false, Ordering::Release);
    undo();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_comes_back_evenly() {
        assert_eq!(volume(true, 9_999), 0.0);
        assert_eq!(volume(false, 0), 0.0);
        assert_eq!(volume(false, BACK_MS / 2), 0.5);
        assert_eq!(volume(false, BACK_MS * 9), 1.0);

        let mut samples = vec![-0.5f32; 480];
        assert_eq!(soften(&mut samples, 0.0, 0.0), 0.5);
        assert!(samples.iter().all(|s| *s == 0.0));

        // No step anywhere, also not from one buffer to the next.
        let (mut a, mut b) = (vec![1f32; 480], vec![1f32; 480]);
        soften(&mut a, 0.2, 0.3);
        soften(&mut b, 0.3, 0.4);
        a.append(&mut b);
        assert!(a.windows(2).all(|w| (0.0..0.001).contains(&(w[1] - w[0]))));
        assert!((a[0] - 0.2).abs() < 1e-6 && (a[959] - 0.4).abs() < 0.001);
    }

    #[test]
    fn another_output_is_asked_when_the_usual_one_has_no_spatial_sound() {
        let asked = std::cell::RefCell::new(Vec::new());
        let ask = |what: &'static str, yes: &'static [i32]| {
            let asked = &asked;
            move |output: &i32| {
                asked.borrow_mut().push((what, *output));
                yes.contains(output)
            }
        };
        let both = Found { spatial: true, ordinary: true };
        // A monitor without speakers in front, the headset behind it.
        assert_eq!(look(Found::default(), 1..=3, ask("s", &[2, 3]), ask("o", &[1, 2, 3])), both);
        assert_eq!(asked.take(), [("s", 1), ("o", 1), ("s", 2)]);
        // None has it: what was found stays found, and only the rest is looked for the next time.
        let half = look(Found::default(), 1..=2, ask("s", &[]), ask("o", &[1, 2]));
        assert_eq!(half, Found { spatial: false, ordinary: true });
        asked.take();
        assert_eq!(look(half, 1..=2, ask("s", &[2]), ask("o", &[])), both);
        assert_eq!(asked.take(), [("s", 1), ("s", 2)]);
    }

    #[test]
    fn broken_samples_do_not_get_through() {
        let mut samples = [f32::NAN, f32::INFINITY, 1.0];
        soften(&mut samples, 0.0, 0.0);
        assert_eq!(samples, [0.0; 3]);
    }

    /// Objects made like COM's: a pointer to a table of functions comes first.
    #[repr(C)]
    struct Thing {
        table: *mut usize,
        /// What the game was given to write into, and what was there when Windows took it.
        buffer: Vec<f32>,
        played: Vec<f32>,
        speaker: Raw,
    }

    impl Thing {
        fn new(table: Vec<usize>) -> Box<Self> {
            let table = Box::leak(table.into_boxed_slice()).as_mut_ptr();
            Box::new(Thing { table, buffer: vec![0.0; 480], played: Vec::new(), speaker: std::ptr::null_mut() })
        }
        fn raw(&mut self) -> Raw {
            self as *mut Thing as Raw
        }
    }

    unsafe extern "system" fn w_begin(_: Raw, _: *mut u32, frames: *mut u32) -> HRESULT {
        *frames = 480;
        HRESULT(0)
    }
    unsafe extern "system" fn w_end(this: Raw) -> HRESULT {
        let speaker = &mut *((*(this as *mut Thing)).speaker as *mut Thing);
        speaker.played = speaker.buffer.clone();
        HRESULT(0)
    }
    unsafe extern "system" fn w_object(this: Raw, _: i32, out: *mut Raw) -> HRESULT {
        *out = (*(this as *mut Thing)).speaker;
        HRESULT(0)
    }
    unsafe extern "system" fn w_buffer(this: Raw, data: *mut *mut u8, bytes: *mut u32) -> HRESULT {
        let b = &mut (*(this as *mut Thing)).buffer;
        (*data, *bytes) = (b.as_mut_ptr() as *mut u8, (b.len() * 4) as u32);
        HRESULT(0)
    }
    unsafe extern "system" fn w_open(this: Raw, _: *const c_void, _: *const GUID, out: *mut Raw) -> HRESULT {
        *out = (*(this as *mut Thing)).speaker;
        HRESULT(0)
    }
    static FLAGS: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" fn w_release(_: Raw, _: u32, flags: u32) -> HRESULT {
        FLAGS.store(flags, Ordering::Release);
        HRESULT(0)
    }

    unsafe fn slot<T: Copy>(object: Raw, place: usize) -> T {
        std::mem::transmute_copy(&*(*(object as *const usize) as *const usize).add(place))
    }

    /// By hand: the real objects of this machine, played as the game plays them. Nothing is heard.
    #[test]
    #[ignore = "opens the sound of this machine"]
    fn windows_own_objects_are_silenced_too() {
        let _one = TURN.lock().unwrap_or_else(|e| e.into_inner());
        QUIET.store(true, Ordering::Release);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let found = find(Found::default()).unwrap();
            println!("tables: {found:?}");
            assert_eq!(found, Found { spatial: true, ordinary: true });
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let client: ISpatialAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetSupportedAudioObjectFormatEnumerator().unwrap().GetFormat(0).unwrap();
            let (tag, bits, channels, rate) = ((*format).wFormatTag, (*format).wBitsPerSample, (*format).nChannels, (*format).nSamplesPerSec);
            println!("format tag {tag} bits {bits} channels {channels} rate {rate}");
            assert_eq!((bits, channels), (32, 1));
            let event = windows::Win32::System::Threading::CreateEventW(None, false, false, None).unwrap();
            let mut params = SpatialAudioObjectRenderStreamActivationParams {
                ObjectFormat: format,
                StaticObjectTypeMask: AudioObjectType(AudioObjectType_FrontLeft.0 | AudioObjectType_FrontRight.0),
                MinDynamicObjectCount: 0,
                MaxDynamicObjectCount: 0,
                Category: AudioCategory_GameEffects,
                EventHandle: event,
                NotifyObject: Default::default(),
            };
            // The same value the game builds: a blob that points at the parameters.
            #[repr(C)]
            struct Blob(u16, [u16; 3], u32, *mut c_void);
            let blob = Blob(0x41, [0; 3], size_of_val(&params) as u32, &mut params as *mut _ as *mut c_void);
            println!("parameters {} bytes", size_of_val(&params));
            let mut stream: Raw = std::ptr::null_mut();
            let open: OpenStream = slot(client.as_raw(), OPEN_STREAM);
            assert_eq!(open as usize, at(open_stream as *const ()), "the table was not exchanged");
            let hr = open(client.as_raw(), &blob as *const _ as *const c_void, &ISpatialAudioObjectRenderStream::IID, &mut stream);
            assert!(hr.is_ok(), "{hr:?}");
            let stream = ISpatialAudioObjectRenderStream::from_raw(stream);
            let speakers = [AudioObjectType_FrontLeft, AudioObjectType_FrontRight].map(|k| stream.ActivateSpatialAudioObject(k).unwrap());
            stream.Start().unwrap();
            HEARD.store(0, Ordering::Relaxed);
            SPATIAL.store(0, Ordering::Relaxed);
            for _ in 0..50 {
                windows::Win32::System::Threading::WaitForSingleObject(event, 200);
                let (mut free, mut frames) = (0, 0);
                stream.BeginUpdatingAudioObjects(&mut free, &mut frames).unwrap();
                for s in &speakers {
                    let (mut data, mut bytes) = (std::ptr::null_mut(), 0);
                    s.GetBuffer(&mut data, &mut bytes).unwrap();
                    std::slice::from_raw_parts_mut(data as *mut f32, bytes as usize / 4).fill(0.3);
                }
                stream.EndUpdatingAudioObjects().unwrap();
            }
            stream.Stop().unwrap();
            let heard = f32::from_bits(HEARD.load(Ordering::Relaxed));
            println!("{} buffers, loudest {heard}", SPATIAL.load(Ordering::Relaxed));
            assert_eq!((SPATIAL.load(Ordering::Relaxed), heard), (100, 0.3));
            assert_eq!(undo(), 0);
            assert_ne!(slot::<usize>(client.as_raw(), OPEN_STREAM), at(open_stream as *const ()));
            for e in &ENTRIES {
                e.at.store(0, Ordering::Release);
            }
        }
        QUIET.store(false, Ordering::Release);
    }

    /// The tables of this module are one for the whole process.
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn what_the_game_plays_is_silent_until_the_screen_is_gone_and_then_untouched() {
        let _one = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut speaker = Thing::new(vec![0, 0, 0, at(w_buffer as *const ())]);
        let mut stream = Thing::new(vec![0, 0, 0, 0, 0, 0, 0, 0, at(w_begin as *const ()), at(w_end as *const ()), at(w_object as *const ())]);
        stream.speaker = speaker.raw();
        let mut client = Thing::new(vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, at(w_open as *const ())]);
        client.speaker = stream.raw();
        let mut render = Thing::new(vec![0, 0, 0, 0, at(w_release as *const ())]);
        QUIET.store(true, Ordering::Release);

        // One round, as the game does it: through the tables only.
        unsafe fn round(stream: Raw, object: Raw) {
            let (mut n, mut frames, mut data, mut bytes) = (0, 0, std::ptr::null_mut(), 0);
            assert!(slot::<Begin>(stream, STREAM_BEGIN)(stream, &mut n, &mut frames).is_ok());
            assert!(slot::<GetBuffer>(object, OBJECT_BUFFER)(object, &mut data, &mut bytes).is_ok());
            std::slice::from_raw_parts_mut(data as *mut f32, bytes as usize / 4).fill(0.25);
            assert!(slot::<End>(stream, STREAM_END)(stream).is_ok());
        }

        unsafe {
            assert!(exchange(client.raw(), OPEN_STREAM, at(open_stream as *const ())));
            assert!(exchange(render.raw(), RENDER_RELEASE, at(release as *const ())));
            let (mut opened, mut object) = (std::ptr::null_mut(), std::ptr::null_mut());
            let open: OpenStream = slot(client.raw(), OPEN_STREAM);
            assert!(open(client.raw(), std::ptr::null(), &ISpatialAudioObjectRenderStream::IID, &mut opened).is_ok());
            assert_eq!(opened, stream.raw());
            assert!(slot::<OpenObject>(opened, STREAM_OBJECT)(opened, 1, &mut object).is_ok());

            round(opened, object);
            assert_eq!(speaker.played, vec![0.0; 480]);
            assert!(slot::<Release>(render.raw(), RENDER_RELEASE)(render.raw(), 480, 0).is_ok());
            assert_eq!(FLAGS.load(Ordering::Acquire), 2);

            // Coming back: louder with every round.
            QUIET.store(false, Ordering::Release);
            BACK_AT.store(now_ms() - BACK_MS / 2, Ordering::Release);
            round(opened, object);
            assert!(speaker.played[0] > 0.1 && speaker.played[479] < 0.2 && speaker.played[0] < speaker.played[479]);
            BACK_AT.store(0, Ordering::Release);
            round(opened, object);
            assert_eq!(speaker.played, vec![0.25; 480]);
            assert!(slot::<Release>(render.raw(), RENDER_RELEASE)(render.raw(), 480, 0).is_ok());
            assert_eq!(FLAGS.load(Ordering::Acquire), 0);

            // Nothing of ours is left in the tables, and it can be put there again.
            let ours: usize = slot(stream.raw(), STREAM_END);
            assert_eq!(undo(), 0);
            assert_eq!(slot::<usize>(client.raw(), OPEN_STREAM), at(w_open as *const ()));
            assert_eq!(slot::<usize>(stream.raw(), STREAM_BEGIN), at(w_begin as *const ()));
            assert_eq!(slot::<usize>(stream.raw(), STREAM_END), at(w_end as *const ()));
            assert_eq!(slot::<usize>(stream.raw(), STREAM_OBJECT), at(w_object as *const ()));
            assert_eq!(slot::<usize>(speaker.raw(), OBJECT_BUFFER), at(w_buffer as *const ()));
            assert_eq!(slot::<usize>(render.raw(), RENDER_RELEASE), at(w_release as *const ()));
            redo();
            assert_eq!(slot::<usize>(stream.raw(), STREAM_END), ours);
            QUIET.store(true, Ordering::Release);
            round(opened, object);
            assert_eq!(speaker.played, vec![0.0; 480]);

            // Somebody else's function on top of ours stays there.
            *stream.table.add(STREAM_END) = at(w_end as *const ()) ^ 1;
            undo();
            assert_eq!(slot::<usize>(stream.raw(), STREAM_END), at(w_end as *const ()) ^ 1);
            QUIET.store(false, Ordering::Release);
        }
    }
}
