//! Draws a page over a small stand-in game window and saves what the screen shows.
//!   cargo run -p rfo-nui --example overlay -- <out.bmp>
use rfo_nui::{Event, Nui, Options, Page, Status};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const W: i32 = 640;
const H: i32 = 360;

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_ERASEBKGND {
        // Left half red, right half blue: shows through the page.
        for (i, c) in [0x0000_00FFu32, 0x00FF_0000].into_iter().enumerate() {
            let b = CreateSolidBrush(COLORREF(c));
            let x = i as i32 * W / 2;
            FillRect(HDC(w.0 as *mut _), &RECT { left: x, top: 0, right: x + W / 2, bottom: H }, b);
            let _ = DeleteObject(b);
        }
        return LRESULT(1);
    }
    DefWindowProcW(h, m, w, l)
}

fn pump(ms: u64, mut each: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        if each() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn main() {
    let out = std::env::args().nth(1).expect("output path");
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("rfoNuiDemo"), ..Default::default() };
        RegisterClassW(&class);
        let game = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("rfoNuiDemo"), w!("demo"), WS_POPUP,
            20, 20, W, H, None, None, None, None,
        ).unwrap();
        let _ = ShowWindow(game, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(game);

        let html = r#"<!DOCTYPE html><meta charset=utf-8><link rel=stylesheet href=s.css><div id=b>…</div><script>
          const out = {};
          addEventListener('message', async (e) => {
            document.getElementById('b').textContent = e.data.text;
            out.text = e.data.text;
            out.res = GetParentResourceName();
            out.reply = await (await fetch(`https://${GetParentResourceName()}/hello`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ a: 1 }) })).json();
            out.xhr = await new Promise((r) => { const x = new XMLHttpRequest(); x.open('POST', `https://${GetParentResourceName()}/hello`); x.onload = () => r(x.status); x.send('{}'); });
            out.lan = await fetch('https://127.0.0.1:30125/').then((r) => r.status, () => 'blocked');
            out.focus = document.hasFocus();
            fetch(`https://${GetParentResourceName()}/done`, { method: 'POST', body: JSON.stringify(out) });
          });
        </script>"#;
        let files = [("ui/index.html", html), ("ui/s.css", "body{margin:0}#b{position:absolute;left:160px;top:120px;width:320px;height:120px;background:#0f0;font:40px Segoe UI;text-align:center}")];
        let nui = Nui::start(Options {
            data_dir: std::env::temp_dir().join("rfo-nui-demo"),
            game_class: "rfoNuiDemo",
            log: |l| println!("{l}"),
            only_in_front: false,
            covered: || false,
        });
        nui.set_pages(vec![Page {
            resource: "demo_ui".into(),
            entry: "ui/index.html".into(),
            files: files.into_iter().map(|(k, v)| (k.to_string(), v.as_bytes().to_vec())).collect(),
        }]);
        nui.show("demo_ui", true);
        nui.send("demo_ui", r#"{"text":"مرحبا RFO"}"#.into());

        let t = Instant::now();
        let done = pump(20_000, || {
            if let Status::Failed(e) = nui.status() {
                panic!("{e}");
            }
            while let Some(ev) = nui.next_event() {
                println!("{:?} {ev:?}", t.elapsed());
                if let Event::Callback { id, name, .. } = ev {
                    nui.reply(id, 200, r#"{"ok":true}"#.into());
                    if name == "done" {
                        return true;
                    }
                }
            }
            false
        });
        assert!(done, "the page never answered");
        pump(600, || false);
        shoot(&out);
        let mut under = POINT { x: 20 + W / 2, y: 20 + H / 2 };
        let hit = WindowFromPoint(under);
        println!("click-through: {}", hit == game);
        nui.focus("demo_ui", true, true);
        pump(500, || false);
        under.x += 1;
        println!("takes the mouse when focused: {}", WindowFromPoint(under) != game);
        nui.focus("demo_ui", false, false);
        nui.show("demo_ui", false);
        pump(300, || false);
        println!("gone when hidden: {}", WindowFromPoint(under) == game);
        let _ = DestroyWindow(game);
    }
}

unsafe fn shoot(path: &str) {
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, W, H);
    let old = SelectObject(dc, bmp);
    BitBlt(dc, 0, 0, W, H, screen, 20, 20, SRCCOPY).unwrap();
    SelectObject(dc, old);
    let head = BITMAPINFOHEADER { biSize: 40, biWidth: W, biHeight: H, biPlanes: 1, biBitCount: 32, ..Default::default() };
    let mut info = BITMAPINFO { bmiHeader: head, ..Default::default() };
    let mut px = vec![0u8; (W * H * 4) as usize];
    GetDIBits(dc, bmp, 0, H as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
    let at = |x: i32, y: i32| { let i = (((H - 1 - y) * W + x) * 4) as usize; format!("{:02x}{:02x}{:02x}", px[i + 2], px[i + 1], px[i]) };
    println!("pixels: left {} right {} page {}", at(40, 40), at(W - 40, 40), at(170, 230));
    let mut f = Vec::from(*b"BM");
    f.extend((54 + px.len() as u32).to_le_bytes());
    f.extend([0; 4]);
    f.extend(54u32.to_le_bytes());
    f.extend(std::slice::from_raw_parts((&head as *const BITMAPINFOHEADER).cast::<u8>(), 40));
    f.extend(&px);
    std::fs::write(path, f).unwrap();
}
