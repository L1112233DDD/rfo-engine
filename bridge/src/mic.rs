//! Voice chat. The microphone goes to the server in 20 ms packets over UDP and the others come out of the default
//! speakers. Windows does the resampling and mixing with the game's own sound, which is not touched.
//!
//! The microphone is only open while the player talks, tests it, or chose to have it always open.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, Once};
use std::time::Duration;

use rfo_shared::{encode_udp_client, now_ms, UdpClientMsg, VOICE_NEAR_M};
use uuid::Uuid;
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const RATE: u32 = 16_000;
/// 20 ms.
const FRAME: usize = 320;
/// The first sample, the step index, then four bits a sample.
const PACKET: usize = 3 + FRAME / 2;

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
    130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060,
    1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132,
    7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// IMA ADPCM. Every packet starts from its own header, so a lost one harms nothing after it.
struct Adpcm {
    value: i32,
    index: i32,
}

impl Adpcm {
    fn step(&mut self, code: u8) -> i16 {
        let step = STEPS[self.index as usize];
        let mut diff = step >> 3;
        for (bit, part) in [(4, step), (2, step >> 1), (1, step >> 2)] {
            if code & bit != 0 {
                diff += part;
            }
        }
        self.value = (self.value + if code & 8 != 0 { -diff } else { diff }).clamp(-32768, 32767);
        self.index = (self.index + INDEX[(code & 7) as usize]).clamp(0, 88);
        self.value as i16
    }

    fn code(&mut self, sample: i16) -> u8 {
        let step = STEPS[self.index as usize];
        let diff = sample as i32 - self.value;
        let code = ((diff.abs() * 4 / step).min(7) as u8) | if diff < 0 { 8 } else { 0 };
        self.step(code);
        code
    }
}

fn compress(frame: &[i16; FRAME], index: &mut u8) -> Vec<u8> {
    let mut state = Adpcm { value: frame[0] as i32, index: *index as i32 };
    let mut out = Vec::with_capacity(PACKET);
    out.extend_from_slice(&frame[0].to_le_bytes());
    out.push(*index);
    for pair in frame.chunks_exact(2) {
        let low = state.code(pair[0]);
        out.push(low | state.code(pair[1]) << 4);
    }
    *index = state.index as u8;
    out
}

fn expand(data: &[u8]) -> Option<[i16; FRAME]> {
    if data.len() != PACKET || data[2] > 88 {
        return None;
    }
    let mut state = Adpcm { value: i16::from_le_bytes([data[0], data[1]]) as i32, index: data[2] as i32 };
    let mut out = [0i16; FRAME];
    for (pair, byte) in out.chunks_exact_mut(2).zip(&data[3..]) {
        pair[0] = state.step(byte & 15);
        pair[1] = state.step(byte >> 4);
    }
    Some(out)
}

fn rms(frame: &[i16]) -> f32 {
    (frame.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / frame.len().max(1) as f32).sqrt()
}

/// Quieter than this is the room, not a voice.
const VOICE_RMS: f32 = 260.0;
const TARGET_RMS: f32 = 3200.0;
const MAX_GAIN: f32 = 6.0;
/// Frames still sent after the voice or the key stopped, so that words are not cut off.
const TAIL: u8 = 12;

/// Decides which frames of the microphone are sent, and evens out quiet and loud microphones.
struct Sender {
    seq: u16,
    index: u8,
    gain: f32,
    tail: u8,
}

impl Default for Sender {
    fn default() -> Self {
        Self { seq: 0, index: 0, gain: 1.0, tail: 0 }
    }
}

