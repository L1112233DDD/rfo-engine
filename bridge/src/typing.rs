//! What a key writes, in the language the player has chosen for the game's window. A script's own thread has a keyboard
//! layout of its own, so asking for that one would write Latin letters to a player who switched to Arabic.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, ToUnicodeEx, MAPVK_VK_TO_VSC, VK_CAPITAL,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Leaves the dead keys of the window alone.
const KEEP_KEYBOARD_STATE: u32 = 1 << 2;

pub fn key_text(vk: u32) -> String {
    if vk >= 256 {
        return String::new();
    }
    // SAFETY: plain queries; the buffers outlive the calls.
    unsafe {
        let held = |key: u16| GetAsyncKeyState(key as i32) < 0;
        let (shift, ctrl, alt) = (held(VK_SHIFT.0), held(VK_CONTROL.0), held(VK_MENU.0));
        if ctrl != alt {
            return String::new(); // a shortcut, not a letter; both together are AltGr
        }
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        let mut keys = [0u8; 256];
        for (key, on) in [(VK_SHIFT, shift), (VK_CONTROL, ctrl), (VK_MENU, alt)] {
            keys[key.0 as usize] = if on { 0x80 } else { 0 };
        }
        keys[VK_CAPITAL.0 as usize] = (GetKeyState(VK_CAPITAL.0 as i32) & 1) as u8;
        let scan = MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, layout);
        let mut out = [0u16; 8];
        let count = ToUnicodeEx(vk, scan, &keys, &mut out, KEEP_KEYBOARD_STATE, layout);
        let text = String::from_utf16_lossy(&out[..count.clamp(0, 8) as usize]);
        text.chars().filter(|c| !c.is_control()).collect()
    }
}
