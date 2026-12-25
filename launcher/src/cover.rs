//! The loading screen over the game, from its start until the player stands in the world.
//!
//! It opens once and it closes once. The bridge inside the game draws nothing of its own while this window exists, says
//! when the world is worth looking at, and gives the screen to the scripts after the window has gone.

pub mod steps;

use crate::app::App;
use crate::join::Stage;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use steps::{Progress, Step};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Result, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// These four are the bridge's too, see bridge/src/cover.rs.
const CLASS: PCWSTR = w!("RfoCover");
const MESSAGE: PCWSTR = w!("RfoCoverWorld");
const WILL_SAY: usize = 1;
const WORLD_READY: usize = 2;
const PAGE: &str = include_str!("cover.html");
/// The page's top colour, as 0x00BBGGRR.
const BACK: COLORREF = COLORREF(0x001C_0D12);
const TICK: Duration = Duration::from_millis(50);
/// The timer while it appears or fades.
const SMOOTH: Duration = Duration::from_millis(10);
/// Without a game window by then, VODKA may be asking the player something.
const GAME_WINDOW_WAIT: Duration = Duration::from_secs(25);
/// For a bridge that does not say when: the game still shows the city from above and a black screen before it hands
/// over the character.
const LINGER: Duration = Duration::from_secs(16);
/// For one that said it would.
const LINGER_AT_MOST: Duration = Duration::from_secs(45);
const FADE: Duration = Duration::from_millis(550);
const APPEAR: Duration = Duration::from_millis(180);
/// The page is shown when it is complete; a slow one is not waited for any longer.
const PAGE_WAIT: Duration = Duration::from_millis(1500);
const PRESS_FROM: Duration = Duration::from_secs(3);
const PRESS_EVERY: Duration = Duration::from_millis(2500);
const PRESS_HELD: Duration = Duration::from_millis(120);

/// What the app knows while a join is on its way into the game.
pub struct Loading {
    pub stage: Stage,
    /// `None`: nothing new is known.
    pub step: Option<Step>,
    /// For the page.
    pub shown: Value,
}

struct Cover {
    app: Arc<App>,
    /// The launcher's window.
    main: HWND,
    hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    page_ready: bool,
    /// The page has painted what it was told first.
    painted: bool,
    made: Instant,
    /// When it began to appear, and to go.
    appeared: Option<Instant>,
    leaving: Option<Instant>,
    alpha: u8,
    timer: Duration,
    looked: Option<Instant>,
    placed: Option<RECT>,
    progress: Progress,
    shown: Value,
    sent: String,
    opened: Instant,
    game: Option<(HWND, Instant)>,
    in_world: Option<Instant>,
    /// The last press of the start button, and when it began.
    press: Option<(JoinHandle<()>, Instant)>,
}

/// What the bridge said to this window. Beside the state below, which may be in use when a message arrives.
#[derive(Clone, Copy, Default)]
struct Said {
    will_say: bool,
    ready: bool,
}

thread_local! {
    static COVER: RefCell<Option<Cover>> = const { RefCell::new(None) };
    static SAID: Cell<Said> = const { Cell::new(Said { will_say: false, ready: false }) };
    /// It has gone for this start of the game, and does not come back.
    static DONE: Cell<bool> = const { Cell::new(false) };
}

/// How much of it is seen, from nothing to 255: it appears once and goes once.
fn opacity(appeared: Option<Duration>, leaving: Option<Duration>) -> u8 {
    let part = |t: Option<Duration>, whole: Duration| {
        let x = t.map_or(0.0, |t| (t.as_secs_f32() / whole.as_secs_f32()).min(1.0));
        x * x * (3.0 - 2.0 * x)
    };
    (part(appeared, APPEAR) * (1.0 - part(leaving, FADE)) * 255.0).round() as u8
}

/// The screen has done its work: the bridge says so, or it has been in the world for longer than it can take.
fn over(said: Said, in_world: Option<Duration>) -> bool {
    said.ready || in_world.is_some_and(|t| t >= if said.will_say { LINGER_AT_MOST } else { LINGER })
}

