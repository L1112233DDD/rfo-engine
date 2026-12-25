//! Server addresses, the saved list, and asking a server about itself.

use anyhow::{Context, Result};
use rfo_shared::{ServerDetails, ServerEntry, DEFAULT_SERVER_PORT};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const LINK_SCHEME: &str = "rfo";
const HISTORY_LEN: usize = 20;
const MAX_ENTRIES: usize = 100;
const MAX_NAME: usize = 64;
/// How many the game offers.
const MAX_OFFERED: usize = 12;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
const ANSWER_TIMEOUT: Duration = Duration::from_millis(2500);
const MAX_ANSWER: u64 = 64 * 1024;
/// Signing in waits for the server's database.
const POST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_POST_ANSWER: u64 = 1024 * 1024;

/// Accepts `host`, `host:port`, `connect host:port`, `rfo://host:port` and `rfo://connect/host:port`.
/// Returns `host:port` in lower case, or `None` when it is no address.
pub fn parse_target(text: &str) -> Option<String> {
    let mut rest = text.trim().to_ascii_lowercase();
    if let Some(tail) = rest.strip_prefix("connect ") {
        rest = tail.trim().to_string();
    }
    if let Some(tail) = rest.strip_prefix("rfo://") {
        rest = tail.strip_prefix("connect/").unwrap_or(tail).to_string();
    }
    let rest = rest.trim_end_matches('/');
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok().filter(|p| *p != 0)?),
        None => (rest, DEFAULT_SERVER_PORT),
    };
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if host.len() > 253 || !host.split('.').all(label_ok) {
        return None;
    }
    // "1.2.3" would otherwise be taken for a host name.
    let numeric = host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if numeric && host.parse::<std::net::Ipv4Addr>().is_err() {
        return None;
    }
    Some(format!("{host}:{port}"))
}

pub fn invite_link(addr: &str) -> String {
    format!("{LINK_SCHEME}://connect/{addr}")
}

