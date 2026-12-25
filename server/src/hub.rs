//! Launchers that are signed in, and the messages between players. Launchers ask every few seconds;
//! there is no lasting connection. The rules about names and tokens are the ones of joining the game.

use crate::admin::AdminState;
use crate::db::{AuthedPlayer, Database, Denied};
use crate::guard::{household, same_ip};
use crate::kv::fold;
use crate::limits::Limit;
use crate::RateBucket;
use rfo_shared::hub::{Answer, Ask, Message, Person, Refusal, SESSION_SECS, TEXT_MAX};
use rfo_shared::{now_ms, MAX_PLAYERS};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tracing::warn;
use uuid::Uuid;

const KEPT_MESSAGES: usize = 2000;
/// The newest messages one answer carries.
const ANSWER_MESSAGES: usize = 200;
const MAX_SESSIONS: usize = 512;
const SESSIONS_PER_NAME: usize = 4;
/// Everyone who fits in the game may sit behind one address.
const SESSIONS_PER_ADDRESS: usize = MAX_PLAYERS;
/// Different wrong tokens for one name from one address.
const MAX_FAILURES: usize = 8;
const FAILURE_WINDOW: Duration = Duration::from_secs(300);
/// Names nobody had before, from one address.
const NEW_NAMES: usize = MAX_PLAYERS;
const NEW_NAMES_WINDOW: Duration = Duration::from_secs(3600);
const REALM_KEY: &str = "launcher:realm";
/// The events a player's game gets for a private message and for one to everyone: `sender\ntext`.
const GAME_EVENT: &str = "launcher:message";
const GAME_EVENT_ALL: &str = "launcher:everyone";
/// The newest messages the phone in the game gets.
const PHONE_MESSAGES: usize = 40;
const PHONE_CHARS: usize = 160;

struct Session {
    name: String,
    ip: IpAddr,
    seen: Instant,
    say: RateBucket,
}

/// One name tried from one address.
type Guesser = (IpAddr, String);

struct State {
    sessions: HashMap<String, Session>,
    messages: VecDeque<Message>,
    last_id: u64,
    loaded: bool,
    guesses: Limit<Guesser>,
    new_names: Limit<IpAddr>,
    /// Without a database: who took which name since the server started.
    claims: HashMap<String, String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            sessions: HashMap::new(),
            messages: VecDeque::new(),
            last_id: 0,
            loaded: false,
            guesses: Limit::new(MAX_FAILURES, FAILURE_WINDOW),
            new_names: Limit::new(NEW_NAMES, NEW_NAMES_WINDOW),
            claims: HashMap::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<State>>);

impl From<Denied> for Refusal {
    fn from(denied: Denied) -> Self {
        match denied {
            Denied::Unavailable => Refusal::Unavailable,
            Denied::NoAccount => Refusal::NoAccount,
            Denied::NameTaken | Denied::AdminProtected => Refusal::WrongToken,
            Denied::TooMany => Refusal::TooMany,
        }
    }
}

fn refused(why: Refusal) -> Answer {
    Answer::Refused { why, detail: String::new() }
}

/// One line, without control characters. `None` when nothing is left or it is too long.
fn clean_text(text: &str) -> Option<String> {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = line.trim();
    (!line.is_empty() && line.chars().count() <= TEXT_MAX).then(|| line.to_string())
}

impl State {
    fn prune(&mut self) {
        self.sessions.retain(|_, s| s.seen.elapsed() < Duration::from_secs(SESSION_SECS));
    }

    fn session(&mut self, id: &str) -> Option<&mut Session> {
        let session = self.sessions.get_mut(id)?;
        session.seen = Instant::now();
        Some(session)
    }

    /// Ends the sessions among these that asked longest ago, until one more fits. A launcher that is still open
    /// signs in again by itself.
    fn make_room(&mut self, max: usize, among: impl Fn(&Session) -> bool) {
        let mut these: Vec<_> = self.sessions.iter().filter(|(_, s)| among(s)).map(|(id, s)| (s.seen, id.clone())).collect();
        these.sort();
        for (_, id) in these.iter().take((these.len() + 1).saturating_sub(max)) {
            self.sessions.remove(id);
        }
    }