impl Sender {
    /// `key` sends everything, `open` only what sounds like a voice.
    fn frame(&mut self, frame: &[i16; FRAME], key: bool, open: bool) -> Option<(u16, Vec<u8>)> {
        let loud = rms(frame);
        let voice = loud > VOICE_RMS;
        if key || (open && voice) {
            self.tail = TAIL;
        } else if self.tail == 0 {
            return None;
        } else {
            self.tail -= 1;
        }
        if voice {
            self.gain += ((TARGET_RMS / loud).clamp(0.5, MAX_GAIN) - self.gain) * 0.08;
        }
        let peak = frame.iter().map(|s| (*s as f32).abs()).fold(1.0, f32::max);
        let gain = self.gain.min(30_000.0 / peak);
        let even = frame.map(|s| (s as f32 * gain) as i16);
        self.seq = self.seq.wrapping_add(1);
        Some((self.seq, compress(&even, &mut self.index)))
    }
}

/// Collected before a voice starts, so that uneven arrival does not break it up.
const PREFILL: usize = FRAME * 3;
const MAX_QUEUE: usize = FRAME * 12;
const NEW_WORDS_MS: u64 = 400;

/// The voice of one player on its way to the speakers.
#[derive(Default)]
struct Speaker {
    next: Option<u16>,
    queue: VecDeque<i16>,
    last: Vec<i16>,
    playing: bool,
    near: bool,
    heard_ms: u64,
    level: f32,
}

impl Speaker {
    fn push(&mut self, seq: u16, near: bool, frame: [i16; FRAME], now: u64) {
        if now.saturating_sub(self.heard_ms) > NEW_WORDS_MS {
            self.next = None;
        }
        let missing = seq.wrapping_sub(self.next.unwrap_or(seq));
        if missing >= 0x8000 {
            return; // too late, or twice
        }
        for n in 1..=missing.min(4) {
            let quieter = 0.5f32.powi(n as i32);
            self.queue.extend(self.last.iter().map(|s| (*s as f32 * quieter) as i16));
        }
        self.queue.extend(frame);
        if self.queue.len() > MAX_QUEUE {
            let extra = self.queue.len() - PREFILL;
            self.queue.drain(..extra);
        }
        self.level = rms(&frame);
        self.last = frame.to_vec();
        (self.next, self.near, self.heard_ms) = (Some(seq.wrapping_add(1)), near, now);
    }

    fn mix_into(&mut self, out: &mut [f32], gain: f32, now: u64) {
        let ended = now.saturating_sub(self.heard_ms) > 100;
        self.playing = !self.queue.is_empty() && (self.playing || ended || self.queue.len() >= PREFILL);
        if self.playing {
            let count = self.queue.len().min(out.len());
            for (slot, sample) in out.iter_mut().zip(self.queue.drain(..count)) {
                *slot += sample as f32 * gain;
            }
        }
    }
}

/// How much of a nearby voice is left at a distance in metres.
fn falloff(distance: f32) -> f32 {
    let full = 6.0;
    (1.0 - ((distance - full) / (VOICE_NEAR_M - full)).clamp(0.0, 1.0)).powi(2)
}

static LINK: Mutex<Option<(UdpSocket, u128)>> = Mutex::new(None);
static TALK_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static TEST_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static ALWAYS_OPEN: AtomicBool = AtomicBool::new(false);
static NEAR_ONLY: AtomicBool = AtomicBool::new(false);
static VOLUME: AtomicU32 = AtomicU32::new(100);
static LEVEL: AtomicU32 = AtomicU32::new(0);
static SENT_MS: AtomicU64 = AtomicU64::new(0);
static MUTED: Mutex<Option<HashSet<Uuid>>> = Mutex::new(None);
static SPEAKERS: Mutex<Option<HashMap<Uuid, Speaker>>> = Mutex::new(None);
static TROUBLE: Mutex<&str> = Mutex::new("");
static WAKE_MIC: Condvar = Condvar::new();
static WAKE_SPEAKERS: Condvar = Condvar::new();
static IDLE: Mutex<()> = Mutex::new(());

/// The microphone stays ready this long after the last word: opening it takes a moment.
const KEEP_MIC_MS: u64 = 20_000;
const KEEP_SPEAKERS_MS: u64 = 10_000;
const RETRY: Duration = Duration::from_secs(3);

