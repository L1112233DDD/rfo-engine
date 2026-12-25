//! The overlay window and its browser. Everything here runs on one STA thread.

use crate::route::{mime, page_url, route, Route, ROOT_URL};
use crate::{Cmd, Event, Options, Page, Status};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateRectRgn, DeleteObject};
use windows::Win32::System::Com::{CoInitializeEx, IStream, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_ESCAPE};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;

const TICK_MS: u32 = 15;
/// Finding and measuring the game window does not need every tick.
const LAYOUT_EVERY: Duration = Duration::from_millis(100);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(10);
/// Escape gives the player the game back even when a page forgets to close.
const ESCAPE_GRACE: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 256 * 1024;
/// Unanswered requests of one page; a page that asks in a loop must not crowd out the others.
const MAX_PENDING: usize = 64;
/// A page that crashes again and again is given up.
const MAX_CRASHES: u32 = 3;
/// Set by a parent process that shows web pages itself, and stronger than what is asked for here.
const INHERITED: [&str; 2] = ["WEBVIEW2_USER_DATA_FOLDER", "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"];
const PAGE_HEADERS: &str = "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
    Content-Security-Policy: connect-src 'self' https: wss:; object-src 'none'";

#[derive(Default)]
pub struct Waker(AtomicU32);

impl Waker {
    pub fn wake(&self) {
        let thread = self.0.load(Ordering::Acquire);
        if thread != 0 {
            unsafe {
                let _ = PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn spawn(opts: Options, cmds: Receiver<Cmd>, events: Sender<Event>, status: Arc<Mutex<Status>>, waker: Arc<Waker>) {
    let set = move |s: Status| {
        if let Ok(mut g) = status.lock() {
            *g = s;
        }
    };
    let on_spawn_error = set.clone();
    let spawned = std::thread::Builder::new().name("rfo-nui".into()).spawn(move || {
        let log = opts.log;
        waker.0.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        let end = match unsafe { Host::create(opts, events) } {
            Ok(host) => {
                set(Status::Ready);
                log("[nui] ready");
                unsafe { host.run(&cmds) }
            }
            Err(e) => format!("WebView2 did not start: {e}"),
        };
        // Windows gives the number of an ended thread to the next one.
        waker.0.store(0, Ordering::Release);
        log(&format!("[nui] {end}; menus fall back to plain Lua"));
        set(Status::Failed(end));
    });
    if let Err(e) = spawned {
        on_spawn_error(Status::Failed(e.to_string()));
    }
}

struct Pending {
    resource: String,
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    since: Instant,
}

#[derive(Clone)]
struct Focus {
    resource: String,
    cursor: bool,
}

struct Host {
    opts: Options,
    hwnd: HWND,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    env: ICoreWebView2Environment,
    events: Sender<Event>,
    files: RefCell<HashMap<String, HashMap<String, Vec<u8>>>>,
    page_list: RefCell<serde_json::Value>,
    root_loaded: Cell<bool>,
    /// Messages for the root page from before it was loaded.
    early: RefCell<Vec<String>>,
    visible: RefCell<HashSet<String>>,
    crashes: RefCell<HashMap<String, u32>>,
    focus: RefCell<Option<Focus>>,
    escape_at: Cell<Option<Instant>>,
    pending: RefCell<HashMap<u64, Pending>>,
    next_id: Cell<u64>,
    game: Cell<HWND>,
    shown: Cell<bool>,
    rect: Cell<RECT>,
    dead: RefCell<Option<String>>,
}

impl Host {
    unsafe fn create(opts: Options, events: Sender<Event>) -> windows::core::Result<Rc<Self>> {
        // S_FALSE when the thread already has an apartment.
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hwnd = create_window()?;
        std::fs::create_dir_all(&opts.data_dir).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
        for name in INHERITED {
            std::env::remove_var(name);
        }

        let env = {
            let slot = Rc::new(RefCell::new(None));
            let out = slot.clone();
            let data_dir = HSTRING::from(opts.data_dir.as_os_str());
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required".into());
            CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                Box::new(move |handler| {
                    CreateCoreWebView2EnvironmentWithOptions(
                        PCWSTR::null(),
                        &data_dir,
                        &ICoreWebView2EnvironmentOptions::from(options),
                        &handler,
                    )
                    .map_err(Error::WindowsError)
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
        let webview = controller.CoreWebView2()?;

        controller
            .cast::<ICoreWebView2Controller2>()?
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 })?;
        // One CSS pixel is one screen pixel, whatever the desktop scale.
        let c3 = controller.cast::<ICoreWebView2Controller3>()?;
        c3.SetShouldDetectMonitorScaleChanges(false)?;
        c3.SetRasterizationScale(1.0)?;
        c3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS)?;
        controller.SetIsVisible(false)?;

        let settings = webview.Settings()?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;

        let host = Rc::new(Self {
            opts,
            hwnd,
            controller,
            webview,
            env,
            events,
            files: Default::default(),
            page_list: RefCell::new(serde_json::json!([])),
            root_loaded: Cell::new(false),
            early: Default::default(),
            visible: Default::default(),
            crashes: Default::default(),
            focus: Default::default(),
            escape_at: Default::default(),
            pending: Default::default(),
            next_id: Cell::new(1),
            game: Cell::new(HWND::default()),
            shown: Cell::new(false),
            rect: Default::default(),
            dead: Default::default(),
        });
        host.listen()?;
        host.webview.Navigate(&HSTRING::from(ROOT_URL))?;
        Ok(host)
    }

    unsafe fn listen(self: &Rc<Self>) -> windows::core::Result<()> {
        let mut token = Default::default();
        let wv = &self.webview;

        // Without the source-kind filter, requests of cross-origin frames never reach us.
        wv.cast::<ICoreWebView2_22>()?.AddWebResourceRequestedFilterWithRequestSourceKinds(
            w!("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )?;
        let me = Rc::downgrade(self);
        wv.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let (Some(me), Some(args)) = (me.upgrade(), args) {
                    me.on_request(args)?;
                }
                Ok(())
            })),
            &mut token,
        )?;

        let me = Rc::downgrade(self);
        wv.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                if let Some(me) = me.upgrade() {
                    me.on_root_loaded();
                }
                Ok(())
            })),
            &mut token,
        )?;
        // Only the root page is ever the main document.
        wv.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    args.SetCancel(take_pwstr(uri) != ROOT_URL)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        wv.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |a| a.SetHandled(true)))),
            &mut token,
        )?;
        wv.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                args.map_or(Ok(()), |a| a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY))
            })),
            &mut token,
        )?;
        wv.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |a| a.SetCancel(true)))),
            &mut token,
        )?;

        let me = Rc::downgrade(self);
        wv.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let (Some(me), Some(args)) = (me.upgrade(), args) else { return Ok(()) };
                me.on_process_failed(&args)
            })),
            &mut token,
        )?;

        let me = Rc::downgrade(self);
        self.controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let (Some(me), Some(args)) = (me.upgrade(), args) else { return Ok(()) };
                let (mut key, mut kind) = (0, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP);
                args.VirtualKey(&mut key)?;
                args.KeyEventKind(&mut kind)?;
                let mut press = Default::default();
                args.PhysicalKeyStatus(&mut press)?;
                // The Esc that opened the page may still be held.
                let pressed = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && !press.WasKeyDown.as_bool();
                if key == u32::from(VK_ESCAPE.0) && pressed && me.escape_at.get().is_none() {
                    me.escape_at.set(Some(Instant::now()));
                }
                Ok(())
            })),
            &mut token,
        )?;

        wv.AddScriptToExecuteOnDocumentCreated(
            &HSTRING::from(include_str!("shim.js")),
            &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|hr, _| hr)),
        )
    }

    /// Returns why it stopped.
    unsafe fn run(self: Rc<Self>, cmds: &Receiver<Cmd>) -> String {
        let timer = SetTimer(None, 0, TICK_MS, None);
        let mut last_layout: Option<Instant> = None;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && (msg.message == WM_APP || msg.message == WM_TIMER) {
                while let Ok(cmd) = cmds.try_recv() {
                    self.apply(cmd);
                }
                if last_layout.is_none_or(|t| t.elapsed() >= LAYOUT_EVERY) {
                    last_layout = Some(Instant::now());
                    self.layout();
                }
                self.keep_focus();
                self.give_up(504, |p| p.since.elapsed() > CALLBACK_TIMEOUT);
            } else {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if self.dead.borrow().is_some() {
                break;
            }
        }
        let _ = KillTimer(None, timer);
        self.release_focus();
        let _ = self.controller.Close();
        let _ = DestroyWindow(self.hwnd);
        self.dead.borrow_mut().take().unwrap_or_else(|| "message loop ended".into())
    }

    unsafe fn apply(&self, cmd: Cmd) {
        match cmd {
            Cmd::Pages(pages) => self.set_pages(pages),
            Cmd::Send { resource, json } => {
                let name = serde_json::Value::from(resource);
                self.post(format!(r#"{{"type":"send","resource":{name},"data":{json}}}"#));
            }
            Cmd::Show { resource, visible } => self.set_visible(&resource, visible),
            Cmd::Focus { resource, keyboard, cursor } => {
                if !self.files.borrow().contains_key(&resource) {
                    return;
                }
                if keyboard || cursor {
                    self.set_visible(&resource, true);
                    self.take_focus(Focus { resource, cursor });
                } else if self.focus.borrow().as_ref().is_some_and(|f| f.resource == resource) {
                    self.release_focus();
                }
            }
            Cmd::Reply { id, status, json } => self.reply(id, status, &json),
        }
    }

    unsafe fn set_pages(&self, pages: Vec<Page>) {
        self.release_focus();
        self.visible.borrow_mut().clear();
        self.crashes.borrow_mut().clear();
        self.give_up(503, |_| true);
        let list: Vec<_> = pages
            .iter()
            .map(|p| serde_json::json!({ "resource": p.resource, "url": page_url(&p.resource, &p.entry) }))
            .collect();
        *self.files.borrow_mut() = pages.into_iter().map(|p| (p.resource, p.files)).collect();
        *self.page_list.borrow_mut() = list.into();
        self.post(self.pages_message());
        self.layout();
    }

    fn pages_message(&self) -> String {
        serde_json::json!({ "type": "pages", "pages": *self.page_list.borrow() }).to_string()
    }

    unsafe fn on_root_loaded(&self) {
        self.root_loaded.set(true);
        let early = std::mem::take(&mut *self.early.borrow_mut());
        for json in early {
            self.post(json);
        }
    }

    unsafe fn post(&self, json: String) {
        if !self.root_loaded.get() {
            self.early.borrow_mut().push(json);
        } else if let Err(e) = self.webview.PostWebMessageAsJson(&HSTRING::from(json)) {
            (self.opts.log)(&format!("[nui] message not delivered: {e}"));
        }
    }

    unsafe fn set_visible(&self, resource: &str, on: bool) {
        if !self.files.borrow().contains_key(resource) {
            return;
        }
        let changed = if on {
            self.visible.borrow_mut().insert(resource.to_string())
        } else {
            self.visible.borrow_mut().remove(resource)
        };
        if !on && self.focus.borrow().as_ref().is_some_and(|f| f.resource == resource) {
            self.release_focus();
        }
        if changed {
            self.post(serde_json::json!({ "type": "show", "resource": resource, "visible": on }).to_string());
            self.layout();
        }
    }

    unsafe fn on_process_failed(&self, args: &ICoreWebView2ProcessFailedEventArgs) -> windows::core::Result<()> {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
        args.ProcessFailedKind(&mut kind)?;
        (self.opts.log)(&format!("[nui] browser process failed, kind {}", kind.0));
        match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                *self.dead.borrow_mut() = Some("the browser process exited".into());
                Ok(())
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => match failed_pages(args) {
                Ok(pages) => {
                    for resource in pages {
                        self.give_up(503, |p| p.resource == resource);
                        let count = self.crashes.borrow().get(&resource).map_or(1, |n| n + 1);
                        self.crashes.borrow_mut().insert(resource.clone(), count);
                        (self.opts.log)(&format!("[nui] {resource}: the page crashed, {count} of {MAX_CRASHES}"));
                        if count < MAX_CRASHES {
                            self.close(&resource);
                            self.post(serde_json::json!({ "type": "reload", "resource": resource }).to_string());
                        } else {
                            self.set_visible(&resource, false);
                            self.files.borrow_mut().remove(&resource);
                            let _ = self.events.send(Event::Lost { resource });
                        }
                    }
                    Ok(())
                }
                Err(_) => self.reload_all(),
            },
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => self.reload_all(),
            // The browser restarts its helper processes by itself.
            _ => Ok(()),
        }
    }

    unsafe fn reload_all(&self) -> windows::core::Result<()> {
        let shown: Vec<String> = self.visible.borrow().iter().cloned().collect();
        for resource in shown {
            self.close(&resource);
        }
        self.give_up(503, |_| true);
        self.root_loaded.set(false);
        *self.early.borrow_mut() = vec![self.pages_message()];
        self.webview.Reload()
    }

    /// Hides a page its script still thinks is open.
    unsafe fn close(&self, resource: &str) {
        if self.visible.borrow().contains(resource) {
            self.set_visible(resource, false);
            let _ = self.events.send(Event::Closed { resource: resource.into() });
        }
    }

    // ---- requests ----

    unsafe fn on_request(&self, args: ICoreWebView2WebResourceRequestedEventArgs) -> windows::core::Result<()> {
        let request = args.Request()?;
        let (mut uri, mut method) = (PWSTR::null(), PWSTR::null());
        request.Uri(&mut uri)?;
        request.Method(&mut method)?;
        let (uri, method) = (take_pwstr(uri), take_pwstr(method));
        match route(&method, &uri) {
            Route::Web => Ok(()),
            Route::Root => self.respond(&args, 200, "text/html; charset=utf-8", include_bytes!("root.html")),
            Route::File { resource, path } => {
                let files = self.files.borrow();
                match files.get(&resource).and_then(|f| f.get(&path)) {
                    Some(bytes) => self.respond(&args, 200, mime(&path), bytes),
                    None => {
                        if path != "favicon.ico" {
                            (self.opts.log)(&format!("[nui] {resource}: no file '{path}' (is it listed in resource.toml?)"));
                        }
                        self.respond(&args, 404, "text/plain", b"")
                    }
                }
            }
            Route::Callback { resource, name } => {
                // No body gives a null stream, which the binding reports as an error.
                let body = request.Content().ok().map_or(Some(Vec::new()), |s| read_stream(&s));
                let Some(body) = body.and_then(|b| String::from_utf8(b).ok()) else {
                    return self.respond(&args, 413, "text/plain", b"");
                };
                if self.pending.borrow().values().filter(|p| p.resource == resource).count() >= MAX_PENDING {
                    return self.respond(&args, 429, "text/plain", b"");
                }
                let id = self.next_id.get();
                self.next_id.set(id + 1);
                let deferral = args.GetDeferral()?;
                self.pending.borrow_mut().insert(id, Pending { resource: resource.clone(), args, deferral, since: Instant::now() });
                let _ = self.events.send(Event::Callback { id, resource, name, body });
                Ok(())
            }
            Route::Refused if uri.ends_with("/favicon.ico") => self.respond(&args, 404, "text/plain", b""),
            Route::Refused => {
                (self.opts.log)(&format!("[nui] refused {method} {}", uri.chars().take(120).collect::<String>()));
                self.respond(&args, 403, "text/plain", b"")
            }
        }
    }

    unsafe fn respond(
        &self,
        args: &ICoreWebView2WebResourceRequestedEventArgs,
        status: u16,
        kind: &str,
        body: &[u8],
    ) -> windows::core::Result<()> {
        let stream: Option<IStream> = if body.is_empty() { None } else { SHCreateMemStream(Some(body)) };
        let headers = HSTRING::from(format!("Content-Type: {kind}\r\n{PAGE_HEADERS}"));
        let reason = if status == 200 { w!("OK") } else { w!("Error") };
        let response = self.env.CreateWebResourceResponse(stream.as_ref(), i32::from(status), reason, &headers)?;
        args.SetResponse(&response)
    }

    unsafe fn reply(&self, id: u64, status: u16, json: &str) {
        let Some(p) = self.pending.borrow_mut().remove(&id) else { return };
        if let Err(e) = self.respond(&p.args, status, "application/json; charset=utf-8", json.as_bytes()) {
            (self.opts.log)(&format!("[nui] reply failed: {e}"));
        }
        let _ = p.deferral.Complete();
    }

    unsafe fn give_up(&self, status: u16, on: impl Fn(&Pending) -> bool) {
        let ids: Vec<u64> = self.pending.borrow().iter().filter(|(_, p)| on(p)).map(|(id, _)| *id).collect();
        for id in ids {
            self.reply(id, status, "null");
        }
    }

    // ---- window ----

    unsafe fn layout(&self) {
        if !IsWindow(self.game.get()).as_bool() {
            self.game.set(find_game(self.opts.game_class, self.hwnd).unwrap_or_default());
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, self.game.get().0 as isize);
        }
        let game = self.game.get();
        let front = GetForegroundWindow();
        let in_front = !self.opts.only_in_front || pid_of(front) == GetCurrentProcessId();
        let wanted = !self.visible.borrow().is_empty()
            && !game.is_invalid()
            && !IsIconic(game).as_bool()
            && in_front
            && !(self.opts.covered)();

        if wanted {
            let mut client = RECT::default();
            let mut origin = POINT::default();
            if GetClientRect(game, &mut client).is_ok() && ClientToScreen(game, &mut origin).as_bool() {
                let r = RECT { left: origin.x, top: origin.y, right: origin.x + client.right, bottom: origin.y + client.bottom };
                if r != self.rect.get() || !self.shown.get() {
                    self.rect.set(r);
                    let (w, h) = (client.right, client.bottom);
                    let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, r.left, r.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    let _ = self.controller.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h });
                }
            }
        }
        if wanted != self.shown.get() {
            self.shown.set(wanted);
            if !wanted {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            // A hidden browser stops painting.
            let _ = self.controller.SetIsVisible(wanted);
        }
    }

    unsafe fn take_focus(&self, focus: Focus) {
        self.escape_at.set(None);
        set_click_through(self.hwnd, !focus.cursor);
        self.post(serde_json::json!({ "type": "focus", "resource": focus.resource }).to_string());
        *self.focus.borrow_mut() = Some(focus);
        self.layout();
        // From another program the player comes back first, see `keep_focus`.
        if !self.opts.only_in_front || pid_of(GetForegroundWindow()) == GetCurrentProcessId() {
            self.activate();
        }
    }

    unsafe fn activate(&self) {
        let _ = ReleaseCapture();
        let _ = SetForegroundWindow(self.hwnd);
        let _ = self.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
    }

    unsafe fn release_focus(&self) {
        if self.focus.borrow_mut().take().is_none() {
            return;
        }
        self.escape_at.set(None);
        set_click_through(self.hwnd, true);
        self.post(r#"{"type":"focus","resource":null}"#.into());
        // Never pull the player back from another program.
        if pid_of(GetForegroundWindow()) == GetCurrentProcessId() {
            let _ = SetForegroundWindow(self.game.get());
        }
    }

    unsafe fn keep_focus(&self) {
        let Some(focus) = self.focus.borrow().clone() else { return };
        if self.escape_at.get().is_some_and(|t| t.elapsed() > ESCAPE_GRACE) {
            self.close(&focus.resource);
            return;
        }
        if !self.shown.get() {
            return;
        }
        // The player came back from another program by clicking the game.
        if GetForegroundWindow() == self.game.get() {
            self.activate();
        }
        if focus.cursor && GetForegroundWindow() == self.hwnd {
            // The game keeps the mouse in its window centre.
            let _ = ClipCursor(None);
        }
    }
}

