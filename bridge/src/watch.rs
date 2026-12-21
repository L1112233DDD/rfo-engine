//! Where the script thread is right now, for the thread that notices when it stops. Nothing here
//! calls into the game, and the script thread never waits on the watcher.

use rfo_shared::now_ms;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::Duration;

const NAMES: usize = 128;
const DEPTH: usize = 8;
/// How long without a heartbeat before each report. The game ends itself after about 25 s.
const REPORT_AT_MS: [u64; 3] = [3_000, 10_000, 20_000];

pub struct Watch {
    names: [OnceLock<&'static str>; NAMES],
    stack: [AtomicU32; DEPTH],
    depth: AtomicUsize,
    last: AtomicU32,
    beat_ms: AtomicU64,
    /// Lua hook, event or chunk last entered.
    label: Mutex<String>,
    /// Argument of the last call that recorded one.
    detail: Mutex<String>,
}

/// Leaves the section when dropped.
pub struct Mark<'a>(&'a Watch);

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        self.0.depth.fetch_sub(1, Ordering::Relaxed);
    }
}

fn overwrite(slot: &Mutex<String>, args: std::fmt::Arguments<'_>) {
    // The watcher may be copying it: skipping one update is better than waiting.
    if let Ok(mut s) = slot.try_lock() {
        s.clear();
        let _ = s.write_fmt(args);
    }
}

impl Watch {
    pub const fn new() -> Self {
        Self {
            names: [const { OnceLock::new() }; NAMES],
            stack: [const { AtomicU32::new(0) }; DEPTH],
            depth: AtomicUsize::new(0),
            last: AtomicU32::new(u32::MAX),
            beat_ms: AtomicU64::new(0),
            label: Mutex::new(String::new()),
            detail: Mutex::new(String::new()),
        }
    }

    fn id(&self, name: &'static str) -> u32 {
        for (i, slot) in self.names.iter().enumerate() {
            if *slot.get_or_init(|| name) == name {
                return i as u32;
            }
        }
        NAMES as u32
    }

    fn name(&self, id: u32) -> &'static str {
        self.names.get(id as usize).and_then(|s| s.get()).copied().unwrap_or("?")
    }

    /// Script thread only: the stack has one owner.
    pub fn enter(&self, name: &'static str) -> Mark<'_> {
        let id = self.id(name);
        let depth = self.depth.load(Ordering::Relaxed);
        if let Some(slot) = self.stack.get(depth) {
            slot.store(id, Ordering::Relaxed);
        }
        self.depth.store(depth + 1, Ordering::Release);
        self.last.store(id, Ordering::Relaxed);
        Mark(self)
    }

    pub fn beat(&self, now_ms: u64) {
        self.beat_ms.store(now_ms, Ordering::Release);
    }

    fn describe(&self) -> String {
        let depth = self.depth.load(Ordering::Acquire).min(DEPTH);
        let path: Vec<&str> =
            self.stack[..depth].iter().map(|s| self.name(s.load(Ordering::Relaxed))).collect();
        let path = if path.is_empty() { "(between sections)".to_string() } else { path.join(" > ") };
        let text = |m: &Mutex<String>| m.try_lock().map(|s| s.clone()).unwrap_or_else(|_| "?".into());
        format!(
            "in {path} | last_call={} last_lua={} last_detail={}",
            self.name(self.last.load(Ordering::Relaxed)),
            text(&self.label),
            text(&self.detail),
        )
    }
}

/// The watcher's own memory between two looks.
#[derive(Default)]
pub struct Stall {
    beat: u64,
    reports: usize,
}

impl Stall {
    pub fn check(&mut self, watch: &Watch, now_ms: u64) -> Option<String> {
        let beat = watch.beat_ms.load(Ordering::Acquire);
        if beat == 0 {
            return None;
        }
        if beat != self.beat {
            let line = (self.reports > 0)
                .then(|| format!("watchdog: script loop resumed after {} ms", beat.saturating_sub(self.beat)));
            self.beat = beat;
            self.reports = 0;
            return line;
        }
        let quiet = now_ms.saturating_sub(beat);
        if REPORT_AT_MS.get(self.reports).is_some_and(|&at| quiet >= at) {
            self.reports += 1;
            return Some(format!("watchdog: no heartbeat for {quiet} ms, {}", watch.describe()));
        }
        None
    }
}

static WATCH: Watch = Watch::new();

pub fn mark(name: &'static str) -> Mark<'static> {
    WATCH.enter(name)
}

pub fn beat() {
    WATCH.beat(now_ms());
}

pub fn label(args: std::fmt::Arguments<'_>) {
    overwrite(&WATCH.label, args);
}

pub fn detail(args: std::fmt::Arguments<'_>) {
    overwrite(&WATCH.detail, args);
}

pub fn current_label() -> String {
    WATCH.label.try_lock().map(|s| s.clone()).unwrap_or_default()
}

/// Starts the watcher once; `log` runs on its thread.
pub fn start(log: fn(&str)) {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(move || {
            let mut stall = Stall::default();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if let Some(line) = stall.check(&WATCH, now_ms()) {
                    log(&line);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_names_the_path_it_is_stuck_in() {
        let w = Watch::new();
        let mut s = Stall::default();
        assert_eq!(s.check(&w, 50_000), None, "not started");
        w.beat(1_000);
        assert_eq!(s.check(&w, 1_000), None);
        let outer = w.enter("client_lua_tick");
        drop(w.enter("lua_give_weapon"));
        overwrite(&w.detail, format_args!("{:?}", "a\u{202b}b"));
        let inner = w.enter("lua_draw_text");
        assert_eq!(s.check(&w, 3_999), None);
        let line = s.check(&w, 4_000).unwrap();
        assert!(line.contains("in client_lua_tick > lua_draw_text |"), "{line}");
        assert!(line.contains("last_call=lua_draw_text") && line.contains(r"a\u{202b}b"), "{line}");
        assert_eq!(s.check(&w, 4_500), None, "one line per threshold");
        assert!(s.check(&w, 11_000).is_some());
        drop(inner);
        drop(outer);
        w.beat(12_000);
        assert_eq!(s.check(&w, 12_000).unwrap(), "watchdog: script loop resumed after 11000 ms");
        assert!(s.check(&w, 15_000).unwrap().contains("(between sections)"));
    }
}
