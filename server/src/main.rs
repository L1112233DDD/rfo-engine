mod admin;
mod db;
mod guard;
mod hub;
mod info;
mod kv;
mod limits;
mod lua_rt;
mod web;

use admin::{AdminPlayer, AdminState};
use anyhow::{Context, Result};
use db::Database;
use guard::{is_valid_scalar, is_valid_vec3, is_valid_velocity, MoveBudget};
use kv::SyncKvStore;
use limits::{Doorway, Place};
use lua_rt::{DirectSenderMap, LuaRuntime, SyncLogQueue, SyncPlayerMap, SyncRoleMap, SyncTeleportGrace};
use rfo_shared::{
    cars, decode, decode_udp_client, encode, encode_udp_pong, encode_udp_snapshot_chunks, encode_udp_voice, now_ms,
    parse_addr, ClientMsg, EntityState, InputCmd, NetPlayer, PeerExtState, PlayerState,
    QuantizedState, ServerMsg, Snapshot, UdpClientMsg, Vec3, WorldEnvState, DEFAULT_SERVER_PORT,
    HEARTBEAT_SECS, MAX_PLAYERS, PROTOCOL_VERSION, SNAPSHOT_HISTORY, TICK_HZ, TIMEOUT_SECS,
};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{broadcast, mpsc, watch, Mutex, Semaphore};
use tracing::{error, info, warn};
use uuid::Uuid;

type Tx = broadcast::Sender<Vec<u8>>;
type UdpTokenMap = Arc<StdMutex<HashMap<u128, (Uuid, IpAddr, Arc<AtomicU64>)>>>;

/// Simultaneous TCP connections (players + pending handshakes).
const MAX_CONNECTIONS: usize = MAX_PLAYERS * 2;
/// Of these, from one address and not let in or answered yet. A full server still has room for others.
const MAX_WAITING_PER_ADDRESS: usize = MAX_PLAYERS / 2;
const MAX_FRAME_BYTES: usize = 1024 * 512;
const MAX_CARS_AT_ONCE: usize = 64;
/// The text of a script's event, client to server. A longer one is refused whole: half a text is worse than none.
const MAX_LUA_EVENT_BYTES: usize = 32 * 1024;
const MAX_HELLO_BYTES: usize = 8 * 1024;
const PAYLOAD_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
/// For a game to read why it is turned away.
const LAST_WORDS_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
struct RateBucket {
    tokens: f32,
    capacity: f32,
    refill_per_ms: f32,
    last_ms: u64,
}

impl RateBucket {
    fn new(capacity: f32, per_sec: f32, now: u64) -> Self {
        Self {
            tokens: capacity,
            capacity,
            refill_per_ms: per_sec / 1000.0,
            last_ms: now,
        }
    }

    fn allow(&mut self, now: u64) -> bool {
        let dt = now.saturating_sub(self.last_ms) as f32;
        self.last_ms = now;
        self.tokens = (self.tokens + dt * self.refill_per_ms).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
struct Peer {
    id: Uuid,
    name: String,
    addr: SocketAddr,
    role: String,
    auth_token: String,
    udp_token: u128,
    udp_addr: Option<SocketAddr>,
    udp_active_ms: Arc<AtomicU64>,
    /// Last accepted UDP State/Input: proof the client also receives our UDP.
    udp_state_ms: Arc<AtomicU64>,
    last_udp_seq: u32,
    last_udp_input_seq: u32,
    last_udp_ent_seq: HashMap<u64, u32>,
    state: PlayerState,
    /// When `state` came. `last_seen_ms` is any sign of life.
    state_ms: u64,
    last_seen_ms: u64,
    move_budget: MoveBudget,
    last_ac_log_ms: u64,
    /// Bitmask of client-triggered teleport graces already used on this connection.
    self_grace_used: u8,
    warned_stale: bool,
    rl_state: RateBucket,
    rl_chat: RateBucket,
    rl_action: RateBucket,
    rl_lua: RateBucket,
    rl_entity: RateBucket,
    rl_voice: RateBucket,
}
type Peers = Arc<Mutex<HashMap<Uuid, Peer>>>;

fn parse_persisted_world_env(s: &str) -> Option<WorldEnvState> {
    let mut parts = s.split('|');
    let hour = parts.next()?.parse::<u8>().ok()?.min(23);
    let minute = parts.next()?.parse::<u8>().ok()?.min(59);
    let weather = parts.next()?.parse::<u32>().ok()?;
    Some(WorldEnvState {
        valid: true,
        hour,
        minute,
        weather,
    })
}

#[derive(Debug, Default)]
struct World {
    tick: u32,
    entities: HashMap<u64, EntityState>,
    entity_last_ms: HashMap<u64, u64>,
    entity_dmg_guard_ms: HashMap<u64, u64>,
    next_entity_id: u64,
    snapshots: VecDeque<Snapshot>,
    world_env: WorldEnvState,
    env_authority: Option<Uuid>,
    cars: cars::Cars,
}
type SharedWorld = Arc<Mutex<World>>;

fn vehicles(news: &cars::News) -> Result<Vec<u8>> {
    encode(&ServerMsg::LuaEvent { event: cars::EVENT.into(), payload: serde_json::to_string(news)? })
}

async fn restore_world_env(kv_store: &SyncKvStore, world: &SharedWorld) {
    let saved = kv_store.lock().ok().and_then(|kv| parse_persisted_world_env(kv.get("world:env")?));
    if let Some(env) = saved {
        world.lock().await.world_env = env;
        info!(
            "Restored persisted world_env from MariaDB: {:02}:{:02} weather=0x{:X}",
            env.hour, env.minute, env.weather
        );
    }
}

/// The database was down at startup. Logins stay refused until the saved state is installed and
/// the resources that read it while loading have been reloaded.
async fn load_kv_late(admin: &AdminState, world: &SharedWorld) -> Result<()> {
    let rows = admin.db.load_kv().await?;
    let count = rows.len();
    if let Ok(mut kv) = admin.kv_store.lock() {
        kv.hydrate(rows);
    }
    restore_world_env(&admin.kv_store, world).await;
    admin.reload_lua().await;
    admin.db.mark_kv_loaded();
    info!("MariaDB is back: loaded {count} kv row(s), logins are open");
    Ok(())
}

async fn flush_kv(admin: &AdminState) -> usize {
    kv::flush(&admin.kv_store, |k, v| {
        let db = &admin.db;
        async move { db.save_kv(&k, &v).await }
    })
    .await
}

const KV_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const KV_RETRY_MAX: Duration = Duration::from_secs(15);
const KV_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(15);

/// The only task that writes `kv_store`. Once `stop` is set it makes a last attempt to save everything.
async fn run_kv_writer(admin: AdminState, world: SharedWorld, mut stop: watch::Receiver<bool>) {
    let mut delay = KV_FLUSH_INTERVAL;
    while !*stop.borrow() {
        let ok = if admin.db.kv_loaded() {
            flush_kv(&admin).await == 0
        } else {
            match load_kv_late(&admin, &world).await {
                Ok(()) => true,
                Err(e) => {
                    warn!("MariaDB kv_store load failed: {e:#}; logins stay refused, retrying");
                    false
                }
            }
        };
        delay = if ok { KV_FLUSH_INTERVAL } else { (delay * 2).clamp(Duration::from_secs(1), KV_RETRY_MAX) };
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            changed = stop.changed() => if changed.is_err() { break },
        }
    }

    let deadline = Instant::now() + KV_SHUTDOWN_DEADLINE;
    while admin.db.kv_loaded() && flush_kv(&admin).await > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let left = admin.kv_store.lock().map(|kv| kv.dirty_len()).unwrap_or(0);
    if left > 0 {
        error!("shutdown: {left} kv write(s) could not be saved to MariaDB");
    }
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = term.recv() => {}
                _ = ctrl_c() => {}
            }
        }
        Err(e) => {
            warn!("cannot listen for SIGTERM: {e}");
            ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    ctrl_c().await;
}

