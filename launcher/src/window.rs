//! The window and the WebView2 page in it. Runs on the main thread.

use crate::app::{data_dir, App, Ask};
use crate::{cover, links};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Interface, Result, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, InvalidateRect, HBRUSH};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IStream, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, SHCreateMemStream, ShellExecuteW, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: PCWSTR = w!("RfoLauncher");
const PAGE_URL: &str = "https://rfo.launcher/";
const PAGE: &[u8] = include_bytes!("ui.html");
const PAGE_HEADERS: &str = "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
    X-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'";
/// Same as the page's `--bg`, as 0x00BBGGRR.
const DARK: COLORREF = COLORREF(0x001C_1A1A);
const LIGHT: COLORREF = COLORREF(0x00ED_EBEB);
/// Left free above the page, because the page would take the mouse from the window's top edge.
const TOP_EDGE: f32 = 4.0;
const WM_WAKE: u32 = WM_APP + 1;
const SIZE: (i32, i32) = (1280, 800);
const MIN_SIZE: (i32, i32) = (1000, 640);

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Safe from any thread, before and after the window exists.
pub fn wake() {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd as *mut _), WM_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

struct Ui {
    app: Arc<App>,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    env: Option<ICoreWebView2Environment>,
    page_ready: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn fatal(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("RFO Launcher"), MB_OK | MB_ICONERROR);
    }
}

pub fn run(app: Arc<App>) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hwnd = create_window(background(&app))?;
        UI.with(|u| *u.borrow_mut() = Some(Ui { app: app.clone(), controller: None, webview: None, env: None, page_ready: false }));
        let _ = ShowWindow(hwnd, SW_SHOW);
        create_page(hwnd, &app)?;
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        resize(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn background(app: &App) -> COLORREF {
    if app.light() { LIGHT } else { DARK }
}

unsafe fn scale(hwnd: HWND) -> f32 {
    GetDpiForWindow(hwnd).max(96) as f32 / 96.0
}

unsafe fn create_window(color: COLORREF) -> Result<HWND> {
    let module = GetModuleHandleW(None)?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hIcon: LoadIconW(None, IDI_APPLICATION)?,
        hbrBackground: CreateSolidBrush(color),
        ..Default::default()
    };
    RegisterClassW(&class);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        CLASS,
        w!("RFO Launcher"),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        SIZE.0,
        SIZE.1,
        None,
        None,
        module,
        None,
    )?;
    dark_frame(hwnd, color == DARK);

    let scale = scale(hwnd);
    let mut area = RECT::default();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut area as *mut RECT).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))?;
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let (w, h) = (((SIZE.0 as f32 * scale) as i32).min(aw), ((SIZE.1 as f32 * scale) as i32).min(ah));
    SetWindowPos(hwnd, None, area.left + (aw - w) / 2, area.top + (ah - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED)?;
    Ok(hwnd)
}

unsafe fn dark_frame(hwnd: HWND, on: bool) {
    let value = on as u32;
    // Windows versions without it keep their own frame colour.
    let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&value as *const u32).cast(), 4);
}

unsafe fn page_color(controller: &ICoreWebView2Controller, color: COLORREF) -> Result<()> {
    let [r, g, b, _] = color.0.to_le_bytes();
    controller.cast::<ICoreWebView2Controller2>()?.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b })
}

unsafe fn recolor(hwnd: HWND, color: COLORREF) {
    let old = SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, CreateSolidBrush(color).0 as isize);
    let _ = DeleteObject(HBRUSH(old as *mut _));
    dark_frame(hwnd, color == DARK);
    with_ui(|ui| ui.controller.as_ref().map(|c| page_color(c, color)));
    let _ = InvalidateRect(hwnd, None, true);
}

fn to_win(e: Error) -> windows::core::Error {
    match e {
        Error::WindowsError(e) => e,
        other => windows::core::Error::new(E_FAIL, format!("{other:?}")),
    }
}

