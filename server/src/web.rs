use crate::admin::{constant_time_eq, AdminPlayer, AdminState};
use crate::db::{DbBanRow, DbPlayerRow, DbStats};
use rfo_shared::{Catalog, PlayerState, MAX_PLAYERS, TICK_HZ};
use serde::{Deserialize, Deserializer, Serialize};
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tracing::{error, info, warn};
use uuid::Uuid;

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
const APP_JS: &str = include_str!("../web/app.js");
const LANDMARKS_JSON: &str = include_str!("../web/landmarks.json");

const ADMIN_HTML: &str = include_str!("../web/admin.html");
const ADMIN_CSS: &str = include_str!("../web/admin.css");
const ADMIN_JS: &str = include_str!("../web/admin.js");

#[derive(Serialize)]
struct StatusResponse {
    players: Vec<PlayerState>,
    max_players: usize,
    tick_hz: u32,
    mariadb_connected: bool,
    lua_scripts: Vec<String>,
    uptime_secs: u64,
}

#[derive(Serialize)]
struct AdminOverview {
    online: Vec<AdminPlayer>,
    max_players: usize,
    tick_hz: u32,
    mariadb_connected: bool,
    lua_scripts: Vec<String>,
    uptime_secs: u64,
    stats: DbStats,
    bans: Vec<DbBanRow>,
    history: Vec<DbPlayerRow>,
    logs: Vec<String>,
}

#[derive(Deserialize)]
struct LoginReq {
    password: String,
}

#[derive(Deserialize)]
struct KickBanReq {
    id: Uuid,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct UnbanReq {
    id: i64,
}

#[derive(Deserialize)]
struct AnnounceReq {
    text: String,
}

#[derive(Deserialize)]
struct SetRoleReq {
    name: String,
    role: String,
}

#[derive(Deserialize)]
struct PlayerActionReq {
    id: Uuid,
    kind: String,
    #[serde(deserialize_with = "deserialize_u64_flex")]
    hash: u64,
    label: String,
}

fn deserialize_u64_flex<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum U64OrStr {
        Num(u64),
        Str(String),
    }
    match U64OrStr::deserialize(deserializer)? {
        U64OrStr::Num(v) => Ok(v),
        U64OrStr::Str(s) => {
            let t = s.trim();
            if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).map_err(serde::de::Error::custom)
            } else {
                t.parse::<u64>().map_err(serde::de::Error::custom)
            }
        }
    }
}

fn web_catalog_json() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| {
        let cat = Catalog::load();
        let weapons: Vec<serde_json::Value> = cat
            .weapons
            .into_iter()
            .map(|w| {
                serde_json::json!({
                    "hash": w.hash,
                    "hash_hex": format!("0x{:016X}", w.hash),
                    "name": w.name,
                    "cat": w.cat,
                })
            })
            .collect();
        let vehicles: Vec<serde_json::Value> = cat
            .vehicles
            .into_iter()
            .map(|v| {
                serde_json::json!({
                    "hash": v.hash,
                    "hash_hex": format!("0x{:016X}", v.hash),
                    "model": v.model,
                    "name": v.name,
                    "cat": v.cat,
                })
            })
            .collect();
        serde_json::json!({ "weapons": weapons, "vehicles": vehicles }).to_string()
    })
}

