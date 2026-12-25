use crate::admin::constant_time_eq;
use crate::kv::SaveError;
use anyhow::{Context, Result};
use rfo_shared::hub::Message;
use serde::Serialize;
use sqlx::mysql::MySqlPoolOptions;
use sqlx::{MySqlPool, Row};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};
use uuid::Uuid;

const DB_UNAVAILABLE: &str = "تعذر التحقق من قاعدة البيانات — حاول مجدداً بعد قليل";
const ADMIN_PROTECTED: &str = "هذا الاسم الإداري محمي ومربوط بجهاز صاحبه الأصلي";
const NAME_TAKEN: &str = "اسم اللاعب محجوز ومربوط بجهاز آخر — اختر اسماً آخر في إعدادات اللانشر";
const TOO_MANY: &str = "محاولات كثيرة — حاول مجدداً بعد قليل";
const NO_ACCOUNT: &str = "ما فيه حساب بهذا الاسم";

#[derive(Clone)]
pub struct Database {
    pool: Option<MySqlPool>,
    /// RFO_DB_URL was set: ban and auth checks must fail closed.
    configured: bool,
    /// kv_store was read and installed; before that, logins are refused and nothing is written,
    /// so state built without the saved values can never replace them.
    kv_loaded: Arc<AtomicBool>,
    /// (name, player_token) pairs from RFO_ADMIN_CLAIM.
    owner_claims: Arc<Vec<(String, String)>>,
}

fn clean_token(token: &str) -> String {
    token.trim().chars().take(64).collect()
}

/// `name:token[,name:token...]`
fn parse_owner_claims(raw: &str) -> Vec<(String, String)> {
    raw.split(',')
        .filter_map(|pair| {
            let (name, token) = pair.rsplit_once(':')?;
            let (name, token) = (name.trim(), clean_token(token));
            (!name.is_empty() && !token.is_empty()).then(|| (name.to_string(), token))
        })
        .collect()
}

/// Decides a login against an existing row. `Ok(true)` means: bind `client_tok` to the row. The owner's claim is the
/// way back in, whoever took the name: it gets in and becomes what the name is bound to, in place of a password too.
fn decide_auth(
    role: &str,
    db_tok: &str,
    last_ip: &str,
    client_tok: &str,
    ip: &str,
    owner_claim: bool,
) -> std::result::Result<bool, Denied> {
    if owner_claim {
        return Ok(db_tok != client_tok);
    }
    if db_tok.is_empty() {
        if role == "player" {
            return Ok(!client_tok.is_empty());
        }
        // A privileged row without a token is only claimable from its own recorded address;
        // the panel's placeholder 0.0.0.0 matches nobody.
        if !client_tok.is_empty() && last_ip == ip && !last_ip.is_empty() && last_ip != "0.0.0.0" {
            return Ok(true);
        }
        return Err(Denied::AdminProtected);
    }
    if !client_tok.is_empty() && constant_time_eq(db_tok.as_bytes(), client_tok.as_bytes()) {
        Ok(false)
    } else {
        Err(Denied::NameTaken)
    }
}

/// Why a name and a token do not get in, by the game or by the launcher.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Denied {
    Unavailable,
    /// Nobody has this name, and it was not to be taken.
    NoAccount,
    /// The name is bound to another token.
    NameTaken,
    /// A name with a role, bound to nobody yet.
    AdminProtected,
    TooMany,
}

impl Denied {
    /// The token was compared and is not the right one.
    pub fn is_wrong_token(self) -> bool {
        matches!(self, Denied::NameTaken | Denied::AdminProtected)
    }

    /// What the player reads in the game.
    pub fn reason(self) -> &'static str {
        match self {
            Denied::Unavailable => DB_UNAVAILABLE,
            Denied::NoAccount => NO_ACCOUNT,
            Denied::NameTaken => NAME_TAKEN,
            Denied::AdminProtected => ADMIN_PROTECTED,
            Denied::TooMany => TOO_MANY,
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct AuthedPlayer {
    /// The spelling stored in `players`, whatever case the client typed.
    pub name: String,
    pub role: String,
}

const DB_CALL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize)]
pub struct DbPlayerRow {
    pub name: String,
    pub last_ip: String,
    pub role: String,
    pub joins: i32,
    pub last_seen: String,
}

