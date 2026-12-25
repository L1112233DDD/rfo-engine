//! HTML pages of server resources: which resource has one, who has the keyboard, and what a page asks of its script.
//! The window and the browser are `rfo_nui`'s, on a thread of its own; nothing here waits for them.

use base64::Engine;
use rfo_nui::{Event, Nui, Options, Page, Status};
use rfo_shared::{now_ms, valid_ui_resource, UiData, UiPage};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// The page host closes a page that stays open for a second after Esc. This covers the Esc it did not get, because its
/// window never got the keyboard.
const ESCAPE_GRACE_MS: u64 = 1500;
/// Kept for a browser that is still starting.
const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;
/// Presses the game's window already queued arrive a frame after the key was let go.
const LET_GO_FRAMES: u8 = 3;

/// The page window, so that the rules can be tested without one.
pub trait Host: Send {
    fn status(&self) -> Status;
    fn set_pages(&self, pages: Vec<Page>);
    fn send(&self, resource: &str, json: String);
    fn show(&self, resource: &str, visible: bool);
    fn focus(&self, resource: &str, keyboard: bool, cursor: bool);
    fn reply(&self, id: u64, status: u16, json: String);
    fn next_event(&self) -> Option<Event>;
}

impl Host for Nui {
    fn status(&self) -> Status {
        Nui::status(self)
    }
    fn set_pages(&self, pages: Vec<Page>) {
        Nui::set_pages(self, pages)
    }
    fn send(&self, resource: &str, json: String) {
        Nui::send(self, resource, json)
    }
    fn show(&self, resource: &str, visible: bool) {
        Nui::show(self, resource, visible)
    }
    fn focus(&self, resource: &str, keyboard: bool, cursor: bool) {
        Nui::focus(self, resource, keyboard, cursor)
    }
    fn reply(&self, id: u64, status: u16, json: String) {
        Nui::reply(self, id, status, json)
    }
    fn next_event(&self) -> Option<Event> {
        Nui::next_event(self)
    }
}

/// For the script of the resource the page belongs to.
#[derive(Debug, PartialEq)]
pub enum Ask {
    Call { id: u64, resource: String, name: String, body: String },
    /// The page was closed for the player: they pressed Esc and it stayed open, or it crashed.
    Closed { resource: String },
}

#[derive(Debug, Clone, PartialEq)]
struct Focus {
    resource: String,
    keyboard: bool,
    cursor: bool,
}

struct Pages {
    host: Option<Box<dyn Host>>,
    /// Resources with a page.
    resources: Vec<String>,
    /// Who asked for the keyboard; the last one has it, and gives it back to the one before.
    focus: Vec<Focus>,
    /// What the host was told last.
    given: Option<Focus>,
    /// The launcher's loading screen is up: a page that asks for the keyboard gets it when it can be seen.
    covered: bool,
    /// Esc was up since then. The Esc that opened the page does not close it.
    escape_free: bool,
    escape_ms: Option<u64>,
    waiting_bytes: usize,
    closed: VecDeque<String>,
}

impl Pages {
    const fn new() -> Self {
        Self {
            host: None,
            resources: Vec::new(),
            focus: Vec::new(),
            given: None,
            covered: false,
            escape_free: false,
            escape_ms: None,
            waiting_bytes: 0,
            closed: VecDeque::new(),
        }
    }

    /// Replaces every page. `start` is only called when there is one and no host that works.
    fn load(&mut self, pages: Vec<Page>, start: impl FnOnce() -> Box<dyn Host>) {
        self.resources = pages.iter().map(|p| p.resource.clone()).collect();
        self.focus.clear();
        self.given = None;
        self.escape_ms = None;
        self.waiting_bytes = 0;
        self.closed.clear();
        if !pages.is_empty() && self.host.as_ref().is_none_or(|h| matches!(h.status(), Status::Failed(_))) {
            self.host = Some(start());
        }
        if let Some(host) = &self.host {
            while host.next_event().is_some() {}
            host.set_pages(pages);
        }
    }

    /// The host and how it is, for a resource with a page.
    fn host_of(&self, resource: &str) -> Option<(&dyn Host, Status)> {
        let host = self.host.as_deref().filter(|_| self.resources.iter().any(|r| r == resource))?;
        let status = host.status();
        (!matches!(status, Status::Failed(_))).then_some((host, status))
    }

