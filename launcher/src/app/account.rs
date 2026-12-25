//! The player's account on one server, who else is around there, and messages between players.
//!
//! An account is a name bound to a token, the same pair the game joins with. A password never leaves
//! this computer: the token is made from it, so the same password gives the same token anywhere.

use super::{config, game, play_dir, player_name, App, Inner, ENGINE_CONFIG};
use crate::config::{Account, Prefs};
use crate::servers::{self, Live};
use rfo_shared::hub::{Answer, Ask, Message, Person, Refusal, PATH, TEXT_MAX};
use rfo_shared::RfoConfig;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
const MIN_PASSWORD: usize = 6;
const KEPT_MESSAGES: usize = 1000;
const NEWS_EVERY: Duration = Duration::from_secs(3);
/// While the window is minimised.
const QUIET_NEWS_EVERY: Duration = Duration::from_secs(10);
const RETRY_MAX: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Social {
    session: Option<String>,
    busy: bool,
    /// Why signing in did not work, as a word the page explains.
    trouble: Option<&'static str>,
    question: Option<Question>,
    people: Vec<Person>,
    messages: Vec<Message>,
}

/// What the player has to confirm before a token made from a password goes to `addr`: that it is the server at
/// `known`, which was seen with the same `realm`. Without `known`: that it still is the server of the account,
/// which had another realm.
#[derive(Clone, Debug, PartialEq)]
struct Question {
    addr: String,
    realm: String,
    known: Option<String>,
}

impl Social {
    fn take(&mut self, people: Vec<Person>, messages: Vec<Message>) -> bool {
        let last = self.messages.last().map_or(0, |m| m.id);
        let new: Vec<Message> = messages.into_iter().filter(|m| m.id > last).collect();
        let changed = !new.is_empty() || self.people != people;
        self.people = people;
        self.messages.extend(new);
        let extra = self.messages.len().saturating_sub(KEPT_MESSAGES);
        self.messages.drain(..extra);
        changed
    }
}

/// 64 hexadecimal digits. `realm` is the server's own, so one password makes another token elsewhere.
fn token_of(password: &str, realm: &str, name: &str) -> String {
    let salt = format!("smsm account\n{realm}\n{}", name.to_lowercase());
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, salt.as_bytes(), password.as_bytes(), &mut out);
    out.iter().map(|b| format!("{b:02x}")).collect()
}

fn word(why: Refusal) -> &'static str {
    match why {
        Refusal::NoAccount => "no_account",
        Refusal::WrongToken => "wrong_token",
        Refusal::Banned => "banned",
        Refusal::TooMany => "too_many",
        Refusal::Unavailable => "unavailable",
        Refusal::SignedOut => "signed_out",
        Refusal::NobodyThere => "nobody_there",
        Refusal::Invalid => "invalid",
    }
}

/// `Err` when the server did not answer as one that knows accounts.
fn talk(addr: &str, ask: &Ask) -> anyhow::Result<Answer> {
    let body = serde_json::to_vec(ask)?;
    let mut answer: Answer = serde_json::from_slice(&servers::post(addr, PATH, &body)?)?;
    if let Answer::News { people, messages } = &mut answer {
        let cut = |s: &mut String, n: usize| *s = s.chars().filter(|c| !c.is_control()).take(n).collect();
        people.truncate(512);
        people.iter_mut().for_each(|p| cut(&mut p.name, 32));
        for m in messages {
            cut(&mut m.from, 32);
            cut(&mut m.text, TEXT_MAX);
            m.to.iter_mut().for_each(|to| cut(to, 32));
        }
    }
    Ok(answer)
}

/// The settings the game gets for this server: the account's name and token, or this computer's
/// own, and the servers the player can switch to.
pub fn settings_for(cfg: &RfoConfig, prefs: &Prefs, addr: &str) -> RfoConfig {
    let mut cfg = RfoConfig { servers: prefs.servers.offered(addr), ..cfg.clone() };
    if let Some(a) = prefs.account.as_ref().filter(|a| a.addr == addr) {
        cfg.player_name = a.name.clone();
        cfg.player_token = a.token.clone();
    }
    cfg
}

/// The server at `addr` says it is the account's, which was signed in to at another address. The
/// player has to confirm that: any server can claim another's `realm` to be given the token.
pub fn elsewhere(cfg: &RfoConfig, prefs: &Prefs, addr: &str, realm: &str) -> bool {
    prefs.account.as_ref().is_some_and(|a| {
        let own = a.token == cfg.player_token && a.name.to_lowercase() == cfg.player_name.to_lowercase();
        a.addr != addr && !own && !realm.is_empty() && a.realm == realm
    })
}

