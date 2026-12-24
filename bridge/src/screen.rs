//! The two ways out of the server's own pause menu: the game's menu, and out of the game.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, TerminateProcess};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};

/// How long Esc belongs to the game after its menu was asked for.
const GAME_MENU_MS: u64 = 900;
const PRESS_AFTER: Duration = Duration::from_millis(120);
const PRESS_HELD: Duration = Duration::from_millis(90);
/// The game answers WM_CLOSE only from some of its screens.
const CLOSE_GRACE: Duration = Duration::from_secs(5);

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

unsafe fn escape(up: bool) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_ESCAPE,
                wScan: MapVirtualKeyW(VK_ESCAPE.0 as u32, MAPVK_VK_TO_VSC) as u16,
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
    std::thread::spawn(|| {
        std::thread::sleep(PRESS_AFTER);
        if game_window().is_some() {
            unsafe { escape(false) };
            std::thread::sleep(PRESS_HELD);
            unsafe { escape(true) };
        }
    });
    true
}

/// Ends the game, back to the launcher.
pub fn leave_game() {
    crate::log_line("leaving the game: asked for in the pause menu");
    let window = game_window().map(|w| w.0 as isize);
    std::thread::spawn(move || unsafe {
        if let Some(w) = window {
            let _ = PostMessageW(HWND(w as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        std::thread::sleep(CLOSE_GRACE);
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    });
}