unsafe fn create_page(hwnd: HWND, app: &Arc<App>) -> Result<()> {
    let profile = data_dir().join("webview");
    std::fs::create_dir_all(&profile).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
    let env = {
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let dir = HSTRING::from(profile.as_os_str());
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &dir, None, &handler).map_err(Error::WindowsError)
            }),
            Box::new(move |hr, env: Option<ICoreWebView2Environment>| {
                hr?;
                *out.borrow_mut() = env;
                Ok(())
            }),
        )
        .map_err(to_win)?;
        let env = slot.borrow_mut().take();
        env.ok_or_else(|| windows::core::Error::from(E_POINTER))?
    };
    let controller = {
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let env = env.clone();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| env.CreateCoreWebView2Controller(hwnd, &handler).map_err(Error::WindowsError)),
            Box::new(move |hr, c: Option<ICoreWebView2Controller>| {
                hr?;
                *out.borrow_mut() = c;
                Ok(())
            }),
        )
        .map_err(to_win)?;
        let c = slot.borrow_mut().take();
        c.ok_or_else(|| windows::core::Error::from(E_POINTER))?
    };
    page_color(&controller, background(app))?;
    with_ui(|ui| ui.env = Some(env.clone()));
    let wv = controller.CoreWebView2()?;

    let settings = wv.Settings()?;
    settings.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
    settings.SetAreDefaultContextMenusEnabled(false)?;
    settings.SetAreDefaultScriptDialogsEnabled(false)?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetAreHostObjectsAllowed(false)?;
    settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;
    // Lets the page's top bar move the window.
    settings.cast::<ICoreWebView2Settings9>()?.SetIsNonClientRegionSupportEnabled(true)?;

    let mut token = Default::default();
    wv.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
    wv.add_WebResourceRequested(
        &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            let found = take_pwstr(uri) == PAGE_URL;
            let body: Option<IStream> = if found { SHCreateMemStream(Some(PAGE)) } else { None };
            let (status, reason) = if found { (200, w!("OK")) } else { (404, w!("Not Found")) };
            args.SetResponse(&env.CreateWebResourceResponse(body.as_ref(), status, reason, &HSTRING::from(PAGE_HEADERS))?)
        })),
        &mut token,
    )?;
    // The page is the only document there is; nothing it shows may lead elsewhere.
    wv.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            args.SetCancel(take_pwstr(uri) != PAGE_URL)
        })),
        &mut token,
    )?;
    wv.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |a| a.SetHandled(true)))),
        &mut token,
    )?;
    let orders = app.clone();
    wv.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let (mut source, mut text) = (PWSTR::null(), PWSTR::null());
            args.Source(&mut source)?;
            args.TryGetWebMessageAsString(&mut text)?;
            if take_pwstr(source) == PAGE_URL {
                let text = take_pwstr(text);
                with_ui(|ui| ui.page_ready = true);
                orders.order(&text);
            }
            Ok(())
        })),
        &mut token,
    )?;
    let failed = app.clone();
    wv.add_ProcessFailed(
        &ProcessFailedEventHandler::create(Box::new(move |wv, args| {
            let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
            args.ProcessFailedKind(&mut kind)?;
            failed.log(format!("page process failed, kind {}", kind.0));
            match kind {
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => wv.Reload(),
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                    fatal("The launcher's page stopped working. Start the launcher again.");
                    PostQuitMessage(1);
                    Ok(())
                }
                _ => Ok(()),
            }
        })),
        &mut token,
    )?;

    wv.Navigate(&HSTRING::from(PAGE_URL))?;
    with_ui(|ui| {
        ui.controller = Some(controller);
        ui.webview = Some(wv);
    });
    Ok(())
}

unsafe fn resize(hwnd: HWND) {
    let mut rect = RECT::default();
    if GetClientRect(hwnd, &mut rect).is_ok() {
        if !IsZoomed(hwnd).as_bool() {
            rect.top += (TOP_EDGE * scale(hwnd)) as i32;
        }
        with_ui(|ui| ui.controller.as_ref().map(|c| c.SetBounds(rect)));
    }
}