#[derive(Serialize)]
pub struct DbBanRow {
    pub id: i64,
    pub player_name: String,
    pub ip_addr: String,
    pub reason: String,
    pub created_at: String,
}

#[derive(Serialize, Default)]
pub struct DbStats {
    pub total_players: i64,
    pub total_sessions: i64,
    pub total_chats: i64,
    pub active_bans: i64,
}

impl Database {
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self { pool: None, configured: false, kv_loaded: Default::default(), owner_claims: Default::default() }
    }

    /// `claims` as in `RFO_ADMIN_CLAIM`.
    #[cfg(test)]
    pub fn owned_by(claims: &str) -> Self {
        Self { owner_claims: Arc::new(parse_owner_claims(claims)), ..Self::for_tests() }
    }

    /// `load_kv` is what first talks to the database.
    pub fn from_env() -> Self {
        let owner_claims = Arc::new(parse_owner_claims(
            &std::env::var("RFO_ADMIN_CLAIM").unwrap_or_default(),
        ));
        let mut db = Self {
            pool: None,
            configured: false,
            kv_loaded: Arc::new(AtomicBool::new(false)),
            owner_claims,
        };
        let url = match std::env::var("RFO_DB_URL") {
            Ok(v) if !v.trim().is_empty() => v,
            _ => {
                warn!("RFO_DB_URL not set; running in memory-only mode (MariaDB disabled)");
                return db;
            }
        };
        db.configured = true;

        // Lazy pool: reconnects by itself when MariaDB comes back.
        match MySqlPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy(&url)
        {
            Ok(pool) => db.pool = Some(pool),
            Err(e) => warn!("Invalid RFO_DB_URL: {e:#}; all logins will be refused"),
        }
        db
    }

    /// Names and messages are kept in a database, whether or not it answers right now.
    pub fn is_configured(&self) -> bool {
        self.configured
    }

    pub fn is_connected(&self) -> bool {
        self.pool.is_some()
    }

    pub async fn is_banned(&self, name: &str, ip: &str) -> std::result::Result<Option<String>, String> {
        let Some(pool) = &self.pool else {
            return if self.configured { Err(DB_UNAVAILABLE.into()) } else { Ok(None) };
        };
        let res = sqlx::query(
            "SELECT reason FROM bans WHERE active = 1 AND (player_name = ? OR (ip_addr != '' AND ip_addr = ?)) ORDER BY id DESC LIMIT 1"
        )
        .bind(name)
        .bind(ip)
        .fetch_optional(pool)
        .await;
        match res {
            Ok(row) => Ok(row.map(|r| r.try_get::<String, _>("reason").unwrap_or_else(|_| "Banned".into()))),
            Err(e) => {
                warn!("MariaDB ban check error: {e}");
                Err(DB_UNAVAILABLE.into())
            }
        }
    }

    pub async fn add_ban(&self, name: &str, ip: &str, reason: &str) -> Result<()> {
        let Some(pool) = &self.pool else {
            anyhow::bail!("MariaDB not connected");
        };
        sqlx::query("INSERT INTO bans (player_name, ip_addr, reason, active) VALUES (?, ?, ?, 1)")
            .bind(name)
            .bind(ip)
            .bind(reason)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn unban(&self, id: i64) -> Result<()> {
        let Some(pool) = &self.pool else {
            anyhow::bail!("MariaDB not connected");
        };
        sqlx::query("UPDATE bans SET active = 0 WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn list_bans(&self) -> Vec<DbBanRow> {
        let Some(pool) = &self.pool else { return Vec::new() };
        let Ok(rows) = sqlx::query(
            "SELECT id, player_name, ip_addr, reason, DATE_FORMAT(created_at, '%Y-%m-%d %H:%i:%s') AS ts FROM bans WHERE active = 1 ORDER BY id DESC LIMIT 100"
        )
        .fetch_all(pool)
        .await else { return Vec::new() };

        rows.into_iter()
            .map(|r| DbBanRow {
                id: r.try_get("id").unwrap_or(0),
                player_name: r.try_get("player_name").unwrap_or_default(),
                ip_addr: r.try_get("ip_addr").unwrap_or_default(),
                reason: r.try_get("reason").unwrap_or_default(),
                created_at: r.try_get("ts").unwrap_or_default(),
            })
            .collect()
    }

    pub async fn get_player_role(&self, name: &str) -> String {
        let Some(pool) = &self.pool else { return "player".into() };
        sqlx::query_scalar::<_, String>("SELECT role FROM players WHERE name = ? LIMIT 1")
            .bind(name)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "player".into())
    }

    /// `Hub::authenticate` limits how often this may be tried.
    pub async fn authenticate(
        &self,
        name: &str,
        client_token: &str,
        ip: &str,
    ) -> std::result::Result<AuthedPlayer, Denied> {
        if !self.configured {
            let token = clean_token(client_token);
            let owner = self.owner_claims.iter().any(|(n, t)| n == name && *t == token);
            let role = if owner { "admin" } else { "player" };
            return Ok(AuthedPlayer { name: name.into(), role: role.into() });
        }
        let Some(pool) = self.pool.as_ref().filter(|_| self.kv_loaded()) else {
            return Err(Denied::Unavailable);
        };
        let fail = |e: sqlx::Error| {
            warn!("MariaDB auth error: {e}");
            Denied::Unavailable
        };
        let clean_tok = clean_token(client_token);
        let select = || {
            sqlx::query("SELECT name, role, auth_token, last_ip FROM players WHERE name = ? LIMIT 1")
                .bind(name)
                .fetch_optional(pool)
        };
        let row = match select().await.map_err(fail)? {
            Some(row) => row,
            None => {
                sqlx::query(
                    "INSERT INTO players (name, last_ip, role, auth_token, joins) VALUES (?, ?, 'player', ?, 0)
                     ON DUPLICATE KEY UPDATE id = id",
                )
                .bind(name)
                .bind(ip)
                .bind(&clean_tok)
                .execute(pool)
                .await
                .map_err(fail)?;
                // Read back: another spelling of the same name may have been inserted first.
                select().await.map_err(fail)?.ok_or(Denied::Unavailable)?
            }
        };

        let stored_name: String = row.try_get("name").map_err(fail)?;
        let role: String = row.try_get("role").map_err(fail)?;
        let db_tok: String = row.try_get("auth_token").map_err(fail)?;
        let last_ip: String = row.try_get("last_ip").map_err(fail)?;

        let owner_claim = self.owner_claims.iter().any(|(n, t)| {
            n.eq_ignore_ascii_case(name) && constant_time_eq(t.as_bytes(), clean_tok.as_bytes())
        });
        if decide_auth(&role, &db_tok, &last_ip, &clean_tok, ip, owner_claim)? {
            if owner_claim && !db_tok.is_empty() {
                warn!("{stored_name} came with the token of RFO_ADMIN_CLAIM, which replaces the token or password the name had");
            }
            // Without an owner claim only an unbound row may be written.
            let res = sqlx::query("UPDATE players SET auth_token = ? WHERE name = ? AND (auth_token = '' OR ?)")
                .bind(&clean_tok)
                .bind(name)
                .bind(owner_claim)
                .execute(pool)
                .await
                .map_err(fail)?;
            if res.rows_affected() == 0 && role != "player" {
                return Err(Denied::AdminProtected);
            }
        }
        Ok(AuthedPlayer { name: stored_name, role })
    }

    /// The spelling the name is stored under.
    pub async fn stored_name(&self, name: &str) -> Result<Option<String>> {
        let pool = self.pool.as_ref().ok_or_else(|| anyhow::anyhow!("no database"))?;
        let row = sqlx::query("SELECT name FROM players WHERE name = ? LIMIT 1").bind(name).fetch_optional(pool).await?;
        Ok(row.map(|r| r.try_get("name")).transpose()?)
    }

    /// Whether `old` was the token of this name.
    pub async fn change_token(&self, name: &str, old: &str, new: &str) -> Result<bool> {
        let pool = self.pool.as_ref().ok_or_else(|| anyhow::anyhow!("no database"))?;
        let res = sqlx::query("UPDATE players SET auth_token = ? WHERE name = ? AND auth_token = ? AND auth_token != ''")
            .bind(clean_token(new))
            .bind(name)
            .bind(clean_token(old))
            .execute(pool)
            .await?;
        Ok(res.rows_affected() == 1)
    }

    /// The newest messages, oldest first. Nothing without a database.
    pub async fn recent_messages(&self, count: u32) -> Result<Vec<Message>> {
        if !self.configured {
            return Ok(Vec::new());
        }
        let pool = self.pool.as_ref().ok_or_else(|| anyhow::anyhow!("no database"))?;
        let rows = sqlx::query("SELECT id, sender, recipient, body, sent_at FROM launcher_messages ORDER BY id DESC LIMIT ?")
            .bind(count)
            .fetch_all(pool)
            .await?;
        rows.iter()
            .rev()
            .map(|r| {
                let to: String = r.try_get("recipient")?;
                Ok(Message {
                    id: r.try_get::<i64, _>("id")? as u64,
                    from: r.try_get("sender")?,
                    to: (!to.is_empty()).then_some(to),
                    text: r.try_get("body")?,
                    at: r.try_get::<i64, _>("sent_at")? as u64,
                })
            })
            .collect()
    }

    pub async fn save_message(&self, m: &Message) -> Result<()> {
        let Some(pool) = &self.pool else { return Ok(()) };
        sqlx::query("INSERT INTO launcher_messages (id, sender, recipient, body, sent_at) VALUES (?, ?, ?, ?, ?)")
            .bind(m.id as i64)
            .bind(&m.from)
            .bind(m.to.as_deref().unwrap_or(""))
            .bind(&m.text)
            .bind(m.at as i64)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn set_player_role(&self, name: &str, role: &str) -> Result<()> {
        let Some(pool) = &self.pool else {
            anyhow::bail!("MariaDB not connected");
        };
        sqlx::query(
            "INSERT INTO players (name, last_ip, role, joins) VALUES (?, '0.0.0.0', ?, 0)
             ON DUPLICATE KEY UPDATE role = VALUES(role)"
        )
        .bind(name)
        .bind(role)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn list_players(&self) -> Vec<DbPlayerRow> {
        let Some(pool) = &self.pool else { return Vec::new() };
        let Ok(rows) = sqlx::query(
            "SELECT name, last_ip, role, joins, DATE_FORMAT(last_seen, '%Y-%m-%d %H:%i:%s') AS ts FROM players ORDER BY last_seen DESC LIMIT 100"
        )
        .fetch_all(pool)
        .await else { return Vec::new() };

        rows.into_iter()
            .map(|r| DbPlayerRow {
                name: r.try_get("name").unwrap_or_default(),
                last_ip: r.try_get("last_ip").unwrap_or_default(),
                role: r.try_get("role").unwrap_or_else(|_| "player".into()),
                joins: r.try_get("joins").unwrap_or(0),
                last_seen: r.try_get("ts").unwrap_or_default(),
            })
            .collect()
    }

    pub async fn stats(&self) -> DbStats {
        let Some(pool) = &self.pool else { return DbStats::default() };
        let total_players = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM players")
            .fetch_one(pool).await.unwrap_or(0);
        let total_sessions = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions")
            .fetch_one(pool).await.unwrap_or(0);
        let total_chats = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM chat_logs")
            .fetch_one(pool).await.unwrap_or(0);
        let active_bans = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM bans WHERE active = 1")
            .fetch_one(pool).await.unwrap_or(0);
        DbStats {
            total_players,
            total_sessions,
            total_chats,
            active_bans,
        }
    }

    pub async fn record_join(&self, id: Uuid, name: &str, addr: &str) {
        let Some(pool) = &self.pool else { return };
        let id_str = id.to_string();
        let res = sqlx::query(
            "INSERT INTO players (name, last_ip, joins, last_seen)
             VALUES (?, ?, 1, CURRENT_TIMESTAMP)
             ON DUPLICATE KEY UPDATE last_ip = VALUES(last_ip), joins = joins + 1, last_seen = CURRENT_TIMESTAMP"
        )
        .bind(name)
        .bind(addr)
        .execute(pool)
        .await;
        if let Err(e) = res {
            warn!("MariaDB record_join players error: {e}");
        }

        let res2 = sqlx::query(
            "INSERT INTO sessions (session_id, player_name, ip_addr) VALUES (?, ?, ?)"
        )
        .bind(&id_str)
        .bind(name)
        .bind(addr)
        .execute(pool)
        .await;
        if let Err(e) = res2 {
            warn!("MariaDB record_join sessions error: {e}");
        }
    }

    pub async fn record_leave(&self, id: Uuid) {
        let Some(pool) = &self.pool else { return };
        let id_str = id.to_string();
        if let Err(e) = sqlx::query(
            "UPDATE sessions SET left_at = CURRENT_TIMESTAMP WHERE session_id = ?"
        )
        .bind(&id_str)
        .execute(pool)
        .await
        {
            warn!("MariaDB record_leave error: {e}");
        }
    }

    pub async fn record_chat(&self, name: &str, message: &str) {
        let Some(pool) = &self.pool else { return };
        if let Err(e) = sqlx::query(
            "INSERT INTO chat_logs (player_name, message) VALUES (?, ?)"
        )
        .bind(name)
        .bind(message)
        .execute(pool)
        .await
        {
            warn!("MariaDB record_chat error: {e}");
        }
    }

    pub fn kv_loaded(&self) -> bool {
        self.kv_loaded.load(Ordering::Acquire)
    }

    /// Call once the rows from `load_kv` are installed: opens logins and kv writes.
    pub fn mark_kv_loaded(&self) {
        self.kv_loaded.store(true, Ordering::Release);
    }

    /// Creates what is missing in the schema, then reads the saved values: once this worked, every table is there.
    pub async fn load_kv(&self) -> Result<Vec<(String, String)>> {
        let Some(pool) = &self.pool else {
            anyhow::ensure!(!self.configured, "RFO_DB_URL is invalid");
            return Ok(Vec::new());
        };
        tokio::time::timeout(DB_CALL_TIMEOUT, init_schema(pool)).await.context("schema init timed out")?.context("schema init")?;
        info!("Connected to MariaDB and verified schema");
        let rows = tokio::time::timeout(DB_CALL_TIMEOUT, sqlx::query("SELECT k, v FROM kv_store").fetch_all(pool)).await??;
        // Never skip a row: new state would replace a value this process has not seen.
        let text = |r: &sqlx::mysql::MySqlRow, col: &str| -> Result<String> {
            Ok(r.try_get(col).or_else(|_| {
                r.try_get_unchecked::<Vec<u8>, _>(col).map(|b| String::from_utf8_lossy(&b).into_owned())
            })?)
        };
        rows.iter().map(|r| Ok((text(r, "k")?, text(r, "v")?))).collect()
    }

    pub async fn save_kv(&self, k: &str, v: &str) -> std::result::Result<(), SaveError> {
        if !self.configured {
            return Ok(());
        }
        let Some(pool) = self.pool.as_ref().filter(|_| self.kv_loaded()) else {
            return Err(SaveError::Unavailable("kv_store is not loaded".into()));
        };
        let query = sqlx::query("INSERT INTO kv_store (k, v) VALUES (?, ?) ON DUPLICATE KEY UPDATE v = VALUES(v)")
            .bind(k)
            .bind(v)
            .execute(pool);
        match tokio::time::timeout(DB_CALL_TIMEOUT, query).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e @ sqlx::Error::Database(_))) => Err(SaveError::Rejected(e.to_string())),
            Ok(Err(e)) => Err(SaveError::Unavailable(e.to_string())),
            Err(_) => Err(SaveError::Unavailable("timed out".into())),
        }
    }
}

