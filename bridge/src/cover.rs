//! The launcher's loading screen, seen from inside the game. While it is up nothing of ours is drawn, no page is shown
//! and no key of the scripts counts: their menus would fight with it for the top of the screen, which flickers. It is a
//! window of the launcher's, so when the launcher is gone it is gone too; what the game loads then is still no place for
//! a menu, nor for its song.

use rfo_shared::now_ms;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, RegisterWindowMessageW};

/// These four are the launcher's too, see launcher/src/cover.rs.
const CLASS: PCWSTR = w!("RfoCover");
const MESSAGE: PCWSTR = w!("RfoCoverWorld");
/// This module says when the world can be seen; the launcher need not guess.
const WILL_SAY: usize = 1;
const WORLD_READY: usize = 2;

/// When a game starts, it shows the world and then turns black once more, to put the character where the save says:
/// 6.0 s after the first time. [log | build 1794606036 | start of 24 Dec 2026, 22:41] A slower machine may take longer.
const SECOND_BLACK_MS: u64 = 20_000;
/// The world counts as shown, and the next black as the second one, after this.
const SHOWN_MS: u64 = 1_000;
/// Nothing moves on the screen any more.
const CALM_MS: u64 = 700;
/// In the world for as long as this and never a calm picture: nothing more is waited for. The launcher does the same.
const STUCK_MS: u64 = 45_000;
/// Without the window the game stays silent for no longer than this: the player may be in the game's own menu.
const SILENT_AT_MOST_MS: u64 = 120_000;
const NOTES: usize = 4;

/// What the game says about its picture.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// The character stands in the world, and the server's scripts run or there is a page that says why they do not.
    pub playing: bool,
    /// Black, or on its way there or back.
    pub black: bool,
    /// The game's own loading picture, or its flight from one character to the next.
    pub loading: bool,
}

/// When the picture behind the loading screen is worth looking at.
#[derive(Default)]
struct Opening {
    playing_since: Option<u64>,
    clear_since: Option<u64>,
    shown: bool,
    second_black: bool,
    /// Once is enough, unless there is a window to tell.
    over: bool,
}

impl Opening {
    const fn new() -> Self {
        Self { playing_since: None, clear_since: None, shown: false, second_black: false, over: false }
    }

    fn ready(&mut self, now: u64, seen: Seen) -> bool {
        let ready = self.calm(now, seen);
        let stuck = seen.playing && now.saturating_sub(*self.playing_since.get_or_insert(now)) >= STUCK_MS;
        self.over |= ready || stuck;
        ready
    }

    fn calm(&mut self, now: u64, seen: Seen) -> bool {
        self.second_black |= self.shown && seen.black;
        if !seen.playing || seen.black || seen.loading {
            self.clear_since = None;
            return false;
        }
        let clear = now.saturating_sub(*self.clear_since.get_or_insert(now));
        self.shown |= clear >= SHOWN_MS;
        clear >= if self.second_black { CALM_MS } else { SECOND_BLACK_MS }
    }
}

struct Cover {
    opening: Opening,
    last: Option<Seen>,
    /// The window that was told the world is ready.
    told: isize,
    since: u64,
    /// What the player is still to be told.
    notes: Vec<String>,
}

static COVER: Mutex<Cover> =
    Mutex::new(Cover { opening: Opening::new(), last: None, told: 0, since: 0, notes: Vec::new() });
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// When the window went.
static GONE_AT: AtomicU64 = AtomicU64::new(0);
/// Turned off only between two frames of the scripts.
static UP: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, Cover> {
    COVER.lock().unwrap_or_else(|e| e.into_inner())
}

fn tell(window: isize, what: usize) {
    // SAFETY: plain calls; a window that has gone since is an error, not a fault.
    unsafe {
        let _ = PostMessageW(HWND(window as *mut _), RegisterWindowMessageW(MESSAGE), WPARAM(what), LPARAM(0));
    }
}

