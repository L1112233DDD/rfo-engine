use crate::db::Database;
use crate::kv::{fold, SyncKvStore};
use crate::lua_rt::{DirectSenderMap, LuaRuntime, SyncLogQueue, SyncPlayerMap, SyncRoleMap};
use rfo_shared::{encode, PlayerState, ServerMsg};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex};
use uuid::Uuid;

pub const ADMIN_TOKEN_TTL: Duration = Duration::from_secs(12 * 3600);
pub const LOGIN_WINDOW: Duration = Duration::from_secs(60);
pub const LOGIN_MAX_FAILURES: u32 = 5;
pub const LOGIN_LOCKOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Default)]
pub struct LoginAttemptState {
    pub failures: u32,
    pub window_start: Option<Instant>,
    pub locked_until: Option<Instant>,
}

/// Constant-time byte slice equality (no early exit on content mismatch).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len()).max(1);
    for i in 0..max_len {
        let ba = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= (ba ^ bb) as usize;
    }
    diff == 0
}

/// What the player is told. Without any text the game could not tell a kick from a lost connection.
fn stated(reason: &str, otherwise: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() { otherwise.into() } else { reason.chars().take(200).collect() }
}

#[derive(Clone, Serialize)]
pub struct AdminPlayer {
    pub id: Uuid,
    pub name: String,
    pub ip: String,
    pub role: String,
    /// What the game joined with. Not for the control panel.
    #[serde(skip)]
    pub token: String,
    pub state: PlayerState,
}

#[derive(Clone)]
pub struct AdminState {
    pub db: Database,
    pub lua: LuaRuntime,
    pub tx: broadcast::Sender<Vec<u8>>,
    pub player_count: Arc<AtomicUsize>,
    pub online: Arc<Mutex<HashMap<Uuid, AdminPlayer>>>,
    pub role_cache: SyncRoleMap,
    pub sync_players: SyncPlayerMap,
    pub lua_logs: SyncLogQueue,
    pub kv_store: SyncKvStore,
    pub direct_txs: DirectSenderMap,
    pub hub: crate::hub::Hub,
    pub kicked: Arc<Mutex<HashMap<Uuid, String>>>,
    pub teleport_grace: Arc< std::sync::Mutex<HashMap<Uuid, u64>> >,
    pub logs: Arc<Mutex<VecDeque<String>>>,
    pub tokens: Arc<Mutex<HashMap<String, Instant>>>,
    pub login_attempts: Arc<Mutex<HashMap<IpAddr, LoginAttemptState>>>,
    pub admin_pass: String,
    pub started_at: Instant,
}

impl AdminState {
    /// No database, no resources.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        let (tx, _) = broadcast::channel(16);
        let direct_txs = DirectSenderMap::default();
        let lua = LuaRuntime::load_from_dir(
            Path::new("no-resources-here"),
            tx.clone(),
            direct_txs.clone(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
        );
        Self {
            db: Database::for_tests(),
            lua,
            tx,
            player_count: Default::default(),
            online: Default::default(),
            role_cache: Default::default(),
            sync_players: Default::default(),
            lua_logs: Default::default(),
            kv_store: Default::default(),
            direct_txs,
            hub: Default::default(),
            kicked: Default::default(),
            teleport_grace: Default::default(),
            logs: Default::default(),
            tokens: Default::default(),
            login_attempts: Default::default(),
            admin_pass: String::new(),
            started_at: Instant::now(),
        }
    }

    pub fn grant_teleport_grace(&self, id: Uuid, duration_ms: u64) {
        if let Ok(mut g) = self.teleport_grace.lock() {
            g.insert(id, rfo_shared::now_ms().saturating_add(duration_ms));
        }
    }

    /// An event for the scripts of one player's game.
    pub fn send_event(&self, id: Uuid, event: &str, payload: String) {
        let Ok(bytes) = encode(&ServerMsg::LuaEvent { event: event.into(), payload }) else { return };
        if let Some(tx) = self.direct_txs.lock().ok().and_then(|direct| direct.get(&id).cloned()) {
            let _ = tx.send(bytes);
        }
    }

    pub async fn issue_token(&self) -> String {
        let tok = Uuid::new_v4().to_string();
        let now = Instant::now();
        let mut map = self.tokens.lock().await;
        map.retain(|_, exp| *exp > now);
        map.insert(tok.clone(), now + ADMIN_TOKEN_TTL);
        tok
    }