fn to_win(e: Error) -> windows::core::Error {
    match e {
        Error::WindowsError(e) => e,
        other => windows::core::Error::new(E_FAIL, format!("{other:?}")),
    }
}

/// The pages whose process died.
unsafe fn failed_pages(args: &ICoreWebView2ProcessFailedEventArgs) -> windows::core::Result<Vec<String>> {
    let frames = args.cast::<ICoreWebView2ProcessFailedEventArgs2>()?.FrameInfosForFailedProcess()?.GetIterator()?;
    let mut pages = Vec::new();
    let mut more = BOOL::default();
    frames.HasCurrent(&mut more)?;
    while more.as_bool() {
        let mut url = PWSTR::null();
        frames.GetCurrent()?.Source(&mut url)?;
        if let Route::File { resource, .. } = route("GET", &take_pwstr(url)) {
            if !pages.contains(&resource) {
                pages.push(resource);
            }
        }
        frames.MoveNext(&mut more)?;
    }
    Ok(pages)
}

/// `None` when it is larger than a page may send.
unsafe fn read_stream(s: &IStream) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n = 0u32;
        let hr = s.Read(buf.as_mut_ptr().cast::<c_void>(), buf.len() as u32, Some(&mut n));
        out.extend_from_slice(&buf[..n as usize]);
        if out.len() > MAX_BODY {
            return None;
        }
        if n == 0 || hr.is_err() {
            return Some(out);
        }
    }
}