fn look() {
    // SAFETY: a plain query.
    let window = unsafe { FindWindowW(CLASS, None) }.map_or(0, |w| w.0 as isize);
    if window != 0 {
        UP.store(true, Ordering::Release);
    }
    if WINDOW.load(Ordering::Acquire) == window {
        return;
    }
    GONE_AT.store(now_ms(), Ordering::Release);
    WINDOW.store(window, Ordering::Release);
    if window != 0 {
        tell(window, WILL_SAY);
    }
}

/// From the first moment on, long before there are scripts.
pub fn watch() {
    look();
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(if WINDOW.load(Ordering::Acquire) != 0 { 25 } else { 100 }));
        look();
    });
}

fn silent(window: bool, up: bool, gone_for: u64) -> bool {
    window || (up && gone_for < SILENT_AT_MOST_MS)
}

/// Nothing of the game's own sound belongs in the player's ears.
pub fn hushed() -> bool {
    let gone_for = now_ms().saturating_sub(GONE_AT.load(Ordering::Acquire));
    silent(WINDOW.load(Ordering::Acquire) != 0, up(), gone_for)
}

/// Nothing of ours belongs on the screen: the window is there, or the game still loads after the player closed it.
pub fn up() -> bool {
    UP.load(Ordering::Acquire)
}

/// Script fiber, before anything draws. True in the frame in which the scripts get the screen.
pub fn frame(now: u64, seen: impl FnOnce() -> Seen) -> bool {
    if !up() {
        return false;
    }
    let window = WINDOW.load(Ordering::Acquire);
    let mut c = state();
    if c.since == 0 {
        c.since = now;
    }
    let seen = seen();
    if c.last != Some(seen) {
        crate::log_line(&format!("[cover] +{} ms {seen:?}", now - c.since));
        c.last = Some(seen);
    }
    let ready = c.opening.ready(now, seen);
    if window == 0 {
        if !c.opening.over {
            return false;
        }
        crate::log_line(&format!("[cover] the screen is the scripts', {} ms after they could draw", now - c.since));
        (c.since, c.told) = (0, 0);
        UP.store(false, Ordering::Release);
        return true;
    }
    if ready && c.told != window {
        crate::log_line(&format!("[cover] +{} ms the world is ready", now - c.since));
        c.told = window;
        tell(window, WORLD_READY);
    }
    false
}

/// Keeps a notice for the next frame in which the player can see it.
pub fn note(text: &str) {
    let mut c = state();
    if !c.notes.iter().any(|n| n == text) {
        if c.notes.len() == NOTES {
            c.notes.remove(0);
        }
        c.notes.push(text.into());
    }
}

/// What the player is to be told now: nothing under the loading screen.
pub fn notes() -> Vec<String> {
    if up() {
        return Vec::new();
    }
    std::mem::take(&mut state().notes)
}