pub fn connect(socket: UdpSocket, token: u128) {
    if let Ok(mut link) = LINK.lock() {
        *link = Some((socket, token));
    }
    static THREADS: Once = Once::new();
    THREADS.call_once(|| {
        std::thread::spawn(|| run("microphone", &WAKE_MIC, mic_wanted, listen));
        std::thread::spawn(|| run("speakers", &WAKE_SPEAKERS, speakers_wanted, play));
    });
}

pub fn disconnect() {
    TALK_UNTIL_MS.store(0, Relaxed);
    TEST_UNTIL_MS.store(0, Relaxed);
    if let Ok(mut link) = LINK.lock() {
        *link = None;
    }
    if let Ok(mut speakers) = SPEAKERS.lock() {
        *speakers = None;
    }
}

/// Has to be repeated while the key is held: a script that stops also stops the microphone.
pub fn talk() {
    TALK_UNTIL_MS.store(now_ms() + 200, Relaxed);
    WAKE_MIC.notify_all();
}

/// Measures the microphone without sending anything; repeated like `talk`.
pub fn test() {
    TEST_UNTIL_MS.store(now_ms() + 200, Relaxed);
    WAKE_MIC.notify_all();
}

pub fn set(always_open: bool, near_only: bool, volume: u32) {
    ALWAYS_OPEN.store(always_open, Relaxed);
    NEAR_ONLY.store(near_only, Relaxed);
    VOLUME.store(volume.min(200), Relaxed);
    WAKE_MIC.notify_all();
}

/// What a script chose goes with the script: no open microphone and nobody muted without a menu that shows it.
pub fn reset() {
    set(false, false, 100);
    if let Ok(mut muted) = MUTED.lock() {
        *muted = None;
    }
}

pub fn mute(id: Uuid, on: bool) {
    if let Ok(mut muted) = MUTED.lock() {
        let muted = muted.get_or_insert_with(HashSet::new);
        if on { muted.insert(id) } else { muted.remove(&id) };
    }
}

fn is_muted(id: &Uuid) -> bool {
    MUTED.lock().is_ok_and(|m| m.as_ref().is_some_and(|m| m.contains(id)))
}

/// `off`: this server has no voice. `no_udp`: only the slow connection works. Empty when all is well.
pub fn trouble() -> &'static str {
    if LINK.lock().map_or(true, |l| l.is_none()) {
        "off"
    } else if !crate::TX_UDP.load(Relaxed) {
        "no_udp"
    } else {
        TROUBLE.lock().map_or("", |t| *t)
    }
}

/// The loudness of the own microphone, 0 to 1, and whether it is being sent.
pub fn own() -> (f32, bool) {
    (LEVEL.load(Relaxed) as f32 / 1000.0, now_ms().saturating_sub(SENT_MS.load(Relaxed)) < 150)
}

pub fn speaking() -> Vec<(Uuid, f32)> {
    let now = now_ms();
    let Ok(speakers) = SPEAKERS.lock() else { return Vec::new() };
    let talking = speakers.iter().flatten().filter(|(id, s)| now.saturating_sub(s.heard_ms) < 300 && !is_muted(id));
    talking.map(|(id, s)| (*id, shown(s.level))).collect()
}

fn shown(rms: f32) -> f32 {
    (rms / 6000.0).sqrt().min(1.0)
}

/// A packet of another player's voice.
pub fn heard(from: Uuid, seq: u16, near: bool, data: &[u8]) {
    let (Some(frame), false) = (expand(data), is_muted(&from)) else { return };
    if let Ok(mut speakers) = SPEAKERS.lock() {
        speakers.get_or_insert_with(HashMap::new).entry(from).or_default().push(seq, near, frame, now_ms());
    }
    WAKE_SPEAKERS.notify_all();
}