async fn init_schema(pool: &MySqlPool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS players (
            id BIGINT AUTO_INCREMENT PRIMARY KEY,
            name VARCHAR(64) NOT NULL UNIQUE,
            last_ip VARCHAR(64) NOT NULL,
            role VARCHAR(32) NOT NULL DEFAULT 'player',
            joins INT NOT NULL DEFAULT 1,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            last_seen TIMESTAMP DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    let _ = sqlx::query("ALTER TABLE players ADD COLUMN IF NOT EXISTS role VARCHAR(32) NOT NULL DEFAULT 'player'")
        .execute(pool)
        .await;
    let _ = sqlx::query("ALTER TABLE players ADD COLUMN IF NOT EXISTS auth_token VARCHAR(64) NOT NULL DEFAULT ''")
        .execute(pool)
        .await;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS sessions (
            session_id VARCHAR(64) PRIMARY KEY,
            player_name VARCHAR(64) NOT NULL,
            ip_addr VARCHAR(64) NOT NULL,
            joined_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            left_at TIMESTAMP NULL DEFAULT NULL
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS chat_logs (
            id BIGINT AUTO_INCREMENT PRIMARY KEY,
            player_name VARCHAR(64) NOT NULL,
            message VARCHAR(512) NOT NULL,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS bans (
            id BIGINT AUTO_INCREMENT PRIMARY KEY,
            player_name VARCHAR(64) NOT NULL,
            ip_addr VARCHAR(64) NOT NULL DEFAULT '',
            reason VARCHAR(256) NOT NULL DEFAULT 'Banned by admin',
            active TINYINT(1) NOT NULL DEFAULT 1,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS kv_store (
            k VARCHAR(128) PRIMARY KEY,
            v MEDIUMTEXT NOT NULL,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS launcher_messages (
            id BIGINT PRIMARY KEY,
            sender VARCHAR(64) NOT NULL,
            recipient VARCHAR(64) NOT NULL DEFAULT '',
            body VARCHAR(512) NOT NULL,
            sent_at BIGINT NOT NULL
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
    )
    .execute(pool)
    .await?;

    for ddl in [
        "CREATE INDEX IF NOT EXISTS idx_bans_name_active ON bans (player_name, active)",
        "CREATE INDEX IF NOT EXISTS idx_bans_ip_active ON bans (ip_addr, active)",
        "CREATE INDEX IF NOT EXISTS idx_players_last_seen ON players (last_seen)",
    ] {
        if let Err(e) = sqlx::query(ddl).execute(pool).await {
            warn!("MariaDB index creation failed: {e}");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privileged_row_without_token_is_not_first_come_first_served() {
        let ip = "1.2.3.4";
        for last_ip in ["0.0.0.0", "", "127.0.0.1", "5.6.7.8"] {
            assert!(decide_auth("admin", "", last_ip, "tok", ip, false).is_err(), "{last_ip}");
        }
        assert!(decide_auth("admin", "", ip, "", ip, false).is_err());
        assert_eq!(decide_auth("admin", "", ip, "tok", ip, false), Ok(true));
        assert_eq!(decide_auth("admin", "", "0.0.0.0", "tok", ip, true), Ok(true));
        assert_eq!(decide_auth("player", "", "0.0.0.0", "tok", ip, false), Ok(true));
    }

    #[test]
    fn bound_token_must_match_unless_owner_claims() {
        assert_eq!(decide_auth("admin", "abc", "x", "abc", "y", false), Ok(false));
        assert!(decide_auth("admin", "abc", "y", "zzz", "y", false).is_err());
        assert!(decide_auth("player", "abc", "y", "", "y", false).is_err());
        assert_eq!(decide_auth("admin", "stolen", "x", "mine", "y", true), Ok(true));
    }

    #[test]
    fn owner_claim_parsing() {
        assert_eq!(
            parse_owner_claims("Boss:aaa, B:C:bbb,bad,:x,y:"),
            vec![("Boss".into(), "aaa".into()), ("B:C".into(), "bbb".into())]
        );
    }

    #[tokio::test]
    async fn configured_but_unreachable_database_fails_closed() {
        let pool = MySqlPoolOptions::new()
            .acquire_timeout(Duration::from_millis(300))
            .connect_lazy("mysql://u:p@127.0.0.1:1/none")
            .unwrap();
        for pool in [Some(pool), None] {
            let db = Database {
                pool,
                configured: true,
                kv_loaded: Default::default(),
                owner_claims: Default::default(),
            };
            assert!(db.is_banned("a", "1.2.3.4").await.is_err());
            assert!(db.authenticate("a", "t", "1.2.3.4").await.is_err());
            assert!(db.load_kv().await.is_err());
            assert!(!db.kv_loaded());
            db.mark_kv_loaded();
            assert!(db.authenticate("a", "t", "1.2.3.4").await.is_err());
            assert!(matches!(db.save_kv("k", "v").await, Err(SaveError::Unavailable(_))));
        }
    }

    #[tokio::test]
    async fn without_a_database_only_the_claimed_owner_is_admin() {
        let db = Database {
            pool: None,
            configured: false,
            kv_loaded: Default::default(),
            owner_claims: Arc::new(parse_owner_claims("Boss:aaa")),
        };
        for (name, token, role) in [("Boss", "aaa", "admin"), ("Boss", "bbb", "player"), ("Boss", "", "player"), ("Ali", "aaa", "player")] {
            assert_eq!(db.authenticate(name, token, "1.2.3.4").await.unwrap().role, role, "{name}:{token}");
        }
    }
}