    fn ready(&self, resource: &str) -> bool {
        self.host_of(resource).is_some_and(|(_, status)| status == Status::Ready)
    }

    fn send(&mut self, resource: &str, json: String) -> bool {
        let Some((host, status)) = self.host_of(resource) else { return false };
        let waiting = if status == Status::Starting { self.waiting_bytes + json.len() } else { 0 };
        if waiting > MAX_WAITING_BYTES {
            return false;
        }
        host.send(resource, json);
        self.waiting_bytes = waiting;
        true
    }

    fn show(&mut self, resource: &str, visible: bool) -> bool {
        let Some((host, _)) = self.host_of(resource) else { return false };
        host.show(resource, visible);
        if !visible {
            self.focus.retain(|f| f.resource != resource);
            // The host takes the keyboard from a page it hides.
            if self.given.as_ref().is_some_and(|f| f.resource == resource) {
                self.given = None;
                self.escape_ms = None;
            }
            self.settle();
        }
        true
    }

    fn set_focus(&mut self, resource: &str, keyboard: bool, cursor: bool) -> bool {
        if self.host_of(resource).is_none() {
            return false;
        }
        self.focus.retain(|f| f.resource != resource);
        if keyboard || cursor {
            self.focus.push(Focus { resource: resource.into(), keyboard, cursor });
        }
        self.settle();
        true
    }

    /// Gives the keyboard to who asked last, once there is a window to give it to.
    fn settle(&mut self) {
        let Some(host) = self.host.as_ref().filter(|h| h.status() == Status::Ready) else { return };
        let want = self.focus.last().filter(|_| !self.covered);
        if want == self.given.as_ref() {
            return;
        }
        match (want, &self.given) {
            (Some(f), _) => host.focus(&f.resource, f.keyboard, f.cursor),
            (None, Some(f)) => host.focus(&f.resource, false, false),
            (None, None) => {}
        }
        self.given = want.cloned();
        self.escape_free = false;
        self.escape_ms = None;
    }

    fn frame(&mut self, now: u64, escape: impl FnOnce() -> bool) {
        let Some(host) = &self.host else { return };
        if matches!(host.status(), Status::Failed(_)) {
            self.resources.clear();
            self.closed.extend(self.focus.drain(..).map(|f| f.resource));
            self.given = None;
            return;
        }
        self.settle();
        let Some(open) = self.given.as_ref().map(|f| f.resource.clone()) else { return };
        let down = escape();
        if down && self.escape_free && self.escape_ms.is_none() {
            self.escape_ms = Some(now);
        }
        self.escape_free |= !down;
        if self.escape_ms.is_some_and(|at| now.saturating_sub(at) > ESCAPE_GRACE_MS) {
            self.show(&open, false);
            self.closed.push_back(open);
        }
    }

    fn next(&mut self) -> Option<Ask> {
        if let Some(resource) = self.closed.pop_front() {
            return Some(Ask::Closed { resource });
        }
        match self.host.as_ref()?.next_event()? {
            Event::Callback { id, resource, name, body } => Some(Ask::Call { id, resource, name, body }),
            Event::Closed { resource } => {
                // Again, in case the script opened it at the same moment.
                self.show(&resource, false);
                Some(Ask::Closed { resource })
            }
            Event::Lost { resource } => {
                self.show(&resource, false);
                self.resources.retain(|r| *r != resource);
                Some(Ask::Closed { resource })
            }
        }
    }
}

/// Keys that were down when a page gave the keyboard back. Until they are let go they belong to nobody: the Esc that
/// closed a page must not open the pause menu.
struct HeldKeys([AtomicU8; 256]);

impl HeldKeys {
    fn hold(&self, down: impl Fn(i32) -> bool) {
        for (vk, left) in self.0.iter().enumerate().skip(1) {
            left.store(if down(vk as i32) { LET_GO_FRAMES } else { 0 }, Ordering::Release);
        }
    }

    fn has(&self, vk: usize) -> bool {
        self.0.get(vk).is_some_and(|left| left.load(Ordering::Acquire) > 0)
    }

    /// Calls `block` for each one that is still held.
    fn frame(&self, down: impl Fn(i32) -> bool, block: impl Fn(i32)) {
        for (vk, left) in self.0.iter().enumerate() {
            let frames = left.load(Ordering::Acquire);
            if frames > 0 {
                block(vk as i32);
                left.store(if down(vk as i32) { LET_GO_FRAMES } else { frames - 1 }, Ordering::Release);
            }
        }
    }
}