fn with<R>(f: impl FnOnce(&mut Cover) -> R) -> Option<R> {
    COVER.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Opens the screen once a join starts the game. It closes itself.
pub unsafe fn update(app: &Arc<App>, main: HWND, env: &ICoreWebView2Environment) {
    if app.loading().is_none() {
        DONE.set(false);
        return;
    }
    if DONE.get() || COVER.with(|c| c.try_borrow().map_or(true, |c| c.is_some())) {
        return;
    }
    if let Err(e) = open(app, main, env) {
        app.log(format!("loading screen: {e}"));
    }
}

unsafe fn open(app: &Arc<App>, main: HWND, env: &ICoreWebView2Environment) -> Result<()> {
    let module = GetModuleHandleW(None)?;
    // Registering it a second time fails and changes nothing.
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hbrBackground: CreateSolidBrush(BACK),
        ..Default::default()
    });
    let area = monitor_of(main);
    // The mouse and the keyboard stay with the game underneath.
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
        CLASS,
        w!("SMSM"),
        WS_POPUP | WS_CLIPCHILDREN,
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
        None,
        None,
        module,
        None,
    )?;
    // There from the start, so that the page is painted, but not to be seen before it is.
    SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)?;
    SAID.set(Said::default());
    COVER.with(|c| {
        *c.borrow_mut() = Some(Cover {
            app: app.clone(),
            main,
            hwnd,
            controller: None,
            webview: None,
            page_ready: false,
            painted: false,
            made: Instant::now(),
            appeared: None,
            leaving: None,
            alpha: 0,
            timer: SMOOTH,
            looked: None,
            placed: None,
            progress: Progress::new(Instant::now()),
            shown: Value::Null,
            sent: String::new(),
            opened: Instant::now(),
            game: None,
            in_world: None,
            press: None,
        })
    });
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    SetTimer(hwnd, 1, SMOOTH.as_millis() as u32, None);
    let log = app.clone();
    env.CreateCoreWebView2Controller(
        hwnd,
        &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, controller| {
            // Without the page the plain window still covers the game.
            if let Err(e) = hr.and_then(|()| controller.map_or(Ok(()), |c| page(hwnd, c))) {
                log.log(format!("loading screen page: {e}"));
            }
            Ok(())
        })),
    )
}

unsafe fn page(hwnd: HWND, controller: ICoreWebView2Controller) -> Result<()> {
    // The join may have ended meanwhile.
    if with(|c| c.hwnd == hwnd) != Some(true) {
        return controller.Close();
    }
    let wv = controller.CoreWebView2()?;
    let settings = wv.Settings()?;
    settings.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
    settings.SetAreDefaultContextMenusEnabled(false)?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetAreHostObjectsAllowed(false)?;
    let mut token = Default::default();
    wv.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(|_, args| {
            let mut said = PWSTR::null();
            let painted = args.is_some_and(|a| a.TryGetWebMessageAsString(&mut said).is_ok()) && take_pwstr(said) == "painted";
            with(|c| {
                c.page_ready = true;
                c.painted |= painted;
            });
            Ok(())
        })),
        &mut token,
    )?;
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect)?;
    controller.SetBounds(rect)?;
    wv.NavigateToString(&HSTRING::from(PAGE))?;
    with(|c| (c.controller, c.webview) = (Some(controller), Some(wv)));
    Ok(())
}

unsafe fn monitor_of(hwnd: HWND) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut info);
    info.rcMonitor
}

unsafe fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    pid
}

/// The file name of the program that owns the window; empty when it cannot be read.
unsafe fn program_of(hwnd: HWND) -> String {
    let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid_of(hwnd)) else { return String::new() };
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
    let _ = CloseHandle(process);
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let name = Path::new(&path).file_name().filter(|_| named.is_ok());
    name.map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// The first visible window above this one that is wanted.
unsafe fn first_above(hwnd: HWND, wanted: impl Fn(HWND) -> bool) -> Option<HWND> {
    let mut at = GetWindow(hwnd, GW_HWNDPREV);
    while let Ok(hwnd) = at {
        if IsWindowVisible(hwnd).as_bool() && wanted(hwnd) {
            return Some(hwnd);
        }
        at = GetWindow(hwnd, GW_HWNDPREV);
    }
    None
}

unsafe fn is_topmost(hwnd: HWND) -> bool {
    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
}

/// The part of the game's window that shows the picture, on the screen.
unsafe fn picture(game: HWND) -> Option<RECT> {
    let (mut r, mut at) = (RECT::default(), POINT::default());
    if IsIconic(game).as_bool() || GetClientRect(game, &mut r).is_err() || !ClientToScreen(game, &mut at).as_bool() {
        return None;
    }
    (r.right >= 320 && r.bottom >= 180).then_some(RECT { left: at.x, top: at.y, right: at.x + r.right, bottom: at.y + r.bottom })
}