unsafe fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    if !hwnd.is_invalid() {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

unsafe fn create_window() -> windows::core::Result<HWND> {
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            // Alt+F4 over a page is meant for the game under it.
            WM_CLOSE => {
                let game = HWND(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut c_void);
                if !game.is_invalid() {
                    let _ = PostMessageW(game, WM_CLOSE, wp, lp);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    let mut module = HMODULE::default();
    GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        PCWSTR(proc as *const u16),
        &mut module,
    )?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        lpszClassName: w!("RfoNui"),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    };
    RegisterClassW(&class);
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        w!("RfoNui"),
        w!("RFO UI"),
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        16,
        16,
        None,
        None,
        module,
        None,
    )?;
    SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
    // An empty blur region makes DWM honour per-pixel alpha.
    let region = CreateRectRgn(0, 0, -1, -1);
    let blur = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
        fEnable: TRUE,
        hRgnBlur: region,
        fTransitionOnMaximized: FALSE,
    };
    let done = DwmEnableBlurBehindWindow(hwnd, &blur);
    let _ = DeleteObject(region);
    done?;
    Ok(hwnd)
}

unsafe fn set_click_through(hwnd: HWND, on: bool) {
    let mask = (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE).0 as isize;
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if on { ex | mask } else { ex & !mask });
}

