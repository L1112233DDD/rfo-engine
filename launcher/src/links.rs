//! `rfo://` links and the rule of one running launcher.

use crate::servers::LINK_SCHEME;
use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND, LPARAM, WIN32_ERROR, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Marks our own `WM_COPYDATA`.
pub const COPY_TAG: usize = 0x5246_4F31;

fn set(path: &str, name: PCWSTR, value: &str) -> Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            name,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
        .ok()
    }
}

fn get(path: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    result.is_ok().then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

/// For this user only. Switching it off removes the key only while it points to this program.
pub fn register(on: bool) -> Result<()> {
    let root = format!(r"Software\Classes\{LINK_SCHEME}");
    let command_key = format!(r"{root}\shell\open\command");
    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_win32())?;
    let command = format!("\"{}\" \"%1\"", exe.display());
    let current = get(&command_key);
    if on {
        if current.as_deref() == Some(&command) {
            return Ok(());
        }
        set(&root, PCWSTR::null(), "URL:RFO server")?;
        set(&root, w!("URL Protocol"), "")?;
        set(&command_key, PCWSTR::null(), &command)
    } else if current.as_deref() == Some(&command) {
        let gone: WIN32_ERROR = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root)) };
        if gone == ERROR_FILE_NOT_FOUND { Ok(()) } else { gone.ok() }
    } else {
        Ok(())
    }
}

/// Hands the link to the launcher that already runs and brings it to the front.
pub fn hand_over(class: PCWSTR, link: Option<&str>) -> bool {
    unsafe {
        let Ok(hwnd) = FindWindowW(class, None) else { return false };
        if let Some(link) = link {
            let bytes = link.as_bytes();
            let data = COPYDATASTRUCT { dwData: COPY_TAG, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut _ };
            SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&data as *const _ as isize),
                SMTO_ABORTIFHUNG,
                3000,
                None,
            );
        }
        show(hwnd);
        true
    }
}

pub fn show(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}