/// The whole screen for a window that takes up most of it: the game opens in one for a moment before it fills the screen.
fn widened(window: RECT, screen: RECT) -> RECT {
    let area = |r: &RECT| (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
    if area(&window) * 5 >= area(&screen) * 4 { screen } else { window }
}

unsafe fn find_game() -> Option<HWND> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        // Mods put see-through windows of their own over the game.
        let overlay = style & (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW).0 != 0;
        if IsWindowVisible(hwnd).as_bool() && !overlay && picture(hwnd).is_some() && crate::game::is_game_process(&program_of(hwnd)) {
            *(found.0 as *mut Option<HWND>) = Some(hwnd);
            return FALSE;
        }
        TRUE
    }
    let mut found: Option<HWND> = None;
    let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
    found
}

unsafe fn key(up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: MapVirtualKeyW(VK_RETURN.0 as u32, MAPVK_VK_TO_VSC) as u16,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    };
    SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
}

fn press_start(app: &App) {
    // In the world the same button confirms the choice of character. The bridge is asked here
    // because the join itself hears of the world up to a second later.
    let front = unsafe { GetForegroundWindow() };
    if app.ask_bridge().is_some_and(|b| b.active) || unsafe { GetForegroundWindow() } != front {
        return;
    }
    unsafe { key(false) };
    std::thread::sleep(PRESS_HELD);
    unsafe { key(true) };
}

impl Cover {
    /// The game waits for a button on its start screen, which nobody can see now.
    fn pass_start_screen(&mut self, front: HWND) {
        let Some((game, seen)) = self.game else { return };
        let due = self.press.as_ref().is_none_or(|(p, t)| p.is_finished() && t.elapsed() >= PRESS_EVERY);
        if due && front == game && seen.elapsed() >= PRESS_FROM {
            let app = self.app.clone();
            self.press = Some((std::thread::spawn(move || press_start(&app)), Instant::now()));
        }
    }

    /// The start screen cannot be passed while the player is in another program.
    fn held_up(&self, front: HWND) -> bool {
        self.game.is_some_and(|(game, seen)| front != game && seen.elapsed() >= PRESS_FROM)
    }

    /// Before the game has a window: the player is not in a program of their own.
    unsafe fn starting_in_front(&self, front: HWND) -> bool {
        front.0.is_null() || front == self.main || program_of(front).starts_with("vodka")
    }

    unsafe fn place(&mut self, front: HWND) {
        let area = match self.game {
            Some((game, _)) if front == game => picture(game).map(|r| widened(r, monitor_of(game))),
            Some((game, _)) => picture(game),
            None => (self.opened.elapsed() < GAME_WINDOW_WAIT && self.starting_in_front(front)).then(|| monitor_of(self.main)),
        };
        let shown = IsWindowVisible(self.hwnd).as_bool();
        let Some(r) = area else {
            self.placed = None;
            if shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = self.controller.as_ref().map(|c| c.SetIsVisible(false));
            }
            return;
        };
        if !shown {
            let _ = self.controller.as_ref().map(|c| c.SetIsVisible(true));
        }
        // Only a window that is not where it belongs is moved: moving it on every tick would repaint it, and make it
        // jump whenever somebody else's window moves too.
        let there = shown && self.placed == Some(r);
        let put = |after: HWND| {
            let _ = SetWindowPos(self.hwnd, after, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        };
        match self.game {
            // The player went to another program: over the game and what mods put over it, but under everything else.
            Some((game, _)) if front != game && front != self.main => {
                let pid = pid_of(game);
                let below = first_above(game, |w| w != self.hwnd && pid_of(w) != pid);
                if !there || is_topmost(self.hwnd) || first_above(self.hwnd, |_| true) != below {
                    put(HWND_NOTOPMOST);
                    put(below.unwrap_or(HWND_TOP));
                }
            }
            game => {
                let pid = game.map(|(g, _)| pid_of(g));
                if !there || !is_topmost(self.hwnd) || first_above(self.hwnd, |w| Some(pid_of(w)) == pid).is_some() {
                    put(HWND_TOPMOST);
                }
            }
        }
        self.placed = Some(r);
    }