/// The game would join with this computer's own name and token, and the server keeps that name behind a password by
/// now. Its own token would be refused there, or, where the owner's claim lets it in, undo the password.
pub fn locked_out(cfg: &RfoConfig, prefs: &Prefs, addr: &str, realm: &str) -> bool {
    let as_itself = prefs.account.as_ref().is_none_or(|a| a.addr != addr);
    // Who hosts is let into the own server by its own token, password or not: see `owner_claims`.
    as_itself && realm != prefs.hosted && prefs.own_is_locked(&cfg.player_name, realm)
}

/// `name` has a password at the server with this `realm`.
fn lock_own(g: &mut Inner, name: &str, realm: &str) {
    // Whatever this computer is called now: it may get this name later.
    g.prefs.lock_own(name, realm);
}

/// Any server can claim another's `realm`, and is then given the token that opens the player's account there.
/// One without a database may have a new realm after every start. `confirmed` is the question the player has just said yes to.
fn question(
    prefs: &Prefs,
    live: &HashMap<String, Live>,
    addr: &str,
    realm: &str,
    confirmed: Option<&Question>,
) -> Option<Question> {
    if realm.is_empty() || confirmed.is_some_and(|q| q.addr == addr && q.realm == realm) {
        return None;
    }
    let account = prefs.account.iter().map(|a| (&a.addr, &a.realm));
    let seen = live.iter().filter_map(|(a, l)| Some((a, &l.info.as_ref()?.accounts)));
    let known = account.chain(seen).filter(|(a, r)| *a != addr && *r == realm).map(|(a, _)| a).min();
    let changed = prefs.account.as_ref().is_some_and(|a| a.addr == addr && !a.realm.is_empty() && a.realm != realm);
    (known.is_some() || changed).then(|| Question { addr: addr.into(), realm: realm.into(), known: known.cloned() })
}

/// Who is admin on the server this computer hosts at `port`, as `name:token,name:token`: the player with this
/// computer's own name, and with the account signed in to there.
pub fn owner_claims(cfg: &RfoConfig, prefs: &Prefs, port: u16, lan: Option<IpAddr>) -> String {
    let here = ["127.0.0.1", "localhost"].map(String::from).into_iter().chain(lan.map(|ip| ip.to_string()));
    let mut claims = format!("{}:{}", cfg.player_name, cfg.player_token);
    let hosted: Vec<String> = here.map(|host| format!("{host}:{port}")).collect();
    if let Some(a) = prefs.account.as_ref().filter(|a| hosted.contains(&a.addr)) {
        claims.push_str(&format!(",{}:{}", a.name, a.token));
    }
    claims
}

/// For an account from before 0.3.0, which was kept without its realm.
pub fn learn_realm(prefs: &mut Prefs, addr: &str, live: &Live) -> bool {
    let Some(info) = live.info.as_ref().filter(|i| !i.accounts.is_empty()) else { return false };
    match prefs.account.as_mut().filter(|a| a.addr == addr && a.realm.is_empty()) {
        Some(a) => {
            a.realm = info.accounts.clone();
            true
        }
        None => false,
    }
}

pub fn state(g: &Inner) -> Value {
    let a = g.prefs.account.as_ref();
    let s = &g.social;
    json!({
        "signed": a.is_some(),
        "addr": a.map(|a| &a.addr),
        "password": a.is_some_and(|a| a.password),
        "connected": s.session.is_some(),
        "busy": s.busy,
        "trouble": s.trouble,
        "question": s.question.as_ref().map(|q| json!({ "addr": q.addr, "known": q.known })),
        "people": s.people,
        "messages": s.messages,
        "read": g.prefs.read,
    })
}

impl App {
    fn trouble(&self, what: &'static str) {
        self.change(|g| (g.social.busy, g.social.trouble) = (false, Some(what)));
    }

    fn wake_account(&self) {
        let _ = self.account.lock().unwrap_or_else(|e| e.into_inner()).send(());
    }

    pub(super) fn dismiss_question(&self) {
        self.change(|g| g.social.question = None);
    }