async fn ctrl_c() {
    if let Err(e) = tokio::signal::ctrl_c().await {
        warn!("cannot listen for Ctrl+C: {e}");
        std::future::pending::<()>().await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "rfo_server=info".into()))
        .init();

    let bind = std::env::args().nth(1).unwrap_or_else(|| format!("0.0.0.0:{DEFAULT_SERVER_PORT}"));
    let addr = parse_addr(&bind).context("invalid bind address")?;
    let listener = TcpListener::bind(addr).await.context("tcp bind failed")?;
    let udp_sock = Arc::new(UdpSocket::bind(addr).await.context("udp bind failed")?);
    let udp_port = udp_sock.local_addr().map(|a| a.port()).unwrap_or(addr.port());
    info!("RFO server v2 listening on TCP+UDP {addr} tick={TICK_HZ}Hz max={MAX_PLAYERS} proto={PROTOCOL_VERSION}");

    let peers: Peers = Arc::new(Mutex::new(HashMap::new()));
    let udp_tokens: UdpTokenMap = Arc::new(StdMutex::new(HashMap::new()));
    let online_admin: Arc<Mutex<HashMap<Uuid, AdminPlayer>>> = Arc::new(Mutex::new(HashMap::new()));
    let player_count = Arc::new(AtomicUsize::new(0));
    let world: SharedWorld = Arc::new(Mutex::new(World { next_entity_id: 1, ..Default::default() }));
    let (tx, _rx) = broadcast::channel::<Vec<u8>>(1024);
    let (tx_snap, _rx_snap) = broadcast::channel::<Vec<u8>>(512);

    let db = Database::from_env();
    let kv_store = SyncKvStore::default();
    match db.load_kv().await {
        Ok(rows) => {
            if let Ok(mut kv) = kv_store.lock() {
                kv.hydrate(rows);
            }
            db.mark_kv_loaded();
            restore_world_env(&kv_store, &world).await;
        }
        Err(e) => warn!("MariaDB kv_store load failed: {e:#}; logins are refused until it succeeds"),
    }
    let role_cache: SyncRoleMap = Arc::new(StdMutex::new(HashMap::new()));
    let direct_txs: DirectSenderMap = Arc::new(StdMutex::new(HashMap::new()));
    let sync_players: SyncPlayerMap = Arc::new(StdMutex::new(HashMap::new()));
    let lua_logs: SyncLogQueue = Arc::new(StdMutex::new(VecDeque::with_capacity(128)));
    let teleport_grace: SyncTeleportGrace = Arc::new(StdMutex::new(HashMap::new()));
    let lua = LuaRuntime::load_from_dir(
        Path::new("resources"),
        tx.clone(),
        direct_txs.clone(),
        role_cache.clone(),
        sync_players.clone(),
        lua_logs.clone(),
        kv_store.clone(),
        teleport_grace.clone(),
        player_count.clone(),
    );
    let admin_pass = std::env::var("RFO_ADMIN_PASS").unwrap_or_else(|_| Uuid::new_v4().to_string());
    if std::env::var("RFO_ADMIN_PASS").is_err() {
        warn!("RFO_ADMIN_PASS not set; generated ephemeral admin password for this session");
    }

    let admin = AdminState {
        db: db.clone(),
        lua: lua.clone(),
        tx: tx.clone(),
        player_count: player_count.clone(),
        online: online_admin.clone(),
        role_cache,
        sync_players,
        lua_logs,
        kv_store,
        direct_txs,
        hub: Default::default(),
        kicked: Arc::new(Mutex::new(HashMap::new())),
        teleport_grace,
        logs: Arc::new(Mutex::new(VecDeque::with_capacity(256))),
        tokens: Arc::new(Mutex::new(HashMap::new())),
        login_attempts: Arc::new(Mutex::new(HashMap::new())),
        admin_pass,
        started_at: Instant::now(),
    };
    admin.push_log(format!("RFO server v2 started on {addr} (tick={TICK_HZ}Hz)")).await;

    let web_bind = std::env::var("RFO_WEB_BIND").unwrap_or_else(|_| "0.0.0.0:30121".to_string());
    tokio::spawn(web::serve_web_dashboard(web_bind, admin.clone()));

    // High-priority low-latency binary UDP gameplay server (:30120/udp)
    {
        let udp_rx_sock = udp_sock.clone();
        let peers_udp = peers.clone();
        let admin_udp = admin.clone();
        let world_udp = world.clone();
        let tokens_udp = udp_tokens.clone();
        tokio::spawn(async move {
            run_udp_server(udp_rx_sock, peers_udp, admin_udp, world_udp, tokens_udp).await;
        });
    }

    let peers_tick = peers.clone();
    let admin_tick = admin.clone();
    let world_tick = world.clone();
    let tx_tick = tx.clone();
    let tx_snap_tick = tx_snap.clone();
    let udp_tick = udp_sock.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_micros(1_000_000 / TICK_HZ as u64));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(e) = tick_world(&peers_tick, &admin_tick, &world_tick, &tx_tick, &tx_snap_tick, &udp_tick).await {
                warn!("tick error: {e:#}");
            }
        }
    });

    let admin_lua_tick = admin.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(100));
        loop {
            interval.tick().await;
            admin_lua_tick.lua.on_tick(now_ms());
            let pending_logs: Vec<String> = admin_lua_tick
                .lua_logs
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            for line in pending_logs {
                admin_lua_tick.push_log(line).await;
            }
        }
    });

    let (stop_tx, stop_rx) = watch::channel(false);
    let kv_writer = tokio::spawn(run_kv_writer(admin.clone(), world.clone(), stop_rx));

    let peers_reap = peers.clone();
    let admin_reap = admin.clone();
    let tx_reap = tx.clone();
    let tokens_reap = udp_tokens.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(HEARTBEAT_SECS)).await;
            reap_stale(&peers_reap, &admin_reap, &tx_reap, &tokens_reap).await;
        }
    });

    let conn_limiter = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let doorway = Doorway::new(MAX_WAITING_PER_ADDRESS);
    let mut shutdown = std::pin::pin!(shutdown_signal());
    loop {
        let accepted = tokio::select! {
            r = listener.accept() => r,
            _ = &mut shutdown => break,
        };
        let (socket, peer_addr) = match accepted {
            Ok(v) => v,
            Err(e) => {
                error!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(place) = doorway.enter(peer_addr.ip()) else {
            warn!("{MAX_WAITING_PER_ADDRESS} connections of one address are waiting, dropping {peer_addr}");
            continue;
        };
        let Ok(permit) = conn_limiter.clone().try_acquire_owned() else {
            warn!("connection cap {MAX_CONNECTIONS} reached, dropping {peer_addr}");
            continue;
        };
        let peers = peers.clone();
        let admin = admin.clone();
        let world = world.clone();
        let tx = tx.clone();
        let tx_snap = tx_snap.clone();
        let udp_tokens = udp_tokens.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let session = handle_client(socket, peer_addr, place, udp_port, peers, udp_tokens, admin, world, tx, tx_snap);
            if let Err(e) = session.await {
                warn!("{peer_addr}: {e:#}");
            }
        });
    }

    info!("shutting down, saving pending state");
    let _ = stop_tx.send(true);
    if let Err(e) = kv_writer.await {
        error!("kv writer failed: {e}");
    }
    Ok(())
}

/// Where a voice goes: everyone else the server can reach over UDP, or only those close by.
fn voice_listeners(peers: &mut HashMap<Uuid, Peer>, from: Uuid, near: bool, now: u64) -> Vec<SocketAddr> {
    let Some(speaker) = peers.get_mut(&from) else { return Vec::new() };
    if !speaker.rl_voice.allow(now) {
        return Vec::new();
    }
    let pos = speaker.state.pos;
    peers
        .values()
        .filter(|p| p.id != from && guard::hears(near, pos, p.state.pos, p.udp_active_ms.load(Ordering::Relaxed), now))
        .filter_map(|p| p.udp_addr)
        .collect()
}

async fn run_udp_server(
    udp_sock: Arc<UdpSocket>,
    peers: Peers,
    admin: AdminState,
    world: SharedWorld,
    udp_tokens: UdpTokenMap,
) {
    let mut buf = [0u8; 2048];
    loop {
        let Ok((len, src_addr)) = udp_sock.recv_from(&mut buf).await else {
            continue;
        };
        if len < 21 {
            continue;
        }
        let Ok(msg) = decode_udp_client(&buf[..len]) else {
            continue;
        };
        let now = now_ms();
        let token = match &msg {
            UdpClientMsg::Ping { udp_token, .. }
            | UdpClientMsg::State { udp_token, .. }
            | UdpClientMsg::Input { udp_token, .. }
            | UdpClientMsg::EntityUpdate { udp_token, .. }
            | UdpClientMsg::Voice { udp_token, .. } => *udp_token,
        };
        let auth = udp_tokens.lock().ok().and_then(|m| m.get(&token).cloned());
        let Some((peer_id, peer_ip, active_atom)) = auth else {
            continue;
        };
        if !guard::same_ip(src_addr.ip(), peer_ip) {
            continue;
        }
        active_atom.store(now, Ordering::Relaxed);
        match msg {
            UdpClientMsg::Ping { client_time_us, .. } => {
                // Zero-lock bare-metal Pong response for minimum physical wire latency!
                let pong = encode_udp_pong(client_time_us, now);
                let _ = udp_sock.send_to(&pong, src_addr).await;
                if let Ok(mut map) = peers.try_lock() {
                    if let Some(p) = map.get_mut(&peer_id) {
                        p.last_seen_ms = now;
                        p.warned_stale = false;
                        p.udp_addr = Some(src_addr);
                    }
                }
            }
            UdpClientMsg::State {
                seq,
                pos,
                heading,
                health,
                in_vehicle,
                aiming,
                ext,
                env,
                ..
            } => {
                apply_peer_state(
                    peer_id,
                    Some((src_addr, seq)),
                    pos,
                    heading,
                    health,
                    in_vehicle,
                    aiming,
                    seq,
                    ext,
                    env,
                    &peers,
                    &admin,
                    &world,
                )
                .await;
            }
            UdpClientMsg::Voice { seq, near, data, .. } => {
                let listeners = voice_listeners(&mut *peers.lock().await, peer_id, near, now);
                if !listeners.is_empty() {
                    let packet = encode_udp_voice(peer_id, seq, near, &data);
                    for listener in listeners {
                        let _ = udp_sock.send_to(&packet, listener).await;
                    }
                }
            }
            UdpClientMsg::Input { cmd, .. } => {
                apply_peer_input(peer_id, Some(src_addr), cmd, &peers).await;
            }
            UdpClientMsg::EntityUpdate {
                seq,
                net_id,
                pos,
                vel,
                heading,
                health,
                weapon_hash,
                action_flags,
                target_peer,
                ..
            } => {
                apply_entity_update(
                    peer_id,
                    Some((src_addr, seq)),
                    net_id,
                    pos,
                    vel,
                    heading,
                    health,
                    weapon_hash,
                    action_flags,
                    target_peer,
                    &peers,
                    &world,
                )
                .await;
            }
        }
    }
}

