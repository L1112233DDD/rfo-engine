//! HTML pages of server resources, drawn over the game by WebView2.
//!
//! One transparent window, one root page, one full-screen iframe per resource, like FiveM's NUI.
//! The window lives on its own thread; the game thread only exchanges messages with it.

#[cfg(windows)]
mod host;
mod route;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

pub struct Page {
    pub resource: String,
    /// Path inside `files`, e.g. `html/index.html`.
    pub entry: String,
    pub files: HashMap<String, Vec<u8>>,
}

/// What a page asked for with `fetch('https://<resource>/<name>', { method: 'POST', body })`.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Callback { id: u64, resource: String, name: String, body: String },
    /// The host hid the page: Escape was pressed and it stayed open, or its process died.
    Closed { resource: String },
    /// The page crashed too often and is not loaded again.
    Lost { resource: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Ready,
    /// WebView2 is missing or died. Scripts fall back to the plain Lua menus.
    Failed(String),
}

pub(crate) enum Cmd {
    Pages(Vec<Page>),
    Send { resource: String, json: String },
    Show { resource: String, visible: bool },
    Focus { resource: String, keyboard: bool, cursor: bool },
    Reply { id: u64, status: u16, json: String },
}

pub struct Options {
    /// Browser profile; must be writable.
    pub data_dir: PathBuf,
    /// Class of the game window. The largest window of this process is used when it is empty or absent.
    pub game_class: &'static str,
    pub log: fn(&str),
    /// False only in the demo: the pages normally hide while another program is in front.
    pub only_in_front: bool,
    /// True while something else has the screen, such as a loading screen: no page is shown then.
    pub covered: fn() -> bool,
}

pub struct Nui {
    cmds: Mutex<Sender<Cmd>>,
    events: Mutex<Receiver<Event>>,
    status: Arc<Mutex<Status>>,
    #[cfg(windows)]
    waker: Arc<host::Waker>,
}

impl Nui {
    #[cfg(windows)]
    pub fn start(opts: Options) -> Self {
        let (cmds, cmd_rx) = std::sync::mpsc::channel();
        let (event_tx, events) = std::sync::mpsc::channel();
        let status = Arc::new(Mutex::new(Status::Starting));
        let waker = Arc::new(host::Waker::default());
        host::spawn(opts, cmd_rx, event_tx, status.clone(), waker.clone());
        Self { cmds: Mutex::new(cmds), events: Mutex::new(events), status, waker }
    }

    pub fn status(&self) -> Status {
        self.status.lock().map_or_else(|e| e.into_inner().clone(), |s| s.clone())
    }

    /// Replaces every page.
    pub fn set_pages(&self, pages: Vec<Page>) {
        self.push(Cmd::Pages(pages));
    }

    /// `json` must be a JSON value; the page gets it as `event.data` of a `message` event.
    pub fn send(&self, resource: &str, json: String) {
        self.push(Cmd::Send { resource: resource.into(), json });
    }

    pub fn show(&self, resource: &str, visible: bool) {
        self.push(Cmd::Show { resource: resource.into(), visible });
    }

    pub fn focus(&self, resource: &str, keyboard: bool, cursor: bool) {
        self.push(Cmd::Focus { resource: resource.into(), keyboard, cursor });
    }

    pub fn reply(&self, id: u64, status: u16, json: String) {
        self.push(Cmd::Reply { id, status, json });
    }

    pub fn next_event(&self) -> Option<Event> {
        self.events.lock().ok()?.try_recv().ok()
    }

    fn push(&self, cmd: Cmd) {
        if let Ok(tx) = self.cmds.lock() {
            let _ = tx.send(cmd);
        }
        #[cfg(windows)]
        self.waker.wake();
    }
}