/// Outside `with_ui`: a dialog or a hidden window runs messages that need it again.
unsafe fn deliver(hwnd: HWND) {
    let Some((app, webview)) = with_ui(|ui| (ui.app.clone(), ui.webview.clone().filter(|_| ui.page_ready))) else { return };
    // Before the page asked for its state, everything stays queued.
    let Some(webview) = webview else { return };
    let (messages, asks) = app.drain();
    for json in messages {
        if let Err(e) = webview.PostWebMessageAsJson(&HSTRING::from(json)) {
            app.log(format!("page message lost: {e}"));
        }
    }
    for ask in asks {
        match ask {
            Ask::Minimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            Ask::Restore => {
                if IsIconic(hwnd).as_bool() {
                    links::show(hwnd);
                }
            }
            Ask::Maximize => {
                let _ = ShowWindow(hwnd, if IsZoomed(hwnd).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            }
            Ask::Recolor => recolor(hwnd, background(&app)),
            Ask::Close => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            Ask::Open(target) => {
                ShellExecuteW(hwnd, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
            }
            Ask::PickFolder => {
                if let Ok(path) = pick_folder(hwnd) {
                    app.folder_picked(std::path::Path::new(&path));
                }
            }
        }
    }
}

unsafe fn pick_folder(hwnd: HWND) -> Result<String> {
    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
    dialog.Show(hwnd)?;
    let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let path = name.to_string();
    CoTaskMemFree(Some(name.0 as *const _));
    path.map_err(|_| windows::core::Error::from(E_FAIL))
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_WAKE => {
            deliver(hwnd);
            if let Some((app, Some(env))) = with_ui(|ui| (ui.app.clone(), ui.env.clone())) {
                cover::update(&app, hwnd, &env);
            }
            LRESULT(0)
        }
        // The page draws the title bar; the other three edges stay with Windows.
        WM_NCCALCSIZE if wp.0 != 0 => {
            let params = lp.0 as *mut NCCALCSIZE_PARAMS;
            let top = (*params).rgrc[0].top;
            DefWindowProcW(hwnd, msg, wp, lp);
            let dpi = GetDpiForWindow(hwnd);
            // A maximised window reaches past the screen by the width of its frame.
            let hidden = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
            (*params).rgrc[0].top = top + if IsZoomed(hwnd).as_bool() { hidden } else { 0 };
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let hit = DefWindowProcW(hwnd, msg, wp, lp);
            let mut rect = RECT::default();
            let y = (lp.0 >> 16) as i16 as i32;
            let edge = (TOP_EDGE * scale(hwnd)) as i32;
            let free = hit.0 == HTCLIENT as isize && !IsZoomed(hwnd).as_bool();
            if free && GetWindowRect(hwnd, &mut rect).is_ok() && y < rect.top + edge {
                return LRESULT(HTTOP as isize);
            }
            hit
        }
        WM_SIZE => {
            let minimised = wp.0 as u32 == SIZE_MINIMIZED;
            with_ui(|ui| {
                ui.app.visible.store(!minimised, Ordering::Release);
                // A hidden browser stops painting, which leaves the graphics card to the game.
                ui.controller.as_ref().map(|c| c.SetIsVisible(!minimised))
            });
            if !minimised {
                resize(hwnd);
                if let Some(app) = with_ui(|ui| ui.app.clone()) {
                    app.set_maximized(wp.0 as u32 == SIZE_MAXIMIZED);
                }
            }
            LRESULT(0)
        }
        WM_MOVE => {
            with_ui(|ui| ui.controller.as_ref().map(|c| c.NotifyParentWindowPositionChanged()));
            LRESULT(0)
        }
        WM_SETFOCUS => {
            with_ui(|ui| ui.controller.as_ref().map(|c| c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)));
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let scale = scale(hwnd);
            let info = &mut *(lp.0 as *mut MINMAXINFO);
            info.ptMinTrackSize = POINT { x: (MIN_SIZE.0 as f32 * scale) as i32, y: (MIN_SIZE.1 as f32 * scale) as i32 };
            LRESULT(0)
        }
        WM_COPYDATA => {
            let data = &*(lp.0 as *const COPYDATASTRUCT);
            if data.dwData == links::COPY_TAG && data.cbData <= 1024 && !data.lpData.is_null() {
                let bytes = std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize);
                if let (Ok(text), Some(app)) = (std::str::from_utf8(bytes), with_ui(|ui| ui.app.clone())) {
                    app.open_link(text);
                }
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            // The local server has no window of its own, so it must not outlive this one.
            if let Some(app) = with_ui(|ui| ui.app.clone()) {
                app.host_stop();
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            WINDOW.store(0, Ordering::Release);
            cover::close();
            if let Some(controller) = with_ui(|ui| ui.controller.take()).flatten() {
                let _ = controller.Close();
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