async fn tick_world(
    peers: &Peers,
    admin: &AdminState,
    world: &SharedWorld,
    tx_ctrl: &Tx,
    tx_snap: &Tx,
    udp_sock: &Arc<UdpSocket>,
) -> Result<()> {
    let mut despawned_ids: Vec<u64> = Vec::new();
    let mut udp_targets: Vec<SocketAddr> = Vec::new();
    let mut has_tcp_fallback_peers = false;
    let server_time_ms = now_ms();
    let (mut players, peer_ids, in_map_peers) = {
        let mut map = peers.lock().await;
        admin.player_count.store(map.len(), Ordering::Relaxed);
        {
            let mut omap = admin.online.lock().await;
            omap.clear();
            let mut sp_guard = admin.sync_players.lock().ok();
            if let Some(ref mut sp) = sp_guard {
                sp.clear();
            }
            let rcache = admin.role_cache.lock().ok();
            for (k, v) in map.iter_mut() {
                if let Some(live_role) = rcache.as_ref().and_then(|rc| rc.get(k).cloned()) {
                    v.role = live_role;
                }
                let last_u = v.udp_active_ms.load(Ordering::Relaxed);
                if let Some(uaddr) = v.udp_addr {
                    if last_u > 0 && server_time_ms.saturating_sub(last_u) <= 4500 {
                        v.last_seen_ms = v.last_seen_ms.max(last_u);
                        udp_targets.push(uaddr);
                    }
                }
                if guard::tcp_snapshot_needed(v.udp_state_ms.load(Ordering::Relaxed), server_time_ms) {
                    has_tcp_fallback_peers = true;
                }
                if let Some(ref mut sp) = sp_guard {
                    sp.insert(*k, v.state.clone());
                }
                omap.insert(
                    *k,
                    AdminPlayer {
                        id: v.id,
                        name: v.name.clone(),
                        ip: v.addr.ip().to_string(),
                        role: v.role.clone(),
                        token: v.auth_token.clone(),
                        state: v.state.clone(),
                    },
                );
            }
        }
        let players: Vec<NetPlayer> = map
            .values()
            .map(|p| {
                let mut ext = p.state.ext.clone();
                guard::hold_if_silent(&mut ext, p.state_ms, server_time_ms);
                NetPlayer {
                    id: p.id,
                    name: p.name.clone(),
                    q: QuantizedState::from_world(
                        p.state.pos,
                        p.state.heading,
                        p.state.health,
                        p.state.in_vehicle,
                        p.state.aiming,
                    ),
                    last_input_seq: p.state.last_input_seq,
                    ext,
                }
            })
            .collect();
        let peer_ids: Vec<Uuid> = map.keys().copied().collect();
        let in_map_peers: Vec<(Uuid, Vec3)> = map
            .values()
            .filter(|p| p.state.pos.x.abs() > 1.0 || p.state.pos.y.abs() > 1.0)
            .map(|p| (p.id, p.state.pos))
            .collect();
        (players, peer_ids, in_map_peers)
    };
    let snap = {
        let mut w = world.lock().await;
        w.tick = w.tick.wrapping_add(1);
        let tick = w.tick;
        if let Some(auth_id) = w.env_authority {
            if !peer_ids.contains(&auth_id) {
                w.env_authority = None;
            }
        }

        // FiveM-style 1Hz Network Entity Ownership Migration & Stale NPC Garbage Collection
        if tick % TICK_HZ == 0 && !w.entities.is_empty() {
            let e_keys: Vec<u64> = w.entities.keys().copied().collect();
            for nid in e_keys {
                let last_ms = w.entity_last_ms.get(&nid).copied().unwrap_or(server_time_ms);
                let age_ms = server_time_ms.saturating_sub(last_ms);
                let Some(ent) = w.entities.get_mut(&nid) else { continue };
                let epos = ent.pos;
                let ent_dead = ent.health <= 0.0;
                let owner_valid = ent.owner.map_or(false, |oid| {
                    in_map_peers
                        .iter()
                        .any(|(pid, ppos)| *pid == oid && ppos.dist2(epos) <= 225.0 * 225.0)
                });
                let mut refreshed = false;
                if !owner_valid {
                    let mut best: Option<(Uuid, f32)> = None;
                    for &(pid, ppos) in &in_map_peers {
                        let d2 = ppos.dist2(epos);
                        if d2 <= 185.0 * 185.0 && best.map_or(true, |(_, bd2)| d2 < bd2) {
                            best = Some((pid, d2));
                        }
                    }
                    if let Some((new_owner, _)) = best {
                        ent.owner = Some(new_owner);
                        refreshed = true;
                    } else if in_map_peers.is_empty() || age_ms > 10_000 {
                        despawned_ids.push(nid);
                        continue;
                    }
                }
                if refreshed {
                    w.entity_last_ms.insert(nid, server_time_ms);
                }
                let dead_timeout = ent_dead && age_ms > 18_000;
                if age_ms > 25_000 || dead_timeout {
                    despawned_ids.push(nid);
                }
            }
            for &nid in &despawned_ids {
                w.entities.remove(&nid);
                w.entity_last_ms.remove(&nid);
                w.entity_dmg_guard_ms.remove(&nid);
            }
        }

        for p in &mut players {
            w.cars.tell(p.id, &mut p.ext, server_time_ms);
        }
        if tick % (TICK_HZ / 4) == 0 {
            let near: Vec<Vec3> = in_map_peers.iter().map(|(_, pos)| *pos).collect();
            let news = w.cars.tick(&near, server_time_ms);
            if !news.is_empty() {
                let _ = tx_ctrl.send(vehicles(&news)?);
            }
        }

        let entities: Vec<EntityState> = w.entities.values().cloned().collect();
        let snap = Snapshot {
            tick,
            server_time_ms,
            players,
            entities,
            your_last_input_seq: 0,
            world_env: w.world_env,
        };
        w.snapshots.push_back(snap.clone());
        while w.snapshots.len() > SNAPSHOT_HISTORY {
            w.snapshots.pop_front();
        }
        snap
    };
    for nid in despawned_ids {
        let _ = tx_ctrl.send(encode(&ServerMsg::EntityDespawn { net_id: nid })?);
    }
    if !udp_targets.is_empty() {
        let chunks = encode_udp_snapshot_chunks(&snap);
        for uaddr in &udp_targets {
            for pkt in &chunks {
                let _ = udp_sock.send_to(pkt, uaddr).await;
            }
        }
    }
    if has_tcp_fallback_peers {
        let _ = tx_snap.send(encode(&ServerMsg::Snapshot(snap))?);
    }
    Ok(())
}