    fn open(&mut self, name: &str, ip: IpAddr) -> String {
        self.make_room(SESSIONS_PER_NAME, |s| fold(&s.name) == fold(name));
        self.make_room(SESSIONS_PER_ADDRESS, |s| household(s.ip) == household(ip));
        self.make_room(MAX_SESSIONS, |_| true);
        let id = Uuid::new_v4().to_string();
        let say = RateBucket::new(5.0, 0.7, now_ms());
        self.sessions.insert(id.clone(), Session { name: name.into(), ip, seen: Instant::now(), say });
        id
    }

    /// Before a token is compared. `stored` is the name as it is kept: MariaDB also takes `é` for `e`, and every such
    /// spelling must count as the same name.
    fn begin(&mut self, stored: Option<&str>, name: &str, token: &str, create: bool, ip: IpAddr) -> Result<Guesser, Denied> {
        let (from, now) = (household(ip), Instant::now());
        if stored.is_none() {
            if !create {
                return Err(Denied::NoAccount);
            }
            if !self.new_names.allow(&from, &fold(name), now) {
                return Err(Denied::TooMany);
            }
        }
        let guesser = (from, fold(stored.unwrap_or(name)));
        self.guesses.allow(&guesser, token, now).then_some(guesser).ok_or(Denied::TooMany)
    }

    /// After it: only a wrong token goes on counting.
    fn settle(&mut self, guesser: &Guesser, token: &str, denied: Option<&Denied>) {
        if !denied.is_some_and(|d| d.is_wrong_token()) {
            self.guesses.forget(guesser, token);
        }
    }

    /// Without a database, for launchers: the first token that comes with a name keeps it. `playing` is the token of
    /// a player with that name who is in the game.
    fn claim(&mut self, name: &str, token: &str, create: bool, playing: Option<String>, ip: IpAddr) -> Result<(), Denied> {
        let owner = self.claims.get(&fold(name)).cloned().or(playing);
        let guesser = self.begin(owner.as_ref().map(|_| name), name, token, create, ip)?;
        let right = owner.is_none_or(|owner| crate::admin::constant_time_eq(owner.as_bytes(), token.as_bytes()));
        let result = if right { Ok(()) } else { Err(Denied::NameTaken) };
        if right {
            self.claims.insert(fold(name), token.into());
        }
        self.settle(&guesser, token, result.as_ref().err());
        result
    }

    /// Without a database, for games: a name no launcher took is open to everyone.
    fn check_claim(&mut self, name: &str, token: &str, ip: IpAddr) -> Result<(), Denied> {
        if self.claims.contains_key(&fold(name)) {
            self.claim(name, token, false, None, ip)
        } else {
            Ok(())
        }
    }

    fn people(&self, in_game: &[String]) -> Vec<Person> {
        let mut seen: HashMap<String, Person> = HashMap::new();
        for name in in_game {
            seen.insert(fold(name), Person { name: name.clone(), in_game: true });
        }
        for s in self.sessions.values() {
            seen.entry(fold(&s.name)).or_insert_with(|| Person { name: s.name.clone(), in_game: false });
        }
        let mut people: Vec<Person> = seen.into_values().collect();
        people.sort_by_key(|p| fold(&p.name));
        people
    }

    fn messages_for(&self, name: &str, after: u64) -> Vec<Message> {
        let me = fold(name);
        let mine = |m: &&Message| match &m.to {
            None => true,
            Some(to) => fold(to) == me || fold(&m.from) == me,
        };
        let mut out: Vec<Message> =
            self.messages.iter().rev().take_while(|m| m.id > after).filter(mine).take(ANSWER_MESSAGES).cloned().collect();
        out.reverse();
        out
    }

    fn push(&mut self, from: String, to: Option<String>, text: String) -> Message {
        self.last_id += 1;
        let message = Message { id: self.last_id, from, to, text, at: now_ms() / 1000 };
        self.messages.push_back(message.clone());
        while self.messages.len() > KEPT_MESSAGES {
            self.messages.pop_front();
        }
        message
    }

    async fn load(&mut self, db: &Database) -> bool {
        if !self.loaded {
            match db.recent_messages(KEPT_MESSAGES as u32).await {
                Ok(rows) => {
                    self.last_id = rows.last().map_or(0, |m| m.id);
                    self.messages = rows.into();
                    self.loaded = true;
                }
                Err(e) => warn!("launcher messages not loaded: {e}"),
            }
        }
        self.loaded
    }
}