pub async fn serve_web_dashboard(bind: String, admin: AdminState) {
    let listener = match TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            error!("Web dashboard bind {bind} failed: {e}");
            return;
        }
    };
    if bind.starts_with("0.0.0.0") {
        warn!(
            "Web dashboard bound on public HTTP ({bind}) without TLS; put behind an HTTPS reverse proxy (Caddy/Nginx) or SSH tunnel when transmitting admin passwords over untrusted networks"
        );
    }
    info!("Web dashboard + txAdmin listening on http://{bind}");
    let conn_limiter = Arc::new(Semaphore::new(128));

    loop {
        let Ok((mut stream, peer_addr)) = listener.accept().await else {
            continue;
        };
        let Ok(permit) = conn_limiter.clone().try_acquire_owned() else {
            continue;
        };
        let admin = admin.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(10), async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 2048];
                let header_end;
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                    if buf.len() > 16384 {
                        return;
                    }
                }

                let (method, path, content_len, auth_token) = {
                    let head = String::from_utf8_lossy(&buf[..header_end]);
                    let mut lines = head.lines();
                    let first = lines.next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_string();
                    let path = parts.next().unwrap_or("/").to_string();

                    let mut content_len = 0usize;
                    let mut auth_token = None;
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0).min(65536);
                            } else if k.eq_ignore_ascii_case("authorization") {
                                if let Some(tok) = v.trim().strip_prefix("Bearer ") {
                                    auth_token = Some(tok.trim().to_string());
                                }
                            }
                        }
                    }
                    (method, path, content_len, auth_token)
                };

                while buf.len() < header_end + content_len {
                    let Ok(n) = stream.read(&mut tmp).await else { break };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                if buf.len() < header_end + content_len {
                    return;
                }
                let body_bytes = &buf[header_end..header_end + content_len];

                let (status, content_type, body) =
                    route_request(&method, &path, peer_addr.ip(), auth_token.as_deref(), body_bytes, &admin).await;

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(body.as_bytes()).await;
            })
            .await;
        });
    }
}