async fn reap_stale(peers: &Peers, admin: &AdminState, tx: &Tx, udp_tokens: &UdpTokenMap) {
    let mut warn_list: Vec<(Uuid, String, u64)> = Vec::new();
    let mut dead: Vec<(Uuid, String, u128)> = Vec::new();
    let now = now_ms();
    let warn_threshold_ms = (TIMEOUT_SECS * 1000) / 2;
    {
        let mut map = peers.lock().await;
        map.retain(|_, p| {
            let last_u = p.udp_active_ms.load(Ordering::Relaxed);
            let effective_seen = p.last_seen_ms.max(last_u);
            let silence_ms = now.saturating_sub(effective_seen);
            let stale = silence_ms > TIMEOUT_SECS * 1000;
            if stale {
                dead.push((p.id, p.name.clone(), p.udp_token));
            } else if silence_ms >= warn_threshold_ms && !p.warned_stale {
                p.warned_stale = true;
                warn_list.push((p.id, p.name.clone(), silence_ms / 1000));
            }
            !stale
        });
        admin.player_count.store(map.len(), Ordering::Relaxed);
    }
    for (wid, wname, secs) in warn_list {
        warn!("heartbeat warning: {wname} ({wid}) silent for {secs}s — sending keepalive probe");
        admin
            .push_log(format!("[heartbeat-warn] {wname} silent for {secs}s (timeout at {TIMEOUT_SECS}s)"))
            .await;
        let _ = admin
            .send_direct(
                wid,
                &ServerMsg::Pong {
                    client_time_ms: now,
                    server_time_ms: now,
                },
            )
            .await;
    }
    if !dead.is_empty() {
        for (id, _, utok) in &dead {
            admin.online.lock().await.remove(id);
            admin.kicked.lock().await.insert(*id, "Connection timed out".to_string());
            if let Ok(mut utmap) = udp_tokens.lock() {
                utmap.remove(utok);
            }
            if let Ok(mut dmap) = admin.direct_txs.lock() {
                dmap.remove(id);
            }
            if let Ok(mut rmap) = admin.role_cache.lock() {
                rmap.remove(id);
            }
            if let Ok(mut tg) = admin.teleport_grace.lock() {
                tg.remove(id);
            }
        }
    }
    for (id, name, _) in dead {
        info!("timeout {name} ({id})");
        admin.push_log(format!("[-] {name} timed out")).await;
        admin.db.record_leave(id).await;
        admin.lua.on_player_leave(&id.to_string(), &name);
        let _ = tx.send(encode(&ServerMsg::PlayerLeft { id, name }).unwrap());
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_client(
    socket: TcpStream,
    addr: SocketAddr,
    place: Place,
    udp_port: u16,
    peers: Peers,
    udp_tokens: UdpTokenMap,
    admin: AdminState,
    world: SharedWorld,
    tx: Tx,
    tx_snap: Tx,
) -> Result<()> {
    socket.set_nodelay(true).ok();
    let (mut reader, mut socket) = socket.into_split();
    // 5-second strict pre-Hello timeout prevents idle socket / port-scanner task leaks!
    let mut prefix = [0u8; 4];
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        reader.read_exact(&mut prefix).await.context("read len")?;
        if let Some(post) = info::is_http(&prefix) {
            return Ok(Err(post));
        }
        read_payload(&mut reader, prefix, MAX_HELLO_BYTES).await.map(Ok)
    })
    .await
    .context("hello handshake timeout")??;
    let first = match first {
        Ok(first) => first,
        Err(post) => {
            let exchange = async {
                let request = info::read_request(&mut reader, post).await?;
                let body = match (post, request.path.as_str()) {
                    (false, "/info.json") => {
                        let players = peers.lock().await.values().map(|p| p.name.clone()).collect();
                        let details = info::details(players, admin.started_at.elapsed(), hub::realm(&admin));
                        Some(serde_json::to_string(&details)?)
                    }
                    (true, rfo_shared::hub::PATH) => {
                        Some(serde_json::to_string(&admin.hub.answer(&request.body, addr.ip(), &admin).await)?)
                    }
                    _ => None,
                };
                info::reply(&mut socket, body).await
            };
            return tokio::time::timeout(HTTP_TIMEOUT, exchange).await.context("launcher request timeout")?;
        }
    };
    info!("incoming {addr}");
    let (name, protocol, client_token) = match decode::<ClientMsg>(&first).context("invalid hello")? {
        ClientMsg::Hello {
            protocol,
            name,
            token,
            ..
        } => (sanitize_name(&name), protocol, token),
        _ => anyhow::bail!("expected Hello"),
    };
    if protocol != PROTOCOL_VERSION {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            write_frame(
                &mut socket,
                &encode(&ServerMsg::Rejected {
                    reason: format!("protocol mismatch server={PROTOCOL_VERSION} client={protocol}"),
                })?,
            ),
        )
        .await;
        anyhow::bail!("protocol mismatch");
    }

    let ip_str = addr.ip().to_string();
    let ban = match admin.db.is_banned(&name, &ip_str).await {
        Ok(b) => b.map(|reason| format!("Banned: {reason}")),
        Err(e) => Some(e),
    };
    if let Some(reason) = ban {
        admin.push_log(format!("[ban-block] {name} ({ip_str}): {reason}")).await;
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            write_frame(
                &mut socket,
                &encode(&ServerMsg::Rejected {
                    reason: reason.clone(),
                })?,
            ),
        )
        .await;
        anyhow::bail!("banned player {name}");
    }

    // From here on `name` is the stored spelling: Lua keys saved state by it.
    let (name, role) = match admin.hub.authenticate(&name, &client_token, true, addr.ip(), &admin.db).await {
        Ok(p) => (sanitize_name(&p.name), p.role),
        Err(denied) => {
            let deny_reason = denied.reason();
            admin
                .push_log(format!("[auth-block] Rejected '{name}' from {ip_str}: {deny_reason}"))
                .await;
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                write_frame(
                    &mut socket,
                    &encode(&ServerMsg::Rejected {
                        reason: deny_reason.into(),
                    })?,
                ),
            )
            .await;
            anyhow::bail!("auth denied for {name}: {deny_reason}");
        }
    };

    let id = Uuid::new_v4();
    let udp_token: u128 = Uuid::new_v4().as_u128();
    let udp_active_ms = Arc::new(AtomicU64::new(0));
    let udp_state_ms = Arc::new(AtomicU64::new(0));
    let (direct_tx, mut direct_rx) = mpsc::unbounded_channel::<Vec<u8>>();

    // Perform capacity & duplicate-name check WITHOUT holding `peers` mutex across any network `.await`!
    let mut reject_reason: Option<String> = None;
    let mut ghost_to_kick: Option<Uuid> = None;
    {
        let mut map = peers.lock().await;
        if let Some(existing) = map.values().find(|p| kv::fold(&p.name) == kv::fold(&name)) {
            let same_owner = existing.addr.ip() == addr.ip()
                || (!client_token.is_empty()
                    && !existing.auth_token.is_empty()
                    && admin::constant_time_eq(existing.auth_token.as_bytes(), client_token.as_bytes()));
            if same_owner {
                ghost_to_kick = Some(existing.id);
            } else {
                reject_reason = Some("اسم اللاعب مستخدم حالياً في السيرفر".into());
            }
        }
        if reject_reason.is_none() && ghost_to_kick.is_none() && map.len() >= MAX_PLAYERS {
            reject_reason = Some("server full".into());
        }
        if reject_reason.is_none() {
            if let Some(gid) = ghost_to_kick {
                if let Some(old_p) = map.remove(&gid) {
                    if let Ok(mut utm) = udp_tokens.lock() {
                        utm.remove(&old_p.udp_token);
                    }
                }
            }
            let st = PlayerState {
                id,
                name: name.clone(),
                pos: Default::default(),
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: PeerExtState::default(),
            };
            let join_ms = now_ms();
            map.insert(
                id,
                Peer {
                    id,
                    name: name.clone(),
                    addr,
                    role: role.clone(),
                    auth_token: client_token.clone(),
                    udp_token,
                    udp_addr: None,
                    udp_active_ms: udp_active_ms.clone(),
                    udp_state_ms: udp_state_ms.clone(),
                    last_udp_seq: 0,
                    last_udp_input_seq: 0,
                    last_udp_ent_seq: HashMap::new(),
                    state: st.clone(),
                    state_ms: join_ms,
                    last_seen_ms: join_ms,
                    move_budget: MoveBudget::default(),
                    last_ac_log_ms: 0,
                    self_grace_used: 0,
                    warned_stale: false,
                    rl_state: RateBucket::new(160.0, 120.0, join_ms),
                    rl_chat: RateBucket::new(5.0, 1.0, join_ms),
                    rl_action: RateBucket::new(12.0, 4.0, join_ms),
                    rl_lua: RateBucket::new(60.0, 45.0, join_ms),
                    rl_entity: RateBucket::new(180.0, 240.0, join_ms),
                    rl_voice: RateBucket::new(25.0, 55.0, join_ms),
                },
            );
            admin.player_count.store(map.len(), Ordering::Relaxed);
            if let Ok(mut utm) = udp_tokens.lock() {
                utm.insert(udp_token, (id, addr.ip(), udp_active_ms.clone()));
            }
            if let Ok(mut rmap) = admin.role_cache.lock() {
                rmap.insert(id, role.clone());
            }
            if let Ok(mut dmap) = admin.direct_txs.lock() {
                dmap.insert(id, direct_tx);
            }
            admin.online.lock().await.insert(
                id,
                AdminPlayer {
                    id,
                    name: name.clone(),
                    ip: ip_str.clone(),
                    role: role.clone(),
                    token: client_token,
                    state: st,
                },
            );
        }
    }

    if let Some(gid) = ghost_to_kick {
        admin.kicked.lock().await.insert(gid, "Reconnected from new session".into());
    }
    if let Some(reason) = reject_reason {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            write_frame(&mut socket, &encode(&ServerMsg::Rejected { reason: reason.clone() })?),
        )
        .await;
        anyhow::bail!("rejected: {reason}");
    }
    drop(place);

    let mut rx_ctrl = tx.subscribe();
    let mut rx_snap = tx_snap.subscribe();

    admin.db.record_join(id, &name, &ip_str).await;
    admin.lua.on_player_join(&id.to_string(), &name);
    admin.push_log(format!("[+] {name} ({ip_str}) [role={role}] joined")).await;

    let welcome = ServerMsg::Welcome {
        id,
        tick_hz: TICK_HZ,
        max_players: MAX_PLAYERS,
        server_time_ms: now_ms(),
        udp_port,
        udp_token: format!("{udp_token:032x}"),
        voice: true,
    };
    let session = async {
        write_frame(&mut socket, &encode(&welcome)?).await?;
        write_frame(&mut socket, &encode(&ServerMsg::RoleAssigned { role: role.clone() })?).await?;
        if let Some(resources) = admin.lua.client_resources() {
            write_frame(&mut socket, &encode(&resources)?).await?;
        }
        let standing = world.lock().await.cars.whole();
        write_frame(&mut socket, &vehicles(&standing)?).await?;
        let _ = tx.send(encode(&ServerMsg::PlayerJoined {
            id,
            name: name.clone(),
        })?);
        info!("{name} ({id}) joined from {addr}");

        // Framing lives in its own task: `read_exact` is not cancel-safe inside `select!`.
        let (in_tx, mut in_rx) = mpsc::channel::<Result<Vec<u8>>>(64);
        let reader_task = tokio::spawn(async move {
            loop {
                let frame = read_frame(&mut reader, MAX_FRAME_BYTES).await;
                let failed = frame.is_err();
                if in_tx.send(frame).await.is_err() || failed {
                    break;
                }
            }
        });
        let res = client_loop(
            &mut socket,
            &mut in_rx,
            id,
            &name,
            &udp_state_ms,
            &peers,
            &admin,
            &world,
            &tx,
            &mut rx_ctrl,
            &mut rx_snap,
            &mut direct_rx,
        )
        .await;
        reader_task.abort();
        res
    };
    let result: Result<()> = session.await;

    if let Ok(mut utm) = udp_tokens.lock() {
        utm.remove(&udp_token);
    }

    let mut leave_despawns: Vec<u64> = Vec::new();
    let remaining: Vec<(Uuid, Vec3)> = {
        let mut map = peers.lock().await;
        map.remove(&id);
        admin.player_count.store(map.len(), Ordering::Relaxed);
        map.values()
            .filter(|p| p.state.pos.x.abs() > 1.0 || p.state.pos.y.abs() > 1.0)
            .map(|p| (p.id, p.state.pos))
            .collect()
    };
    {
        let mut w = world.lock().await;
        let now_leave = now_ms();
        let owned_ids: Vec<u64> = w
            .entities
            .iter()
            .filter_map(|(&nid, e)| if e.owner == Some(id) { Some(nid) } else { None })
            .collect();
        for nid in owned_ids {
            if let Some(ent) = w.entities.get_mut(&nid) {
                let mut best: Option<(Uuid, f32)> = None;
                for &(pid, ppos) in &remaining {
                    let d2 = ppos.dist2(ent.pos);
                    if d2 <= 200.0 * 200.0 && best.map_or(true, |(_, bd2)| d2 < bd2) {
                        best = Some((pid, d2));
                    }
                }
                if let Some((new_owner, _)) = best {
                    ent.owner = Some(new_owner);
                    w.entity_last_ms.insert(nid, now_leave);
                } else {
                    w.entities.remove(&nid);
                    w.entity_last_ms.remove(&nid);
                    w.entity_dmg_guard_ms.remove(&nid);
                    leave_despawns.push(nid);
                }
            }
        }
    }
    for nid in leave_despawns {
        let _ = tx.send(encode(&ServerMsg::EntityDespawn { net_id: nid })?);
    }
    if let Ok(mut dmap) = admin.direct_txs.lock() {
        dmap.remove(&id);
    }
    if let Ok(mut rmap) = admin.role_cache.lock() {
        rmap.remove(&id);
    }
    if let Ok(mut tg) = admin.teleport_grace.lock() {
        tg.remove(&id);
    }
    admin.online.lock().await.remove(&id);
    admin.kicked.lock().await.remove(&id);
    admin.db.record_leave(id).await;
    admin.lua.on_player_leave(&id.to_string(), &name);
    admin.push_log(format!("[-] {name} left")).await;
    let _ = tx.send(encode(&ServerMsg::PlayerLeft {
        id,
        name: name.clone(),
    })?);
    info!("{name} ({id}) left");
    result
}