    pub async fn verify_token(&self, tok: &str) -> bool {
        let now = Instant::now();
        let mut map = self.tokens.lock().await;
        map.retain(|_, exp| *exp > now);
        map.contains_key(tok)
    }

    pub async fn revoke_token(&self, tok: &str) -> bool {
        self.tokens.lock().await.remove(tok).is_some()
    }

    pub async fn check_login_allowed(&self, ip: IpAddr) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.login_attempts.lock().await;
        if let Some(st) = map.get_mut(&ip) {
            if let Some(until) = st.locked_until {
                if until > now {
                    return Err((until - now).as_secs().max(1));
                }
                st.locked_until = None;
                st.failures = 0;
                st.window_start = None;
            }
        }
        Ok(())
    }

    pub async fn record_login_result(&self, ip: IpAddr, success: bool) {
        let now = Instant::now();
        let mut map = self.login_attempts.lock().await;
        if map.len() > 2048 {
            map.retain(|_, v| {
                v.locked_until.map(|u| u > now).unwrap_or(false)
                    || v.window_start.map(|w| now.duration_since(w) < LOGIN_WINDOW).unwrap_or(false)
            });
        }
        if success {
            map.remove(&ip);
            return;
        }
        let entry = map.entry(ip).or_default();
        let expired_window = entry
            .window_start
            .map(|w| now.duration_since(w) >= LOGIN_WINDOW)
            .unwrap_or(true);
        if expired_window {
            entry.failures = 1;
            entry.window_start = Some(now);
        } else {
            entry.failures += 1;
        }
        if entry.failures >= LOGIN_MAX_FAILURES {
            entry.locked_until = Some(now + LOGIN_LOCKOUT);
        }
    }

    pub async fn push_log(&self, line: impl Into<String>) {
        let mut g = self.logs.lock().await;
        g.push_back(line.into());
        while g.len() > 250 {
            g.pop_front();
        }
    }

    pub async fn recent_logs(&self) -> Vec<String> {
        self.logs.lock().await.iter().cloned().collect()
    }

    pub async fn send_direct(&self, id: Uuid, msg: &ServerMsg) -> bool {
        let Ok(buf) = encode(msg) else { return false };
        if let Ok(map) = self.direct_txs.lock() {
            if let Some(ch) = map.get(&id) {
                return ch.send(buf).is_ok();
            }
        }
        false
    }

    pub async fn kick_by_id(&self, id: Uuid, reason: &str) -> bool {
        let exists = self.online.lock().await.contains_key(&id);
        if exists {
            let reason = stated(reason, "Kicked by admin");
            self.kicked.lock().await.insert(id, reason.clone());
            self.push_log(format!("[txAdmin] Kicked {id}: {reason}")).await;
        }
        exists
    }

    pub async fn ban_by_id(&self, id: Uuid, reason: &str) -> anyhow::Result<bool> {
        let target = self.online.lock().await.get(&id).cloned();
        if let Some(p) = target {
            let reason = stated(reason, "Banned by admin");
            self.db.add_ban(&p.name, &p.ip, &reason).await?;
            self.shut_out(&p, &reason).await;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Ends what a player who was just banned still has open: the game and the launcher.
    async fn shut_out(&self, p: &AdminPlayer, reason: &str) {
        self.kicked.lock().await.insert(p.id, format!("Banned: {reason}"));
        self.hub.end_sessions(&p.name, &p.ip).await;
        self.push_log(format!("[txAdmin] Banned {} ({}): {reason}", p.name, p.ip)).await;
    }

    pub async fn set_role(&self, name: &str, role: &str) -> anyhow::Result<()> {
        let clean_role = match role {
            "admin" | "moderator" | "vip" | "player" => role,
            _ => "player",
        };
        self.db.set_player_role(name, clean_role).await?;
        let mut matched_ids = Vec::new();
        {
            let mut omap = self.online.lock().await;
            for (id, p) in omap.iter_mut() {
                if fold(&p.name) == fold(name) {
                    p.role = clean_role.to_string();
                    if let Ok(mut rcache) = self.role_cache.lock() {
                        rcache.insert(*id, clean_role.to_string());
                    }
                    matched_ids.push(*id);
                }
            }
        }
        for id in matched_ids {
            let _ = self
                .send_direct(
                    id,
                    &ServerMsg::RoleAssigned {
                        role: clean_role.to_string(),
                    },
                )
                .await;
            let _ = self
                .send_direct(
                    id,
                    &ServerMsg::LuaEvent {
                        event: "rfo:role_changed".to_string(),
                        payload: clean_role.to_string(),
                    },
                )
                .await;
        }
        self.push_log(format!("[txAdmin] Set role for {name} -> {clean_role}")).await;
        Ok(())
    }

    pub async fn send_player_action(&self, id: Uuid, kind: &str, hash: u64, label: &str) -> bool {
        let revives = matches!(kind, "safe_respawn" | "respawn_here" | "heal_fix");
        if revives {
            self.grant_teleport_grace(id, 5000);
        }
        let ok = self
            .send_direct(
                id,
                &ServerMsg::ExecAction {
                    kind: kind.to_string(),
                    hash,
                    label: label.to_string(),
                },
            )
            .await;
        if ok && revives {
            // Otherwise the pending downed timer still teleports the player to the death point.
            self.lua.on_admin_revive(&id.to_string(), kind);
        }
        if ok {
            self.push_log(format!("[txAdmin] Action {kind} ({label}) -> {id}")).await;
        }
        ok
    }

    pub async fn announce(&self, text: &str) {
        let clean: String = text.chars().take(256).collect();
        self.db.record_chat("[txAdmin]", &clean).await;
        let msg = ServerMsg::Chat {
            from: "[txAdmin]".to_string(),
            text: clean.clone(),
        };
        if let Ok(buf) = encode(&msg) {
            let _ = self.tx.send(buf);
        }
        self.push_log(format!("[txAdmin] Announcement: {clean}")).await;
    }

    pub async fn reload_lua(&self) -> Vec<String> {
        let scripts = self.lua.reload(
            Path::new("resources"),
            self.tx.clone(),
            self.direct_txs.clone(),
            self.role_cache.clone(),
            self.sync_players.clone(),
            self.lua_logs.clone(),
            self.kv_store.clone(),
            self.teleport_grace.clone(),
            self.player_count.clone(),
        );
        self.push_log(format!("[txAdmin] Reloaded Lua 5.4 resources: {:?}", scripts)).await;
        scripts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::hub::{Answer, Ask, Refusal};

    async fn online(admin: &AdminState, name: &str, ip: IpAddr) -> AdminPlayer {
        let id = Uuid::new_v4();
        let state = PlayerState {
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
        let player = AdminPlayer { id, name: name.into(), ip: ip.to_string(), role: "player".into(), token: "secret".into(), state };
        admin.online.lock().await.insert(id, player.clone());
        player
    }

    #[tokio::test]
    async fn a_banned_player_leaves_the_game_and_the_launcher() {
        let admin = AdminState::for_tests();
        let ip: IpAddr = "10.0.0.7".parse().unwrap();
        let ali = online(&admin, "Ali", ip).await;
        let ask = |ask: Ask| serde_json::to_vec(&ask).unwrap();
        let sign_in = ask(Ask::SignIn { name: "Ali".into(), token: "secret".into(), create: true });
        let Answer::Welcome { session, .. } = admin.hub.answer(&sign_in, ip, &admin).await else { panic!("not signed in") };
        admin.shut_out(&ali, "spam").await;
        assert_eq!(admin.kicked.lock().await.get(&ali.id).unwrap(), "Banned: spam");
        let news = admin.hub.answer(&ask(Ask::News { session, after: 0 }), ip, &admin).await;
        assert_eq!(news, Answer::Refused { why: Refusal::SignedOut, detail: String::new() });
    }

    #[tokio::test]
    async fn the_control_panel_does_not_get_a_players_token() {
        let ali = online(&AdminState::for_tests(), "Ali", "10.0.0.7".parse().unwrap()).await;
        let shown = serde_json::to_string(&ali).unwrap();
        assert!(shown.contains("Ali") && !shown.contains("secret"), "{shown}");
    }

    #[tokio::test]
    async fn a_kick_always_says_why() {
        let admin = AdminState::for_tests();
        let ali = online(&admin, "Ali", "10.0.0.7".parse().unwrap()).await;
        for (reason, told) in [("", "Kicked by admin"), (" \n", "Kicked by admin"), (" spam ", "spam")] {
            assert!(admin.kick_by_id(ali.id, reason).await);
            assert_eq!(admin.kicked.lock().await.remove(&ali.id).unwrap(), told);
        }
        assert_eq!(stated(&"x".repeat(5000), "").len(), 200, "the bans table holds 256");
        assert!(!admin.kick_by_id(Uuid::new_v4(), "x").await);
    }
}