async fn route_request(
    method: &str,
    path: &str,
    peer_ip: IpAddr,
    token: Option<&str>,
    body: &[u8],
    admin: &AdminState,
) -> (&'static str, &'static str, String) {
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => ("200 OK", "text/html; charset=utf-8", INDEX_HTML.to_string()),
        ("GET", "/style.css") => ("200 OK", "text/css; charset=utf-8", STYLE_CSS.to_string()),
        ("GET", "/app.js") => ("200 OK", "application/javascript; charset=utf-8", APP_JS.to_string()),
        ("GET", "/landmarks.json") => ("200 OK", "application/json; charset=utf-8", LANDMARKS_JSON.to_string()),
        ("GET", "/catalog.json") => ("200 OK", "application/json; charset=utf-8", web_catalog_json().to_string()),
        ("GET", "/admin") | ("GET", "/admin/") => ("200 OK", "text/html; charset=utf-8", ADMIN_HTML.to_string()),
        ("GET", "/admin.css") => ("200 OK", "text/css; charset=utf-8", ADMIN_CSS.to_string()),
        ("GET", "/admin.js") => ("200 OK", "application/javascript; charset=utf-8", ADMIN_JS.to_string()),
        ("GET", "/api/status") => {
            let players: Vec<PlayerState> = admin
                .online
                .lock()
                .await
                .values()
                .map(|p| p.state.clone())
                .collect();
            let payload = StatusResponse {
                players,
                max_players: MAX_PLAYERS,
                tick_hz: TICK_HZ,
                mariadb_connected: admin.db.is_connected(),
                lua_scripts: admin.lua.script_names(),
                uptime_secs: admin.started_at.elapsed().as_secs(),
            };
            ("200 OK", "application/json; charset=utf-8", serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()))
        }
        ("POST", "/api/admin/login") => {
            if let Err(retry_secs) = admin.check_login_allowed(peer_ip).await {
                return (
                    "429 Too Many Requests",
                    "application/json",
                    serde_json::json!({
                        "error": format!("محاولات كثيرة خاطئة — حاول مجدداً بعد {retry_secs} ثانية"),
                        "retry_after_secs": retry_secs
                    })
                    .to_string(),
                );
            }
            let Ok(req) = serde_json::from_slice::<LoginReq>(body) else {
                return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
            };
            let ok = constant_time_eq(req.password.as_bytes(), admin.admin_pass.as_bytes());
            admin.record_login_result(peer_ip, ok).await;
            if ok {
                let tok = admin.issue_token().await;
                admin.push_log(format!("[txAdmin] Admin login succeeded from {peer_ip}")).await;
                ("200 OK", "application/json", serde_json::json!({ "token": tok, "ttl_secs": 43200 }).to_string())
            } else {
                admin.push_log(format!("[txAdmin] Failed admin login attempt from {peer_ip}")).await;
                ("401 Unauthorized", "application/json", r#"{"error":"invalid password"}"#.into())
            }
        }
        ("POST", "/api/admin/logout") => {
            let revoked = if let Some(t) = token {
                admin.revoke_token(t).await
            } else {
                false
            };
            ("200 OK", "application/json", serde_json::json!({ "ok": revoked }).to_string())
        }
        _ if path.starts_with("/api/admin/") => {
            let authorized = match token {
                Some(t) => admin.verify_token(t).await,
                None => false,
            };
            if !authorized {
                return ("401 Unauthorized", "application/json", r#"{"error":"unauthorized"}"#.into());
            }
            match (method, path) {
                ("GET", "/api/admin/overview") => {
                    let online: Vec<AdminPlayer> = admin.online.lock().await.values().cloned().collect();
                    let (stats, bans, history, logs) = tokio::join!(
                        admin.db.stats(),
                        admin.db.list_bans(),
                        admin.db.list_players(),
                        admin.recent_logs()
                    );
                    let ov = AdminOverview {
                        online,
                        max_players: MAX_PLAYERS,
                        tick_hz: TICK_HZ,
                        mariadb_connected: admin.db.is_connected(),
                        lua_scripts: admin.lua.script_names(),
                        uptime_secs: admin.started_at.elapsed().as_secs(),
                        stats,
                        bans,
                        history,
                        logs,
                    };
                    ("200 OK", "application/json; charset=utf-8", serde_json::to_string(&ov).unwrap_or_else(|_| "{}".into()))
                }
                ("POST", "/api/admin/kick") => {
                    let Ok(req) = serde_json::from_slice::<KickBanReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    let ok = admin.kick_by_id(req.id, req.reason.as_deref().unwrap_or("Kicked by admin")).await;
                    ("200 OK", "application/json", serde_json::json!({ "ok": ok }).to_string())
                }
                ("POST", "/api/admin/ban") => {
                    let Ok(req) = serde_json::from_slice::<KickBanReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    let ok = admin.ban_by_id(req.id, req.reason.as_deref().unwrap_or("Banned by admin")).await.unwrap_or(false);
                    ("200 OK", "application/json", serde_json::json!({ "ok": ok }).to_string())
                }
                ("POST", "/api/admin/unban") => {
                    let Ok(req) = serde_json::from_slice::<UnbanReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    let ok = admin.db.unban(req.id).await.is_ok();
                    ("200 OK", "application/json", serde_json::json!({ "ok": ok }).to_string())
                }
                ("POST", "/api/admin/announce") => {
                    let Ok(req) = serde_json::from_slice::<AnnounceReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    admin.announce(&req.text).await;
                    ("200 OK", "application/json", r#"{"ok":true}"#.into())
                }
                ("POST", "/api/admin/reload-lua") => {
                    let scripts = admin.reload_lua().await;
                    ("200 OK", "application/json", serde_json::json!({ "scripts": scripts }).to_string())
                }
                ("POST", "/api/admin/set-role") => {
                    let Ok(req) = serde_json::from_slice::<SetRoleReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    let ok = admin.set_role(&req.name, &req.role).await.is_ok();
                    ("200 OK", "application/json", serde_json::json!({ "ok": ok }).to_string())
                }
                ("POST", "/api/admin/player-action") => {
                    let Ok(req) = serde_json::from_slice::<PlayerActionReq>(body) else {
                        return ("400 Bad Request", "application/json", r#"{"error":"bad request"}"#.into());
                    };
                    let ok = admin.send_player_action(req.id, &req.kind, req.hash, &req.label).await;
                    ("200 OK", "application/json", serde_json::json!({ "ok": ok }).to_string())
                }
                _ => ("404 Not Found", "application/json", r#"{"error":"not found"}"#.into()),
            }
        }
        _ => ("404 Not Found", "text/plain; charset=utf-8", "Not Found".into()),
    }
}