/// Ends a session with its reason. A game drops what it has not read once the connection is closed, so the server
/// waits until the game has read the reason and closed it.
async fn turn_away(socket: &mut OwnedWriteHalf, in_rx: &mut mpsc::Receiver<Result<Vec<u8>>>, reason: &str) {
    let Ok(frame) = encode(&ServerMsg::Rejected { reason: reason.into() }) else { return };
    if write_frame(socket, &frame).await.is_ok() {
        let closed = async { while let Some(Ok(_)) = in_rx.recv().await {} };
        let _ = tokio::time::timeout(LAST_WORDS_TIMEOUT, closed).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn client_loop(
    socket: &mut OwnedWriteHalf,
    in_rx: &mut mpsc::Receiver<Result<Vec<u8>>>,
    id: Uuid,
    name: &str,
    udp_state_ms: &Arc<AtomicU64>,
    peers: &Peers,
    admin: &AdminState,
    world: &SharedWorld,
    tx: &Tx,
    rx_ctrl: &mut broadcast::Receiver<Vec<u8>>,
    rx_snap: &mut broadcast::Receiver<Vec<u8>>,
    direct_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>,
) -> Result<()> {
    let mut kick_check = tokio::time::interval(Duration::from_secs(1));
    let mut warned_unreadable = false;
    loop {
        // Bind first so the `kicked` guard is not held across the socket write.
        let kicked = admin.kicked.lock().await.remove(&id);
        if let Some(reason) = kicked {
            turn_away(socket, in_rx, &reason).await;
            anyhow::bail!("kicked: {reason}");
        }
        tokio::select! {
            _ = kick_check.tick() => {}
            frame = in_rx.recv() => {
                let payload = frame.context("reader closed")??;
                match decode::<ClientMsg>(&payload) {
                    Ok(msg) => handle_msg(id, name, msg, peers, admin, world, tx, socket).await?,
                    // A number the game could not work out arrives as `null`: no reason to end the session.
                    Err(e) if !warned_unreadable => {
                        warned_unreadable = true;
                        warn!("{name} ({id}): message not understood, skipped: {e:#}");
                    }
                    Err(_) => {}
                }
            }
            d = direct_rx.recv() => {
                match d {
                    Some(buf) => write_frame(socket, &buf).await.context("write direct")?,
                    None => {
                        if !admin.kicked.lock().await.contains_key(&id) {
                            anyhow::bail!("direct channel closed");
                        }
                    }
                }
            }
            b = rx_ctrl.recv() => {
                match b {
                    Ok(buf) => {
                        tokio::time::timeout(Duration::from_secs(5), socket.write_all(&buf))
                            .await
                            .context("write ctrl timeout")?
                            .context("write ctrl")?;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!("{name} ({id}) lagged ctrl channel by {skipped} frames");
                        let standing = world.lock().await.cars.whole();
                        write_frame(socket, &vehicles(&standing)?).await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        anyhow::bail!("broadcast closed");
                    }
                }
            }
            s = rx_snap.recv() => {
                match s {
                    Ok(buf) => {
                        // TCP snapshots continue until the client proves it receives UDP.
                        if guard::tcp_snapshot_needed(udp_state_ms.load(Ordering::Relaxed), now_ms()) {
                            tokio::time::timeout(Duration::from_secs(5), socket.write_all(&buf))
                                .await
                                .context("write snap timeout")?
                                .context("write snap")?;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => anyhow::bail!("snap broadcast closed"),
                }
            }
        }
    }
}

async fn apply_peer_input(
    id: Uuid,
    udp_src: Option<SocketAddr>,
    cmd: InputCmd,
    peers: &Peers,
) {
    let now = now_ms();
    let mut map = peers.lock().await;
    if let Some(p) = map.get_mut(&id) {
        p.last_seen_ms = now;
        p.warned_stale = false;
        if let Some(src) = udp_src {
            if !guard::seq_is_newer(cmd.seq, p.last_udp_input_seq) {
                return;
            }
            p.last_udp_input_seq = cmd.seq;
            p.udp_addr = Some(src);
            p.udp_state_ms.store(now, Ordering::Relaxed);
        }
        if !p.rl_state.allow(now) {
            return;
        }
        p.state.last_input_seq = cmd.seq;
        let dt_clamped = cmd.dt_ms.clamp(1, 200) as f32;
        let mx = (cmd.move_x.clamp(-1000, 1000) as f32) / 1000.0;
        let my = (cmd.move_y.clamp(-1000, 1000) as f32) / 1000.0;
        let len = (mx * mx + my * my).sqrt();
        let (nx, ny) = if len > 1.0 { (mx / len, my / len) } else { (mx, my) };
        let step = (0.012 * dt_clamped).min(2.4);
        let next_x = p.state.pos.x + nx * step;
        let next_y = p.state.pos.y + ny * step;
        if next_x.is_finite() && next_y.is_finite() {
            p.state.pos.x = next_x.clamp(-50_000.0, 50_000.0);
            p.state.pos.y = next_y.clamp(-50_000.0, 50_000.0);
        }
        p.state.heading = (cmd.yaw_cdeg as f32 / 100.0).rem_euclid(360.0);
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_peer_state(
    id: Uuid,
    udp_meta: Option<(SocketAddr, u32)>,
    pos: Vec3,
    heading: f32,
    health: f32,
    in_vehicle: bool,
    aiming: bool,
    seq: u32,
    mut ext: PeerExtState,
    env: Option<WorldEnvState>,
    peers: &Peers,
    admin: &AdminState,
    world: &SharedWorld,
) {
    if !is_valid_vec3(pos) || !is_valid_scalar(heading, 36_000.0) || !is_valid_scalar(health, 100_000.0) {
        return;
    }
    guard::sanitize_ext(&mut ext);
    let now = now_ms();
    let live_role = admin
        .role_cache
        .lock()
        .ok()
        .and_then(|rc| rc.get(&id).cloned());
    let has_tp_grace = admin
        .teleport_grace
        .lock()
        .ok()
        .and_then(|tg| tg.get(&id).copied())
        .map(|until| now <= until)
        .unwrap_or(false);

    let is_admin_peer;
    let mut ac_warning: Option<String> = None;
    let in_map = pos.x.abs() > 1.0 || pos.y.abs() > 1.0;
    {
        let mut map = peers.lock().await;
        if let Some(p) = map.get_mut(&id) {
            p.last_seen_ms = now;
            p.warned_stale = false;
            if let Some((uaddr, useq)) = udp_meta {
                if !guard::seq_is_newer(useq, p.last_udp_seq) {
                    return;
                }
                p.last_udp_seq = useq;
                p.udp_addr = Some(uaddr);
                p.udp_state_ms.store(now, Ordering::Relaxed);
            }
            if let Some(lr) = live_role {
                p.role = lr;
            }
            is_admin_peer = p.role == "admin";
            if !p.rl_state.allow(now) {
                return;
            }

            let mut accepted_pos = pos;
            if in_map {
                if is_admin_peer || has_tp_grace {
                    p.move_budget.trust(pos, now);
                } else {
                    let (allowed_pos, clamped) = p.move_budget.apply(pos, now);
                    accepted_pos = allowed_pos;
                    if let Some((jump, max)) = clamped {
                        if now.saturating_sub(p.last_ac_log_ms) >= 2000 {
                            p.last_ac_log_ms = now;
                            ac_warning = Some(format!(
                                "[anti-cheat] Clamped unverified teleport from {} ({jump:.0}m, budget {max:.0}m)",
                                p.name
                            ));
                        }
                    }
                }
            }

            p.state.pos = accepted_pos;
            p.state.heading = heading.rem_euclid(360.0);
            p.state.health = health.clamp(0.0, 100.0);
            p.state.in_vehicle = in_vehicle;
            p.state.aiming = aiming;
            p.state.last_input_seq = seq;
            p.state.ext = ext;
            p.state_ms = now;
        } else {
            return;
        }
    }
    if let Some(wmsg) = ac_warning {
        warn!("{wmsg}");
        admin.push_log(wmsg).await;
    }
    if in_map {
        if let Some(ev) = env {
            if ev.valid && ev.hour < 24 && ev.minute < 60 {
                let mut persist_str = None;
                {
                    let mut w = world.lock().await;
                    let take_auth = match w.env_authority {
                        None => true,
                        Some(cur) if cur == id => true,
                        Some(_) => is_admin_peer && !w.world_env.valid,
                    };
                    if take_auth {
                        let changed = !w.world_env.valid
                            || w.world_env.hour != ev.hour
                            || w.world_env.minute != ev.minute
                            || w.world_env.weather != ev.weather;
                        w.env_authority = Some(id);
                        w.world_env = ev;
                        if changed {
                            persist_str = Some(format!("{}|{}|{}", ev.hour, ev.minute, ev.weather));
                        }
                    }
                }
                if let Some(val) = persist_str {
                    if let Ok(mut kvs) = admin.kv_store.lock() {
                        kvs.set("world:env", val);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_entity_update(
    id: Uuid,
    udp_meta: Option<(SocketAddr, u32)>,
    net_id: u64,
    pos: Vec3,
    vel: Vec3,
    heading: f32,
    health: f32,
    weapon_hash: u32,
    action_flags: u16,
    target_peer: Option<Uuid>,
    peers: &Peers,
    world: &SharedWorld,
) {
    if !is_valid_vec3(pos)
        || !is_valid_velocity(vel)
        || !is_valid_scalar(heading, 36_000.0)
        || !is_valid_scalar(health, 100_000.0)
    {
        return;
    }
    let now = now_ms();
    {
        let mut map = peers.lock().await;
        if let Some(p) = map.get_mut(&id) {
            p.last_seen_ms = now;
            p.warned_stale = false;
            if let Some((uaddr, useq)) = udp_meta {
                if let Some(&prev_s) = p.last_udp_ent_seq.get(&net_id) {
                    if !guard::seq_is_newer(useq, prev_s) {
                        return;
                    }
                }
                if p.last_udp_ent_seq.len() > 256 {
                    p.last_udp_ent_seq.clear();
                }
                p.last_udp_ent_seq.insert(net_id, useq);
                p.udp_addr = Some(uaddr);
            }
            if !p.rl_entity.allow(now) {
                return;
            }
        } else {
            return;
        }
    }
    let mut w = world.lock().await;
    let guard_until = w.entity_dmg_guard_ms.get(&net_id).copied().unwrap_or(0);
    if let Some(ent) = w.entities.get_mut(&net_id) {
        if ent.owner.is_none() {
            ent.owner = Some(id);
        }
        if ent.owner == Some(id) {
            let jump = ent.pos.dist2(pos).sqrt();
            if jump <= 125.0 {
                ent.pos = pos;
            }
            ent.vel = vel;
            ent.heading = heading.rem_euclid(360.0);
            ent.weapon_hash = weapon_hash;
            ent.target_peer = target_peer;
            let clamped_h = health.clamp(0.0, ent.max_health.max(100.0));
            if now <= guard_until {
                ent.health = ent.health.min(clamped_h);
            } else {
                ent.health = clamped_h;
            }
            let mut flags = action_flags;
            if ent.health <= 0.0 {
                flags |= 256;
            }
            ent.action_flags = flags;
            w.entity_last_ms.insert(net_id, now);
        }
    }
}

async fn handle_msg(
    id: Uuid,
    name: &str,
    msg: ClientMsg,
    peers: &Peers,
    admin: &AdminState,
    world: &SharedWorld,
    tx: &Tx,
    socket: &mut OwnedWriteHalf,
) -> Result<()> {
    match msg {
        ClientMsg::Heartbeat { client_time_ms, .. } => {
            touch(id, peers).await;
            let pong = ServerMsg::Pong {
                client_time_ms,
                server_time_ms: now_ms(),
            };
            write_frame(socket, &encode(&pong)?).await?;
        }
        ClientMsg::Input { cmd, .. } => {
            apply_peer_input(id, None, cmd, peers).await;
        }
        ClientMsg::State {
            pos,
            heading,
            health,
            in_vehicle,
            aiming,
            seq,
            ext,
            env,
            ..
        } => {
            apply_peer_state(
                id, None, pos, heading, health, in_vehicle, aiming, seq, ext, env, peers, admin,
                world,
            )
            .await;
        }
        ClientMsg::Chat { text, .. } => {
            let now = now_ms();
            {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_chat.allow(now) {
                        return Ok(());
                    }
                }
            }
            let clean = text.chars().take(256).collect::<String>();
            if clean.trim().is_empty() {
                return Ok(());
            }
            // The line goes on at once: a database that does not answer holds up its own record only.
            let (db, who, line) = (admin.db.clone(), name.to_string(), clean.clone());
            tokio::spawn(async move { db.record_chat(&who, &line).await });
            admin.lua.on_chat(name, &clean);
            admin.push_log(format!("[chat] {name}: {clean}")).await;
            let _ = tx.send(encode(&ServerMsg::Chat {
                from: name.to_string(),
                text: clean,
            })?);
        }
        ClientMsg::RequestAction { kind, hash, label, .. } => {
            let now = now_ms();
            {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_action.allow(now) {
                        return Ok(());
                    }
                }
            }
            // Live authoritative role check from role_cache (instant revocation!) with DB fallback
            let cached_role = admin.role_cache.lock().ok().and_then(|rc| rc.get(&id).cloned());
            let role = match cached_role {
                Some(r) => r,
                None => admin.db.get_player_role(name).await,
            };
            if let Some(p) = peers.lock().await.get_mut(&id) {
                p.role = role.clone();
            }
            let allowed = match role.as_str() {
                "admin" => true,
                "moderator" => kind == "spawn_vehicle" || kind == "give_weapon",
                "vip" => kind == "spawn_vehicle",
                _ => false,
            };
            if allowed {
                admin.send_player_action(id, &kind, hash, &label).await;
            } else {
                admin.push_log(format!("[role-denied] {name} (role={role}) tried {kind} ({label})")).await;
                let _ = admin
                    .send_direct(
                        id,
                        &ServerMsg::ExecAction {
                            kind: "notify".into(),
                            hash: 0,
                            label: format!("RFO: تحتاج رتبة Admin لهذه الميزة (رتبتك الحالية: {role})"),
                        },
                    )
                    .await;
            }
        }
        ClientMsg::LuaEvent { event, payload, .. } => {
            let now = now_ms();
            let clean_ev: String = event.chars().take(128).collect();
            if payload.len() > MAX_LUA_EVENT_BYTES && clean_ev != cars::EVENT {
                warn!("{name} ({id}): event '{clean_ev}' refused, {} bytes is over {MAX_LUA_EVENT_BYTES}", payload.len());
                return Ok(());
            }
            let clean_pl: String = payload.clone();
            // Client-triggered grace: once per connection per event, otherwise it disables the clamp.
            let grace_bit: u8 = match clean_ev.as_str() {
                "char:query_saved" => 1,
                "char:confirm_spawn" => 2,
                _ => 0,
            };
            let mut grant_grace = false;
            {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_lua.allow(now) {
                        return Ok(());
                    }
                    grant_grace = grace_bit != 0 && p.self_grace_used & grace_bit == 0;
                    p.self_grace_used |= grace_bit;
                }
            }
            if grant_grace {
                admin.grant_teleport_grace(id, 30_000);
            }
            match clean_ev.as_str() {
                "phone:send" => {
                    if !peers.lock().await.get_mut(&id).is_some_and(|p| p.rl_chat.allow(now)) {
                        admin.send_event(id, "phone:refused", "too_many".into());
                    } else {
                        // On its own: without the database the answer takes seconds, and meanwhile nothing else,
                        // neither a hit nor a respawn, would reach this game.
                        let (admin, name) = (admin.clone(), name.to_string());
                        let clean_pl: String = clean_pl.chars().take(4096).collect();
                        tokio::spawn(async move {
                            if let Some(why) = admin.hub.send_from_game(&name, &clean_pl, &admin).await {
                                admin.send_event(id, "phone:refused", why.into());
                            } else if let Some(news) = admin.hub.news_for_game(&name, &admin).await {
                                admin.send_event(id, "phone:messages", news);
                            }
                        });
                    }
                }
                "phone:news" => {
                    if let Some(news) = admin.hub.news_for_game(name, admin).await {
                        admin.send_event(id, "phone:messages", news);
                    }
                }
                cars::EVENT => {
                    // Not the shortened one: a look lists all parts of a vehicle.
                    let Ok(said) = serde_json::from_str::<cars::News>(&payload) else { return Ok(()) };
                    let Some(from) = peers.lock().await.get(&id).map(|p| p.state.pos) else { return Ok(()) };
                    let mut w = world.lock().await;
                    let told = said.left.into_iter().take(MAX_CARS_AT_ONCE);
                    let (left, refused): (Vec<_>, Vec<_>) = told.partition(|l| w.cars.stand(id, from, l, now));
                    let looks = said.looks.into_iter().take(MAX_CARS_AT_ONCE);
                    let looks = looks.filter(|l| refused.iter().all(|r| r.id != l.id) && w.cars.dress(id, l, now)).collect();
                    let forget = said.forget.into_iter().filter(|v| w.cars.gone(id, *v, now)).collect();
                    let wrecks = said.wrecks.into_iter().filter(|v| w.cars.wreck(id, from, *v, now)).collect();
                    let news = cars::News { by: id, left, forget, wrecks, looks, ..Default::default() };
                    if !news.is_empty() {
                        let _ = tx.send(vehicles(&news)?);
                    }
                }
                _ => admin.lua.on_net_event(&id.to_string(), name, &clean_ev, &clean_pl),
            }
        }
        ClientMsg::EntitySpawn {
            local_tag,
            kind,
            model_hash,
            pos,
            heading,
            health,
            max_health,
            weapon_hash,
            ..
        } => {
            if !is_valid_vec3(pos) || !heading.is_finite() || !health.is_finite() || !max_health.is_finite() {
                return Ok(());
            }
            if pos.x.abs() < 1.0 && pos.y.abs() < 1.0 {
                return Ok(());
            }
            let now = now_ms();
            {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_entity.allow(now) {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
            }

            let mut evicted_id: Option<u64> = None;
            let (bind_msg, spawn_entity) = {
                let mut w = world.lock().await;
                // Deduplicate against already-networked NPC/Vehicle at the same spot (<= 3.2m)
                if let Some(existing) = w.entities.values().find(|e| {
                    e.kind == kind
                        && e.pos.dist2(pos) <= 10.24
                        && (e.model_hash == 0
                            || model_hash == 0
                            || (e.model_hash as u32) == (model_hash as u32))
                }) {
                    let bmsg = ServerMsg::EntityBind {
                        local_tag,
                        net_id: existing.net_id,
                        owner: existing.owner,
                    };
                    (bmsg, None)
                } else {
                    if w.entities.len() >= 128 {
                        if let Some((&oldest_id, _)) = w.entity_last_ms.iter().min_by_key(|(_, &ts)| ts) {
                            w.entities.remove(&oldest_id);
                            w.entity_last_ms.remove(&oldest_id);
                            w.entity_dmg_guard_ms.remove(&oldest_id);
                            evicted_id = Some(oldest_id);
                        }
                    }
                    let net_id = w.next_entity_id.max(1);
                    w.next_entity_id = net_id.wrapping_add(1).max(1);
                    let max_h = max_health.clamp(100.0, 5000.0);
                    let hp = health.clamp(0.0, max_h);
                    let entity = EntityState {
                        net_id,
                        kind,
                        owner: Some(id),
                        pos,
                        heading: heading.rem_euclid(360.0),
                        health: hp,
                        max_health: max_h,
                        model_hash,
                        vel: Vec3::default(),
                        weapon_hash,
                        action_flags: if hp <= 0.0 { 256 } else { 0 },
                        target_peer: None,
                    };
                    w.entities.insert(net_id, entity.clone());
                    w.entity_last_ms.insert(net_id, now);
                    let bmsg = ServerMsg::EntityBind {
                        local_tag,
                        net_id,
                        owner: Some(id),
                    };
                    (bmsg, Some(entity))
                }
            };

            if let Some(old_id) = evicted_id {
                let _ = tx.send(encode(&ServerMsg::EntityDespawn { net_id: old_id })?);
            }
            write_frame(socket, &encode(&bind_msg)?).await?;
            if let Some(entity) = spawn_entity {
                let _ = tx.send(encode(&ServerMsg::EntitySpawn { entity })?);
            }
        }
        ClientMsg::EntityUpdate {
            net_id,
            pos,
            vel,
            heading,
            health,
            weapon_hash,
            action_flags,
            target_peer,
            ..
        } => {
            apply_entity_update(
                id,
                None,
                net_id,
                pos,
                vel,
                heading,
                health,
                weapon_hash,
                action_flags,
                target_peer,
                peers,
                world,
            )
            .await;
        }
        ClientMsg::EntityDamage {
            net_id,
            damage,
            weapon_hash,
            ..
        } => {
            if !damage.is_finite() || damage <= 0.0 {
                return Ok(());
            }
            let now = now_ms();
            let (attacker_pos, attacker_in_veh) = {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_entity.allow(now) {
                        return Ok(());
                    }
                    let in_map = p.state.pos.x.abs() > 1.0 || p.state.pos.y.abs() > 1.0;
                    if !in_map || p.state.health <= 0.5 {
                        return Ok(());
                    }
                    (p.state.pos, p.state.in_vehicle)
                } else {
                    return Ok(());
                }
            };
            let is_melee = !attacker_in_veh && rfo_shared::is_unarmed(weapon_hash);
            let max_range = if is_melee { 15.0 } else { 380.0 };
            let max_dmg = if is_melee { 90.0 } else { 500.0 };

            let dmg_msg = {
                let mut w = world.lock().await;
                let updated = if let Some(ent) = w.entities.get_mut(&net_id) {
                    let dist = attacker_pos.dist2(ent.pos).sqrt();
                    if dist > max_range {
                        None
                    } else {
                        let dmg = damage.clamp(1.0, max_dmg);
                        ent.health = (ent.health - dmg).max(0.0);
                        if ent.health <= 0.0 {
                            ent.action_flags |= 256;
                        }
                        Some((ent.health, dmg))
                    }
                } else {
                    None
                };
                if let Some((new_hp, dmg)) = updated {
                    w.entity_last_ms.insert(net_id, now);
                    w.entity_dmg_guard_ms.insert(net_id, now + 650);
                    Some(ServerMsg::EntityDamaged {
                        net_id,
                        health: new_hp,
                        damage: dmg,
                        attacker: Some(id),
                        weapon_hash,
                    })
                } else {
                    None
                }
            };
            if let Some(m) = dmg_msg {
                let _ = tx.send(encode(&m)?);
            }
        }
        ClientMsg::EntityDespawn { net_id, .. } => {
            let now = now_ms();
            let is_admin_peer = {
                let mut map = peers.lock().await;
                if let Some(p) = map.get_mut(&id) {
                    p.last_seen_ms = now;
                    p.warned_stale = false;
                    if !p.rl_entity.allow(now) {
                        return Ok(());
                    }
                    p.role == "admin"
                } else {
                    return Ok(());
                }
            };
            let removed = {
                let mut w = world.lock().await;
                let can_remove = w
                    .entities
                    .get(&net_id)
                    .map_or(false, |e| e.owner == Some(id) || is_admin_peer);
                if can_remove {
                    w.entities.remove(&net_id);
                    w.entity_last_ms.remove(&net_id);
                    w.entity_dmg_guard_ms.remove(&net_id);
                    true
                } else {
                    false
                }
            };
            if removed {
                let _ = tx.send(encode(&ServerMsg::EntityDespawn { net_id })?);
            }
        }
        ClientMsg::Disconnect { .. } => anyhow::bail!("client disconnect"),
        ClientMsg::Hello { .. } => {}
    }
    Ok(())
}

async fn touch(id: Uuid, peers: &Peers) {
    if let Some(p) = peers.lock().await.get_mut(&id) {
        p.last_seen_ms = now_ms();
        p.warned_stale = false;
    }
}
/// Waits indefinitely for the next length prefix (the reaper handles silent peers),
/// but the payload must follow within `PAYLOAD_TIMEOUT`.
async fn read_frame(socket: &mut OwnedReadHalf, max_len: usize) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    socket.read_exact(&mut len_buf).await.context("read len")?;
    read_payload(socket, len_buf, max_len).await
}
async fn read_payload(socket: &mut OwnedReadHalf, prefix: [u8; 4], max_len: usize) -> Result<Vec<u8>> {
    let len = u32::from_le_bytes(prefix) as usize;
    if len == 0 || len > max_len {
        anyhow::bail!("bad frame len {len}");
    }
    let mut payload = vec![0u8; len];
    tokio::time::timeout(PAYLOAD_TIMEOUT, socket.read_exact(&mut payload))
        .await
        .context("read payload timeout")?
        .context("read payload")?;
    Ok(payload)
}
async fn write_frame(socket: &mut OwnedWriteHalf, buf: &[u8]) -> Result<()> {
    tokio::time::timeout(WRITE_TIMEOUT, socket.write_all(buf))
        .await
        .context("write frame timeout")?
        .context("write frame")?;
    Ok(())
}
fn sanitize_name(name: &str) -> String {
    let s: String = name.trim().chars().take(32).filter(|c| !c.is_control()).collect();
    if s.is_empty() {
        "Player".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server without a database, and one accepted connection for every `join`.
    struct Rig {
        listener: TcpListener,
        admin: AdminState,
        peers: Peers,
        world: SharedWorld,
        doorway: Doorway,
        /// Of its own, and nothing is sent on it: a game here only reads when it waits for something, and with this
        /// many snapshots its connection would soon be stuck.
        snapshots: Tx,
    }

    impl Rig {
        async fn new() -> Self {
            Self {
                listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
                admin: AdminState::for_tests(),
                peers: Default::default(),
                world: Default::default(),
                doorway: Doorway::new(MAX_WAITING_PER_ADDRESS),
                snapshots: broadcast::channel(1).0,
            }
        }

        async fn run_for(&self, ms: u64) {
            let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
            let nobody = broadcast::channel(1).0;
            for _ in 0..ms / 10 {
                tick_world(&self.peers, &self.admin, &self.world, &self.admin.tx, &nobody, &udp).await.unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// How the snapshot after the next tick shows the only player's vehicle.
        async fn shown_vehicle(&self) -> (f32, Vec3, f32) {
            self.run_for(10).await;
            let world = self.world.lock().await;
            let ext = &world.snapshots.back().unwrap().players[0].ext;
            (ext.veh_pos.x, ext.vel, ext.veh_speed)
        }

        async fn join(&self, name: &str) -> (Game, Uuid) {
            let mut game = Game { socket: TcpStream::connect(self.listener.local_addr().unwrap()).await.unwrap(), got: Vec::new() };
            let (socket, addr) = self.listener.accept().await.unwrap();
            let tx = self.admin.tx.clone();
            let place = self.doorway.enter("203.0.113.9".parse().unwrap()).expect("no place left");
            tokio::spawn(handle_client(
                socket,
                addr,
                place,
                0,
                self.peers.clone(),
                Default::default(),
                self.admin.clone(),
                self.world.clone(),
                tx,
                self.snapshots.clone(),
            ));
            game.send(&ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: name.into(), build: String::new(), token: "t".into() }).await;
            let ServerMsg::Welcome { id, .. } = game.next().await else { panic!("not let in") };
            (game, id)
        }
    }

    /// Reads like the bridge: everything that is there, and a closed connection ends it before the messages are looked at.
    struct Game {
        socket: TcpStream,
        got: Vec<u8>,
    }

    impl Game {
        async fn send(&mut self, msg: &ClientMsg) {
            self.socket.write_all(&encode(msg).unwrap()).await.unwrap();
        }

        async fn next(&mut self) -> ServerMsg {
            loop {
                if let Some(len) = self.got.first_chunk::<4>().map(|len| 4 + u32::from_le_bytes(*len) as usize) {
                    if self.got.len() >= len {
                        let frame: Vec<u8> = self.got.drain(..len).collect();
                        return decode(&frame[4..]).unwrap();
                    }
                }
                self.socket.readable().await.unwrap();
                loop {
                    let mut chunk = [0u8; 4096];
                    match self.socket.try_read(&mut chunk) {
                        Ok(0) => panic!("the connection was closed before the message was read"),
                        Ok(n) => self.got.extend_from_slice(&chunk[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        }

        async fn rejection(&mut self) -> String {
            loop {
                if let ServerMsg::Rejected { reason } = self.next().await {
                    return reason;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_kicked_game_can_read_why() {
        let rig = Rig::new().await;
        let (mut game, id) = rig.join("Ali").await;
        assert!(rig.admin.kick_by_id(id, "spam").await);
        // The next frame of the game comes later than the server's answer.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(game.rejection().await, "spam");
        drop(game);
        for _ in 0..200 {
            if rig.peers.lock().await.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the player stayed after the game closed the connection");
    }

    /// At the wheel of vehicle `veh_id`.
    fn driving(id: Uuid, veh_id: u64) -> ClientMsg {
        let pos = Vec3 { x: 100.0, y: 200.0, z: 5.0 };
        ClientMsg::State {
            id,
            ack_tick: 0,
            seq: 1,
            pos,
            heading: 0.0,
            health: 100.0,
            in_vehicle: true,
            aiming: false,
            ext: PeerExtState { veh_id, veh_claim: 1, veh_model: 7, veh_seat: -1, veh_pos: pos, ..Default::default() },
            env: None,
        }
    }

    async fn vehicle_news(game: &mut Game) -> cars::News {
        let news = async {
            loop {
                if let ServerMsg::LuaEvent { event, payload } = game.next().await {
                    if event == cars::EVENT {
                        return serde_json::from_str(&payload).unwrap();
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), news).await.expect("no word about vehicles")
    }

    #[tokio::test]
    async fn players_who_were_let_in_do_not_stand_in_the_doorway() {
        let rig = Rig::new().await;
        let mut games = Vec::new();
        for i in 0..MAX_WAITING_PER_ADDRESS + 2 {
            games.push(rig.join(&format!("n{i}")).await);
        }
        assert_eq!(rig.peers.lock().await.len(), games.len());
        assert!(MAX_CONNECTIONS - MAX_PLAYERS > MAX_WAITING_PER_ADDRESS, "a full server still answers others");
    }

    #[tokio::test]
    async fn a_car_stops_when_its_drivers_game_falls_silent() {
        let rig = Rig::new().await;
        let (mut ali, id) = rig.join("Ali").await;
        let mut said = driving(id, 40);
        let speed = Vec3 { x: 30.0, y: 0.0, z: 0.0 };
        if let ClientMsg::State { ext, .. } = &mut said {
            (ext.vel, ext.veh_speed) = (speed, 30.0);
        }
        ali.send(&said).await;
        let moving = async { while rig.shown_vehicle().await != (100.0, speed, 30.0) {} };
        tokio::time::timeout(Duration::from_secs(5), moving).await.expect("the car never moved");
        // Still connected, but nothing new about the player.
        for _ in 0..6 {
            ali.send(&ClientMsg::Heartbeat { id, client_time_ms: 7 }).await;
            rig.run_for(50).await;
        }
        assert_eq!(rig.shown_vehicle().await, (100.0, Vec3::default(), 0.0));
    }

    #[tokio::test]
    async fn a_vehicle_left_behind_stays_for_everybody() {
        let rig = Rig::new().await;
        let (mut ali, ali_id) = rig.join("Ali").await;
        let (mut sara, _) = rig.join("Sara").await;
        assert_eq!(vehicle_news(&mut sara).await, cars::News { whole: true, ..Default::default() });
        ali.send(&driving(ali_id, 40)).await;
        rig.run_for(300).await;
        ali.send(&driving(ali_id, 41)).await;
        rig.run_for(1000).await;
        let left: Vec<u64> = vehicle_news(&mut sara).await.left.iter().map(|l| l.id).collect();
        assert_eq!(left, [40]);
        // Also for whoever comes later, and until its last driver says that it is gone.
        let (mut noor, noor_id) = rig.join("Noor").await;
        let news = vehicle_news(&mut noor).await;
        assert_eq!((news.whole, news.left[0].id, news.left[0].pos.x), (true, 40, 100.0));
        let gone = |id| ClientMsg::LuaEvent { id, event: cars::EVENT.into(), payload: r#"{"forget":[40]}"#.into() };
        noor.send(&gone(noor_id)).await;
        rig.run_for(100).await;
        assert_eq!(rig.world.lock().await.cars.left().len(), 1, "not hers to say");
        ali.send(&gone(ali_id)).await;
        assert_eq!(vehicle_news(&mut noor).await, cars::News { by: ali_id, forget: vec![40], ..Default::default() });
        // He leaves the server: the other one stays as well.
        drop(ali);
        rig.run_for(1000).await;
        assert_eq!(vehicle_news(&mut noor).await.left[0].id, 41);
    }

    #[tokio::test]
    async fn a_vehicle_looks_the_same_to_everybody() {
        let rig = Rig::new().await;
        let (mut ali, ali_id) = rig.join("Ali").await;
        let (mut sara, sara_id) = rig.join("Sara").await;
        vehicle_news(&mut sara).await;
        ali.send(&driving(ali_id, 40)).await;
        rig.run_for(300).await;
        // Longer than what scripts may send.
        let parts: Vec<u32> = (0..250).map(|i| u32::MAX - i).collect();
        let looks: Vec<_> = [40, 41].map(|id| cars::Look { id, parts: parts.clone(), plate: "SMSM".into(), dirt: 0.5 }).into();
        let say = |id| {
            let payload = serde_json::to_string(&cars::News { looks: looks.clone(), ..Default::default() }).unwrap();
            assert!(payload.len() > 4096);
            ClientMsg::LuaEvent { id, event: cars::EVENT.into(), payload }
        };
        ali.send(&say(ali_id)).await;
        let news = vehicle_news(&mut sara).await;
        assert_eq!((news.by, &news.looks), (ali_id, &looks));
        sara.send(&say(sara_id)).await;
        rig.run_for(100).await;
        let (mut noor, _) = rig.join("Noor").await;
        let mut known = vehicle_news(&mut noor).await.looks;
        known.sort_by_key(|l| l.id);
        assert_eq!(known, looks, "also for whoever comes later");
    }

    #[tokio::test]
    async fn the_streets_of_one_game_are_everybodys() {
        let rig = Rig::new().await;
        let (mut ali, ali_id) = rig.join("Ali").await;
        let (mut sara, _) = rig.join("Sara").await;
        vehicle_news(&mut sara).await;
        ali.send(&driving(ali_id, 40)).await;
        rig.run_for(300).await;
        let spot = |id, x| cars::Left {
            id,
            claim: 1,
            model: 7,
            pos: Vec3 { x, y: 230.0, z: 5.0 },
            rot: Vec3::default(),
            street: true,
        };
        let look = |id| cars::Look { id, parts: vec![1, 2], ..Default::default() };
        // The second one stands in the first.
        let said = cars::News {
            left: vec![spot(50, 100.0), spot(51, 101.0)],
            looks: vec![look(50), look(51)],
            ..Default::default()
        };
        let payload = serde_json::to_string(&said).unwrap();
        ali.send(&ClientMsg::LuaEvent { id: ali_id, event: cars::EVENT.into(), payload }).await;
        let news = vehicle_news(&mut sara).await;
        assert_eq!((news.left, news.looks), (vec![spot(50, 100.0)], vec![look(50)]));
    }

    #[tokio::test]
    async fn the_older_of_two_sessions_is_told_about_the_newer() {
        let rig = Rig::new().await;
        let (mut old, _) = rig.join("Ali").await;
        let (_new, id) = rig.join("ali").await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(old.rejection().await, "Reconnected from new session");
        assert_eq!(rig.peers.lock().await.keys().copied().collect::<Vec<_>>(), [id]);
    }

    #[tokio::test]
    async fn a_message_nobody_understands_does_not_end_the_session() {
        let rig = Rig::new().await;
        let (mut game, id) = rig.join("Ali").await;
        let odd = br#"{"SomethingNew":{"x":null}}"#;
        game.socket.write_all(&(odd.len() as u32).to_le_bytes()).await.unwrap();
        game.socket.write_all(odd).await.unwrap();
        game.send(&ClientMsg::Heartbeat { id, client_time_ms: 7 }).await;
        loop {
            if let ServerMsg::Pong { client_time_ms, .. } = game.next().await {
                assert_eq!(client_time_ms, 7);
                return;
            }
        }
    }

    #[tokio::test]
    async fn a_message_waiting_for_the_database_does_not_hold_up_the_game() {
        let rig = Rig::new().await;
        let (mut game, id) = rig.join("Ali").await;
        let waiting = rig.admin.hub.busy().await;
        game.send(&ClientMsg::LuaEvent { id, event: "phone:send".into(), payload: "\nhello".into() }).await;
        game.send(&ClientMsg::Heartbeat { id, client_time_ms: 7 }).await;
        let pong = async { while !matches!(game.next().await, ServerMsg::Pong { client_time_ms: 7, .. }) {} };
        tokio::time::timeout(Duration::from_secs(2), pong).await.expect("the game got nothing while the message waited");
        drop(waiting);
        loop {
            if let ServerMsg::LuaEvent { event, payload } = game.next().await {
                assert_eq!(event, "phone:messages");
                assert!(payload.ends_with("\thello"), "{payload}");
                return;
            }
        }
    }
}