fn mic_wanted(for_ms: u64) -> bool {
    let until = TALK_UNTIL_MS.load(Relaxed).max(TEST_UNTIL_MS.load(Relaxed));
    let linked = LINK.lock().is_ok_and(|l| l.is_some());
    // While the game loads the player hears nobody, and nothing tells them that they are heard.
    linked && !crate::cover::up() && (ALWAYS_OPEN.load(Relaxed) || now_ms() < until + for_ms)
}

fn speakers_wanted(for_ms: u64) -> bool {
    let now = now_ms();
    SPEAKERS.lock().is_ok_and(|s| s.iter().flatten().any(|(_, s)| now.saturating_sub(s.heard_ms) < 300 + for_ms))
}

fn run(what: &str, wake: &Condvar, wanted: fn(u64) -> bool, work: fn() -> windows::core::Result<()>) {
    // SAFETY: this thread is ours and never leaves the apartment.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut said = String::new();
    loop {
        while !wanted(0) {
            if let Ok(idle) = IDLE.lock() {
                let _ = wake.wait_timeout(idle, Duration::from_millis(500));
            }
        }
        let (word, line) = match work() {
            Ok(()) => ("", format!("[mic] {what} closed")),
            Err(e) => (if e.code() == E_ACCESSDENIED { "blocked" } else { "no_device" }, format!("[mic] {what}: {e}")),
        };
        if what == "microphone" {
            LEVEL.store(0, Relaxed);
            if let Ok(mut trouble) = TROUBLE.lock() {
                *trouble = word;
            }
        }
        if said != line {
            crate::log_line(&line);
            said = line;
        }
        if !word.is_empty() {
            std::thread::sleep(RETRY);
        }
    }
}

/// The default microphone or speakers as 16 kHz mono; Windows converts.
struct Stream {
    client: IAudioClient,
    event: HANDLE,
    devices: IMMDeviceEnumerator,
    flow: EDataFlow,
    /// Which device this is. A stream stays on it, whatever Windows makes the default later.
    device: Vec<u16>,
    look_ms: u64,
}

const LOOK_EVERY_MS: u64 = 2000;

unsafe fn default_device(devices: &IMMDeviceEnumerator, flow: EDataFlow) -> windows::core::Result<(IMMDevice, Vec<u16>)> {
    // Not the "communications" role: opening that one makes Windows turn the game down.
    let device = devices.GetDefaultAudioEndpoint(flow, eConsole)?;
    let id = device.GetId()?;
    let name = id.as_wide().to_vec();
    CoTaskMemFree(Some(id.0 as *const _));
    Ok((device, name))
}

impl Stream {
    fn open(flow: EDataFlow) -> windows::core::Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: 1, // PCM
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags =
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: plain COM calls on a thread that joined the apartment; `format` outlives the call that reads it.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let (endpoint, device) = default_device(&devices, flow)?;
            let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
            let event = CreateEventW(None, false, false, None)?;
            let stream = Self { client, event, devices, flow, device, look_ms: now_ms() + LOOK_EVERY_MS };
            stream.client.SetEventHandle(stream.event)?;
            Ok(stream)
        }
    }

    /// The player plugged in a headset, or chose another device in Windows: time to open that one.
    fn replaced(&mut self) -> bool {
        let now = now_ms();
        if now < self.look_ms {
            return false;
        }
        self.look_ms = now + LOOK_EVERY_MS;
        // SAFETY: as in `open`, on the same thread.
        unsafe { default_device(&self.devices, self.flow) }.is_ok_and(|(_, id)| id != self.device)
    }

    fn wait(&self) {
        // SAFETY: the event lives as long as `self`.
        unsafe { WaitForSingleObject(self.event, 200) };
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: created in `open`, closed once.
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}

