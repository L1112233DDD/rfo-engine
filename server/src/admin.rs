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

#[derive(Clone, Serialize)]
pub struct AdminPlayer {
    pub id: Uuid,
    pub name: String,
    pub ip: String,
    pub role: String,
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
    pub kicked: Arc<Mutex<HashMap<Uuid, String>>>,
    pub teleport_grace: Arc< std::sync::Mutex<HashMap<Uuid, u64>> >,
    pub logs: Arc<Mutex<VecDeque<String>>>,
    pub tokens: Arc<Mutex<HashMap<String, Instant>>>,
    pub login_attempts: Arc<Mutex<HashMap<IpAddr, LoginAttemptState>>>,
    pub admin_pass: String,
    pub started_at: Instant,
}

impl AdminState {
    pub fn grant_teleport_grace(&self, id: Uuid, duration_ms: u64) {
        if let Ok(mut g) = self.teleport_grace.lock() {
            g.insert(id, rfo_shared::now_ms().saturating_add(duration_ms));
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
            self.kicked.lock().await.insert(id, reason.to_string());
            self.push_log(format!("[txAdmin] Kicked {id}: {reason}")).await;
        }
        exists
    }

    pub async fn ban_by_id(&self, id: Uuid, reason: &str) -> anyhow::Result<bool> {
        let target = self.online.lock().await.get(&id).cloned();
        if let Some(p) = target {
            self.db.add_ban(&p.name, &p.ip, reason).await?;
            self.kicked.lock().await.insert(id, format!("Banned: {reason}"));
            self.push_log(format!("[txAdmin] Banned {} ({}): {reason}", p.name, p.ip)).await;
            Ok(true)
        } else {
            Ok(false)
        }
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
            self.lua.on_admin_revive(&id.to_string());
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