/// For the tests of what else keeps still meanwhile.
#[cfg(test)]
pub fn pretend(up: bool) {
    UP.store(up, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    const IN: Seen = Seen { playing: true, black: false, loading: false };
    const BLACK: Seen = Seen { black: true, ..IN };

    /// The time at which the screen may go, for a list of (until, seen).
    fn opens(o: &mut Opening, from: u64, course: &[(u64, Seen)]) -> Option<u64> {
        let mut now = from;
        for (until, seen) in course {
            while now < *until {
                if o.ready(now, *seen) {
                    return Some(now);
                }
                now += 33;
            }
        }
        None
    }

    #[test]
    fn what_is_said_under_the_loading_screen_is_told_once_it_is_gone() {
        let _turn = crate::one_test_at_a_time();
        notes();
        pretend(true);
        ["one", "two", "one"].iter().for_each(|text| note(text));
        assert!(notes().is_empty());
        pretend(false);
        assert_eq!(notes(), ["one", "two"]);
        assert!(notes().is_empty());
    }

    #[test]
    fn the_second_black_of_a_start_is_waited_for() {
        // The recorded start: the picture came at 4147, went black from 10112 to 13837 and stayed.
        let loading = Seen { loading: true, ..BLACK };
        let course = [(2511, loading), (4147, BLACK), (10_112, IN), (13_837, BLACK), (30_000, IN)];
        let at = opens(&mut Opening::default(), 438, &course).unwrap();
        assert!((13_837 + 700..13_837 + 800).contains(&at), "{at}");
    }

    #[test]
    fn a_start_without_a_second_black_opens_after_a_while() {
        let course = [(4147, BLACK), (60_000, IN)];
        let at = opens(&mut Opening::default(), 0, &course).unwrap();
        assert!((4147 + 20_000..4147 + 20_100).contains(&at), "{at}");
    }

    #[test]
    fn a_picture_for_a_blink_is_not_the_world() {
        // Two frames of picture before the black of the start: that black is still the first.
        let course = [(66, IN), (4147, BLACK), (10_112, IN), (13_837, BLACK), (30_000, IN)];
        let at = opens(&mut Opening::default(), 0, &course).unwrap();
        assert!(at > 13_837, "{at}");
    }

    #[test]
    fn a_slow_machine_takes_its_time_between_the_two() {
        let course = [(9_000, BLACK), (26_000, IN), (38_000, BLACK), (60_000, IN)];
        let at = opens(&mut Opening::default(), 0, &course).unwrap();
        assert!((38_700..38_800).contains(&at), "{at}");
    }

    #[test]
    fn a_window_closed_too_early_does_not_end_the_loading() {
        let mut o = Opening::default();
        // The player closed it at once: the menus wait for the world all the same.
        assert_eq!(opens(&mut o, 0, &[(4147, BLACK), (10_112, IN), (13_800, BLACK)]), None);
        assert!(!o.over);
        opens(&mut o, 13_800, &[(20_000, IN)]).unwrap();
        assert!(o.over);
        // And what comes later is the game's own business.
        assert!(!o.ready(20_033, BLACK) && o.over);
    }

    #[test]
    fn a_picture_that_never_calms_down_is_not_waited_for_for_ever() {
        let mut o = Opening::default();
        for now in (0..STUCK_MS + 4_000).step_by(33) {
            // Black for a frame every half a second.
            o.ready(now, Seen { playing: now >= 3_000, black: now % 500 < 33, loading: false });
            assert_eq!(o.over, now >= STUCK_MS + 3_003, "{now}");
        }
    }

    #[test]
    fn the_game_is_silent_for_as_long_as_it_loads() {
        assert!(silent(true, true, 999_999) && silent(true, false, 0));
        assert!(silent(false, true, 0) && silent(false, true, SILENT_AT_MOST_MS - 1));
        assert!(!silent(false, true, SILENT_AT_MOST_MS), "somebody in the game's own menu hears it again");
        assert!(!silent(false, false, 0), "started without the launcher, or in the world");
    }

    #[test]
    fn the_next_server_in_the_same_game_does_not_wait_again() {
        let mut o = Opening::default();
        opens(&mut o, 0, &[(4147, BLACK), (10_112, IN), (13_837, BLACK), (30_000, IN)]).unwrap();
        let away = Seen { playing: false, ..IN };
        let at = opens(&mut o, 90_000, &[(95_000, away), (120_000, IN)]).unwrap();
        assert!((95_700..95_800).contains(&at), "{at}");
    }

    #[test]
    fn nothing_opens_without_a_character_or_over_the_games_own_loading() {
        let mut o = Opening::default();
        assert_eq!(opens(&mut o, 0, &[(60_000, Seen { playing: false, ..IN })]), None);
        assert_eq!(opens(&mut o, 60_000, &[(120_000, Seen { loading: true, ..IN })]), None);
        assert_eq!(opens(&mut o, 120_000, &[(180_000, BLACK)]), None);
    }
}