    /// Appears and fades. False when nothing of it is left.
    unsafe fn fade(&mut self, now: Instant) -> bool {
        let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
        if self.appeared.is_none() && (self.painted || since(Some(self.made)) > Some(PAGE_WAIT)) {
            self.appeared = Some(now);
        }
        let alpha = opacity(since(self.appeared), since(self.leaving));
        if alpha != self.alpha {
            self.alpha = alpha;
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
        let timer = if alpha == 255 && self.leaving.is_none() { TICK } else { SMOOTH };
        if timer != self.timer {
            self.timer = timer;
            SetTimer(self.hwnd, 1, timer.as_millis() as u32, None);
        }
        since(self.leaving) < Some(FADE)
    }

    fn leave(&mut self, now: Instant, why: &str) {
        if self.leaving.is_none() {
            self.leaving = Some(now);
            self.app.log(format!("loading screen: closing, {why}, {:.1} s after it opened", self.made.elapsed().as_secs_f32()));
        }
    }

    /// False once the screen has gone.
    unsafe fn tick(&mut self) -> bool {
        let now = Instant::now();
        if !self.fade(now) {
            return false;
        }
        if self.looked.is_some_and(|t| now.saturating_duration_since(t) < TICK) {
            return true;
        }
        self.looked = Some(now);
        let loading = self.app.loading();
        if loading.is_none() {
            if self.app.in_world() {
                self.in_world.get_or_insert(now);
            } else {
                self.leave(now, "the join ended");
            }
        }
        let said = SAID.get();
        if over(said, self.in_world.map(|t| now.saturating_duration_since(t))) {
            self.leave(now, if said.ready { "the world is ready" } else { "without word from the game" });
        }

        if self.game.is_some_and(|(g, _)| !IsWindowVisible(g).as_bool()) {
            // Shaders are prepared by the same program before the game itself.
            (self.game, self.opened) = (None, Instant::now());
        }
        if self.game.is_none() {
            self.game = find_game().map(|g| (g, Instant::now()));
            if let Some((game, _)) = self.game {
                // Allowed only while the launcher itself is in front, which is when it is needed.
                let _ = SetForegroundWindow(game);
            }
        }
        let front = GetForegroundWindow();
        let ours = front == self.main || self.game.is_some_and(|(g, _)| g == front);
        if ours && self.opened.elapsed() > Duration::from_secs(1) && GetAsyncKeyState(VK_ESCAPE.0 as i32) < 0 {
            self.leave(now, "the player pressed Esc");
        }
        let waiting = self.leaving.is_none() && loading.as_ref().is_some_and(|l| l.stage == Stage::Connect);
        if waiting {
            self.pass_start_screen(front);
        }
        self.place(front);

        // No longer loading and this screen still up: the player is in the world.
        let step = loading.as_ref().filter(|_| !said.ready).map_or(Some(Step::Done), |l| l.step);
        if self.progress.see(step, now) {
            self.app.log(format!("loading screen: {:?}", self.progress.step));
        }
        if let Some(l) = loading {
            // A server that misses one question keeps its look.
            let look = self.shown["look"].take();
            self.shown = l.shown;
            if self.shown["look"].is_null() {
                self.shown["look"] = look;
            }
        }
        self.shown["held_up"] = (waiting && self.held_up(front)).into();
        self.shown["step"] = (self.progress.step as u8).into();
        self.shown["secs"] = self.progress.slow_for(now).into();
        if let (true, Some(wv)) = (self.page_ready, &self.webview) {
            let text = self.shown.to_string();
            if text != self.sent && wv.PostWebMessageAsJson(&HSTRING::from(text.as_str())).is_ok() {
                self.sent = text;
            }
        }
        true
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            if with(|c| c.tick()) == Some(false) {
                close();
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let rect = RECT { left: 0, top: 0, right: (lp.0 & 0xFFFF) as i32, bottom: (lp.0 >> 16 & 0xFFFF) as i32 };
            // Resizing from inside `tick` arrives here while the state is borrowed.
            let _ = PostMessageW(hwnd, WM_APP, WPARAM(rect.right as usize), LPARAM(rect.bottom as isize));
            LRESULT(0)
        }
        WM_APP => {
            let rect = RECT { left: 0, top: 0, right: wp.0 as i32, bottom: lp.0 as i32 };
            with(|c| c.controller.as_ref().map(|c| c.SetBounds(rect)));
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ if msg == from_bridge() => {
            let said = SAID.get();
            SAID.set(Said { will_say: said.will_say || wp.0 == WILL_SAY, ready: said.ready || wp.0 == WORLD_READY });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn from_bridge() -> u32 {
    static NUMBER: OnceLock<u32> = OnceLock::new();
    // SAFETY: a plain call with a fixed name.
    *NUMBER.get_or_init(|| unsafe { RegisterWindowMessageW(MESSAGE) })
}

/// Also when the launcher itself closes.
pub unsafe fn close() {
    let Some(mut cover) = COVER.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())) else { return };
    // It may close a moment before the join itself hears of the world.
    DONE.set(cover.app.loading().is_some());
    // The key must not stay down.
    if let Some((press, _)) = cover.press.take() {
        let _ = press.join();
    }
    let _ = cover.controller.take().map(|c| c.Close());
    let _ = DestroyWindow(cover.hwnd);
}

#[cfg(test)]
mod tests {
    use super::{opacity, over, widened, Said, APPEAR, FADE, LINGER, LINGER_AT_MOST, PAGE, RECT};
    use std::time::Duration;

    #[test]
    fn it_appears_once_and_goes_once() {
        let ms = Duration::from_millis;
        // Not before its page is complete.
        assert_eq!(opacity(None, None), 0);
        assert_eq!(opacity(Some(APPEAR), None), 255);
        assert_eq!(opacity(Some(ms(60_000)), None), 255, "nothing changes while the game loads");
        assert_eq!(opacity(Some(ms(60_000)), Some(FADE)), 0);
        assert_eq!(opacity(None, Some(ms(10))), 0, "a join that ends at once shows nothing");
        // Never back up on the way out, also when it had not quite appeared.
        for shown in [APPEAR / 3, APPEAR, ms(9000)] {
            let way: Vec<u8> = (0..=60).map(|i| opacity(Some(shown + ms(i * 10)), Some(ms(i * 10)))).collect();
            let highest = way.iter().position(|a| a == way.iter().max().unwrap()).unwrap();
            assert!(way[highest..].windows(2).all(|w| w[1] <= w[0]), "{shown:?}: {way:?}");
        }
        let way: Vec<u8> = (0..=60).map(|i| opacity(Some(ms(9000)), Some(ms(i * 10)))).collect();
        assert!(way.windows(2).all(|w| w[0] - w[1] <= 8), "no step anybody sees: {way:?}");
    }

    #[test]
    fn it_waits_for_the_bridges_word_and_not_for_ever() {
        let word = |will_say, ready| Said { will_say, ready };
        assert!(!over(word(true, false), None));
        assert!(over(word(true, true), None), "the bridge knows before the join does");
        assert!(!over(word(true, false), Some(LINGER)));
        assert!(over(word(true, false), Some(LINGER_AT_MOST)));
        // An older bridge says nothing.
        assert!(!over(word(false, false), Some(LINGER - Duration::from_millis(1))));
        assert!(over(word(false, false), Some(LINGER)));
    }

    #[test]
    fn the_page_says_when_it_is_painted() {
        assert_eq!(PAGE.matches(r#"postMessage("painted")"#).count(), 1);
        assert!(PAGE.contains(r#"if(!started){started=begin();requestAnimationFrame(()=>requestAnimationFrame("#));
    }

    #[test]
    fn a_window_about_to_fill_the_screen_is_covered_whole() {
        let at = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = at(1920, 0, 3840, 1080);
        assert_eq!(widened(at(1972, 32, 3788, 1028), screen), screen);
        assert_eq!(widened(screen, screen), screen);
        let small = at(2000, 100, 3280, 820);
        assert_eq!(widened(small, screen), small, "somebody who plays in a window");
    }

    /// A colour of the page's own, as WCAG relative luminance.
    fn luminance(name: &str) -> f64 {
        let (_, rest) = PAGE.split_once(&format!("{name}:#")).unwrap_or_else(|| panic!("{name}"));
        let part = |at: usize| {
            let v = u8::from_str_radix(&rest[at..at + 2], 16).unwrap() as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(0) + 0.7152 * part(2) + 0.0722 * part(4)
    }

    #[test]
    fn text_reads_well_whatever_colours_a_server_picks() {
        for text in ["--text", "--soft", "--dim", "--gold"] {
            let contrast = (luminance(text) + 0.05) / (luminance("--ink") + 0.05);
            assert!(contrast >= 4.5, "{text}: {contrast:.1}");
        }
        // The server's three, and what is mixed from them, are for the scene and the bars.
        for theirs in ["--sky", "--glow", "--sun", "--low", "--high"] {
            for rule in ["{color:", ";color:"] {
                assert!(!PAGE.contains(&format!("{rule}var({theirs}")), "{theirs} colours text");
            }
        }
        for ground in [".ground{", ".title{", ".look .sub{"] {
            let rule = PAGE.split_once(&format!("\n{ground}")).unwrap().1.split('}').next().unwrap();
            assert!(rule.contains("background:var(--ink)"), "{ground}");
        }
    }

    #[test]
    fn what_a_server_wrote_is_only_ever_text() {
        for way in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "Function("] {
            assert!(!PAGE.contains(way), "{way}");
        }
        // And nothing in it can reach the network.
        assert!(PAGE.contains("default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'"));
    }
}