pub fn resolve(addr: &str) -> Result<SocketAddr> {
    let mut found: Vec<SocketAddr> = addr.to_socket_addrs().with_context(|| format!("resolve {addr}"))?.collect();
    // The server binds IPv4.
    found.sort_by_key(|a| a.is_ipv6());
    found.into_iter().next().with_context(|| format!("{addr} has no address"))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub addr: String,
    #[serde(default)]
    pub name: String,
    /// The player typed this name, so the server's own name does not replace it.
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub favorite: bool,
    /// Unix seconds; 0 when never joined.
    #[serde(default)]
    pub last_joined: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Book(pub Vec<Entry>);

fn clean(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()
}

impl Book {
    /// Drops what a hand-edited or damaged file may hold.
    pub fn sanitized(self) -> Self {
        let mut out = Self::default();
        for e in self.0 {
            if let Some(addr) = parse_target(&e.addr) {
                if out.get(&addr).is_none() && out.0.len() < MAX_ENTRIES {
                    out.0.push(Entry { addr, name: clean(&e.name), ..e });
                }
            }
        }
        out
    }

    pub fn get(&self, addr: &str) -> Option<&Entry> {
        self.0.iter().find(|e| e.addr == addr)
    }

    fn slot(&mut self, addr: &str) -> &mut Entry {
        let at = self.0.iter().position(|e| e.addr == addr).unwrap_or_else(|| {
            self.0.push(Entry {
                addr: addr.into(),
                name: String::new(),
                renamed: false,
                favorite: false,
                last_joined: 0,
            });
            self.0.len() - 1
        });
        &mut self.0[at]
    }

    pub fn save(&mut self, addr: &str, name: &str, favorite: bool) {
        let entry = self.slot(addr);
        let name = clean(name);
        entry.renamed = !name.is_empty();
        if entry.renamed {
            entry.name = name;
        }
        entry.favorite = favorite;
    }

    pub fn set_favorite(&mut self, addr: &str, on: bool) {
        self.slot(addr).favorite = on;
        self.0.retain(|e| e.favorite || e.last_joined > 0);
    }

    pub fn learn_name(&mut self, addr: &str, name: &str) -> bool {
        let name = clean(name);
        match self.0.iter_mut().find(|e| e.addr == addr) {
            Some(e) if !e.renamed && !name.is_empty() && e.name != name => {
                e.name = name;
                true
            }
            _ => false,
        }
    }

    pub fn joined(&mut self, addr: &str, now: u64) {
        self.slot(addr).last_joined = now.max(1);
        let mut times: Vec<u64> = self.0.iter().map(|e| e.last_joined).filter(|t| *t > 0).collect();
        times.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(oldest) = times.get(HISTORY_LEN - 1).copied() {
            for e in &mut self.0 {
                if e.last_joined < oldest {
                    e.last_joined = 0;
                }
            }
        }
        self.0.retain(|e| e.favorite || e.last_joined > 0);
    }

    pub fn clear_history(&mut self) {
        self.0.retain(|e| e.favorite);
        for e in &mut self.0 {
            e.last_joined = 0;
        }
    }

    pub fn remove(&mut self, addr: &str) {
        self.0.retain(|e| e.addr != addr);
    }

    /// What the player can switch to inside the game: favourites, then the newest joined. The
    /// server being joined is always one of them.
    pub fn offered(&self, joined: &str) -> Vec<ServerEntry> {
        let mut entries: Vec<&Entry> = self.0.iter().collect();
        entries.sort_by_key(|e| (!e.favorite, Reverse(if e.favorite { 0 } else { e.last_joined })));
        let shown = |addr: &str, name: &str| ServerEntry { name: if name.is_empty() { addr } else { name }.into(), addr: addr.into() };
        let mut list: Vec<ServerEntry> = entries.iter().take(MAX_OFFERED).map(|e| shown(&e.addr, &e.name)).collect();
        if !list.iter().any(|s| s.addr == joined) {
            list.truncate(MAX_OFFERED - 1);
            list.push(shown(joined, self.get(joined).map_or("", |e| &e.name)));
        }
        list
    }

    pub fn last(&self) -> Option<&Entry> {
        self.0.iter().filter(|e| e.last_joined > 0).max_by_key(|e| e.last_joined).or_else(|| self.0.first())
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Live {
    /// False until the first answer or failure.
    pub known: bool,
    pub online: bool,
    pub ping_ms: u32,
    /// Absent on servers older than the info answer.
    pub info: Option<ServerDetails>,
}

pub fn query(addr: &str) -> Live {
    let offline = Live { known: true, ..Live::default() };
    let Ok(target) = resolve(addr) else { return offline };
    let start = Instant::now();
    let Ok(stream) = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT) else { return offline };
    let ping_ms = (start.elapsed().as_micros() as u32).div_ceil(1000);
    Live { known: true, online: true, ping_ms, info: ask(stream, addr).ok() }
}

fn ask(stream: TcpStream, host: &str) -> Result<ServerDetails> {
    let request = format!("GET /info.json HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    parse_answer(&exchange(stream, request.as_bytes(), ANSWER_TIMEOUT, MAX_ANSWER)?)
}

/// The body of the answer to a `POST`.
pub fn post(addr: &str, path: &str, body: &[u8]) -> Result<Vec<u8>> {
    let stream = TcpStream::connect_timeout(&resolve(addr)?, CONNECT_TIMEOUT).context("connect")?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    let mut answer = exchange(stream, &request, POST_TIMEOUT, MAX_POST_ANSWER)?;
    let at = body_at(&answer)?;
    Ok(answer.split_off(at))
}

fn exchange(mut stream: TcpStream, request: &[u8], timeout: Duration, max: u64) -> Result<Vec<u8>> {
    stream.set_write_timeout(Some(timeout))?;
    // In one piece: a server that answers after the first piece would reset the rest.
    stream.write_all(request)?;
    let deadline = Instant::now() + timeout;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // A server that trickles bytes must not hold the refresh.
        let left = deadline.checked_duration_since(Instant::now()).context("answer timeout")?;
        stream.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..n]);
        anyhow::ensure!(answer.len() as u64 <= max, "answer too large");
    }
    Ok(answer)
}