static PAGES: Mutex<Pages> = Mutex::new(Pages::new());
/// Asked for every key a script looks at.
static HAS_KEYBOARD: AtomicBool = AtomicBool::new(false);
static HELD: HeldKeys = HeldKeys([const { AtomicU8::new(0) }; 256]);
/// The same for keys that were down when the loading screen went: they are the game's, and no script's.
static BEFORE: HeldKeys = HeldKeys([const { AtomicU8::new(0) }; 256]);

fn with<T>(f: impl FnOnce(&mut Pages) -> T) -> T {
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    let out = f(&mut pages);
    let has = pages.given.is_some();
    if HAS_KEYBOARD.swap(has, Ordering::AcqRel) && !has {
        // Their release went to the page's window, so they would count as held for ever.
        crate::RAW_KEY_DOWN.iter().for_each(|key| key.store(false, Ordering::Release));
        crate::forget_taps();
        HELD.hold(key_down);
    }
    out
}

fn key_down(vk: i32) -> bool {
    // SAFETY: a plain query.
    unsafe { GetAsyncKeyState(vk) < 0 }
}

/// The game or its page window is in front.
fn in_front() -> bool {
    let mut pid = 0;
    // SAFETY: plain queries; no window at all leaves `pid` 0.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// Beside the launcher's own profile, never in the game's folder.
fn profile_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("RFO Engine").join("pages")
}

fn start() -> Box<dyn Host> {
    crate::log_line("[nui] this server has pages: starting their window");
    Box::new(Nui::start(Options {
        data_dir: profile_dir(),
        game_class: "",
        log: crate::log_line,
        only_in_front: true,
        covered: crate::cover::up,
    }))
}

/// A page that cannot be read is left out; the others stay.
pub fn unpack(ui: Vec<UiPage>) -> Vec<Page> {
    let mut pages: Vec<Page> = Vec::new();
    for page in ui {
        let name = page.resource.clone();
        match unpack_one(page) {
            Ok(_) if pages.iter().any(|p| p.resource == name) => crate::log_line(&format!("[nui] {name}: sent twice")),
            Ok(page) => pages.push(page),
            Err(e) => crate::log_line(&format!("[nui] page of {name:?} left out: {e}")),
        }
    }
    pages
}

fn unpack_one(page: UiPage) -> Result<Page, String> {
    if !valid_ui_resource(&page.resource) {
        return Err("its name cannot be part of an address".into());
    }
    let mut files = HashMap::new();
    for file in page.files {
        let bytes = match file.data {
            UiData::Text(text) => text.into_bytes(),
            UiData::Base64(text) => {
                base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| format!("{}: {e}", file.path))?
            }
        };
        files.insert(file.path, bytes);
    }
    if !files.contains_key(&page.entry) {
        return Err(format!("'{}' was not sent", page.entry));
    }
    Ok(Page { resource: page.resource, entry: page.entry, files })
}

pub fn load(pages: Vec<Page>) {
    with(|p| p.load(pages, start));
}

/// Nothing stays on screen and the game has the keyboard again.
pub fn close_all() {
    load(Vec::new());
}

pub fn ready(resource: &str) -> bool {
    with(|p| p.ready(resource))
}

pub fn send(resource: &str, json: String) -> bool {
    with(|p| p.send(resource, json))
}

pub fn show(resource: &str, visible: bool) -> bool {
    with(|p| p.show(resource, visible))
}

pub fn focus(resource: &str, keyboard: bool, cursor: bool) -> bool {
    with(|p| p.set_focus(resource, keyboard, cursor))
}

pub fn reply(id: u64, status: u16, json: String) {
    with(|p| {
        if let Some(host) = &p.host {
            host.reply(id, status, json);
        }
    })
}

pub fn next_ask() -> Option<Ask> {
    with(Pages::next)
}

pub fn has_keyboard() -> bool {
    HAS_KEYBOARD.load(Ordering::Acquire)
}

/// This key is not for the scripts: a page has the keyboard, or had it when the key went down, or the key went down when
/// nothing of the scripts could be seen.
pub fn keeps_key(vk: usize) -> bool {
    has_keyboard() || HELD.has(vk) || BEFORE.has(vk)
}