/// The window of `class` in this process, else its largest visible one that is not an overlay.
unsafe fn find_game(class: &str, ours: HWND) -> Option<HWND> {
    struct Search<'a> {
        class: &'a str,
        ours: HWND,
        best: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = &mut *(lp.0 as *mut Search);
        if hwnd == s.ours || pid_of(hwnd) != GetCurrentProcessId() || !IsWindowVisible(hwnd).as_bool() {
            return TRUE;
        }
        let mut name = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut name) as usize;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let mut score = i64::from(rc.right) * i64::from(rc.bottom);
        if String::from_utf16_lossy(&name[..n]) == s.class {
            score += 1 << 40;
        } else if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT).0 as isize != 0 || score < 300 * 200 {
            return TRUE;
        }
        if s.best.is_none_or(|(b, _)| score > b) {
            s.best = Some((score, hwnd));
        }
        TRUE
    }
    let mut s = Search { class, ours, best: None };
    let _ = EnumWindows(Some(visit), LPARAM(&mut s as *mut Search as isize));
    s.best.map(|(_, h)| h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_woken_once_the_browser_is_gone() {
        let nui = crate::Nui::start(Options {
            // There is no folder below a file, so this ends before a browser starts.
            data_dir: std::env::current_exe().unwrap().join("pages"),
            game_class: "",
            log: |_| {},
            only_in_front: true,
            covered: || false,
        });
        let start = Instant::now();
        while !matches!(nui.status(), Status::Failed(_)) {
            assert!(start.elapsed() < Duration::from_secs(10), "{:?}", nui.status());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(nui.waker.0.load(Ordering::Acquire), 0, "Windows gives the number to another thread");
    }
}
