//! The loading screen over the game, from its start until the player stands in the world.

use crate::app::App;
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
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

const CLASS: PCWSTR = w!("RfoCover");
const PAGE: &str = include_str!("cover.html");
/// The page's top colour, as 0x00BBGGRR.
const BACK: COLORREF = COLORREF(0x001C_0D12);
const TICK_MS: u32 = 50;
/// Without a game window by then, VODKA may be asking the player something.
const GAME_WINDOW_WAIT: Duration = Duration::from_secs(25);
/// The game still shows the city from above and a black screen before it hands over the character.
const LINGER: Duration = Duration::from_secs(16);
const FADE: Duration = Duration::from_millis(700);
const PRESS_FROM: Duration = Duration::from_secs(3);
const PRESS_EVERY: Duration = Duration::from_millis(2500);
const PRESS_HELD: Duration = Duration::from_millis(120);

struct Cover {
    app: Arc<App>,
    /// The launcher's window.
    main: HWND,
    hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    page_ready: bool,
    sent: String,
    opened: Instant,
    game: Option<(HWND, Instant)>,
    in_world: Option<Instant>,
    /// The player pressed Esc.
    dismissed: bool,
    /// The last press of the start button, and when it began.
    press: Option<(JoinHandle<()>, Instant)>,
}

thread_local! {
    static COVER: RefCell<Option<Cover>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Cover) -> R) -> Option<R> {
    COVER.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Opens the screen once a join starts the game. It closes itself.
pub unsafe fn update(app: &Arc<App>, main: HWND, env: &ICoreWebView2Environment) {
    if app.loading().is_none() || COVER.with(|c| c.try_borrow().map_or(true, |c| c.is_some())) {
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
    SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
    COVER.with(|c| {
        *c.borrow_mut() = Some(Cover {
            app: app.clone(),
            main,
            hwnd,
            controller: None,
            webview: None,
            page_ready: false,
            sent: String::new(),
            opened: Instant::now(),
            game: None,
            in_world: None,
            dismissed: false,
            press: None,
        })
    });
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    SetTimer(hwnd, 1, TICK_MS, None);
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
        &WebMessageReceivedEventHandler::create(Box::new(|_, _| {
            with(|c| c.page_ready = true);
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

/// The window the screen belongs under while the player is in another program: the first one
/// above the game that is neither the game's nor a mod's over it.
unsafe fn first_above(game: HWND, cover: HWND) -> HWND {
    let pid = pid_of(game);
    let mut at = GetWindow(game, GW_HWNDPREV);
    while let Ok(hwnd) = at {
        if hwnd != cover && IsWindowVisible(hwnd).as_bool() && pid_of(hwnd) != pid {
            return hwnd;
        }
        at = GetWindow(hwnd, GW_HWNDPREV);
    }
    HWND_TOP
}

/// The part of the game's window that shows the picture, on the screen.
unsafe fn picture(game: HWND) -> Option<RECT> {
    let (mut r, mut at) = (RECT::default(), POINT::default());
    if IsIconic(game).as_bool() || GetClientRect(game, &mut r).is_err() || !ClientToScreen(game, &mut at).as_bool() {
        return None;
    }
    (r.right >= 320 && r.bottom >= 180).then_some(RECT { left: at.x, top: at.y, right: at.x + r.right, bottom: at.y + r.bottom })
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

fn press_start() {
    // In the world the same button confirms the choice of character. The bridge is asked here
    // because the join itself hears of the world up to a second later.
    let front = unsafe { GetForegroundWindow() };
    if crate::game::bridge_status().is_some_and(|b| b.active) || unsafe { GetForegroundWindow() } != front {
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
            self.press = Some((std::thread::spawn(press_start), Instant::now()));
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
            Some((game, _)) => picture(game),
            None => (self.opened.elapsed() < GAME_WINDOW_WAIT && self.starting_in_front(front)).then(|| monitor_of(self.main)),
        };
        let shown = IsWindowVisible(self.hwnd).as_bool();
        let Some(r) = area.filter(|_| !self.dismissed) else {
            if shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = self.controller.as_ref().map(|c| c.SetIsVisible(false));
            }
            return;
        };
        if !shown {
            let _ = self.controller.as_ref().map(|c| c.SetIsVisible(true));
        }
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        match self.game {
            // The player went to another program: stay over the game only.
            Some((game, _)) if front != game && front != self.main => {
                let _ = SetWindowPos(self.hwnd, HWND_NOTOPMOST, r.left, r.top, w, h, flags);
                let _ = SetWindowPos(self.hwnd, first_above(game, self.hwnd), r.left, r.top, w, h, flags);
            }
            _ => {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, r.left, r.top, w, h, flags);
            }
        }
    }

    /// False once the screen has done its work.
    unsafe fn tick(&mut self) -> bool {
        let loading = self.app.loading();
        if loading.is_none() {
            if !self.app.in_world() {
                return false;
            }
            self.in_world.get_or_insert_with(Instant::now);
        }
        let left = self.in_world.map(|t| (LINGER + FADE).saturating_sub(t.elapsed()));
        if left.is_some_and(|l| l.is_zero()) || (self.in_world.is_some() && self.dismissed) {
            return false;
        }
        if let Some(l) = left.filter(|l| *l < FADE) {
            let alpha = (l.as_secs_f32() / FADE.as_secs_f32() * 255.0) as u8;
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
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
            self.dismissed = true;
        }
        let waiting = !self.dismissed && loading.as_ref().is_some_and(|l| l["stage"] == "connect");
        if waiting {
            self.pass_start_screen(front);
        }
        self.place(front);

        if let (true, Some(wv), Some(mut state)) = (self.page_ready, &self.webview, loading) {
            state["held_up"] = (waiting && self.held_up(front)).into();
            let text = state.to_string();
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
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Also when the launcher itself closes.
pub unsafe fn close() {
    let Some(mut cover) = COVER.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())) else { return };
    // The key must not stay down.
    if let Some((press, _)) = cover.press.take() {
        let _ = press.join();
    }
    let _ = cover.controller.take().map(|c| c.Close());
    let _ = DestroyWindow(cover.hwnd);
}