/// The loading screen is gone. What was pressed over it, by the player or by the launcher for the game's start screen,
/// was for nobody here. Who already walks goes on walking.
pub fn let_go() {
    crate::forget_taps();
    BEFORE.hold(key_down);
}

/// Script fiber, every frame, before the scripts run.
pub fn frame() {
    with(|p| {
        p.covered = crate::cover::up();
        p.frame(now_ms(), || key_down(VK_ESCAPE.0 as i32) && in_front())
    });
    if has_keyboard() {
        crate::vicehook::take_keyboard();
    }
    HELD.frame(key_down, crate::vicehook::lua_block_key);
    BEFORE.frame(key_down, |_| ());
}

/// A host that writes down what it is told, for the tests here and those of the script API.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::{Arc, MutexGuard};

    pub struct Stage {
        pub status: Status,
        pub told: Vec<String>,
        pub events: VecDeque<Event>,
    }

    pub type Shared = Arc<Mutex<Stage>>;
    pub struct Fake(pub Shared);

    pub fn stage(status: Status) -> Shared {
        Arc::new(Mutex::new(Stage { status, told: Vec::new(), events: VecDeque::new() }))
    }

    pub fn told(stage: &Shared) -> Vec<String> {
        std::mem::take(&mut stage.lock().unwrap().told)
    }

    impl Fake {
        fn note(&self, line: String) {
            self.0.lock().unwrap().told.push(line);
        }
    }

    impl Host for Fake {
        fn status(&self) -> Status {
            self.0.lock().unwrap().status.clone()
        }
        fn set_pages(&self, pages: Vec<Page>) {
            let names: Vec<_> = pages.iter().map(|p| p.resource.as_str()).collect();
            self.note(format!("pages {}", names.join(",")));
        }
        fn send(&self, resource: &str, json: String) {
            self.note(format!("send {resource} {json}"));
        }
        fn show(&self, resource: &str, visible: bool) {
            self.note(format!("show {resource} {visible}"));
        }
        fn focus(&self, resource: &str, keyboard: bool, cursor: bool) {
            self.note(format!("focus {resource} {keyboard} {cursor}"));
        }
        fn reply(&self, id: u64, status: u16, json: String) {
            self.note(format!("reply {id} {status} {json}"));
        }
        fn next_event(&self) -> Option<Event> {
            self.0.lock().unwrap().events.pop_front()
        }
    }

    pub fn page(resource: &str) -> Page {
        let files = HashMap::from([("ui/index.html".to_string(), b"<b>x</b>".to_vec())]);
        Page { resource: resource.into(), entry: "ui/index.html".into(), files }
    }

    /// The one set of pages of the process, for one test at a time.
    pub fn take_over(stage: &Shared) -> MutexGuard<'static, ()> {
        take_over_with(Box::new(Fake(stage.clone())))
    }

    pub fn take_over_with(host: Box<dyn Host>) -> MutexGuard<'static, ()> {
        let turn = crate::one_test_at_a_time();
        with(|p| {
            *p = Pages::new();
            p.host = Some(host);
        });
        turn
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use rfo_shared::{encode, ServerMsg, UiFile, MAX_CLIENT_BUNDLE_BYTES};

    fn no_host() -> Box<dyn Host> {
        panic!("no host is needed")
    }

    fn loaded(status: Status, resources: &[&str]) -> (Pages, Shared) {
        let stage = stage(status);
        let mut pages = Pages::new();
        pages.load(resources.iter().map(|r| page(r)).collect(), || Box::new(Fake(stage.clone())));
        told(&stage);
        (pages, stage)
    }

    fn ui(resource: &str, files: Vec<(&str, UiData)>) -> UiPage {
        let files = files.into_iter().map(|(path, data)| UiFile { path: path.into(), data }).collect();
        UiPage { resource: resource.into(), entry: "ui/index.html".into(), files }
    }

    #[test]
    fn a_server_without_pages_starts_nothing() {
        let mut pages = Pages::new();
        pages.load(Vec::new(), no_host);
        pages.frame(0, || true);
        assert!(pages.host.is_none() && pages.next().is_none());
        assert!(!pages.ready("a") && !pages.send("a", "1".into()) && !pages.show("a", true) && !pages.set_focus("a", true, true));
    }

    #[test]
    fn one_bad_page_does_not_cost_the_others() {
        let html = || ("ui/index.html", UiData::Text("<b>هلا</b>".into()));
        let png = ("ui/a.png", UiData::Base64("iVBORw==".into()));
        let list = unpack(vec![
            ui("good", vec![html(), png]),
            ui("broken", vec![html(), ("ui/b.png", UiData::Base64("***".into()))]),
            ui("no.dots", vec![html()]),
            ui("empty", vec![]),
            ui("good", vec![html()]),
            ui("last", vec![html()]),
        ]);
        assert_eq!(list.iter().map(|p| p.resource.as_str()).collect::<Vec<_>>(), ["good", "last"]);
        assert_eq!(list[0].files["ui/a.png"], b"\x89PNG");
        assert_eq!(list[0].files["ui/index.html"], "<b>هلا</b>".as_bytes());
    }

    #[test]
    fn the_largest_bundle_a_server_sends_is_accepted() {
        let message = |bytes: usize| {
            let page = ui("menu", vec![("ui/index.html", UiData::Text("x".repeat(bytes)))]);
            encode(&ServerMsg::ClientResources { scripts: vec![], ui: vec![page] }).unwrap()
        };
        let bytes = MAX_CLIENT_BUNDLE_BYTES - message(0).len();
        let mut reader = crate::FrameReader::new();
        reader.buf = message(bytes);
        assert_eq!(reader.buf.len(), MAX_CLIENT_BUNDLE_BYTES);
        let Ok(Some(ServerMsg::ClientResources { ui, .. })) = reader.next_msg() else { panic!("not read") };
        assert_eq!(unpack(ui)[0].files["ui/index.html"].len(), bytes);
    }

    #[test]
    fn a_page_opened_while_the_browser_starts_gets_the_keyboard_later() {
        let (mut pages, stage) = loaded(Status::Starting, &["menu"]);
        assert!(!pages.ready("menu"));
        assert!(pages.send("menu", "{}".into()) && pages.show("menu", true) && pages.set_focus("menu", true, true));
        pages.frame(0, || true);
        assert_eq!(told(&stage), ["send menu {}", "show menu true"]);
        assert!(pages.given.is_none(), "the player would have no way out");

        stage.lock().unwrap().status = Status::Ready;
        pages.frame(16, || false);
        assert_eq!(told(&stage), ["focus menu true true"]);
        assert!(pages.ready("menu") && pages.given.is_some());
        pages.set_focus("menu", true, true);
        pages.frame(32, || false);
        assert!(told(&stage).is_empty(), "asked every frame, told once");
    }

    #[test]
    fn messages_do_not_pile_up_for_a_browser_that_never_starts() {
        let (mut pages, stage) = loaded(Status::Starting, &["hud"]);
        let sent = (0..100).filter(|_| pages.send("hud", "x".repeat(256 * 1024))).count();
        assert_eq!(sent, MAX_WAITING_BYTES / (256 * 1024));
        stage.lock().unwrap().status = Status::Ready;
        assert!(pages.send("hud", "x".into()));
    }

    #[test]
    fn the_keyboard_goes_back_to_the_page_below() {
        let (mut pages, stage) = loaded(Status::Ready, &["shop", "chat"]);
        pages.set_focus("shop", true, true);
        pages.set_focus("chat", true, false);
        pages.set_focus("other", true, true);
        assert_eq!(told(&stage), ["focus shop true true", "focus chat true false"]);
        pages.set_focus("chat", false, false);
        assert_eq!(told(&stage), ["focus shop true true"]);
        pages.show("shop", false);
        assert_eq!(told(&stage), ["show shop false"]);
        assert!(pages.given.is_none());
    }

    #[test]
    fn escape_always_ends_a_page() {
        let (mut pages, stage) = loaded(Status::Ready, &["menu"]);
        pages.set_focus("menu", true, true);
        pages.frame(0, || false);
        pages.frame(1000, || true);
        pages.frame(1000 + ESCAPE_GRACE_MS, || false);
        assert!(pages.given.is_some() && pages.next().is_none(), "the page may close by itself");
        pages.frame(1001 + ESCAPE_GRACE_MS, || false);
        assert_eq!(told(&stage), ["focus menu true true", "show menu false"]);
        assert_eq!(pages.next(), Some(Ask::Closed { resource: "menu".into() }));
        assert!(pages.given.is_none() && pages.next().is_none());

        pages.set_focus("menu", true, true);
        pages.frame(4000, || false);
        pages.frame(5000, || true);
        pages.set_focus("menu", false, false);
        pages.set_focus("menu", true, true);
        pages.frame(5000 + 2 * ESCAPE_GRACE_MS, || false);
        assert!(pages.given.is_some(), "closed and opened again: that Esc is spent");
    }

    #[test]
    fn the_escape_that_opened_a_page_does_not_close_it() {
        let (mut pages, _stage) = loaded(Status::Ready, &["pause"]);
        pages.set_focus("pause", true, true);
        for at in 0..200 {
            pages.frame(at * 16, || at < 10);
        }
        assert!(pages.given.is_some() && pages.next().is_none());
        pages.frame(4000, || true);
        pages.frame(4001 + ESCAPE_GRACE_MS, || true);
        assert_eq!(pages.next(), Some(Ask::Closed { resource: "pause".into() }));
    }

    #[test]
    fn a_page_the_host_closed_gives_the_keyboard_back() {
        let (mut pages, stage) = loaded(Status::Ready, &["menu"]);
        pages.set_focus("menu", true, true);
        stage.lock().unwrap().events.push_back(Event::Closed { resource: "menu".into() });
        assert_eq!(pages.next(), Some(Ask::Closed { resource: "menu".into() }));
        assert!(pages.given.is_none() && pages.focus.is_empty());
    }

    #[test]
    fn a_page_that_keeps_crashing_gives_way_to_the_lua_menu() {
        let (mut pages, stage) = loaded(Status::Ready, &["menu", "hud"]);
        pages.set_focus("menu", true, true);
        stage.lock().unwrap().events.push_back(Event::Lost { resource: "menu".into() });
        assert_eq!(pages.next(), Some(Ask::Closed { resource: "menu".into() }));
        assert!(pages.given.is_none() && !pages.ready("menu") && !pages.set_focus("menu", true, true));
        assert!(pages.ready("hud"));
    }

    #[test]
    fn a_dead_browser_frees_the_keyboard_and_the_next_server_tries_again() {
        let (mut pages, stage) = loaded(Status::Ready, &["menu"]);
        pages.set_focus("menu", true, true);
        stage.lock().unwrap().status = Status::Failed("gone".into());
        pages.frame(0, || false);
        assert!(pages.given.is_none() && !pages.ready("menu") && !pages.show("menu", true));
        assert_eq!(pages.next(), Some(Ask::Closed { resource: "menu".into() }));

        let again = super::fake::stage(Status::Ready);
        pages.load(vec![page("menu")], || Box::new(Fake(again.clone())));
        assert!(pages.ready("menu"));
        assert_eq!(told(&again), ["pages menu"]);
    }

    #[test]
    fn a_reload_forgets_the_old_pages() {
        let (mut pages, stage) = loaded(Status::Ready, &["menu", "hud"]);
        pages.set_focus("menu", true, true);
        let old = Event::Callback { id: 1, resource: "menu".into(), name: "buy".into(), body: "{}".into() };
        stage.lock().unwrap().events.push_back(old);
        pages.load(vec![page("hud")], no_host);
        assert_eq!(told(&stage).last().unwrap(), "pages hud");
        assert!(pages.given.is_none() && pages.focus.is_empty() && pages.next().is_none());
        assert!(!pages.ready("menu") && pages.ready("hud"));
        pages.load(Vec::new(), no_host);
        assert_eq!(told(&stage), ["pages "]);
        assert!(!pages.ready("hud"));
    }

    #[test]
    fn a_key_held_when_a_page_closes_is_nobodys_until_it_is_let_go() {
        let held = HeldKeys([const { AtomicU8::new(0) }; 256]);
        let esc = VK_ESCAPE.0 as usize;
        held.hold(|vk| vk as usize == esc);
        assert!(held.has(esc) && !held.has(0x42));
        let blocked = |down: bool| {
            let seen = std::cell::Cell::new(0);
            held.frame(|_| down, |vk| seen.set(vk));
            seen.get() as usize
        };
        for _ in 0..100 {
            assert_eq!(blocked(true), esc);
        }
        for _ in 0..LET_GO_FRAMES {
            assert!(held.has(esc));
            blocked(false);
        }
        assert!(!held.has(esc) && blocked(false) == 0);
        assert!(!held.has(4000));
    }
}