fn body_at(answer: &[u8]) -> Result<usize> {
    let split = answer.windows(4).position(|w| w == b"\r\n\r\n").context("no answer")?;
    anyhow::ensure!(answer.starts_with(b"HTTP/1.1 200 "), "refused");
    Ok(split + 4)
}

fn parse_answer(answer: &[u8]) -> Result<ServerDetails> {
    let mut info: ServerDetails = serde_json::from_slice(&answer[body_at(answer)?..]).context("parse info")?;
    let cut = |s: &str, n: usize| -> String { s.trim().chars().filter(|c| !c.is_control()).take(n).collect() };
    info.name = cut(&info.name, MAX_NAME);
    info.description = cut(&info.description, 240);
    info.discord = cut(&info.discord, 120);
    info.version = cut(&info.version, 24);
    info.accounts = cut(&info.accounts, 64);
    info.tags = info.tags.iter().take(8).map(|t| cut(t, 24)).collect();
    info.title = cut(&info.title, 60);
    info.tips = info.tips.iter().map(|t| cut(t, 140)).filter(|t| !t.is_empty()).take(6).collect();
    info.colors = rfo_shared::screen_colors(info.colors.iter().map(String::as_str));
    info.players = info.players.iter().take(256).map(|p| cut(p, 32)).collect();
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn every_way_to_write_an_address() {
        for (text, want) in [
            ("203.0.113.7", "203.0.113.7:30120"),
            (" 203.0.113.7:4000 ", "203.0.113.7:4000"),
            ("connect 203.0.113.7:30120", "203.0.113.7:30120"),
            ("rfo://203.0.113.7", "203.0.113.7:30120"),
            ("RFO://connect/Play.Example.com:30120/", "play.example.com:30120"),
            ("localhost", "localhost:30120"),
        ] {
            assert_eq!(parse_target(text).as_deref(), Some(want), "{text}");
        }
        for bad in ["", "   ", "a b", "1.2.3", "1.2.3.400", "host:0", "host:70000", "host:", "http://x.com", "x/../y", "-a.com", "a..b", "سيرفر", "a:1:2", "x\" & calc"] {
            assert_eq!(parse_target(bad), None, "{bad}");
        }
        assert_eq!(parse_target(&invite_link("a.b:30120")).as_deref(), Some("a.b:30120"));
    }

    #[test]
    fn history_is_bounded_and_favorites_survive() {
        let mut book = Book::default();
        book.save("fav:1", "Mine", true);
        for i in 0..30u64 {
            book.joined(&format!("h{i}:1"), 100 + i);
        }
        assert_eq!(book.0.iter().filter(|e| e.last_joined > 0).count(), HISTORY_LEN);
        assert!(book.get("h9:1").is_none() && book.get("h10:1").is_some());
        assert_eq!(book.last().unwrap().addr, "h29:1");
        book.set_favorite("h29:1", true);
        book.clear_history();
        assert_eq!(book.0.len(), 2);
        assert_eq!(book.last().unwrap().addr, "fav:1");
        book.set_favorite("fav:1", false);
        assert!(book.get("fav:1").is_none());
    }

    #[test]
    fn a_typed_name_wins_over_the_server_name() {
        let mut book = Book::default();
        book.save("a:1", "", true);
        assert!(book.learn_name("a:1", "From server"));
        assert!(!book.learn_name("a:1", "From server"));
        book.save("a:1", "Typed", true);
        assert!(!book.learn_name("a:1", "From server"));
        assert_eq!(book.get("a:1").unwrap().name, "Typed");
    }

    #[test]
    fn the_game_is_offered_favorites_first_and_always_the_joined_one() {
        let mut book = Book::default();
        for i in 0..8u64 {
            book.joined(&format!("r{i}:1"), 100 + i);
        }
        book.save("fav1:1", "Mine", true);
        book.save("fav2:1", "", true);
        book.joined("fav2:1", 500);
        book.learn_name("r7:1", "From server");
        let addrs = |l: &[ServerEntry]| l.iter().map(|s| s.addr.clone()).collect::<Vec<_>>();
        let list = book.offered("r7:1");
        assert_eq!(addrs(&list), ["fav1:1", "fav2:1", "r7:1", "r6:1", "r5:1", "r4:1", "r3:1", "r2:1", "r1:1", "r0:1"]);
        assert_eq!([&list[0].name, &list[1].name, &list[2].name], ["Mine", "fav2:1", "From server"]);

        for i in 0..MAX_OFFERED {
            book.save(&format!("f{i}:1"), "", true);
        }
        let list = book.offered("r7:1");
        assert_eq!((list.len(), list[0].addr.as_str()), (MAX_OFFERED, "fav1:1"));
        assert_eq!(list.last().unwrap(), &ServerEntry { name: "From server".into(), addr: "r7:1".into() });
        let list = book.offered("new:1");
        assert_eq!((list.len(), list.last().unwrap().name.as_str()), (MAX_OFFERED, "new:1"));
        assert_eq!(Book::default().offered("new:1").len(), 1);
    }

    #[test]
    fn a_damaged_list_keeps_only_real_addresses() {
        let e = |addr: &str| Entry { addr: addr.into(), name: "x\u{7}y".into(), renamed: true, favorite: true, last_joined: 0 };
        let book = Book(vec![e("A.com:1"), e("a.com:1"), e("not an address")]).sanitized();
        assert_eq!(book.0.len(), 1);
        assert_eq!((book.0[0].addr.as_str(), book.0[0].name.as_str()), ("a.com:1", "xy"));
    }

    fn serve_once(answer: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf);
            let _ = s.write_all(answer);
        });
        addr
    }

    #[test]
    fn query_tells_new_old_and_dead_servers_apart() {
        let new = query(&serve_once(b"HTTP/1.1 200 OK\r\n\r\n{\"name\":\"Milan\",\"players\":[\"Ali\"],\"max_players\":32,\"protocol\":2}"));
        assert!(new.online);
        let info = new.info.unwrap();
        assert_eq!((info.name.as_str(), info.players.len(), info.max_players), ("Milan", 1, 32));

        // 0.2.6 and older close the connection without a word.
        let old = query(&serve_once(b""));
        assert!(old.online && old.info.is_none());

        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        assert!(!query(&free).online);
    }

    #[test]
    fn the_look_a_server_sends_is_cut_to_plain_text_and_colours() {
        let parse = |body: serde_json::Value| parse_answer(format!("HTTP/1.1 200 OK\r\n\r\n{body}").as_bytes()).unwrap();
        let info = parse(serde_json::json!({
            "title": format!(" a\nb\u{7}{}", "x".repeat(100)),
            "tips": ["", " \t ", "ن".repeat(500), "2", "3", "4", "5", "6", "7"],
            "colors": ["#0B2a3c", "red;background:url(//x)", "#ffe066", "#000000"],
        }));
        assert_eq!(info.title, format!("ab{}", "x".repeat(58)));
        assert_eq!((info.tips.len(), info.tips[0].chars().count(), info.tips[5].as_str()), (6, 140, "6"));
        assert_eq!(info.colors, ["#0B2a3c", "", "#ffe066"]);
        // 0.2.9 sends none of them.
        let old = parse(serde_json::json!({ "name": "Milan" }));
        assert!(old.title.is_empty() && old.tips.is_empty() && old.colors.is_empty());
    }

    #[test]
    fn a_post_returns_the_body_or_an_error() {
        assert_eq!(post(&serve_once(b"HTTP/1.1 200 OK\r\n\r\n{\"a\":1}"), "/launcher", b"{}").unwrap(), b"{\"a\":1}");
        assert!(post(&serve_once(b"HTTP/1.1 404 Not Found\r\n\r\n{}"), "/launcher", b"{}").is_err());
        assert!(post(&serve_once(b""), "/launcher", b"{}").is_err());
    }
}