    /// Without a password: with the name and token this computer already plays with. `sure`: yes to the question.
    pub(super) fn sign_in(
        self: &Arc<Self>,
        addr: &str,
        name: &str,
        password: Option<String>,
        create: bool,
        sure: bool,
    ) {
        let Some(addr) = servers::parse_target(addr) else { return self.trouble("bad_address") };
        let typed = player_name(name);
        if password.is_some() && typed.as_deref() != Some(name.trim()) {
            return self.trouble("bad_name");
        }
        if password.as_ref().is_some_and(|p| p.chars().count() < MIN_PASSWORD) {
            return self.trouble("short_password");
        }
        let (own, confirmed) = {
            let mut g = self.lock();
            if g.social.busy {
                return;
            }
            (g.social.busy, g.social.trouble, g.state_changed) = (true, None, true);
            let confirmed = g.social.question.take().filter(|_| sure);
            ((g.cfg.player_name.clone(), g.cfg.player_token.clone()), confirmed)
        };
        (self.wake)();
        let me = self.clone();
        std::thread::spawn(move || {
            let live = servers::query(&addr);
            if !live.online {
                return me.trouble("offline");
            }
            let Some(realm) = live.info.map(|i| i.accounts).filter(|r| !r.is_empty()) else {
                return me.trouble("no_accounts_here");
            };
            let has_password = password.is_some();
            if !has_password && me.lock().prefs.own_is_locked(&own.0, &realm) {
                return me.trouble("own_locked");
            }
            if has_password {
                let asked = me.change(|g| {
                    let asked = question(&g.prefs, &g.live, &addr, &realm, confirmed.as_ref())?;
                    (g.social.busy, g.social.question) = (false, Some(asked));
                    Some(())
                });
                if asked.is_some() {
                    return;
                }
            }
            let (name, token) = match (typed, password) {
                (Some(name), Some(p)) => {
                    let token = token_of(&p, &realm, &name);
                    (name, token)
                }
                _ => own,
            };
            let asked = name.clone();
            let ask = Ask::SignIn { name, token: token.clone(), create: create || !has_password };
            match talk(&addr, &ask) {
                Ok(Answer::Welcome { session, name, .. }) => {
                    me.log("signed in");
                    me.change(|g| {
                        if has_password {
                            lock_own(g, &name, &realm);
                        }
                        g.prefs.account = Some(Account { addr, name, token, password: has_password, realm });
                        // What was said to everyone before now is no news; private messages are.
                        g.prefs.read = [(String::new(), servers::unix_now())].into();
                        g.social = Social { session: Some(session), ..Default::default() };
                    });
                    me.save_prefs();
                    me.wake_account();
                }
                Ok(Answer::Refused { why: Refusal::WrongToken, .. }) if create => me.trouble("name_taken"),
                Ok(Answer::Refused { why: Refusal::NoAccount, .. }) => {
                    // The server has forgotten the name, so no password stands before it any more.
                    me.change(|g| g.prefs.unlock_own(&asked, &realm));
                    me.save_prefs();
                    me.trouble(word(Refusal::NoAccount));
                }
                Ok(Answer::Refused { why, .. }) => me.trouble(word(why)),
                Ok(_) | Err(_) => me.trouble("offline"),
            }
        });
    }

    pub(super) fn sign_out(self: &Arc<Self>) {
        let left = self.change(|g| {
            let social = std::mem::take(&mut g.social);
            g.prefs.account.take().zip(social.session)
        });
        self.save_prefs();
        self.forget_account();
        self.log("signed out");
        if let Some((account, session)) = left {
            std::thread::spawn(move || talk(&account.addr, &Ask::SignOut { session }));
        }
    }

    /// The configs of the last game hold the account's name and token.
    fn forget_account(&self) {
        let (own, engine) = {
            let g = self.lock();
            (g.cfg.clone(), g.cfg_path.with_file_name(ENGINE_CONFIG))
        };
        for path in [play_dir().join("mods").join("rfo.toml"), engine] {
            if let Err(e) = config::disown(&path, &own) {
                self.log(format!("account left in {}: {e:#}", path.display()));
            }
        }
    }

    /// The player confirmed that the account's server is at this address, so the token may go there.
    pub(super) fn move_account(self: &Arc<Self>, addr: &str) {
        let Some(addr) = servers::parse_target(addr) else { return };
        let account = {
            let mut g = self.lock();
            let Some(account) = g.prefs.account.clone().filter(|_| !g.social.busy) else { return };
            (g.social.busy, g.state_changed) = (true, true);
            account
        };
        (self.wake)();
        let me = self.clone();
        std::thread::spawn(move || {
            let ask = Ask::SignIn { name: account.name.clone(), token: account.token.clone(), create: false };
            let answer = talk(&addr, &ask);
            let why = match answer {
                Ok(Answer::Welcome { session, .. }) => {
                    let join = me.change(|g| {
                        let same = g.prefs.account.as_ref() == Some(&account);
                        if same {
                            g.prefs.account = Some(Account { addr: addr.clone(), ..account });
                            g.social = Social { session: Some(session), ..Default::default() };
                        } else {
                            g.social.busy = false;
                        }
                        // The player may have closed the question meanwhile.
                        same && g.joining.as_ref().is_some_and(|j| j.addr == addr && j.failure.is_some())
                    });
                    me.save_prefs();
                    me.wake_account();
                    if join {
                        me.connect(addr, false);
                    }
                    return;
                }
                Ok(Answer::Refused { why, .. }) => word(why),
                Ok(_) | Err(_) => "offline",
            };
            me.change(|g| g.social.busy = false);
            me.toast("error", why, "");
        });
    }

