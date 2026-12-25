//! The connection as the player sees it: the phase the launcher is told, when the next try is due, the page the game
//! shows while no server sends one, and the change to another saved server.

use mlua::{Lua, Table};
use rfo_shared::{ClientScript, RfoConfig, ServerEntry, ServerMsg};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use uuid::Uuid;

const RETRY_STEP_MS: u64 = 5_000;
const RETRY_MAX_MS: u64 = 30_000;
/// A session that breaks sooner does not start the waiting times over.
const STEADY_MS: u64 = 20_000;
/// The launcher's loading screen is up during the first tries.
const FIRST_QUIET_MS: u64 = 10_000;
/// The reason on the page: characters in a line, and lines.
const LINE_CHARS: usize = 80;
const MAX_LINES: usize = 4;

/// How a try to connect, or the session it became, ended.
#[derive(Debug, PartialEq)]
pub enum End {
    /// Nobody there, or no proper answer.
    NoAnswer,
    /// The server's own words, at the door or to a player who was in.
    Refused(String),
    /// The server closed the connection.
    Closed,
    /// Nothing gets through any more.
    Silent,
}

impl From<&io::Error> for End {
    fn from(e: &io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => End::Silent,
            _ => End::Closed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Notice {
    title: &'static str,
    text: String,
    /// Worth another try without the player asking for it.
    again: bool,
}

const LOST: &str = "انقطع الاتصال بالسيرفر";
const KICKED: &str = "انطردت من السيرفر";

/// The server's words are matched as its main.rs, db.rs, admin.rs and web.rs send them; others are shown as they are.
fn refusal(reason: &str, in_session: bool) -> Notice {
    let says = |title, text: &str, again| Notice { title, text: text.into(), again };
    let reason = reason.trim();
    if let Some(why) = reason.strip_prefix("Banned:") {
        let text = match why.trim() {
            "" | "Banned by admin" => "الإدارة حظرتك من هذا السيرفر.",
            why => why,
        };
        return says("أنت محظور من السيرفر", text, false);
    }
    if reason.starts_with("protocol mismatch") {
        return says("نسختك غير نسخة السيرفر", "اطلع إلى اللانشر وحدّثه، وبعدها ادخل مرة ثانية.", false);
    }
    match reason {
        "server full" => says("السيرفر مليان", "ما فيه مكان لك الآن. جرّب بعد شوي.", false),
        "Reconnected from new session" => {
            says("دخلت من مكان ثاني", "اسمك دخل السيرفر من لعبة ثانية، فطلعت من هنا.", false)
        }
        "" | "Kicked by admin" => says(KICKED, "الإدارة طلعتك من السيرفر.", false),
        "Connection timed out" => says(LOST, "السيرفر ما وصله منك شي فترة طويلة.", true),
        "تعذر التحقق من قاعدة البيانات — حاول مجدداً بعد قليل" => {
            says("السيرفر مو جاهز", "قاعدة بيانات السيرفر ما ترد.", true)
        }
        _ if in_session => says(KICKED, reason, false),
        _ => says("السيرفر ما دخّلك", reason, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Trying,
    /// Until then; `None` waits for the player to ask.
    Waiting(Option<u64>),
    In { since: u64, bundle: bool, scripts: bool, playing: bool },
}

/// What the page shows.
#[derive(Debug, PartialEq)]
struct Card {
    title: &'static str,
    lines: Vec<String>,
    /// Number of the running or the next try.
    number: u32,
    trying: bool,
    /// Seconds to the next try; `None` while trying and while waiting for the player.
    left: Option<u64>,
}

struct Link {
    stage: Stage,
    first_try: Option<u64>,
    was_in: bool,
    /// Tries in a row that led to no lasting session.
    tries: u32,
    notice: Option<Notice>,
    asked: bool,
}

impl Link {
    const fn new() -> Self {
        Self { stage: Stage::Trying, first_try: None, was_in: false, tries: 0, notice: None, asked: false }
    }

    fn trying(&mut self, now: u64) {
        self.first_try.get_or_insert(now);
        self.stage = Stage::Trying;
        self.asked = false;
    }

    fn welcomed(&mut self, now: u64) {
        self.stage = Stage::In { since: now, bundle: false, scripts: false, playing: false };
        self.was_in = true;
    }

    /// The server sends its scripts, if it has any, before it announces the player.
    fn heard(&mut self, msg: &ServerMsg, me: Uuid) {
        let Stage::In { bundle, scripts, .. } = &mut self.stage else { return };
        match msg {
            ServerMsg::ClientResources { .. } => *bundle = true,
            ServerMsg::PlayerJoined { id, .. } if *id == me && !*bundle => *scripts = true,
            _ => {}
        }
    }

    fn scripts_run(&mut self) {
        if let Stage::In { scripts, .. } = &mut self.stage {
            *scripts = true;
        }
    }

    fn ended(&mut self, end: &End, now: u64) {
        let since = match self.stage {
            Stage::In { since, .. } => Some(since),
            _ => None,
        };
        let steady = since.is_some_and(|t| now.saturating_sub(t) >= STEADY_MS);
        self.tries = if steady { 0 } else { self.tries.saturating_add(1) };
        let says = |title, text: &str| Notice { title, text: text.into(), again: true };
        let notice = match end {
            End::Refused(reason) => refusal(reason, since.is_some()),
            End::Closed => says(LOST, "السيرفر قفل الاتصال. يمكن يعيد التشغيل."),
            End::Silent => says(LOST, "ما عاد يوصلنا شي من السيرفر. شيّك على النت عندك."),
            End::NoAnswer if self.was_in => says(LOST, "السيرفر ما يرد. يمكن يعيد التشغيل، أو النت عندك طافي."),
            End::NoAnswer => says("ما قدرنا ندخل السيرفر", "السيرفر ما يرد. يمكن مقفل، أو النت عندك طافي."),
        };
        self.stage = Stage::Waiting(notice.again.then(|| now + retry_in(self.tries)));
        self.notice = Some(notice);
    }

    fn ask(&mut self) {
        self.asked = matches!(self.stage, Stage::Waiting(_));
    }

    fn due(&self, now: u64) -> bool {
        match self.stage {
            Stage::Waiting(at) => self.asked || at.is_some_and(|t| now >= t),
            _ => true,
        }
    }

    /// `in_world`: the player's character is there. It may be gone for moments later on, which changes nothing.
    fn phase(&mut self, in_world: bool) -> &'static str {
        match &mut self.stage {
            Stage::In { scripts: false, .. } => "scripts",
            Stage::In { playing, .. } => {
                *playing |= in_world;
                if *playing { "playing" } else { "world" }
            }
            Stage::Waiting(None) => "kicked",
            _ if self.was_in => "lost",
            _ => "connecting",
        }
    }

    fn card(&self, now: u64) -> Option<Card> {
        let notice = self.notice.as_ref()?;
        if matches!(self.stage, Stage::In { .. }) || now.saturating_sub(self.first_try?) < FIRST_QUIET_MS {
            return None;
        }
        Some(Card {
            title: notice.title,
            lines: lines(&notice.text, LINE_CHARS, MAX_LINES),
            number: self.tries.saturating_add(1),
            trying: self.stage == Stage::Trying,
            left: match self.stage {
                Stage::Waiting(Some(t)) => Some(t.saturating_sub(now).div_ceil(1000)),
                _ => None,
            },
        })
    }
}

fn retry_in(tries: u32) -> u64 {
    (RETRY_STEP_MS * u64::from(tries.max(1))).min(RETRY_MAX_MS)
}

/// Breaks a text at its spaces into lines of at most `chars` characters; what is over `most` lines is cut off.
fn lines(text: &str, chars: usize, most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        for part in word.chunks(chars) {
            match out.last_mut() {
                Some(line) if line.chars().count() + 1 + part.len() <= chars => {
                    line.push(' ');
                    line.extend(part);
                }
                _ => out.push(part.iter().collect()),
            }
        }
    }
    if out.len() > most {
        out.truncate(most);
        if let Some(line) = out.last_mut() {
            line.push('…');
        }
    }
    out
}

static LINK: Mutex<Link> = Mutex::new(Link::new());

fn link<R>(f: impl FnOnce(&mut Link) -> R) -> R {
    f(&mut LINK.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Milliseconds that a change of the computer's clock does not move.
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn trying() {
    link(|l| l.trying(now()));
}

pub fn welcomed() {
    link(|l| l.welcomed(now()));
}

pub fn heard(msg: &ServerMsg, me: Uuid) {
    link(|l| l.heard(msg, me));
}

/// The scripts of the running session have been loaded.
pub fn scripts_run() {
    link(|l| l.scripts_run());
}

pub fn ended(end: End) {
    let next = link(|l| {
        l.ended(&end, now());
        l.stage
    });
    crate::log_line(&match next {
        Stage::Waiting(None) => "not connected; the next try waits for the player".to_string(),
        _ => format!("not connected ({end:?}); trying again by itself"),
    });
}

/// Whether it is time for the next try.
pub fn due() -> bool {
    link(|l| l.due(now()))
}

pub fn phase(in_world: bool) -> &'static str {
    link(|l| l.phase(in_world))
}

/// Whether the page has something to say to the player.
pub fn has_card() -> bool {
    link(|l| l.card(now())).is_some()
}

/// The launcher's saved servers, and whether each is the one this game was started for.
static SERVERS: OnceLock<Vec<(ServerEntry, bool)>> = OnceLock::new();
/// The server the player picked; the game is closing for it.
static NEXT: Mutex<String> = Mutex::new(String::new());
static NEXT_TOLD: AtomicBool = AtomicBool::new(false);

fn same_addr(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn saved_servers(cfg: &RfoConfig) -> Vec<(ServerEntry, bool)> {
    cfg.servers.iter().map(|s| (s.clone(), same_addr(&s.addr, &cfg.server_addr))).collect()
}

pub fn know_servers(cfg: &RfoConfig) {
    let _ = SERVERS.set(saved_servers(cfg));
}

fn servers() -> &'static [(ServerEntry, bool)] {
    SERVERS.get().map_or(&[], Vec::as_slice)
}

/// Another saved server with this address. Scripts come from a server, so nothing else is taken from them.
fn other_server<'a>(list: &'a [(ServerEntry, bool)], addr: &str) -> Option<&'a str> {
    list.iter().find(|(s, current)| !current && same_addr(&s.addr, addr)).map(|(s, _)| s.addr.as_str())
}

/// The address for the launcher, empty for none.
pub fn next() -> String {
    NEXT.lock().map(|n| n.clone()).unwrap_or_default()
}

/// The launcher has read `next`.
pub fn next_told() {
    NEXT_TOLD.store(true, Ordering::Release);
}

fn switch_server(addr: &str) -> bool {
    let Some(addr) = other_server(servers(), addr) else { return false };
    let Ok(mut next) = NEXT.lock() else { return false };
    if !next.is_empty() {
        return false;
    }
    *next = addr.to_string();
    crate::screen::leave_for_next(|| NEXT_TOLD.load(Ordering::Acquire));
    true
}

/// The bridge's own scripts, for as long as there are none from a server.
pub fn page() -> [ClientScript; 2] {
    let script = |resource: &str, name: &str, code: &str| ClientScript {
        resource: resource.into(),
        name: name.into(),
        code: code.into(),
    };
    [
        script("00_ui_kit", "kit.lua", include_str!("../../resources/00_ui_kit/client/kit.lua")),
        script("link", "link.lua", include_str!("link.lua")),
    ]
}

/// `rfo.servers`, `rfo.switch_server` and what link.lua works with.
pub fn register(lua: &Lua, rfo: &Table) -> mlua::Result<()> {
    rfo.set(
        "servers",
        lua.create_function(|lua, ()| {
            let list = lua.create_table()?;
            for (server, current) in servers() {
                let t = lua.create_table()?;
                t.set("name", server.name.as_str())?;
                t.set("addr", server.addr.as_str())?;
                t.set("current", *current)?;
                list.push(t)?;
            }
            Ok(list)
        })?,
    )?;
    rfo.set("switch_server", lua.create_function(|_, addr: String| Ok(switch_server(&addr)))?)?;

    let page = lua.create_table()?;
    page.set(
        "card",
        lua.create_function(|lua, ()| {
            let Some(card) = link(|l| l.card(now())) else { return Ok(None) };
            let t = lua.create_table()?;
            t.set("title", card.title)?;
            t.set("lines", card.lines)?;
            t.set("number", card.number)?;
            t.set("trying", card.trying)?;
            t.set("left", card.left)?;
            t.set("server", servers().iter().find(|(_, current)| *current).map(|(s, _)| s.name.as_str()))?;
            Ok(Some(t))
        })?,
    )?;
    page.set("retry", lua.create_function(|_, ()| Ok(link(|l| l.ask())))?)?;
    lua.globals().set("_rfo_link", page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::{encode, PROTOCOL_VERSION};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn joined(id: Uuid) -> ServerMsg {
        ServerMsg::PlayerJoined { id, name: "a".into() }
    }

    fn bundle() -> ServerMsg {
        ServerMsg::ClientResources { scripts: vec![], ui: vec![] }
    }

    #[test]
    fn the_phases_of_a_join_a_loss_and_a_kick() {
        let me = Uuid::from_u128(1);
        let mut l = Link::new();
        l.trying(0);
        assert_eq!(l.phase(false), "connecting");
        l.ended(&End::NoAnswer, 3_000);
        l.trying(8_000);
        assert_eq!(l.phase(true), "connecting", "a loaded world is not a server");
        l.welcomed(9_000);
        l.heard(&bundle(), me);
        l.heard(&joined(me), me);
        assert_eq!(l.phase(true), "scripts", "sent, but not running yet");
        l.scripts_run();
        assert_eq!((l.phase(false), l.phase(true), l.phase(false)), ("world", "playing", "playing"));
        l.ended(&End::Closed, 60_000);
        assert_eq!(l.phase(true), "lost");
        l.trying(65_000);
        assert_eq!(l.phase(true), "lost");
        l.welcomed(66_000);
        assert_eq!(l.phase(true), "scripts", "a new session starts over");
        l.ended(&End::Refused("Kicked by admin".into()), 90_000);
        assert_eq!(l.phase(true), "kicked");
        l.ask();
        l.trying(91_000);
        assert_eq!(l.phase(true), "lost");
    }

    #[test]
    fn a_server_without_scripts_does_not_hold_the_player_up() {
        let me = Uuid::from_u128(1);
        let mut l = Link::new();
        l.trying(0);
        l.welcomed(100);
        l.heard(&joined(Uuid::from_u128(2)), me);
        assert_eq!(l.phase(true), "scripts");
        l.heard(&joined(me), me);
        assert_eq!(l.phase(true), "playing");
    }

    #[test]
    fn tries_space_out_and_start_over_after_a_real_session() {
        let mut l = Link::new();
        let (mut now, mut waits) = (0, vec![]);
        for _ in 0..8 {
            l.trying(now);
            l.ended(&End::NoAnswer, now);
            let from = now;
            while !l.due(now) {
                now += 500;
            }
            waits.push((now - from) / 1000);
        }
        assert_eq!(waits, [5, 10, 15, 20, 25, 30, 30, 30]);
        // Let in and thrown out at once is no success.
        l.trying(now);
        l.welcomed(now);
        l.ended(&End::Closed, now + 1_000);
        assert!(!l.due(now + 30_000) && l.due(now + 31_000));
        l.trying(now);
        l.welcomed(now);
        l.ended(&End::Silent, now + STEADY_MS);
        assert!(l.due(now + STEADY_MS + 5_000));
        // The player does not have to wait.
        l.trying(now);
        l.ended(&End::NoAnswer, now);
        l.ask();
        assert!(l.due(now));
        l.trying(now);
        l.ended(&End::NoAnswer, now);
        assert!(!l.due(now), "one key press is one try");
    }

    #[test]
    fn only_reasons_that_pass_are_tried_again() {
        const DAY: u64 = 86_400_000;
        let ends = |reason: &str, in_session| {
            let mut l = Link::new();
            l.trying(0);
            if in_session {
                l.welcomed(0);
            }
            l.ended(&End::Refused(reason.into()), 60_000);
            l
        };
        for (reason, in_session, title, text) in [
            ("Banned: Banned by admin", true, "أنت محظور من السيرفر", "الإدارة حظرتك من هذا السيرفر."),
            ("Banned: سب وشتم", false, "أنت محظور من السيرفر", "سب وشتم"),
            ("Kicked by admin", true, KICKED, "الإدارة طلعتك من السيرفر."),
            ("لا تخرب على الناس", true, KICKED, "لا تخرب على الناس"),
            ("server full", false, "السيرفر مليان", "ما فيه مكان لك الآن. جرّب بعد شوي."),
            ("اسم اللاعب مستخدم حالياً في السيرفر", false, "السيرفر ما دخّلك", "اسم اللاعب مستخدم حالياً في السيرفر"),
        ] {
            let mut l = ends(reason, in_session);
            assert!(!l.due(DAY), "{reason}");
            let card = l.card(DAY).unwrap();
            assert_eq!((card.title, card.lines.join(" ").as_str()), (title, text), "{reason}");
            assert_eq!((card.left, card.trying, l.phase(true)), (None, false, "kicked"), "{reason}");
            l.ask();
            assert!(l.due(60_000), "{reason}: the player asked");
        }
        let version = format!("protocol mismatch server=9 client={PROTOCOL_VERSION}");
        for reason in [version.as_str(), "Reconnected from new session"] {
            assert!(!ends(reason, false).due(DAY), "{reason}");
        }
        for reason in ["Connection timed out", "تعذر التحقق من قاعدة البيانات — حاول مجدداً بعد قليل"] {
            let mut l = ends(reason, true);
            assert!(l.due(65_000) && l.phase(true) == "lost", "{reason}");
        }
    }

    /// A reworded refusal would be shown in English, or tried again for ever.
    #[test]
    fn the_server_still_uses_these_words() {
        let main = include_str!("../../server/src/main.rs");
        for words in ["protocol mismatch server=", "server full", "Connection timed out", "Reconnected from new session"] {
            assert!(main.contains(&format!("\"{words}")), "{words}");
        }
        assert!(main.contains("\"Banned: {reason}\""));
        assert!(include_str!("../../server/src/admin.rs").contains("\"Banned: {reason}\""));
        let web = include_str!("../../server/src/web.rs");
        assert!(web.contains("\"Kicked by admin\"") && web.contains("\"Banned by admin\""));
        assert!(include_str!("../../server/src/db.rs").contains("\"تعذر التحقق من قاعدة البيانات — حاول مجدداً بعد قليل\""));
    }

    #[test]
    fn the_page_stays_away_from_the_first_seconds_and_from_a_session() {
        let mut l = Link::new();
        l.trying(1_000);
        assert_eq!(l.card(60_000), None, "nothing has gone wrong yet");
        l.ended(&End::NoAnswer, 4_000);
        assert_eq!(l.card(5_000), None);
        let card = l.card(11_000).unwrap();
        assert_eq!((card.title, card.number, card.trying), ("ما قدرنا ندخل السيرفر", 2, false));
        l.trying(11_500);
        assert!(l.card(12_000).unwrap().trying);
        l.welcomed(12_000);
        assert_eq!(l.card(13_000), None);
        l.ended(&End::Silent, 60_000);
        let card = l.card(60_100).unwrap();
        assert_eq!((card.title, card.number, card.left), (LOST, 1, Some(5)));
        assert_eq!(l.card(64_900).unwrap().left, Some(1));
        assert_eq!(l.card(70_000).unwrap().left, Some(0));
    }

    #[test]
    fn long_reasons_are_broken_into_lines() {
        assert_eq!(lines("one two\nthree  four", 9, 3), ["one two", "three", "four"]);
        assert_eq!(lines("abcdefgh ij", 3, 5), ["abc", "def", "gh", "ij"]);
        assert_eq!(lines("a b c d", 1, 2), ["a", "b…"]);
        assert!(lines("  ", 5, 2).is_empty());
    }

    #[test]
    fn only_another_saved_server_can_be_picked() {
        let entry = |name: &str, addr: &str| ServerEntry { name: name.into(), addr: addr.into() };
        let cfg = RfoConfig {
            server_addr: "Play.Example.com:30120".into(),
            servers: vec![entry("One", "play.example.com:30120"), entry("Two", "two.example.com:30120")],
            ..Default::default()
        };
        // As the launcher writes it into the game's config.
        let cfg: RfoConfig = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        let list = saved_servers(&cfg);
        assert_eq!(list.iter().map(|(_, current)| *current).collect::<Vec<_>>(), [true, false]);
        assert_eq!(other_server(&list, "TWO.example.com:30120"), Some("two.example.com:30120"));
        for addr in ["play.example.com:30120", "elsewhere.example.com:30120", ""] {
            assert_eq!(other_server(&list, addr), None, "{addr}");
        }
        assert!(saved_servers(&RfoConfig::default()).is_empty());
    }

    /// A server that reads the greeting, sends these messages and closes.
    fn visit(answer: Vec<ServerMsg>) -> End {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let cfg = RfoConfig { server_addr: door.local_addr().unwrap().to_string(), ..Default::default() };
        let server = std::thread::spawn(move || {
            let (mut player, _) = door.accept().unwrap();
            let mut len = [0u8; 4];
            player.read_exact(&mut len).unwrap();
            player.read_exact(&mut vec![0u8; u32::from_le_bytes(len) as usize]).unwrap();
            let bytes: Vec<u8> = answer.iter().flat_map(|m| encode(m).unwrap()).collect();
            player.write_all(&bytes).unwrap();
        });
        trying();
        let end = crate::connect_and_run(cfg);
        server.join().unwrap();
        end
    }

    #[test]
    fn a_session_ends_with_the_reason_the_server_gave() {
        let _turn = crate::one_test_at_a_time();
        // No game here: nothing may look for ViceHook.
        crate::VICEHOOK_REGISTERED.store(true, Ordering::Release);
        let status = || serde_json::to_value(crate::ipc_status()).unwrap();
        let welcome = || ServerMsg::Welcome {
            id: Uuid::from_u128(5),
            tick_hz: 60,
            max_players: 2,
            server_time_ms: 1,
            udp_port: 0,
            udp_token: String::new(),
            voice: false,
        };
        let no = |reason: &str| ServerMsg::Rejected { reason: reason.into() };

        let end = visit(vec![no("server full")]);
        assert_eq!(end, End::Refused("server full".into()));
        ended(end);
        assert_eq!((&status()["phase"], &status()["rejected"]), (&"kicked".into(), &"server full".into()));

        // The launcher goes on waiting: only `kicked` is final.
        ended(visit(vec![no("Connection timed out")]));
        assert_ne!(status()["phase"], "kicked");
        assert_eq!(status()["rejected"], "Connection timed out");

        // The reason and the end of the connection arrive together.
        let end = visit(vec![welcome(), bundle(), no("Kicked by admin")]);
        assert_eq!(end, End::Refused("Kicked by admin".into()));
        assert_eq!(status()["phase"], "scripts");
        ended(end);
        assert!(!due());

        let end = visit(vec![welcome(), joined(Uuid::from_u128(5))]);
        assert_eq!(end, End::Closed);
        ended(end);
        let status = status();
        assert_eq!((&status["phase"], &status["rejected"]), (&"lost".into(), &"".into()));
        assert_eq!((&status["next"], &status["connected"]), (&"".into(), &false.into()));

        assert_eq!(visit(vec![]), End::NoAnswer);
    }

    /// The page with the look it is built with. `card` is what the bridge says, `frame(keys...)` one frame.
    fn page_client() -> Lua {
        let lua = Lua::new();
        lua.load(
            r#"
            local noop = function() end
            clock, held, texts, ticks, calls, card = 1000, {}, {}, {}, {}, nil
            rfo = {
                side = "client",
                now_ms = function() return clock end,
                on_tick = function(f) ticks[#ticks + 1] = f end,
                on_net = function(event, f) if event == "rfo:notice" then notice = f end end,
                leave_game = function() calls[#calls + 1] = "leave" end,
            }
            _rfo_link = { card = function() return card end, retry = function() calls[#calls + 1] = "retry" end }
            ui = { draw_rect = noop, draw_text = function(s) texts[#texts + 1] = s end }
            input = {
                is_key_down = function(vk) return held[vk] == true end,
                block_key = function() error("the game keeps its keys") end,
                take_mouse = function() error("the game keeps its mouse") end,
                mouse = function() return nil, nil, 0, 0 end,
            }
            function frame(...)
                clock, held, texts = clock + 33, {}, {}
                for _, vk in ipairs({ ... }) do held[vk] = true end
                for _, f in ipairs(ticks) do f() end
            end
            function tap(vk) frame(vk) frame() end
            function shows(what)
                for _, s in ipairs(texts) do if s:find(what, 1, true) then return true end end
                return false
            end
            ENTER, DEL = 0x0D, 0x2E
            "#,
        )
        .exec()
        .unwrap();
        for script in page() {
            lua.load(&script.code).set_name(&script.name).exec().unwrap();
        }
        lua
    }

    #[test]
    fn the_page_tells_why_and_offers_both_ways() {
        let script = r#"
            tap(ENTER) tap(DEL)
            assert(#calls == 0 and #texts == 0, "no page without a card")
            card = { title = "LOST", lines = { "why one", "why two" }, number = 3, trying = false, left = 4, server = "Home" }
            frame(ENTER) frame(ENTER)
            assert(#calls == 0, "a key held since before the page")
            frame()
            assert(shows("LOST") and shows("why one") and shows("why two") and shows("Home"))
            assert(shows("نحاول بعد") and shows("4") and shows("3") and shows("Enter") and shows("Del"))
            tap(ENTER) assert(#calls == 1 and calls[1] == "retry")
            card.trying, card.left = true, nil
            frame() assert(shows("نحاول ندخل الآن"))
            card.trying = false
            frame() assert(shows("ما نحاول لحالنا"))
            -- leaving asks twice, and forgets the first time
            tap(DEL) assert(#calls == 1 and shows("متأكد"))
            clock = clock + 5000
            tap(DEL) assert(#calls == 1 and shows("متأكد"))
            tap(DEL) assert(#calls == 2 and calls[2] == "leave" and shows("جاري الخروج"))
            tap(DEL) tap(DEL) assert(#calls == 2, "once is enough")
            card = nil
            frame() assert(#texts == 0, "gone with the connection back")
            -- why the admin threw the player out comes after the server's scripts are gone
            notice("kicked") frame() assert(shows("kicked"))
        "#;
        page_client().load(script).exec().unwrap();
    }
}