/// Shown in the server's details. Empty until the saved values are there. Without a database it is new after every
/// start, unless `RFO_REALM` gives one.
pub fn realm(admin: &AdminState) -> String {
    if admin.db.is_configured() && !admin.db.kv_loaded() {
        return String::new();
    }
    let Ok(mut kv) = admin.kv_store.lock() else { return String::new() };
    if let Some(realm) = kv.get(REALM_KEY) {
        return realm.clone();
    }
    let given = crate::info::text("RFO_REALM", 64);
    let realm = if given.is_empty() { Uuid::new_v4().simple().to_string() } else { given };
    kv.set(REALM_KEY, realm.clone());
    realm
}

impl Hub {
    /// As while the database does not answer: whoever wants the messages waits until this is dropped.
    #[cfg(test)]
    pub async fn busy(&self) -> impl Send {
        self.0.clone().lock_owned().await
    }

    pub async fn answer(&self, body: &[u8], ip: IpAddr, admin: &AdminState) -> Answer {
        let Ok(ask) = serde_json::from_slice::<Ask>(body) else { return refused(Refusal::Invalid) };
        if realm(admin).is_empty() {
            return refused(Refusal::Unavailable);
        }
        {
            let mut state = self.0.lock().await;
            state.prune();
            if !state.load(&admin.db).await {
                return refused(Refusal::Unavailable);
            }
        }
        match ask {
            Ask::SignIn { name, token, create } => self.sign_in(name, token, create, ip, admin).await,
            Ask::News { session, after } => {
                let in_game: Vec<String> = admin.online.lock().await.values().map(|p| p.name.clone()).collect();
                let mut state = self.0.lock().await;
                let Some(name) = state.session(&session).map(|s| s.name.clone()) else { return refused(Refusal::SignedOut) };
                Answer::News { people: state.people(&in_game), messages: state.messages_for(&name, after) }
            }
            Ask::Send { session, to, text } => self.send(session, to, text, admin).await,
            Ask::NewToken { session, old, new } => self.new_token(session, old, new, admin).await,
            Ask::SignOut { session } => {
                self.0.lock().await.sessions.remove(&session);
                Answer::Done
            }
        }
    }

    async fn sign_in(&self, name: String, token: String, create: bool, ip: IpAddr, admin: &AdminState) -> Answer {
        let name = name.trim().to_string();
        if name.is_empty() || crate::sanitize_name(&name) != name || token.trim().is_empty() {
            return refused(Refusal::Invalid);
        }
        match admin.db.is_banned(&name, &ip.to_string()).await {
            Ok(None) => {}
            Ok(Some(reason)) => return Answer::Refused { why: Refusal::Banned, detail: reason },
            Err(_) => return refused(Refusal::Unavailable),
        }
        if !admin.db.is_configured() {
            let playing = admin.online.lock().await.values().find(|p| fold(&p.name) == fold(&name)).map(|p| p.token.clone());
            if let Err(denied) = self.0.lock().await.claim(&name, &token, create, playing, ip) {
                return refused(denied.into());
            }
        }
        match self.authenticate(&name, &token, create, ip, &admin.db).await {
            Ok(player) => {
                let session = self.0.lock().await.open(&player.name, ip);
                Answer::Welcome { session, name: player.name, role: player.role }
            }
            Err(denied) => refused(denied.into()),
        }
    }

    /// The game and the launcher both prove a name here, so what is guessed through one counts for the other.
    pub async fn authenticate(&self, name: &str, token: &str, create: bool, ip: IpAddr, db: &Database) -> Result<AuthedPlayer, Denied> {
        let ip_text = ip.to_string();
        if !db.is_configured() {
            let player = db.authenticate(name, token, &ip_text).await?;
            // The server's owner gets in whoever took the name.
            if player.role != "admin" {
                self.0.lock().await.check_claim(name, token, ip)?;
            }
            return Ok(player);
        }
        let stored = db.stored_name(name).await.map_err(|_| Denied::Unavailable)?;
        let guesser = self.0.lock().await.begin(stored.as_deref(), name, token, create, ip)?;
        let result = db.authenticate(name, token, &ip_text).await;
        self.0.lock().await.settle(&guesser, token, result.as_ref().err());
        result
    }

    /// For a ban: the launcher's next question is answered with `SignedOut`, and signing in again with the ban.
    pub async fn end_sessions(&self, name: &str, ip: &str) {
        let ip = ip.parse::<IpAddr>().ok();
        let banned = |s: &Session| fold(&s.name) == fold(name) || ip.is_some_and(|ip| same_ip(ip, s.ip));
        self.0.lock().await.sessions.retain(|_, s| !banned(s));
    }