    /// `sure`: yes to the question.
    pub(super) fn set_password(self: &Arc<Self>, password: String, sure: bool) {
        let confirmed = self.change(|g| g.social.question.take()).filter(|_| sure);
        if password.chars().count() < MIN_PASSWORD {
            return self.toast("error", "short_password", "");
        }
        // The running game would try to come back with the old token and be turned away.
        if game::is_running() {
            return self.toast("error", "close_game_first", "");
        }
        self.change_token(password, confirmed);
    }

    fn change_token(self: &Arc<Self>, password: String, confirmed: Option<Question>) {
        let (account, session) = {
            let mut g = self.lock();
            if g.social.busy {
                return;
            }
            let Some(signed_in) = g.prefs.account.clone().zip(g.social.session.clone()) else {
                drop(g);
                return self.toast("error", "offline", "");
            };
            (g.social.busy, g.state_changed) = (true, true);
            signed_in
        };
        (self.wake)();
        let me = self.clone();
        std::thread::spawn(move || {
            let said = me.send_new_token(&account, session, &password, confirmed.as_ref());
            me.change(|g| g.social.busy = false);
            if let Some((kind, key)) = said {
                me.toast(kind, key, "");
            }
        });
    }

    /// What to tell the player; nothing when there is a question first.
    fn send_new_token(
        &self,
        account: &Account,
        session: String,
        password: &str,
        confirmed: Option<&Question>,
    ) -> Option<(&'static str, &'static str)> {
        let realm = servers::query(&account.addr).info.map(|i| i.accounts).unwrap_or_default();
        if realm.is_empty() {
            return Some(("error", "offline"));
        }
        let asked = self.change(|g| {
            g.social.question = question(&g.prefs, &g.live, &account.addr, &realm, confirmed);
            g.social.question.is_some()
        });
        if asked {
            return None;
        }
        let new = token_of(password, &realm, &account.name);
        let ask = Ask::NewToken { session, old: account.token.clone(), new: new.clone() };
        match talk(&account.addr, &ask) {
            Ok(Answer::Done) => {
                self.change(|g| {
                    lock_own(g, &account.name, &realm);
                    if let Some(a) = g.prefs.account.as_mut().filter(|a| a.addr == account.addr && a.name == account.name) {
                        (a.token, a.password, a.realm) = (new, true, realm);
                    }
                });
                self.save_prefs();
                Some(("ok", "password_set"))
            }
            Ok(Answer::Refused { why, .. }) => Some(("error", word(why))),
            Ok(_) | Err(_) => Some(("error", "offline")),
        }
    }

    pub(super) fn send_message(self: &Arc<Self>, to: Option<String>, text: String) {
        let target = {
            let g = self.lock();
            g.prefs.account.as_ref().map(|a| a.addr.clone()).zip(g.social.session.clone())
        };
        let me = self.clone();
        std::thread::spawn(move || {
            let sent = match target {
                Some((addr, session)) => talk(&addr, &Ask::Send { session, to: to.clone(), text: text.clone() }),
                None => Ok(Answer::Refused { why: Refusal::SignedOut, detail: String::new() }),
            };
            let why = match sent {
                Ok(Answer::Done) => return me.wake_account(),
                Ok(Answer::Refused { why, .. }) => word(why),
                Ok(_) | Err(_) => "offline",
            };
            // The page puts the text back, so nothing typed is lost.
            me.change(|g| g.outbox.push(json!({ "type": "unsent", "to": to, "text": text })));
            me.toast("error", why, "");
        });
    }

    /// `who` is a name in lower case, or empty for the messages to everyone.
    pub(super) fn mark_read(&self, who: String, at: u64) {
        let newer = self.change(|g| {
            let mark = g.prefs.read.entry(who.chars().take(64).collect()).or_insert(0);
            let newer = at > *mark;
            *mark = at.max(*mark);
            newer
        });
        if newer {
            self.save_prefs();
        }
    }