fn listen() -> windows::core::Result<()> {
    let mut stream = Stream::open(eCapture)?;
    // SAFETY: `data` is valid for `count` samples until ReleaseBuffer.
    let source: IAudioCaptureClient = unsafe { stream.client.GetService()? };
    unsafe { stream.client.Start()? };
    if let Ok(mut trouble) = TROUBLE.lock() {
        *trouble = "";
    }
    crate::log_line("[mic] microphone open");
    let mut sender = Sender::default();
    let mut samples: Vec<i16> = Vec::with_capacity(FRAME * 4);
    while mic_wanted(KEEP_MIC_MS) && !stream.replaced() {
        stream.wait();
        unsafe {
            while source.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                source.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    samples.resize(samples.len() + count as usize, 0);
                } else {
                    samples.extend_from_slice(std::slice::from_raw_parts(data as *const i16, count as usize));
                }
                source.ReleaseBuffer(count)?;
            }
        }
        let whole = samples.len() / FRAME * FRAME;
        for frame in samples[..whole].chunks_exact(FRAME) {
            let frame: &[i16; FRAME] = frame.try_into().expect("whole frames");
            LEVEL.store((shown(rms(frame)) * 1000.0) as u32, Relaxed);
            let key = now_ms() < TALK_UNTIL_MS.load(Relaxed);
            if let Some((seq, data)) = sender.frame(frame, key, ALWAYS_OPEN.load(Relaxed)) {
                send(seq, data);
            }
        }
        samples.drain(..whole);
    }
    Ok(())
}

fn send(seq: u16, data: Vec<u8>) {
    let Ok(link) = LINK.lock() else { return };
    let Some((socket, udp_token)) = link.as_ref() else { return };
    let near = NEAR_ONLY.load(Relaxed);
    if socket.send(&encode_udp_client(&UdpClientMsg::Voice { udp_token: *udp_token, seq, near, data })).is_ok() {
        SENT_MS.store(now_ms(), Relaxed);
    }
}

/// Sound handed to Windows ahead of time.
const AHEAD: u32 = RATE / 25;