    async fn send(&self, session: String, to: Option<String>, text: String, admin: &AdminState) -> Answer {
        let Some(text) = clean_text(&text) else { return refused(Refusal::Invalid) };
        let from = {
            let mut state = self.0.lock().await;
            let Some(s) = state.session(&session) else { return refused(Refusal::SignedOut) };
            if !s.say.allow(now_ms()) {
                return refused(Refusal::TooMany);
            }
            s.name.clone()
        };
        self.deliver(from, to, text, admin).await
    }

    /// A message written on the phone in the game: `name\ntext`, without a name to everyone. The answer is an event
    /// for that player: why it was refused, or nothing.
    pub async fn send_from_game(&self, from: &str, payload: &str, admin: &AdminState) -> Option<&'static str> {
        let (to, text) = payload.split_once('\n')?;
        let to = (!to.is_empty()).then(|| to.to_string());
        if !self.0.lock().await.load(&admin.db).await {
            return Some("unavailable");
        }
        let Some(text) = clean_text(text) else { return Some("invalid") };
        match self.deliver(from.into(), to, text, admin).await {
            Answer::Refused { why: Refusal::NobodyThere, .. } => Some("nobody_there"),
            Answer::Refused { .. } => Some("unavailable"),
            _ => None,
        }
    }

    /// For the phone in the game: a line with the player's own name, then oldest first `id TAB from TAB to TAB unix seconds TAB text` a line.
    pub async fn news_for_game(&self, name: &str, admin: &AdminState) -> Option<String> {
        let mut state = self.0.lock().await;
        if !state.load(&admin.db).await {
            return None;
        }
        let messages = state.messages_for(name, 0);
        let newest = &messages[messages.len().saturating_sub(PHONE_MESSAGES)..];
        let line = |m: &Message| {
            let mut text: String = m.text.chars().take(PHONE_CHARS).collect();
            if text.len() < m.text.len() {
                text.push('…');
            }
            format!("{}\t{}\t{}\t{}\t{text}", m.id, m.from, m.to.as_deref().unwrap_or(""), m.at)
        };
        Some(std::iter::once(name.to_string()).chain(newest.iter().map(line)).collect::<Vec<_>>().join("\n"))
    }

    async fn deliver(&self, from: String, to: Option<String>, text: String, admin: &AdminState) -> Answer {
        let (online, others) = {
            let online = admin.online.lock().await;
            let others: Vec<Uuid> = online.values().filter(|p| fold(&p.name) != fold(&from)).map(|p| p.id).collect();
            let friend = |to: &String| online.values().find(|p| fold(&p.name) == fold(to)).map(|p| (p.id, p.name.clone()));
            (to.as_ref().and_then(friend), others)
        };
        let to = match to {
            None => None,
            Some(to) => {
                let stored = match (&online, admin.db.is_configured()) {
                    (Some((_, name)), _) => Some(name.clone()),
                    (None, true) => match admin.db.stored_name(&to).await {
                        Ok(stored) => stored,
                        Err(_) => return refused(Refusal::Unavailable),
                    },
                    (None, false) => {
                        let state = self.0.lock().await;
                        state.sessions.values().find(|s| fold(&s.name) == fold(&to)).map(|s| s.name.clone())
                    }
                };
                match stored {
                    Some(name) if fold(&name) != fold(&from) => Some(name),
                    _ => return refused(Refusal::NobodyThere),
                }
            }
        };
        let message = self.0.lock().await.push(from, to, text);
        let said = format!("{}\n{}", message.from, message.text);
        match (&message.to, online) {
            (None, _) => others.into_iter().for_each(|id| admin.send_event(id, GAME_EVENT_ALL, said.clone())),
            (Some(_), Some((id, _))) => admin.send_event(id, GAME_EVENT, said),
            (Some(_), None) => {}
        }
        if let Err(e) = admin.db.save_message(&message).await {
            warn!("launcher message {} not saved: {e}", message.id);
        }
        Answer::Done
    }

    async fn new_token(&self, session: String, old: String, new: String, admin: &AdminState) -> Answer {
        if !(32..=64).contains(&new.len()) || !new.bytes().all(|b| b.is_ascii_hexdigit()) {
            return refused(Refusal::Invalid);
        }
        let Some(name) = self.0.lock().await.session(&session).map(|s| s.name.clone()) else {
            return refused(Refusal::SignedOut);
        };
        let changed = if admin.db.is_configured() {
            match admin.db.change_token(&name, &old, &new).await {
                Ok(changed) => changed,
                Err(_) => return refused(Refusal::Unavailable),
            }
        } else {
            let mut state = self.0.lock().await;
            match state.claims.get_mut(&fold(&name)) {
                Some(owner) if *owner == old => {
                    *owner = new;
                    true
                }
                _ => false,
            }
        };
        if !changed {
            return refused(Refusal::WrongToken);
        }
        self.0.lock().await.sessions.retain(|id, s| *id == session || fold(&s.name) != fold(&name));
        Answer::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::ServerMsg;

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 7));

    const ELSEWHERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 8));

    async fn ask(hub: &Hub, admin: &AdminState, ask: Ask) -> Answer {
        ask_from(IP, hub, admin, ask).await
    }

    async fn ask_from(ip: IpAddr, hub: &Hub, admin: &AdminState, ask: Ask) -> Answer {
        hub.answer(&serde_json::to_vec(&ask).unwrap(), ip, admin).await
    }

    async fn sign_in(hub: &Hub, admin: &AdminState, name: &str, token: &str, create: bool) -> Result<String, Refusal> {
        sign_in_from(IP, hub, admin, name, token, create).await
    }

    async fn sign_in_from(ip: IpAddr, hub: &Hub, admin: &AdminState, name: &str, token: &str, create: bool) -> Result<String, Refusal> {
        match ask_from(ip, hub, admin, Ask::SignIn { name: name.into(), token: token.into(), create }).await {
            Answer::Welcome { session, .. } => Ok(session),
            Answer::Refused { why, .. } => Err(why),
            other => panic!("{other:?}"),
        }
    }

    async fn in_game(admin: &AdminState, name: &str, token: &str) -> Uuid {
        let id = Uuid::new_v4();
        let state = rfo_shared::PlayerState {
            id,
            name: name.into(),
            pos: Default::default(),
            heading: 0.0,
            health: 100.0,
            in_vehicle: false,
            aiming: false,
            last_tick: 0,
            last_input_seq: 0,
            ext: Default::default(),
        };
        let player =
            crate::AdminPlayer { id, name: name.into(), ip: String::new(), role: "player".into(), token: token.into(), state };
        admin.online.lock().await.insert(id, player);
        id
    }

    async fn news(hub: &Hub, admin: &AdminState, session: &str, after: u64) -> (Vec<String>, Vec<(u64, String)>) {
        match ask(hub, admin, Ask::News { session: session.into(), after }).await {
            Answer::News { people, messages } => (
                people.into_iter().map(|p| if p.in_game { format!("{}*", p.name) } else { p.name }).collect(),
                messages.into_iter().map(|m| (m.id, m.text)).collect(),
            ),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_name_belongs_to_the_token_that_took_it() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        assert_eq!(sign_in(&hub, &admin, "Ali", "a", false).await, Err(Refusal::NoAccount));
        let first = sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        assert_eq!(sign_in(&hub, &admin, "ali", "b", true).await, Err(Refusal::WrongToken));
        assert!(sign_in(&hub, &admin, "ALI", "a", false).await.is_ok());
        assert_eq!(sign_in(&hub, &admin, " ", "a", true).await, Err(Refusal::Invalid));

        let new = "0123456789abcdef0123456789abcdef";
        let change = |old: &str| Ask::NewToken { session: first.clone(), old: old.into(), new: new.into() };
        assert_eq!(ask(&hub, &admin, change("b")).await, refused(Refusal::WrongToken));
        assert_eq!(ask(&hub, &admin, change("a")).await, Answer::Done);
        assert_eq!(sign_in(&hub, &admin, "Ali", "a", false).await, Err(Refusal::WrongToken));
        assert!(sign_in(&hub, &admin, "Ali", new, false).await.is_ok());
    }

    #[tokio::test]
    async fn a_game_needs_the_token_of_a_name_a_launcher_took() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let join = |name: &'static str, token: String, ip: IpAddr| {
            let (hub, db) = (hub.clone(), admin.db.clone());
            async move { hub.authenticate(name, &token, true, ip, &db).await.map(|p| p.role) }
        };
        assert_eq!(join("Sam", "b".into(), ELSEWHERE).await, Ok("player".into()), "nobody took the name yet");
        sign_in(&hub, &admin, "Sam", "a", true).await.unwrap();
        assert_eq!(join("Sam", "b".into(), ELSEWHERE).await, Err(Denied::NameTaken));
        assert_eq!(join("SAM", String::new(), ELSEWHERE).await, Err(Denied::NameTaken));
        assert_eq!(join("Sam", "a".into(), ELSEWHERE).await, Ok("player".into()));
        assert_eq!(join("Ali", "b".into(), ELSEWHERE).await, Ok("player".into()));
        for i in 0..MAX_FAILURES {
            let _ = join("Sam", format!("x{i}"), ELSEWHERE).await;
        }
        assert_eq!(join("Sam", "a".into(), ELSEWHERE).await, Err(Denied::TooMany));
        assert_eq!(sign_in_from(ELSEWHERE, &hub, &admin, "Sam", "a", false).await, Err(Refusal::TooMany));
        assert_eq!(join("Sam", "a".into(), IP).await, Ok("player".into()), "others are not locked out");

        let owned = Database::owned_by("Sam:owner");
        let owner = hub.authenticate("Sam", "owner", true, IP, &owned).await.map(|p| p.role);
        assert_eq!(owner, Ok("admin".into()), "nobody keeps the owner out of his own server");
    }

    #[tokio::test]
    async fn a_launcher_cannot_take_the_name_of_a_player_in_the_game() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let id = in_game(&admin, "Ali", "a").await;
        assert_eq!(sign_in_from(ELSEWHERE, &hub, &admin, "ali", "b", true).await, Err(Refusal::WrongToken));
        let back = hub.authenticate("Ali", "a", true, IP, &admin.db).await.map(|p| p.role);
        assert_eq!(back, Ok("player".into()), "his line dropped and he joins again");
        for i in 0..MAX_FAILURES {
            let _ = sign_in_from(ELSEWHERE, &hub, &admin, "Ali", &format!("x{i}"), true).await;
        }
        assert_eq!(sign_in_from(ELSEWHERE, &hub, &admin, "Ali", "a", true).await, Err(Refusal::TooMany));
        assert!(sign_in(&hub, &admin, "Ali", "a", false).await.is_ok(), "his own launcher");
        admin.online.lock().await.remove(&id);
        assert_eq!(sign_in(&hub, &admin, "Ali", "b", true).await, Err(Refusal::WrongToken), "now the name is his");
        in_game(&admin, "Sam", "").await;
        assert_eq!(sign_in(&hub, &admin, "Sam", "s", true).await, Err(Refusal::WrongToken));
    }

    #[tokio::test]
    async fn guessing_is_stopped() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        for i in 0..MAX_FAILURES {
            assert_eq!(sign_in(&hub, &admin, "Ali", &format!("x{i}"), false).await, Err(Refusal::WrongToken));
        }
        assert_eq!(sign_in(&hub, &admin, "ALI", "a", false).await, Err(Refusal::TooMany));
        assert!(sign_in(&hub, &admin, "Sam", "s", true).await.is_ok(), "others behind the address are not locked out");
        assert!(sign_in_from(ELSEWHERE, &hub, &admin, "Ali", "a", false).await.is_ok());
    }

    #[tokio::test]
    async fn a_client_that_repeats_its_old_token_uses_up_no_tries() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        for _ in 0..MAX_FAILURES * 10 {
            assert_eq!(sign_in(&hub, &admin, "Ali", "stale", true).await, Err(Refusal::WrongToken));
        }
        assert!(sign_in(&hub, &admin, "Ali", "a", false).await.is_ok());
    }

    #[tokio::test]
    async fn guesses_in_the_game_count_for_the_launcher() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        {
            let mut state = hub.0.lock().await;
            let stored = Some("Ali");
            // No answer from the database is no guess.
            for i in 0..MAX_FAILURES * 2 {
                let token = format!("down{i}");
                let guesser = state.begin(stored, "Ali", &token, true, IP).unwrap();
                state.settle(&guesser, &token, Some(&Denied::Unavailable));
            }
            // Tried at the same moment, under spellings MariaDB takes for the same name.
            let begun: Vec<_> = ["Ali", "Àli", "Áli", "Âli", "Ãli", "Äli", "Åli", "alí"]
                .iter()
                .enumerate()
                .map(|(i, name)| (state.begin(stored, name, &i.to_string(), true, IP).unwrap(), i.to_string()))
                .collect();
            assert_eq!(state.begin(stored, "Āli", "one more", true, IP), Err(Denied::TooMany));
            for (guesser, token) in &begun {
                state.settle(guesser, token, Some(&Denied::NameTaken));
            }
        }
        assert_eq!(sign_in(&hub, &admin, "Ali", "a", false).await, Err(Refusal::TooMany));
    }

    #[tokio::test]
    async fn one_address_cannot_take_every_name() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        for i in 0..NEW_NAMES {
            assert!(sign_in(&hub, &admin, &format!("n{i}"), "t", true).await.is_ok());
        }
        for i in 0..100 {
            assert_eq!(sign_in(&hub, &admin, &format!("more{i}"), "t", true).await, Err(Refusal::TooMany));
        }
        assert_eq!(hub.0.lock().await.claims.len(), NEW_NAMES);
        assert!(sign_in(&hub, &admin, "n0", "t", true).await.is_ok(), "a known name still signs in");
        assert!(sign_in_from(ELSEWHERE, &hub, &admin, "Sam", "s", true).await.is_ok());
    }

    #[test]
    fn a_full_table_keeps_nobody_out() {
        let mut state = State::default();
        let sam = state.open("Sam", ELSEWHERE);
        for i in 0..MAX_SESSIONS * 2 {
            state.open(&format!("n{i}"), IP);
        }
        assert_eq!(state.sessions.len(), SESSIONS_PER_ADDRESS + 1);
        assert!(state.session(&sam).is_some(), "one address only ends its own sessions");

        for i in 0..MAX_SESSIONS as u32 * 2 {
            state.session(&sam).expect("a launcher that asks is not the oldest");
            let id = state.open(&format!("n{i}"), IpAddr::V4((0x0B00_0000 + i).into()));
            assert!(state.session(&id).is_some());
        }
        assert_eq!(state.sessions.len(), MAX_SESSIONS);
    }

    #[tokio::test]
    async fn a_ban_ends_the_sessions_of_the_name_and_the_address() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let ali = sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        let away = sign_in_from(ELSEWHERE, &hub, &admin, "ali", "a", false).await.unwrap();
        let same_address = sign_in(&hub, &admin, "Other", "o", true).await.unwrap();
        let sam = sign_in_from(ELSEWHERE, &hub, &admin, "Sam", "s", true).await.unwrap();
        hub.end_sessions("Ali", &IP.to_string()).await;
        for session in [ali, away, same_address] {
            assert_eq!(ask(&hub, &admin, Ask::News { session, after: 0 }).await, refused(Refusal::SignedOut));
        }
        hub.end_sessions("Nobody", "").await;
        assert_eq!(news(&hub, &admin, &sam, 0).await.0, ["Sam"]);
    }

    #[tokio::test]
    async fn private_messages_reach_only_the_two() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let ali = sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        let sam = sign_in(&hub, &admin, "Sam", "s", true).await.unwrap();
        let eve = sign_in(&hub, &admin, "Eve", "e", true).await.unwrap();
        let send = |session: &str, to: Option<&str>, text: &str| Ask::Send {
            session: session.into(),
            to: to.map(Into::into),
            text: text.into(),
        };
        assert_eq!(ask(&hub, &admin, send(&ali, Some("sam"), "hi\nthere")).await, Answer::Done);
        assert_eq!(ask(&hub, &admin, send(&sam, None, "all")).await, Answer::Done);
        assert_eq!(ask(&hub, &admin, send(&ali, Some("Nobody"), "x")).await, refused(Refusal::NobodyThere));
        assert_eq!(ask(&hub, &admin, send(&ali, Some("Ali"), "x")).await, refused(Refusal::NobodyThere));
        assert_eq!(ask(&hub, &admin, send(&ali, None, " \n ")).await, refused(Refusal::Invalid));
        assert_eq!(ask(&hub, &admin, send(&ali, None, &"x".repeat(TEXT_MAX + 1))).await, refused(Refusal::Invalid));
        assert_eq!(ask(&hub, &admin, send("made up", None, "x")).await, refused(Refusal::SignedOut));

        let both = vec![(1, "hi there".to_string()), (2, "all".to_string())];
        assert_eq!(news(&hub, &admin, &ali, 0).await, (vec!["Ali".into(), "Eve".into(), "Sam".into()], both.clone()));
        assert_eq!(news(&hub, &admin, &sam, 0).await.1, both);
        assert_eq!(news(&hub, &admin, &sam, 1).await.1, both[1..]);
        assert_eq!(news(&hub, &admin, &eve, 0).await.1, both[1..]);

        assert_eq!(ask(&hub, &admin, Ask::SignOut { session: eve.clone() }).await, Answer::Done);
        assert_eq!(news(&hub, &admin, &ali, 2).await.0, ["Ali", "Sam"]);
        let mut said = 0;
        while ask(&hub, &admin, send(&sam, None, "again")).await == Answer::Done {
            said += 1;
            assert!(said < 10, "nobody can flood the others");
        }
    }

    #[tokio::test]
    async fn the_phone_in_the_game_shares_the_conversations() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let sam = sign_in(&hub, &admin, "Sam", "s", true).await.unwrap();
        assert_eq!(hub.send_from_game("Ali", "Sam\nhi\tthere", &admin).await, None);
        assert_eq!(hub.send_from_game("Ali", "\nto all", &admin).await, None);
        assert_eq!(hub.send_from_game("Ali", "Nobody\nx", &admin).await, Some("nobody_there"));
        assert_eq!(hub.send_from_game("Ali", "Sam\n  ", &admin).await, Some("invalid"));
        assert_eq!(hub.send_from_game("Ali", "no line", &admin).await, None);
        assert_eq!(news(&hub, &admin, &sam, 0).await.1, [(1, "hi there".into()), (2, "to all".into())]);

        let long = "ب".repeat(TEXT_MAX);
        hub.send_from_game("Ali", &format!("Sam\n{long}"), &admin).await;
        let phone = hub.news_for_game("Ali", &admin).await.unwrap();
        assert_eq!(phone.lines().next(), Some("Ali"));
        let lines: Vec<Vec<&str>> = phone.lines().skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!((lines[0][1], lines[0][2], lines[0][4]), ("Ali", "Sam", "hi there"));
        assert_eq!((lines[1][2], lines[1][4]), ("", "to all"));
        assert_eq!(lines[2][4].chars().count(), PHONE_CHARS + 1);
        assert_eq!(hub.news_for_game("Eve", &admin).await.unwrap().lines().count(), 2, "only what is for everyone");
        for _ in 0..60 {
            hub.send_from_game("Ali", "\nx", &admin).await;
        }
        assert_eq!(hub.news_for_game("Ali", &admin).await.unwrap().lines().count(), PHONE_MESSAGES + 1);
    }

    #[tokio::test]
    async fn a_player_in_the_game_is_shown_there_and_gets_the_message() {
        let (hub, admin) = (Hub::default(), AdminState::for_tests());
        let id = in_game(&admin, "Sam", "s").await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        admin.direct_txs.lock().unwrap().insert(id, tx);
        let ali = sign_in(&hub, &admin, "Ali", "a", true).await.unwrap();
        assert_eq!(news(&hub, &admin, &ali, 0).await.0, ["Ali", "Sam*"]);
        let mut told = || {
            rx.try_recv().ok().map(|bytes| match rfo_shared::decode::<ServerMsg>(&bytes[4..]).unwrap() {
                ServerMsg::LuaEvent { event, payload } => (event, payload),
                _ => panic!("another message"),
            })
        };
        ask(&hub, &admin, Ask::Send { session: ali.clone(), to: Some("SAM".into()), text: "yo".into() }).await;
        assert_eq!(told(), Some((GAME_EVENT.into(), "Ali\nyo".into())));
        ask(&hub, &admin, Ask::Send { session: ali, to: None, text: "all".into() }).await;
        assert_eq!(told(), Some((GAME_EVENT_ALL.into(), "Ali\nall".into())));
        assert_eq!(hub.send_from_game("Sam", "\nmine", &admin).await, None);
        assert_eq!(told(), None, "nobody is told what they wrote themselves");
    }

    #[tokio::test]
    async fn the_realm_stays_the_same() {
        let admin = AdminState::for_tests();
        let first = realm(&admin);
        assert_eq!(first.len(), 32);
        assert_eq!(realm(&admin), first);
    }

    #[tokio::test]
    async fn whoever_hosts_can_keep_the_realm() {
        let kept = "0123456789abcdef0123456789abcdef";
        std::env::set_var("RFO_REALM", kept);
        let after_two_starts = [AdminState::for_tests(), AdminState::for_tests()].map(|admin| realm(&admin));
        std::env::remove_var("RFO_REALM");
        assert_eq!(after_two_starts, [kept, kept]);
    }
}