    pub(super) fn account_loop(&self, woken: &Receiver<()>) {
        let mut failures = 0u32;
        loop {
            failures = if self.account_once() { 0 } else { failures + 1 };
            let every = if self.visible.load(Ordering::Acquire) { NEWS_EVERY } else { QUIET_NEWS_EVERY };
            let wait = if failures == 0 { every } else { (every * 2u32.pow(failures.min(5))).min(RETRY_MAX) };
            match woken.recv_timeout(wait) {
                Ok(()) => while woken.try_recv().is_ok() {},
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Signs in again when needed, then fetches the news. False when the server gave no usable answer.
    fn account_once(&self) -> bool {
        let (account, session, after) = {
            let g = self.lock();
            let Some(account) = g.prefs.account.clone().filter(|_| !g.social.busy) else { return true };
            (account, g.social.session.clone(), g.social.messages.last().map_or(0, |m| m.id))
        };
        let ask = match &session {
            Some(session) => Ask::News { session: session.clone(), after },
            None => Ask::SignIn { name: account.name.clone(), token: account.token.clone(), create: true },
        };
        let answer = talk(&account.addr, &ask);
        let mut dropped = false;
        let good = {
            let mut g = self.lock();
            // The player signed out or into something else meanwhile.
            if g.prefs.account.as_ref() != Some(&account) || g.social.session != session {
                return true;
            }
            let before = (g.social.session.is_some(), g.social.trouble);
            let mut news = false;
            let good = match answer {
                Ok(Answer::Welcome { session, .. }) => {
                    g.social = Social { session: Some(session), ..Default::default() };
                    self.wake_account();
                    true
                }
                Ok(Answer::News { people, messages }) => {
                    g.social.trouble = None;
                    news = g.social.take(people, messages);
                    true
                }
                Ok(Answer::Refused { why: Refusal::SignedOut, .. }) => {
                    g.social.session = None;
                    self.wake_account();
                    true
                }
                // The password was changed on another computer.
                Ok(Answer::Refused { why: Refusal::WrongToken, .. }) => {
                    dropped = true;
                    g.prefs.account = None;
                    g.social = Social { trouble: Some("wrong_token"), ..Default::default() };
                    true
                }
                Ok(Answer::Refused { why, .. }) => {
                    g.social.trouble = Some(word(why));
                    false
                }
                Ok(Answer::Done) | Err(_) => {
                    (g.social.trouble, g.social.session) = (Some("offline"), None);
                    g.social.people.clear();
                    false
                }
            };
            g.state_changed |= news || dropped || before != (g.social.session.is_some(), g.social.trouble);
            good
        };
        (self.wake)();
        if dropped {
            self.save_prefs();
            self.forget_account();
        }
        good
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::Mutex;

    #[test]
    fn a_password_gives_the_same_token_only_for_its_name_and_server() {
        let token = token_of("secret1", "realm", "Ali");
        assert_eq!(token.len(), 64);
        assert_eq!(token, token_of("secret1", "realm", "ALI"), "the server does not tell the spellings apart");
        for other in [token_of("secret2", "realm", "Ali"), token_of("secret1", "other", "Ali"), token_of("secret1", "realm", "Sam")] {
            assert_ne!(token, other);
        }
    }

    fn signed_in(realm: &str) -> (RfoConfig, Prefs) {
        let cfg = RfoConfig { player_name: "Ali".into(), player_token: "own".into(), ..RfoConfig::default() };
        let account = Account { addr: "home:1".into(), name: "Sam".into(), token: "secret".into(), password: true, realm: realm.into() };
        let mut prefs = Prefs { account: Some(account), ..Prefs::default() };
        prefs.servers.save("home:1", "Home", true);
        (cfg, prefs)
    }

    #[test]
    fn the_game_gets_the_account_only_where_the_player_signed_in() {
        let (cfg, prefs) = signed_in("r");
        let (home, away) = (settings_for(&cfg, &prefs, "home:1"), settings_for(&cfg, &prefs, "away:1"));
        assert_eq!((home.player_name.as_str(), home.player_token.as_str()), ("Sam", "secret"));
        assert_eq!((away.player_name.as_str(), away.player_token.as_str()), ("Ali", "own"));
        assert_eq!(home.servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Home"]);
        assert_eq!(away.servers.last().unwrap().addr, "away:1");
    }

    #[test]
    fn the_accounts_server_at_another_address_is_noticed() {
        let (cfg, prefs) = signed_in("r");
        assert!(elsewhere(&cfg, &prefs, "away:1", "r"));
        for (addr, realm) in [("home:1", "r"), ("away:1", "other"), ("away:1", "")] {
            assert!(!elsewhere(&cfg, &prefs, addr, realm), "{addr} {realm}");
        }
        let same = RfoConfig { player_name: "SAM".into(), player_token: "secret".into(), ..cfg.clone() };
        assert!(!elsewhere(&same, &prefs, "away:1", "r"), "the game would join with the same name anyway");
        assert!(!elsewhere(&cfg, &Prefs::default(), "away:1", "r"));
        assert!(!elsewhere(&cfg, &signed_in("").1, "away:1", ""));
    }

    fn with_realm(realm: &str) -> Live {
        Live { info: Some(rfo_shared::ServerDetails { accounts: realm.into(), ..Default::default() }), ..Default::default() }
    }

    #[test]
    fn a_password_goes_to_a_server_that_claims_anothers_accounts_only_after_a_question() {
        let live: HashMap<String, Live> =
            [("saved:1", with_realm("x")), ("offline:1", Live::default())].map(|(a, l)| (a.to_string(), l)).into();
        let nobody = Prefs::default();
        let asked = question(&nobody, &live, "evil:1", "x", None).expect("the server at saved:1 has this realm");
        assert_eq!((asked.addr.as_str(), asked.known.as_deref()), ("evil:1", Some("saved:1")));
        for (addr, realm) in [("saved:1", "x"), ("evil:1", "new"), ("evil:1", "")] {
            assert_eq!(question(&nobody, &live, addr, realm, None), None, "{addr} {realm}");
        }
        assert_eq!(question(&nobody, &live, "evil:1", "x", Some(&asked)), None, "the player said yes");
        let other = [("saved:1", with_realm("y"))].map(|(a, l)| (a.to_string(), l)).into();
        assert!(question(&nobody, &other, "evil:1", "y", Some(&asked)).is_some(), "yes to another realm");
        assert!(question(&nobody, &live, "third:1", "x", Some(&asked)).is_some(), "yes to another server");

        let (_, prefs) = signed_in("r");
        assert_eq!(question(&prefs, &live, "evil:1", "r", None).unwrap().known.as_deref(), Some("home:1"));
        assert_eq!(question(&prefs, &live, "home:1", "r", None), None);
    }

    #[test]
    fn a_server_that_is_no_longer_the_accounts_gets_a_new_password_only_after_a_question() {
        let live: HashMap<String, Live> = [("saved:1".to_string(), with_realm("x"))].into();
        let asked = |stored: &str, now: &str| question(&signed_in(stored).1, &live, "home:1", now, None);
        let changed = asked("r", "new").expect("another realm than the account's");
        assert_eq!(changed.known, None);
        assert_eq!(question(&signed_in("r").1, &live, "home:1", "new", Some(&changed)), None, "the player said yes");
        assert_eq!(asked("r", "x").unwrap().known.as_deref(), Some("saved:1"), "that of another server");
        assert_eq!(asked("r", "r"), None);
        assert_eq!(asked("", "new"), None, "not learned yet");
    }

    /// A server without a database: what it calls its accounts, and the token Sam's name belongs to.
    struct Fake {
        realm: String,
        owner: String,
    }

    fn serve(realm: &str, owner: &str) -> (String, Arc<Mutex<Fake>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let fake = Arc::new(Mutex::new(Fake { realm: realm.into(), owner: owner.into() }));
        let answers = fake.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let (mut line, mut length) = (String::new(), 0);
                while stream.read_line(&mut line).unwrap() > 2 {
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                let mut fake = answers.lock().unwrap();
                let answer = if body.is_empty() {
                    serde_json::to_vec(with_realm(&fake.realm).info.as_ref().unwrap())
                } else {
                    serde_json::to_vec(&match serde_json::from_slice(&body).unwrap() {
                        Ask::SignIn { name, token, .. } if token == fake.owner => {
                            Answer::Welcome { session: "s".into(), name, role: "player".into() }
                        }
                        Ask::NewToken { old, new, .. } if old == fake.owner => {
                            fake.owner = new;
                            Answer::Done
                        }
                        _ => Answer::Refused { why: Refusal::WrongToken, detail: String::new() },
                    })
                };
                let _ = stream.get_mut().write_all(&[b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), answer.unwrap()].concat());
            }
        });
        (addr, fake)
    }

    /// Sam's launcher, which signs in by itself with what it kept from the last time.
    fn started(addr: &str, realm: &str) -> (Arc<App>, PathBuf) {
        let (cfg, mut prefs) = signed_in(realm);
        prefs.account.as_mut().unwrap().addr = addr.into();
        let dir = std::env::temp_dir().join(format!("rfo-account-{}-{}", addr.replace(':', "-"), std::process::id()));
        let app = App::for_tests(cfg, prefs, dir.join("rfo.toml"));
        assert!(app.account_once());
        assert!(app.lock().social.session.is_some());
        (app, dir)
    }

    /// What the player was told, once no work is left in the background.
    fn told(app: &Arc<App>) -> Vec<String> {
        for _ in 0..3000 {
            if Arc::strong_count(app) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Arc::strong_count(app), 1);
        app.lock().outbox.drain(..).map(|m| m["key"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_password_can_be_changed_after_the_server_started_anew() {
        let (addr, fake) = serve("new", "secret");
        let (app, dir) = started(&addr, "old");
        app.change_token("secret2".into(), None);
        assert_eq!(told(&app), [""; 0]);
        let question = app.change(|g| g.social.question.take()).expect("it may be somebody else's server");
        assert_eq!(fake.lock().unwrap().owner, "secret", "nothing is sent before the answer");
        app.change_token("secret2".into(), Some(question));
        assert_eq!(told(&app), ["password_set"]);
        let token = token_of("secret2", "new", "Sam");
        assert_eq!(fake.lock().unwrap().owner, token);
        let account = app.lock().prefs.account.clone().unwrap();
        assert_eq!((account.token, account.realm.as_str()), (token, "new"));
        app.change_token("secret3".into(), None);
        assert_eq!(told(&app), ["password_set"], "asked once only");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_password_saved_twice_in_a_row_is_no_error() {
        let (addr, _fake) = serve("r", "secret");
        let (app, dir) = started(&addr, "r");
        app.change_token("secret2".into(), None);
        app.change_token("secret2".into(), None);
        assert_eq!(told(&app), ["password_set"]);
        assert_eq!(state(&app.lock())["busy"], false);
        app.change_token("secret3".into(), None);
        assert_eq!(told(&app), ["password_set"], "the next one is taken again");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// This computer's own launcher, signed in as itself: the name and token it plays with.
    fn as_itself(addr: &str) -> (Arc<App>, PathBuf) {
        let (cfg, mut prefs) = signed_in("r");
        prefs.account = Some(Account { addr: addr.into(), name: "ali".into(), token: "own".into(), password: false, realm: "r".into() });
        let dir = std::env::temp_dir().join(format!("rfo-own-{}-{}", addr.replace(':', "-"), std::process::id()));
        let app = App::for_tests(cfg, prefs, dir.join("rfo.toml"));
        assert!(app.account_once());
        (app, dir)
    }

    #[test]
    fn its_own_token_is_not_sent_for_a_name_that_got_a_password() {
        let (addr, fake) = serve("r", "own");
        let (app, dir) = as_itself(&addr);
        assert!(!locked_out(&app.lock().cfg, &Prefs::default(), &addr, "r"));
        app.change_token("secret1".into(), None);
        assert_eq!(told(&app), ["password_set"]);
        let with_password = token_of("secret1", "r", "ali");
        assert_eq!(fake.lock().unwrap().owner, with_password);
        {
            let g = app.lock();
            assert!(!locked_out(&g.cfg, &g.prefs, &addr, "r"), "signed in, the game gets the account");
            assert!(locked_out(&g.cfg, &g.prefs, "away:1", "r"), "the same server at another address");
            assert!(!locked_out(&g.cfg, &g.prefs, "away:1", "other"), "another server knows the name by its own token");
            assert!(!locked_out(&g.cfg, &g.prefs, "away:1", ""));
            let renamed = RfoConfig { player_name: "Omar".into(), ..g.cfg.clone() };
            assert!(!locked_out(&renamed, &g.prefs, "away:1", "r"));
        }
        // Signed out. `sign_out` itself would also rewrite the game's configs in the player's own folders.
        app.change(|g| (g.prefs.account, g.social) = (None, Social::default()));
        {
            let g = app.lock();
            assert!(locked_out(&g.cfg, &g.prefs, &addr, "r"), "signed out, the game would come with the old token");
        }
        // The owner's claim would let the old token in and undo the password with it.
        fake.lock().unwrap().owner = "own".into();
        app.sign_in(&addr, "Ali", None, false, false);
        assert_eq!(told(&app), [""; 0]);
        assert_eq!(app.lock().social.trouble, Some("own_locked"));
        assert_eq!(app.lock().prefs.account, None);
        fake.lock().unwrap().owner = with_password;
        app.sign_in(&addr, "Ali", Some("secret1".into()), false, false);
        told(&app);
        assert_eq!(app.lock().social.trouble, None);
        assert!(app.lock().prefs.account.as_ref().is_some_and(|a| a.password));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_signed_in_to_with_a_password_is_locked_too() {
        let (addr, _fake) = serve("r", &token_of("secret1", "r", "Ali"));
        let (cfg, _) = signed_in("r");
        let dir = std::env::temp_dir().join(format!("rfo-pass-{}-{}", addr.replace(':', "-"), std::process::id()));
        let app = App::for_tests(cfg, Prefs::default(), dir.join("rfo.toml"));
        app.sign_in(&addr, "Sam", Some("secret1".into()), false, false);
        told(&app);
        assert_eq!(app.lock().prefs.locked, [""; 0], "the wrong password locks nothing");
        app.sign_in(&addr, "Ali", Some("secret1".into()), false, false);
        told(&app);
        let g = app.lock();
        assert!(g.prefs.account.is_some());
        assert!(g.prefs.own_is_locked("ALI", "r") && !g.prefs.own_is_locked("Ali", "x") && !g.prefs.own_is_locked("Ali", ""));
        drop(g);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn who_hosts_is_not_kept_out_of_the_own_server_by_a_password() {
        let (cfg, mut prefs) = signed_in("r");
        prefs.account = None;
        prefs.lock_own("Ali", "r");
        assert!(locked_out(&cfg, &prefs, "away:1", "r"));
        prefs.hosted = "r".into();
        assert!(!locked_out(&cfg, &prefs, "127.0.0.1:30120", "r"), "its own token makes the host admin there");
        prefs.hosted = "other".into();
        prefs.unlock_own("ali", "r");
        assert!(!locked_out(&cfg, &prefs, "away:1", "r"), "a server that forgot the name");
    }

    #[test]
    fn a_name_with_a_password_is_locked_before_the_computer_is_called_so() {
        let (addr, _fake) = serve("r", &token_of("secret1", "r", "Sam"));
        let (mut cfg, _) = signed_in("r");
        let dir = std::env::temp_dir().join(format!("rfo-later-{}-{}", addr.replace(':', "-"), std::process::id()));
        let app = App::for_tests(cfg.clone(), Prefs::default(), dir.join("rfo.toml"));
        app.sign_in(&addr, "Sam", Some("secret1".into()), false, false);
        told(&app);
        // As after signing out, without what that does to the game's files.
        let prefs = app.change(|g| {
            g.prefs.account = None;
            g.prefs.clone()
        });
        assert!(!locked_out(&cfg, &prefs, &addr, "r"), "Ali has no password there");
        cfg.player_name = "Sam".into();
        assert!(locked_out(&cfg, &prefs, &addr, "r"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn who_hosts_is_admin_with_the_account_too() {
        let lan = Some("192.168.1.5".parse().unwrap());
        for addr in ["127.0.0.1:30120", "localhost:30120", "192.168.1.5:30120"] {
            let (cfg, mut prefs) = signed_in("r");
            prefs.account.as_mut().unwrap().addr = addr.into();
            assert_eq!(owner_claims(&cfg, &prefs, 30120, lan), "Ali:own,Sam:secret", "{addr}");
            assert_eq!(owner_claims(&cfg, &prefs, 30121, lan), "Ali:own", "{addr}");
        }
        let (cfg, prefs) = signed_in("r");
        assert_eq!(owner_claims(&cfg, &prefs, 1, lan), "Ali:own", "an account elsewhere stays there");
        assert_eq!(owner_claims(&cfg, &Prefs::default(), 1, None), "Ali:own");
    }

    #[test]
    fn an_account_from_an_older_version_learns_its_realm_from_its_own_address() {
        let (_, mut prefs) = signed_in("");
        assert!(!learn_realm(&mut prefs, "away:1", &with_realm("fake")));
        assert!(!learn_realm(&mut prefs, "home:1", &with_realm("")));
        assert!(learn_realm(&mut prefs, "home:1", &with_realm("r")));
        assert!(!learn_realm(&mut prefs, "home:1", &with_realm("changed")));
        assert_eq!(prefs.account.unwrap().realm, "r");
        let old = r#"{"addr":"home:1","name":"Sam","token":"secret","password":true}"#;
        assert_eq!(serde_json::from_str::<Account>(old).unwrap().realm, "");
    }

    #[test]
    fn news_is_added_once_and_bounded() {
        let mut s = Social::default();
        let m = |id: u64| Message { id, from: "a".into(), to: None, text: "x".into(), at: id };
        let ali = Person { name: "Ali".into(), in_game: false };
        assert!(s.take(vec![ali.clone()], vec![m(1), m(2)]));
        assert!(!s.take(vec![ali.clone()], vec![m(2)]));
        assert!(s.take(vec![], vec![]));
        assert!(s.take(vec![], (3..=KEPT_MESSAGES as u64 + 10).map(m).collect()));
        assert_eq!((s.messages.len(), s.messages[0].id), (KEPT_MESSAGES, 11));
    }
}