fn play() -> windows::core::Result<()> {
    let mut stream = Stream::open(eRender)?;
    // SAFETY: `data` is valid for `count` samples until ReleaseBuffer.
    let sink: IAudioRenderClient = unsafe { stream.client.GetService()? };
    unsafe { stream.client.Start()? };
    crate::log_line("[mic] speakers open");
    let mut distances: HashMap<Uuid, f32> = HashMap::new();
    let mut looked_ms = 0;
    while speakers_wanted(KEEP_SPEAKERS_MS) && !stream.replaced() {
        stream.wait();
        let now = now_ms();
        if now.saturating_sub(looked_ms) > 100 {
            looked_ms = now;
            let me = crate::current_live_state().pos;
            distances = crate::current_remote_peers().iter().map(|p| (p.id, p.pos.dist2(me).sqrt())).collect();
        }
        let count = unsafe { AHEAD.saturating_sub(stream.client.GetCurrentPadding()?) };
        if count == 0 {
            continue;
        }
        let mut mix = vec![0f32; count as usize];
        let volume = VOLUME.load(Relaxed) as f32 / 100.0;
        if let Ok(mut speakers) = SPEAKERS.lock() {
            for (id, speaker) in speakers.iter_mut().flatten() {
                let far = if speaker.near { falloff(distances.get(id).copied().unwrap_or(0.0)) } else { 1.0 };
                let gain = if is_muted(id) { 0.0 } else { volume * far };
                speaker.mix_into(&mut mix, gain, now);
            }
        }
        unsafe {
            let data = sink.GetBuffer(count)? as *mut i16;
            for (i, sample) in mix.iter().enumerate() {
                data.add(i).write(sample.clamp(-32_000.0, 32_000.0) as i16);
            }
            sink.ReleaseBuffer(count, 0)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(volume: f32, from: usize) -> [i16; FRAME] {
        std::array::from_fn(|i| {
            let t = (from * FRAME + i) as f32 / RATE as f32;
            ((t * 440.0 * std::f32::consts::TAU).sin() * 0.7 + (t * 1270.0 * std::f32::consts::TAU).sin() * 0.3).mul_add(volume, 0.0) as i16
        })
    }

    #[test]
    fn a_voice_survives_compression() {
        let (mut index, mut noise, mut signal) = (0, 0f64, 0f64);
        for n in 0..50 {
            let frame = tone(8000.0, n);
            let data = compress(&frame, &mut index);
            assert_eq!(data.len(), PACKET);
            for (a, b) in frame.iter().zip(expand(&data).unwrap()) {
                noise += (*a as f64 - b as f64).powi(2);
                signal += (*a as f64).powi(2);
            }
        }
        let db = 10.0 * (signal / noise).log10();
        assert!(db > 20.0, "{db:.1} dB");
        assert!(expand(&[0; PACKET - 1]).is_none());
        assert!(expand(&[255; PACKET]).is_none());
        let loudest = compress(&[i16::MIN; FRAME], &mut 88);
        assert!(expand(&loudest).unwrap().iter().all(|s| *s < -20_000));
    }

    #[test]
    fn only_what_should_be_sent_is_sent() {
        let (quiet, loud) = (tone(60.0, 0), tone(8000.0, 0));
        let mut s = Sender::default();
        assert!(s.frame(&loud, false, false).is_none(), "no key, not always open");
        assert_eq!(s.frame(&quiet, true, false).unwrap().0, 1);
        assert_eq!((0..100).filter(|_| s.frame(&loud, false, false).is_some()).count(), TAIL as usize);
        assert!(s.frame(&quiet, false, true).is_none(), "the room is not a voice");
        assert!(s.frame(&loud, false, true).is_some());
        assert_eq!((0..100).filter(|_| s.frame(&quiet, false, true).is_some()).count(), TAIL as usize);
    }

    #[test]
    fn quiet_and_loud_microphones_end_up_alike() {
        for volume in [900.0, 5000.0, 30_000.0] {
            let mut s = Sender::default();
            let out = (0..200).map(|n| expand(&s.frame(&tone(volume, n), true, false).unwrap().1).unwrap()).last().unwrap();
            assert!((2000.0..12_000.0).contains(&rms(&out)), "{volume}: {}", rms(&out));
        }
    }

    #[test]
    fn a_voice_waits_for_enough_and_survives_loss() {
        let mut s = Speaker::default();
        let mut out = [0f32; FRAME];
        s.push(1, false, tone(8000.0, 0), 1000);
        s.mix_into(&mut out, 1.0, 1000);
        assert!(out.iter().all(|x| *x == 0.0), "still collecting");
        s.push(2, false, tone(8000.0, 1), 1020);
        s.push(4, false, tone(8000.0, 3), 1060);
        assert_eq!(s.queue.len(), FRAME * 4, "the lost one is filled in");
        s.push(3, false, tone(8000.0, 2), 1061);
        s.push(4, false, tone(8000.0, 3), 1062);
        assert_eq!(s.queue.len(), FRAME * 4, "late and doubled ones are dropped");
        s.mix_into(&mut out, 0.5, 1062);
        assert!(out.iter().any(|x| x.abs() > 1000.0));
        for n in 5..60 {
            s.push(n, false, tone(8000.0, 0), 1063);
        }
        assert!(s.queue.len() <= MAX_QUEUE, "a voice never falls far behind");
        s.push(9000, false, tone(8000.0, 0), 9000);
        assert_eq!(s.next, Some(9001), "new words start fresh");
    }

    #[test]
    fn the_last_words_are_played_out() {
        let mut s = Speaker::default();
        s.push(1, false, tone(8000.0, 0), 1000);
        let mut out = [0f32; FRAME * 2];
        s.mix_into(&mut out, 1.0, 1200);
        assert!(out[10..FRAME].iter().any(|x| *x != 0.0) && out[FRAME..].iter().all(|x| *x == 0.0));
        assert!(!{ s.mix_into(&mut out, 1.0, 1200); s.playing });
    }

    #[test]
    fn nearby_voices_fade_with_distance() {
        assert_eq!((falloff(0.0), falloff(6.0), falloff(VOICE_NEAR_M), falloff(900.0)), (1.0, 1.0, 0.0, 0.0));
        assert!(falloff(15.0) > falloff(30.0));
    }

    #[test]
    fn a_script_that_goes_takes_its_open_microphone_and_its_mutes_along() {
        let _turn = crate::one_test_at_a_time();
        let friend = Uuid::from_u128(77);
        set(true, true, 30);
        mute(friend, true);
        assert!(ALWAYS_OPEN.load(Relaxed) && is_muted(&friend));
        crate::vicehook::clear_script_state();
        assert!(!ALWAYS_OPEN.load(Relaxed) && !NEAR_ONLY.load(Relaxed) && !is_muted(&friend));
        assert_eq!(VOLUME.load(Relaxed), 100);
    }

    #[test]
    fn nobody_is_heard_from_the_loading_screen() {
        let _turn = crate::one_test_at_a_time();
        // Not through `connect`, which would open this computer's microphone.
        *LINK.lock().unwrap() = Some((UdpSocket::bind("127.0.0.1:0").unwrap(), 7));
        ALWAYS_OPEN.store(true, Relaxed);
        crate::cover::pretend(true);
        assert!(!mic_wanted(0));
        crate::cover::pretend(false);
        assert!(mic_wanted(0));
        ALWAYS_OPEN.store(false, Relaxed);
        assert!(!mic_wanted(0), "nobody holds the key");
        talk();
        assert!(mic_wanted(0));
        disconnect();
        assert!(!mic_wanted(0));
    }

    /// Needs speakers; nothing is played.
    /// `cargo test -p rfo-bridge another_default -- --ignored`
    #[test]
    #[ignore]
    fn another_default_device_is_noticed() {
        // SAFETY: this thread is the test's own.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut stream = Stream::open(eRender).unwrap();
        assert!(!stream.device.is_empty());
        stream.look_ms = 0;
        assert!(!stream.replaced(), "still the same one");
        stream.device.push(0);
        assert!(!stream.replaced(), "looked a moment ago");
        stream.look_ms = 0;
        assert!(stream.replaced());
    }

    /// The real microphone and speakers of this computer for a few seconds. Only counts and levels are looked at, and
    /// the packets stay on this computer. The tone played is barely audible.
    /// `cargo test -p rfo-bridge real_devices -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_devices_work() {
        let ear = UdpSocket::bind("127.0.0.1:0").unwrap();
        ear.set_nonblocking(true).unwrap();
        let mouth = UdpSocket::bind("127.0.0.1:0").unwrap();
        mouth.connect(ear.local_addr().unwrap()).unwrap();
        connect(mouth, 7);

        let (mut packets, mut loudest, mut first_ms, mut buf) = (0, 0f32, None, [0u8; 2048]);
        let start = now_ms();
        while now_ms() < start + 2500 {
            if now_ms() < start + 2000 {
                talk();
            }
            while let Ok(n) = ear.recv(&mut buf) {
                let Ok(UdpClientMsg::Voice { udp_token: 7, data, .. }) = rfo_shared::decode_udp_client(&buf[..n]) else { panic!() };
                loudest = loudest.max(rms(&expand(&data).unwrap()));
                packets += 1;
                first_ms.get_or_insert(now_ms() - start);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("microphone: {packets} packets, first after {first_ms:?} ms, loudest {loudest:.0}, trouble {:?}", *TROUBLE.lock().unwrap());

        let friend = Uuid::from_u128(1);
        let mut index = 0;
        for n in 0..50 {
            heard(friend, n, false, &compress(&tone(150.0, n as usize), &mut index));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(speaking().len(), 1);
        std::thread::sleep(Duration::from_millis(500));
        let left = SPEAKERS.lock().unwrap().as_ref().unwrap()[&friend].queue.len();
        println!("speakers: {left} samples left of {}", 50 * FRAME);
        assert_eq!(left, 0, "played out");
        assert!(speaking().is_empty());
        assert!(packets > 60, "{packets}");
        disconnect();
        assert!(!mic_wanted(0));
    }
}
