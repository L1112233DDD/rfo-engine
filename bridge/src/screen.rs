//! The ways out of our own pages: the game's menu, and out of the game.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, TerminateProcess};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_BACK, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

/// How long Esc belongs to the game after its menu was asked for.
const GAME_MENU_MS: u64 = 900;
const PRESS_AFTER: Duration = Duration::from_millis(120);
const PRESS_HELD: Duration = Duration::from_millis(90);
/// The game answers WM_CLOSE only from some of its screens.
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// The launcher asks about once a second; one that is closed never does.
const NEXT_GRACE: Duration = Duration::from_secs(3);

static GAME_MENU_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Esc is on its way to the game's own menu: nothing may keep it from the game.
pub fn game_menu_wanted(vk: i32) -> bool {
    vk == VK_ESCAPE.0 as i32 && crate::now_ms() < GAME_MENU_UNTIL.load(Ordering::Acquire)
}

fn game_window() -> Option<HWND> {
    unsafe {
        let front = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(front, Some(&mut pid));
        (pid == GetCurrentProcessId()).then_some(front)
    }
}

/// The width and the height of the game's picture in pixels, while the game is in front.
pub fn size() -> Option<(f32, f32)> {
    let mut r = RECT::default();
    // SAFETY: a plain query of a window of this process.
    unsafe { GetClientRect(game_window()?, &mut r) }.ok()?;
    (r.right > 0 && r.bottom > 0).then_some((r.right as f32, r.bottom as f32))
}

unsafe fn press(vk: VIRTUAL_KEY, up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    };
    SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
}

/// Presses the game's pause key for the player. False when the game is not the window in front.
pub fn open_game_menu() -> bool {
    if game_window().is_none() {
        return false;
    }
    GAME_MENU_UNTIL.store(crate::now_ms() + GAME_MENU_MS, Ordering::Release);
    tap(VK_ESCAPE)
}

/// Puts the game's phone away as the player would: Backspace is the game's "back" [VODKA bindings.ini, B].
pub fn close_phone() -> bool {
    tap(VK_BACK)
}

fn tap(vk: VIRTUAL_KEY) -> bool {
    if game_window().is_none() {
        return false;
    }
    std::thread::spawn(move || {
        std::thread::sleep(PRESS_AFTER);
        if game_window().is_some() {
            unsafe { press(vk, false) };
            std::thread::sleep(PRESS_HELD);
            unsafe { press(vk, true) };
        }
    });
    true
}

/// Ends the game, back to the launcher.
pub fn leave_game() {
    crate::log_line("leaving the game: asked for by the player");
    close_after(|| {});
}

/// Ends the game once the launcher knows the server the player goes to.
pub fn leave_for_next(told: impl Fn() -> bool + Send + 'static) {
    crate::log_line("leaving the game for another server");
    close_after(move || {
        let asked = Instant::now();
        while !told() && asked.elapsed() < NEXT_GRACE {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

fn close_after(first: impl FnOnce() + Send + 'static) {
    crate::pages::close_all();
    let window = game_window().map(|w| w.0 as isize);
    std::thread::spawn(move || {
        first();
        unsafe {
            if let Some(w) = window {
                let _ = PostMessageW(HWND(w as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            std::thread::sleep(CLOSE_GRACE);
            let _ = TerminateProcess(GetCurrentProcess(), 0);
        }
    });
}
