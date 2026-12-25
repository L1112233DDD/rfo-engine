use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use uuid::Uuid;

pub mod cars;
pub mod hub;

/// Values extracted from D:\63ahg-rflop (scanned 2026-12-21).
pub mod extracted {
    pub const GAME_ROOT: &str = r"D:\63ahg-rflop\Game";
    pub const ENGINE_ROOT: &str = r"D:\63ahg-rflop\Engine";
    pub const ENGINE_BIN: &str = r"D:\63ahg-rflop\Engine\bin";
    pub const GAME_EXE: &str = r"D:\63ahg-rflop\Game\game_scarlett_master.exe";
    pub const GAME_EXE_NAME: &str = "game_scarlett_master.exe";
    pub const GAME_EXE_ID: &str = "GTAO";
    pub const GAME_EXE_BYTES: u64 = 120_181_760;
    pub const ENGINE_EXE: &str = r"D:\63ahg-rflop\Engine\bin\GTA VI.exe";
    pub const ENGINE_EXE_NAME: &str = "GTA VI.exe";
    pub const ENGINE_EXE_BYTES: u64 = 18_104_320;
    pub const SMSM_LOADER: &str = r"D:\63ahg-rflop\Game\SMSM_Loader.exe";
    pub const ODEN_MODMENU_GAME: &str = r"D:\63ahg-rflop\Game\oden_modmenu.dll";
    pub const ODEN_MODMENU_ENGINE: &str = r"D:\63ahg-rflop\Engine\bin\oden_modmenu.dll";
    pub const BINDINGS_INI: &str = r"D:\63ahg-rflop\Game\bindings.ini";
    pub const CONTROLS_INI: &str = r"D:\63ahg-rflop\Engine\controls.ini";
    pub const OPTISCALER_INI: &str = r"D:\63ahg-rflop\Engine\bin\OptiScaler.ini";
    pub const GAME_CONFIG_XML: &str = r"D:\63ahg-rflop\Game\MicrosoftGame.Config";
    pub const TITLE_ID: &str = "7952987A";
    pub const STORE_ID: &str = "9NL3WWNZLZZN";
    pub const MSA_APP_ID: &str = "000000004060F900";
    pub const IDENTITY_NAME: &str = "RockstarGamesInc.28872443D20A7";
    pub const IDENTITY_PUBLISHER: &str = "CN=3164F9C2-2C28-4832-BBE3-A642A4EF0054";
    pub const IDENTITY_VERSION: &str = "1.0.2.1";
    pub const DISPLAY_NAME: &str = "Grand Theft Auto VI";
    pub const PUBLISHER_DISPLAY: &str = "Rockstar Games";
    pub const TARGET_DEVICE_FAMILY: &str = "Scarlett";
    pub const DEFAULT_FRAME_RATE: u32 = 60;
    pub const DEFAULT_CONSOLE_PROFILE: &str = "series-s";
    pub const DEFAULT_CACHE_DIR: &str = r"E:\GTA VI\Engine\cache";
    pub const DEFAULT_DATA_DIR: &str = r"E:\GTA VI\Engine\data";
    pub const RPF_ARCHIVES: &[&str] = &[
        "anim.rpf","appdata0.rpf","audio.rpf","common.rpf","data.rpf","levels.rpf",
        "movies.rpf","navmeshes.rpf","packs.rpf","script.rpf","shaders.rpf","textures.rpf",
    ];
}

pub const PROTOCOL_VERSION: u16 = 2;
pub const DEFAULT_SERVER_PORT: u16 = 30120;
pub const TICK_HZ: u32 = 60;
pub const TICK_MS: u64 = 1000 / TICK_HZ as u64;
pub const MAX_PLAYERS: usize = 32;
pub const HEARTBEAT_SECS: u64 = 3;
pub const TIMEOUT_SECS: u64 = 45;
pub const SNAPSHOT_HISTORY: usize = 128; // ~2.1s at 60Hz
pub const INTERP_DELAY_MS: u64 = 35;     // ultra-low-latency 60Hz UDP interpolation buffer
pub const MAX_INTEREST_DIST: f32 = 600.0; // meters/units radius for interest
pub const WORLD_CELL_SIZE: f32 = 150.0;  // interest grid cell
pub const UDP_MAGIC: [u8; 4] = *b"RFU2";
pub const UDP_MTU_SAFE_BYTES: usize = 1280; // PPPoE / FTTH fragmentation-free ceiling

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RfoConfig {
    pub game_root: String,
    pub engine_root: String,
    pub game_exe: String,
    pub engine_exe: String,
    pub smsm_loader: String,
    pub bindings_ini: String,
    pub controls_ini: String,
    pub optiscaler_ini: String,
    pub server_addr: String,
    pub player_name: String,
    #[serde(default)]
    pub player_token: String,
    pub auto_inject_bridge: bool,
    pub extra_dlls: Vec<String>,
    /// The launcher's saved servers, offered inside the game. Written when it starts the game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<ServerEntry>,
    /// Reads and replicates worn items through game functions verified for build 1794606036.
    #[serde(default = "default_true")]
    pub sync_clothing: bool,
}
fn default_true() -> bool { true }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerEntry { pub name: String, pub addr: String }
impl Default for RfoConfig {
    fn default() -> Self {
        Self {
            game_root: extracted::GAME_ROOT.into(),
            engine_root: extracted::ENGINE_ROOT.into(),
            game_exe: extracted::GAME_EXE.into(),
            engine_exe: extracted::ENGINE_EXE.into(),
            smsm_loader: extracted::SMSM_LOADER.into(),
            bindings_ini: extracted::BINDINGS_INI.into(),
            controls_ini: extracted::CONTROLS_INI.into(),
            optiscaler_ini: extracted::OPTISCALER_INI.into(),
            server_addr: format!("127.0.0.1:{DEFAULT_SERVER_PORT}"),
            player_name: "Player".into(),
            player_token: String::new(),
            auto_inject_bridge: true,
            extra_dlls: vec![extracted::ODEN_MODMENU_GAME.into()],
            servers: Vec::new(),
            sync_clothing: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
pub struct Vec3 { pub x: f32, pub y: f32, pub z: f32 }
impl Vec3 {
    pub fn lerp(self, other: Vec3, t: f32) -> Vec3 {
        let t = t.clamp(0.0, 1.0);
        Vec3 { x: self.x + (other.x - self.x) * t, y: self.y + (other.y - self.y) * t, z: self.z + (other.z - self.z) * t }
    }
    pub fn dist2(self, other: Vec3) -> f32 {
        let dx = self.x - other.x; let dy = self.y - other.y; let dz = self.z - other.z;
        dx*dx + dy*dy + dz*dz
    }
}

/// Quantized state for compact wire format (position in cm, heading in centideg).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct QuantizedState {
    pub x_cm: i32,
    pub y_cm: i32,
    pub z_cm: i32,
    pub yaw_cdeg: i16,
    pub health: u8,   // 0..=100
    pub flags: u8,    // bit0=in_vehicle, bit1=on_foot, bit2=aiming
}
impl QuantizedState {
    pub fn from_world(pos: Vec3, heading: f32, health: f32, in_vehicle: bool, aiming: bool) -> Self {
        let mut flags = 0u8;
        if in_vehicle { flags |= 1; } else { flags |= 2; }
        if aiming { flags |= 4; }
        Self {
            x_cm: (pos.x * 100.0).round() as i32,
            y_cm: (pos.y * 100.0).round() as i32,
            z_cm: (pos.z * 100.0).round() as i32,
            yaw_cdeg: heading_to_cdeg(heading),
            health: health.clamp(0.0, 100.0).round() as u8,
            flags,
        }
    }
    pub fn to_world(self) -> (Vec3, f32, f32) {
        (Vec3 { x: self.x_cm as f32 / 100.0, y: self.y_cm as f32 / 100.0, z: self.z_cm as f32 / 100.0 }, (self.yaw_cdeg as f32 / 100.0).rem_euclid(360.0), self.health as f32)
    }
}

/// Wire heading is an `i16` in centidegrees, so it is stored wrapped to -180..=180.
fn heading_to_cdeg(heading: f32) -> i16 {
    let mut h = heading.rem_euclid(360.0);
    if h > 180.0 {
        h -= 360.0;
    }
    (h * 100.0).round() as i16
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PeerExtState {
    #[serde(default)]
    pub model_hash: u64,
    #[serde(default)]
    pub weapon_hash: u32,
    #[serde(default)]
    pub move_mode: u8, // 0=idle, 1=walk, 2=run, 3=sprint, 4=swim
    #[serde(default)]
    pub action_flags: u16, // 1=jump,2=climb,4=duck,8=aim,16=shoot,32=reload,64=melee,128=ragdoll,256=downed,512=scenario,1024=dodge
    #[serde(default)]
    pub scenario_hash: u32,
    #[serde(default)]
    pub aim_target: Vec3,
    #[serde(default)]
    pub veh_model: u64,
    #[serde(default)]
    pub veh_pos: Vec3,
    #[serde(default)]
    pub veh_rot: Vec3,
    #[serde(default)]
    pub veh_speed: f32,
    #[serde(default)]
    pub veh_seat: i8, // -128 = on foot (veh parked if veh_model != 0), -1 = driver, >=0 = passenger
    #[serde(default)]
    pub ping_ms: u32,
    #[serde(default)]
    pub vel: Vec3,
    /// The same number for this vehicle in every player's game; 0 from versions that do not number them.
    #[serde(default)]
    pub veh_id: u64,
    /// Grows each time somebody else takes the wheel. 0 from somebody who rides in another player's vehicle.
    #[serde(default)]
    pub veh_claim: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct WorldEnvState {
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub hour: u8,
    #[serde(default)]
    pub minute: u8,
    #[serde(default)]
    pub weather: u32,
}

pub fn gta6_model_hash64(name: &str) -> u64 {
    fn rotl64(x: u64, r: u32) -> u64 {
        (x << r) | (x >> (64 - r))
    }
    fn fmix64(mut k: u64) -> u64 {
        k ^= k >> 33;
        k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
        k ^= k >> 33;
        k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        k ^= k >> 33;
        k
    }
    let lower: Vec<u8> = name.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let len = lower.len();
    let nblocks = len / 16;
    let c1: u64 = 0x87c3_7b91_1142_53d5;
    let c2: u64 = 0x4cf5_ad43_2745_937f;
    let mut h1: u64 = 0;
    let mut h2: u64 = 0;

    for i in 0..nblocks {
        let base = i * 16;
        let mut k1 = u64::from_le_bytes(lower[base..base + 8].try_into().unwrap());
        let mut k2 = u64::from_le_bytes(lower[base + 8..base + 16].try_into().unwrap());
        k1 = rotl64(k1.wrapping_mul(c1), 31).wrapping_mul(c2);
        h1 ^= k1;
        h1 = rotl64(h1, 27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52dc_e729);
        k2 = rotl64(k2.wrapping_mul(c2), 33).wrapping_mul(c1);
        h2 ^= k2;
        h2 = rotl64(h2, 31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5ab5);
    }

    let tail = &lower[nblocks * 16..];
    let mut k1: u64 = 0;
    let mut k2: u64 = 0;
    for (idx, &b) in tail.iter().take(8).enumerate() {
        k1 ^= (b as u64) << (8 * idx);
    }
    if tail.len() > 8 {
        for (idx, &b) in tail[8..].iter().enumerate() {
            k2 ^= (b as u64) << (8 * idx);
        }
        k2 = rotl64(k2.wrapping_mul(c2), 33).wrapping_mul(c1);
        h2 ^= k2;
    }
    if !tail.is_empty() {
        k1 = rotl64(k1.wrapping_mul(c1), 31).wrapping_mul(c2);
        h1 ^= k1;
    }

    h1 ^= len as u64;
    h2 ^= len as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    h1 = fmix64(h1);
    h2 = fmix64(h2);
    h1.wrapping_add(h2)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerState {
    pub id: Uuid,
    pub name: String,
    pub pos: Vec3,
    pub heading: f32,
    pub health: f32,
    pub in_vehicle: bool,
    pub aiming: bool,
    pub last_tick: u32,
    pub last_input_seq: u32,
    #[serde(default)]
    pub ext: PeerExtState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum EntityKind { Player, Npc, Vehicle }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityState {
    pub net_id: u64,
    pub kind: EntityKind,
    pub owner: Option<Uuid>,
    pub pos: Vec3,
    pub heading: f32,
    pub health: f32,
    #[serde(default)]
    pub max_health: f32,
    #[serde(default)]
    pub model_hash: u64,
    #[serde(default)]
    pub vel: Vec3,
    #[serde(default)]
    pub weapon_hash: u32,
    #[serde(default)]
    pub action_flags: u16, // 1=walk,2=run,4=sprint,8=aim,16=shoot,64=melee,128=ragdoll,256=dead
    #[serde(default)]
    pub target_peer: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputCmd {
    pub seq: u32,
    pub dt_ms: u16,
    pub move_x: i16,  // -1000..1000
    pub move_y: i16,
    pub yaw_cdeg: i16,
    pub buttons: u16, // bit flags (jump/fire/enter/aim/sprint/crouch...)
}

pub const LOCAL_IPC_PORT: u16 = 30125;
/// Bare hands: joaat("weaponspec_unarmed_default"), "Unarmed" in the game's names; the wire also uses 0.
/// [rfo-dump/lists/names.json, shared.cs:995722 | build 1794606036]
pub const UNARMED: u32 = 0x5595_784F;

/// Bridges up to 0.2.9 also sent GTA V's number for it.
pub fn is_unarmed(weapon: u32) -> bool {
    matches!(weapon, 0 | UNARMED | 0xA271_9263)
}

pub const CATALOG_JSON: &str = include_str!("../catalog.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogWeapon {
    pub hash: u64,
    pub name: String,
    pub cat: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogVehicle {
    pub hash: u64,
    pub model: String,
    pub name: String,
    pub cat: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub weapons: Vec<CatalogWeapon>,
    pub vehicles: Vec<CatalogVehicle>,
}

impl Catalog {
    pub fn load() -> Self {
        serde_json::from_str(CATALOG_JSON).unwrap_or(Self {
            weapons: Vec::new(),
            vehicles: Vec::new(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientScript {
    pub resource: String,
    pub name: String,
    pub code: String,
}

/// The HTML page of a resource with every file it may load.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPage {
    pub resource: String,
    /// Path of the page inside `files`.
    pub entry: String,
    pub files: Vec<UiFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiFile {
    pub path: String,
    pub data: UiData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UiData {
    Text(String),
    Base64(String),
}

/// Clients up to 0.2.6 drop the connection on a frame above 512 KiB.
pub const MAX_CLIENT_BUNDLE_BYTES: usize = 480 * 1024;

/// Resource names with a page become host names, so only what a host name can carry.
pub fn valid_ui_resource(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello {
        protocol: u16,
        name: String,
        build: String,
        #[serde(default)]
        token: String,
    },
    Heartbeat { id: Uuid, client_time_ms: u64 },
    Input { id: Uuid, ack_tick: u32, cmd: InputCmd },
    // Full state update (30Hz player + locomotion + action + vehicle + world env sync).
    State {
        id: Uuid,
        ack_tick: u32,
        seq: u32,
        pos: Vec3,
        heading: f32,
        health: f32,
        in_vehicle: bool,
        aiming: bool,
        #[serde(default)]
        ext: PeerExtState,
        #[serde(default)]
        env: Option<WorldEnvState>,
    },
    Chat { id: Uuid, text: String },
    RequestAction { id: Uuid, kind: String, hash: u64, label: String },
    LuaEvent { id: Uuid, event: String, payload: String },
    EntitySpawn {
        id: Uuid,
        local_tag: u64,
        kind: EntityKind,
        model_hash: u64,
        pos: Vec3,
        heading: f32,
        health: f32,
        max_health: f32,
        weapon_hash: u32,
    },
    EntityUpdate {
        id: Uuid,
        net_id: u64,
        pos: Vec3,
        vel: Vec3,
        heading: f32,
        health: f32,
        weapon_hash: u32,
        action_flags: u16,
        target_peer: Option<Uuid>,
    },
    EntityDamage {
        id: Uuid,
        net_id: u64,
        damage: f32,
        weapon_hash: u32,
    },
    EntityDespawn {
        id: Uuid,
        net_id: u64,
    },
    Disconnect { id: Uuid },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetPlayer {
    pub id: Uuid,
    pub name: String,
    pub q: QuantizedState,
    pub last_input_seq: u32,
    #[serde(default)]
    pub ext: PeerExtState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub tick: u32,
    pub server_time_ms: u64,
    pub players: Vec<NetPlayer>,
    pub entities: Vec<EntityState>, // replicated NPCs/vehicles (authority-owned)
    pub your_last_input_seq: u32,
    #[serde(default)]
    pub world_env: WorldEnvState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        id: Uuid,
        tick_hz: u32,
        max_players: usize,
        server_time_ms: u64,
        #[serde(default)]
        udp_port: u16,
        #[serde(default)]
        udp_token: String,
        /// The server passes voices on.
        #[serde(default)]
        voice: bool,
    },
    Rejected { reason: String },
    Snapshot(Snapshot),
    Pong { client_time_ms: u64, server_time_ms: u64 },
    Chat { from: String, text: String },
    PlayerJoined { id: Uuid, name: String },
    PlayerLeft { id: Uuid, name: String },
    EntitySpawn { entity: EntityState },
    EntityBind { local_tag: u64, net_id: u64, owner: Option<Uuid> },
    EntityDamaged {
        net_id: u64,
        health: f32,
        damage: f32,
        attacker: Option<Uuid>,
        weapon_hash: u32,
    },
    EntityDespawn { net_id: u64 },
    RoleAssigned { role: String },
    ExecAction { kind: String, hash: u64, label: String },
    ClientResources {
        scripts: Vec<ClientScript>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ui: Vec<UiPage>,
    },
    LuaEvent { event: String, payload: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String, pub addr: String, pub players: usize, pub max_players: usize, pub ping_ms: u32, pub online: bool,
}

/// Answer to `GET /info.json` on the game port, so launchers can show a server without joining it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerDetails {
    pub name: String,
    pub description: String,
    pub discord: String,
    pub tags: Vec<String>,
    pub version: String,
    pub protocol: u16,
    pub players: Vec<String>,
    pub max_players: usize,
    pub uptime_secs: u64,
    /// Names this server's accounts, and is mixed into their passwords. Empty when launchers cannot sign in.
    pub accounts: String,
    /// A line for the loading screen, with the tips and the colours below. All empty before 0.3.0.
    pub title: String,
    pub tips: Vec<String>,
    /// See `screen_colors`.
    pub colors: Vec<String>,
}

/// The sky, the horizon and the sun of the loading screen as `#RRGGBB`. An empty one, like one that
/// is missing at the end, means the launcher's own; anything else an operator writes becomes empty.
pub fn screen_colors<'a>(given: impl Iterator<Item = &'a str>) -> Vec<String> {
    let is_color = |c: &str| c.strip_prefix('#').is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut colors: Vec<String> =
        given.take(3).map(|c| if is_color(c.trim()) { c.trim().to_string() } else { String::new() }).collect();
    while colors.last().is_some_and(String::is_empty) {
        colors.pop();
    }
    colors
}

pub fn encode<T: Serialize>(msg: &T) -> anyhow::Result<Vec<u8>> {
    let payload = serde_json::to_vec(msg)?; // wire v2: framed JSON (easy to debug). Swap to bincode for smaller packets.
    let len = (payload.len() as u32).to_le_bytes();
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len);
    out.extend_from_slice(&payload);
    Ok(out)
}
pub fn decode<T: for<'de> Deserialize<'de>>(buf: &[u8]) -> anyhow::Result<T> { Ok(serde_json::from_slice(buf)?) }
pub fn now_ms() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64 }
pub fn parse_addr(s: &str) -> anyhow::Result<SocketAddr> { Ok(s.parse()?) }

pub fn cell_key(pos: Vec3) -> (i32, i32) {
    ((pos.x / WORLD_CELL_SIZE).floor() as i32, (pos.y / WORLD_CELL_SIZE).floor() as i32)
}
pub fn in_interest(a: Vec3, b: Vec3) -> bool { a.dist2(b) <= MAX_INTEREST_DIST * MAX_INTEREST_DIST }

/// Simple client-side reconciliation helper for predicted local player.
pub fn reconcile(predicted: Vec3, authoritative: Vec3, max_snap_dist: f32) -> Vec3 {
    if predicted.dist2(authoritative) > max_snap_dist * max_snap_dist {
        authoritative
    } else {
        predicted.lerp(authoritative, 0.15)
    }
}

/// High-frequency binary UDP gameplay datagrams (authenticated with 128-bit `udp_token`).
#[derive(Debug, Clone)]
pub enum UdpClientMsg {
    Ping {
        udp_token: u128,
        client_time_us: u64,
    },
    State {
        udp_token: u128,
        ack_tick: u32,
        seq: u32,
        pos: Vec3,
        heading: f32,
        health: f32,
        in_vehicle: bool,
        aiming: bool,
        ext: PeerExtState,
        env: Option<WorldEnvState>,
    },
    Input {
        udp_token: u128,
        ack_tick: u32,
        cmd: InputCmd,
    },
    EntityUpdate {
        udp_token: u128,
        seq: u32,
        net_id: u64,
        pos: Vec3,
        vel: Vec3,
        heading: f32,
        health: f32,
        weapon_hash: u32,
        action_flags: u16,
        target_peer: Option<Uuid>,
    },
    /// 20 ms of speech, compressed by the bridge. The server only passes it on.
    Voice {
        udp_token: u128,
        seq: u16,
        near: bool,
        data: Vec<u8>,
    },
}

/// How far a voice carries that is only meant for players nearby.
pub const VOICE_NEAR_M: f32 = 50.0;
const VOICE_MAX_BYTES: usize = 200;

#[derive(Debug, Clone)]
pub enum UdpServerMsg {
    Voice {
        from: Uuid,
        seq: u16,
        near: bool,
        data: Vec<u8>,
    },
    Pong {
        client_time_us: u64,
        server_time_ms: u64,
    },
    SnapshotChunk {
        tick: u32,
        server_time_ms: u64,
        chunk_idx: u8,
        total_chunks: u8,
        world_env: WorldEnvState,
        players: Vec<NetPlayer>,
        entities: Vec<EntityState>,
    },
}

struct BinWriter(Vec<u8>);
impl BinWriter {
    fn with_cap(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn i8(&mut self, v: i8) {
        self.0.push(v as u8);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn vec3(&mut self, v: Vec3) {
        self.f32(v.x);
        self.f32(v.y);
        self.f32(v.z);
    }
    fn uuid(&mut self, id: Uuid) {
        self.0.extend_from_slice(id.as_bytes());
    }
    fn opt_uuid(&mut self, id: Option<Uuid>) {
        match id {
            Some(u) => {
                self.u8(1);
                self.uuid(u);
            }
            None => self.u8(0),
        }
    }
    fn short_str(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let n = bytes.len().min(64);
        self.u8(n as u8);
        self.0.extend_from_slice(&bytes[..n]);
    }
    fn voice(&mut self, seq: u16, near: bool, data: &[u8]) {
        self.u16(seq);
        self.u8(near as u8);
        self.0.extend_from_slice(data);
    }
    fn world_env(&mut self, e: WorldEnvState) {
        self.u8(if e.valid { 1 } else { 0 });
        self.u8(e.hour);
        self.u8(e.minute);
        self.u32(e.weather);
    }
    fn peer_ext(&mut self, e: &PeerExtState) {
        self.u64(e.model_hash);
        self.u32(e.weapon_hash);
        self.u8(e.move_mode);
        self.u16(e.action_flags);
        self.u32(e.scenario_hash);
        self.vec3(e.aim_target);
        self.u64(e.veh_model);
        self.vec3(e.veh_pos);
        self.vec3(e.veh_rot);
        self.f32(e.veh_speed);
        self.i8(e.veh_seat);
        self.u32(e.ping_ms);
        self.vec3(e.vel);
    }
    /// Goes behind everything else in a datagram, where older versions do not look.
    fn vehicle_number(&mut self, e: &PeerExtState) {
        self.u64(e.veh_id);
        self.u32(e.veh_claim);
    }
    fn net_player(&mut self, p: &NetPlayer) {
        self.uuid(p.id);
        self.short_str(&p.name);
        self.i32(p.q.x_cm);
        self.i32(p.q.y_cm);
        self.i32(p.q.z_cm);
        self.i16(p.q.yaw_cdeg);
        self.u8(p.q.health);
        self.u8(p.q.flags);
        self.u32(p.last_input_seq);
        self.peer_ext(&p.ext);
    }
    fn entity_state(&mut self, e: &EntityState) {
        self.u64(e.net_id);
        self.u8(match e.kind {
            EntityKind::Player => 0,
            EntityKind::Npc => 1,
            EntityKind::Vehicle => 2,
        });
        self.opt_uuid(e.owner);
        self.vec3(e.pos);
        self.f32(e.heading);
        self.f32(e.health);
        self.f32(e.max_health);
        self.u64(e.model_hash);
        self.vec3(e.vel);
        self.u32(e.weapon_hash);
        self.u16(e.action_flags);
        self.opt_uuid(e.target_peer);
    }
}

struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}
impl<'a> BinReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        if self.pos + n > self.buf.len() {
            anyhow::bail!("udp packet truncated");
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> anyhow::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn i8(&mut self) -> anyhow::Result<i8> {
        Ok(self.u8()? as i8)
    }
    fn u16(&mut self) -> anyhow::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn i16(&mut self) -> anyhow::Result<i16> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn i32(&mut self) -> anyhow::Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> anyhow::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    fn u128(&mut self) -> anyhow::Result<u128> {
        Ok(u128::from_le_bytes(self.take(16)?.try_into()?))
    }
    fn f32(&mut self) -> anyhow::Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn vec3(&mut self) -> anyhow::Result<Vec3> {
        Ok(Vec3 {
            x: self.f32()?,
            y: self.f32()?,
            z: self.f32()?,
        })
    }
    fn uuid(&mut self) -> anyhow::Result<Uuid> {
        Ok(Uuid::from_bytes(self.take(16)?.try_into()?))
    }
    fn opt_uuid(&mut self) -> anyhow::Result<Option<Uuid>> {
        let tag = self.u8()?;
        if tag == 0 {
            Ok(None)
        } else {
            Ok(Some(self.uuid()?))
        }
    }
    fn short_str(&mut self) -> anyhow::Result<String> {
        let n = (self.u8()? as usize).min(64);
        let b = self.take(n)?;
        Ok(String::from_utf8_lossy(b).into_owned())
    }
    /// The rest of the datagram is the sound.
    fn voice(&mut self) -> anyhow::Result<(u16, bool, Vec<u8>)> {
        let (seq, near) = (self.u16()?, self.u8()? != 0);
        let data = self.take(self.buf.len() - self.pos)?;
        anyhow::ensure!(!data.is_empty() && data.len() <= VOICE_MAX_BYTES, "bad voice size");
        Ok((seq, near, data.to_vec()))
    }
    fn world_env(&mut self) -> anyhow::Result<WorldEnvState> {
        Ok(WorldEnvState {
            valid: self.u8()? != 0,
            hour: self.u8()?,
            minute: self.u8()?,
            weather: self.u32()?,
        })
    }
    fn peer_ext(&mut self) -> anyhow::Result<PeerExtState> {
        Ok(PeerExtState {
            model_hash: self.u64()?,
            weapon_hash: self.u32()?,
            move_mode: self.u8()?,
            action_flags: self.u16()?,
            scenario_hash: self.u32()?,
            aim_target: self.vec3()?,
            veh_model: self.u64()?,
            veh_pos: self.vec3()?,
            veh_rot: self.vec3()?,
            veh_speed: self.f32()?,
            veh_seat: self.i8()?,
            ping_ms: self.u32()?,
            vel: self.vec3()?,
            ..Default::default()
        })
    }
    /// Older versions do not send it.
    fn vehicle_number(&mut self, e: &mut PeerExtState) -> anyhow::Result<()> {
        if self.pos < self.buf.len() {
            (e.veh_id, e.veh_claim) = (self.u64()?, self.u32()?);
        }
        Ok(())
    }
    fn net_player(&mut self) -> anyhow::Result<NetPlayer> {
        Ok(NetPlayer {
            id: self.uuid()?,
            name: self.short_str()?,
            q: QuantizedState {
                x_cm: self.i32()?,
                y_cm: self.i32()?,
                z_cm: self.i32()?,
                yaw_cdeg: self.i16()?,
                health: self.u8()?,
                flags: self.u8()?,
            },
            last_input_seq: self.u32()?,
            ext: self.peer_ext()?,
        })
    }
    fn entity_state(&mut self) -> anyhow::Result<EntityState> {
        let net_id = self.u64()?;
        let kind = match self.u8()? {
            0 => EntityKind::Player,
            2 => EntityKind::Vehicle,
            _ => EntityKind::Npc,
        };
        Ok(EntityState {
            net_id,
            kind,
            owner: self.opt_uuid()?,
            pos: self.vec3()?,
            heading: self.f32()?,
            health: self.f32()?,
            max_health: self.f32()?,
            model_hash: self.u64()?,
            vel: self.vec3()?,
            weapon_hash: self.u32()?,
            action_flags: self.u16()?,
            target_peer: self.opt_uuid()?,
        })
    }
}

pub fn encode_udp_client(msg: &UdpClientMsg) -> Vec<u8> {
    let mut w = BinWriter::with_cap(160);
    w.0.extend_from_slice(&UDP_MAGIC);
    match msg {
        UdpClientMsg::Ping {
            udp_token,
            client_time_us,
        } => {
            w.u8(0x01);
            w.u128(*udp_token);
            w.u64(*client_time_us);
        }
        UdpClientMsg::State {
            udp_token,
            ack_tick,
            seq,
            pos,
            heading,
            health,
            in_vehicle,
            aiming,
            ext,
            env,
        } => {
            w.u8(0x02);
            w.u128(*udp_token);
            w.u32(*ack_tick);
            w.u32(*seq);
            w.vec3(*pos);
            w.f32(*heading);
            w.f32(*health);
            let mut flags = 0u8;
            if *in_vehicle {
                flags |= 1;
            }
            if *aiming {
                flags |= 2;
            }
            if env.is_some() {
                flags |= 4;
            }
            w.u8(flags);
            w.peer_ext(ext);
            if let Some(ev) = env {
                w.world_env(*ev);
            }
            w.vehicle_number(ext);
        }
        UdpClientMsg::Input {
            udp_token,
            ack_tick,
            cmd,
        } => {
            w.u8(0x03);
            w.u128(*udp_token);
            w.u32(*ack_tick);
            w.u32(cmd.seq);
            w.u16(cmd.dt_ms);
            w.i16(cmd.move_x);
            w.i16(cmd.move_y);
            w.i16(cmd.yaw_cdeg);
            w.u16(cmd.buttons);
        }
        UdpClientMsg::EntityUpdate {
            udp_token,
            seq,
            net_id,
            pos,
            vel,
            heading,
            health,
            weapon_hash,
            action_flags,
            target_peer,
        } => {
            w.u8(0x04);
            w.u128(*udp_token);
            w.u32(*seq);
            w.u64(*net_id);
            w.vec3(*pos);
            w.vec3(*vel);
            w.f32(*heading);
            w.f32(*health);
            w.u32(*weapon_hash);
            w.u16(*action_flags);
            w.opt_uuid(*target_peer);
        }
        UdpClientMsg::Voice { udp_token, seq, near, data } => {
            w.u8(0x05);
            w.u128(*udp_token);
            w.voice(*seq, *near, data);
        }
    }
    w.0
}

pub fn encode_udp_voice(from: Uuid, seq: u16, near: bool, data: &[u8]) -> Vec<u8> {
    let mut w = BinWriter::with_cap(32 + data.len());
    w.0.extend_from_slice(&UDP_MAGIC);
    w.u8(0x83);
    w.uuid(from);
    w.voice(seq, near, data);
    w.0
}

pub fn decode_udp_client(buf: &[u8]) -> anyhow::Result<UdpClientMsg> {
    let mut r = BinReader::new(buf);
    if r.take(4)? != UDP_MAGIC {
        anyhow::bail!("bad udp magic");
    }
    let op = r.u8()?;
    let udp_token = r.u128()?;
    match op {
        0x01 => Ok(UdpClientMsg::Ping {
            udp_token,
            client_time_us: r.u64()?,
        }),
        0x02 => {
            let ack_tick = r.u32()?;
            let seq = r.u32()?;
            let pos = r.vec3()?;
            let heading = r.f32()?;
            let health = r.f32()?;
            let flags = r.u8()?;
            let mut ext = r.peer_ext()?;
            let env = if (flags & 4) != 0 {
                Some(r.world_env()?)
            } else {
                None
            };
            r.vehicle_number(&mut ext)?;
            Ok(UdpClientMsg::State {
                udp_token,
                ack_tick,
                seq,
                pos,
                heading,
                health,
                in_vehicle: (flags & 1) != 0,
                aiming: (flags & 2) != 0,
                ext,
                env,
            })
        }
        0x03 => Ok(UdpClientMsg::Input {
            udp_token,
            ack_tick: r.u32()?,
            cmd: InputCmd {
                seq: r.u32()?,
                dt_ms: r.u16()?,
                move_x: r.i16()?,
                move_y: r.i16()?,
                yaw_cdeg: r.i16()?,
                buttons: r.u16()?,
            },
        }),
        0x04 => Ok(UdpClientMsg::EntityUpdate {
            udp_token,
            seq: r.u32()?,
            net_id: r.u64()?,
            pos: r.vec3()?,
            vel: r.vec3()?,
            heading: r.f32()?,
            health: r.f32()?,
            weapon_hash: r.u32()?,
            action_flags: r.u16()?,
            target_peer: r.opt_uuid()?,
        }),
        0x05 => {
            let (seq, near, data) = r.voice()?;
            Ok(UdpClientMsg::Voice { udp_token, seq, near, data })
        }
        other => anyhow::bail!("unknown udp client op 0x{other:02x}"),
    }
}

pub fn encode_udp_pong(client_time_us: u64, server_time_ms: u64) -> [u8; 21] {
    let mut out = [0u8; 21];
    out[0..4].copy_from_slice(&UDP_MAGIC);
    out[4] = 0x81;
    out[5..13].copy_from_slice(&client_time_us.to_le_bytes());
    out[13..21].copy_from_slice(&server_time_ms.to_le_bytes());
    out
}

/// Encodes a 60Hz `Snapshot` into 1 or more fragmentation-free (`<= 1280` byte) UDP datagrams.
pub fn encode_udp_snapshot_chunks(snap: &Snapshot) -> Vec<Vec<u8>> {
    // Each NetPlayer <= 197B with its vehicle's number, each EntityState <= 95B, header = 30B
    let mut chunks: Vec<(Vec<NetPlayer>, Vec<EntityState>)> = Vec::new();
    let mut cur_p = Vec::new();
    let mut cur_e = Vec::new();
    let mut cur_bytes = 30usize;

    for p in &snap.players {
        let p_sz = 133 + p.name.len().min(64);
        if (!cur_p.is_empty() || !cur_e.is_empty()) && cur_bytes + p_sz > UDP_MTU_SAFE_BYTES {
            chunks.push((std::mem::take(&mut cur_p), std::mem::take(&mut cur_e)));
            cur_bytes = 30;
        }
        cur_bytes += p_sz;
        cur_p.push(p.clone());
    }
    for e in &snap.entities {
        let e_sz = 96;
        if (!cur_p.is_empty() || !cur_e.is_empty()) && cur_bytes + e_sz > UDP_MTU_SAFE_BYTES {
            chunks.push((std::mem::take(&mut cur_p), std::mem::take(&mut cur_e)));
            cur_bytes = 30;
        }
        cur_bytes += e_sz;
        cur_e.push(e.clone());
    }
    if chunks.is_empty() || !cur_p.is_empty() || !cur_e.is_empty() {
        chunks.push((cur_p, cur_e));
    }

    let total = chunks.len().min(255) as u8;
    let mut out = Vec::with_capacity(chunks.len());
    for (idx, (ps, es)) in chunks.into_iter().take(255).enumerate() {
        let mut w = BinWriter::with_cap(UDP_MTU_SAFE_BYTES);
        w.0.extend_from_slice(&UDP_MAGIC);
        w.u8(0x82);
        w.u32(snap.tick);
        w.u64(snap.server_time_ms);
        w.u8(idx as u8);
        w.u8(total);
        w.world_env(snap.world_env);
        w.u16(ps.len() as u16);
        for p in &ps {
            w.net_player(p);
        }
        w.u16(es.len() as u16);
        for e in &es {
            w.entity_state(e);
        }
        for p in &ps {
            w.vehicle_number(&p.ext);
        }
        out.push(w.0);
    }
    out
}

pub fn decode_udp_server(buf: &[u8]) -> anyhow::Result<UdpServerMsg> {
    let mut r = BinReader::new(buf);
    if r.take(4)? != UDP_MAGIC {
        anyhow::bail!("bad udp magic");
    }
    let op = r.u8()?;
    match op {
        0x81 => Ok(UdpServerMsg::Pong {
            client_time_us: r.u64()?,
            server_time_ms: r.u64()?,
        }),
        0x82 => {
            let tick = r.u32()?;
            let server_time_ms = r.u64()?;
            let chunk_idx = r.u8()?;
            let total_chunks = r.u8()?.max(1);
            let world_env = r.world_env()?;
            let p_len = (r.u16()? as usize).min(MAX_PLAYERS + 8);
            let mut players = Vec::with_capacity(p_len);
            for _ in 0..p_len {
                players.push(r.net_player()?);
            }
            let e_len = (r.u16()? as usize).min(256);
            let mut entities = Vec::with_capacity(e_len);
            for _ in 0..e_len {
                entities.push(r.entity_state()?);
            }
            for p in &mut players {
                r.vehicle_number(&mut p.ext)?;
            }
            Ok(UdpServerMsg::SnapshotChunk {
                tick,
                server_time_ms,
                chunk_idx,
                total_chunks,
                world_env,
                players,
                entities,
            })
        }
        0x83 => {
            let from = r.uuid()?;
            let (seq, near, data) = r.voice()?;
            Ok(UdpServerMsg::Voice { from, seq, near, data })
        }
        other => anyhow::bail!("unknown udp server op 0x{other:02x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantized_state_roundtrip_precision_and_flags() {
        let pos = Vec3 {
            x: -2339.14,
            y: -5535.52,
            z: 3.25,
        };
        let q_veh = QuantizedState::from_world(pos, 182.45, 87.6, true, true);
        assert_eq!(q_veh.flags & 1, 1, "in_vehicle bit must be set");
        assert_eq!(q_veh.flags & 4, 4, "aiming bit must be set");
        assert_eq!(q_veh.health, 88);

        let (p2, h2, hp2) = q_veh.to_world();
        assert!((p2.x - pos.x).abs() <= 0.01);
        assert!((p2.y - pos.y).abs() <= 0.01);
        assert!((p2.z - pos.z).abs() <= 0.01);
        assert!((h2 - 182.45).abs() <= 0.01);
        assert_eq!(hp2, 88.0);

        // Health clamping bounds
        let q_over = QuantizedState::from_world(pos, 0.0, 250.0, false, false);
        assert_eq!(q_over.health, 100);
        assert_eq!(q_over.flags & 2, 2, "on_foot bit must be set");
        let q_neg = QuantizedState::from_world(pos, 0.0, -15.0, false, false);
        assert_eq!(q_neg.health, 0);
    }

    #[test]
    fn heading_survives_quantization_over_the_full_circle() {
        for (input, expected) in [
            (0.0, 0.0),
            (179.99, 179.99),
            (270.0, 270.0),
            (327.68, 327.68),
            (359.99, 359.99),
            (360.0, 0.0),
            (-90.0, 270.0),
            (725.0, 5.0),
        ] {
            let (_, h, _) = QuantizedState::from_world(Vec3::default(), input, 100.0, false, false).to_world();
            assert!((h - expected as f32).abs() <= 0.01, "{input} -> {h}");
        }
    }

    #[test]
    fn reconcile_snaps_when_beyond_threshold_and_lerps_within() {
        let pred = Vec3 { x: 10.0, y: 20.0, z: 3.0 };
        let near = Vec3 { x: 12.0, y: 20.0, z: 3.0 }; // dist = 2.0 <= 5.0
        let out_near = reconcile(pred, near, 5.0);
        assert!((out_near.x - 10.3).abs() < 1e-4);
        assert!((out_near.y - 20.0).abs() < 1e-4);

        let far = Vec3 { x: 30.0, y: 20.0, z: 3.0 }; // dist = 20.0 > 5.0
        let out_far = reconcile(pred, far, 5.0);
        assert_eq!(out_far, far);
    }

    #[test]
    fn gta6_murmur3_hashes_match_verified_models() {
        assert_eq!(gta6_model_hash64("player_story000_00"), 0x6B13_B6B4_3F95_9856); // Lucia
        assert_eq!(gta6_model_hash64("player_story000_01"), 0xFBF1_DAE4_1545_B75D); // Jason
        assert_eq!(gta6_model_hash64("ganado"), 0x65A4_6D35_B8A9_CFAD);
        assert_eq!(gta6_model_hash64("GANADO"), 0x65A4_6D35_B8A9_CFAD);
    }

    #[test]
    fn wire_framing_encode_decode_backward_compatible() {
        // Legacy State JSON without `ext` or `env` must still decode cleanly!
        let legacy_json = br#"{"State":{"id":"00000000-0000-0000-0000-000000000001","ack_tick":5,"seq":9,"pos":{"x":1.0,"y":2.0,"z":3.0},"heading":45.0,"health":100.0,"in_vehicle":false,"aiming":false}}"#;
        let decoded: ClientMsg = decode(legacy_json).expect("legacy State JSON must decode");
        match decoded {
            ClientMsg::State { seq, ext, env, .. } => {
                assert_eq!(seq, 9);
                assert_eq!(ext.model_hash, 0);
                assert!(env.is_none());
            }
            _ => panic!("expected ClientMsg::State"),
        }
    }

    #[test]
    fn entity_sync_messages_roundtrip_cleanly() {
        let owner_id = Uuid::new_v4();
        let spawn = ClientMsg::EntitySpawn {
            id: owner_id,
            local_tag: 42,
            kind: EntityKind::Npc,
            model_hash: 0x3544_D53F_5E91_B166,
            pos: Vec3 { x: 105.5, y: -210.25, z: 14.0 },
            heading: 90.0,
            health: 200.0,
            max_health: 200.0,
            weapon_hash: 0x5875_B5DC,
        };
        let framed = encode(&spawn).expect("encode EntitySpawn");
        let dec: ClientMsg = decode(&framed[4..]).expect("decode EntitySpawn");
        match dec {
            ClientMsg::EntitySpawn { local_tag, kind, model_hash, health, .. } => {
                assert_eq!(local_tag, 42);
                assert_eq!(kind, EntityKind::Npc);
                assert_eq!(model_hash, 0x3544_D53F_5E91_B166);
                assert_eq!(health, 200.0);
            }
            _ => panic!("expected EntitySpawn"),
        }

        let dmg = ServerMsg::EntityDamaged {
            net_id: 7,
            health: 145.0,
            damage: 55.0,
            attacker: Some(owner_id),
            weapon_hash: 0,
        };
        let framed_dmg = encode(&dmg).expect("encode EntityDamaged");
        let dec_dmg: ServerMsg = decode(&framed_dmg[4..]).expect("decode EntityDamaged");
        match dec_dmg {
            ServerMsg::EntityDamaged { net_id, health, damage, .. } => {
                assert_eq!(net_id, 7);
                assert_eq!(health, 145.0);
                assert_eq!(damage, 55.0);
            }
            _ => panic!("expected EntityDamaged"),
        }
    }

    #[test]
    fn binary_udp_datagrams_and_mtu_chunking_roundtrip() {
        let tok = 0xDEAD_BEEF_CAFE_BABE_1122_3344_5566_7788u128;
        let ping_pkt = encode_udp_client(&UdpClientMsg::Ping {
            udp_token: tok,
            client_time_us: 987_654_321,
        });
        assert_eq!(ping_pkt.len(), 29);
        match decode_udp_client(&ping_pkt).expect("decode ping") {
            UdpClientMsg::Ping { udp_token, client_time_us } => {
                assert_eq!(udp_token, tok);
                assert_eq!(client_time_us, 987_654_321);
            }
            _ => panic!("expected Ping"),
        }

        let pong_pkt = encode_udp_pong(987_654_321, 123_456);
        match decode_udp_server(&pong_pkt).expect("decode pong") {
            UdpServerMsg::Pong { client_time_us, server_time_ms } => {
                assert_eq!(client_time_us, 987_654_321);
                assert_eq!(server_time_ms, 123_456);
            }
            _ => panic!("expected Pong"),
        }

        let mut entities = Vec::new();
        for i in 0..20 {
            entities.push(EntityState {
                net_id: i + 1,
                kind: EntityKind::Npc,
                owner: Some(Uuid::nil()),
                pos: Vec3 { x: i as f32 * 2.0, y: -100.0, z: 4.5 },
                heading: 180.0,
                health: 150.0,
                max_health: 200.0,
                model_hash: 0x3544_D53F_5E91_B166,
                vel: Vec3 { x: 1.5, y: 0.0, z: 0.0 },
                weapon_hash: 0x5875_B5DC,
                action_flags: 64,
                target_peer: None,
            });
        }
        let snap = Snapshot {
            tick: 777,
            server_time_ms: 555_000,
            players: vec![NetPlayer {
                id: Uuid::new_v4(),
                name: "Player1".into(),
                q: QuantizedState::from_world(Vec3 { x: -2339.1, y: -5535.5, z: 3.2 }, 90.0, 100.0, false, false),
                last_input_seq: 42,
                ext: PeerExtState {
                    vel: Vec3 { x: 3.25, y: -1.0, z: 0.0 },
                    ..Default::default()
                },
            }],
            entities,
            your_last_input_seq: 0,
            world_env: WorldEnvState { valid: true, hour: 17, minute: 45, weather: 0 },
        };
        let datagrams = encode_udp_snapshot_chunks(&snap);
        assert!(datagrams.len() >= 2, "20 entities + 1 player must split safely below 1280B MTU");
        let mut total_e = 0usize;
        let mut total_p = 0usize;
        for dg in &datagrams {
            assert!(dg.len() <= UDP_MTU_SAFE_BYTES, "UDP packet {} exceeded safe MTU", dg.len());
            if let UdpServerMsg::SnapshotChunk { tick, players, entities, .. } =
                decode_udp_server(dg).expect("decode snapshot chunk")
            {
                assert_eq!(tick, 777);
                total_p += players.len();
                total_e += entities.len();
            } else {
                panic!("expected SnapshotChunk");
            }
        }
        assert_eq!(total_p, 1);
        assert_eq!(total_e, 20);
    }

    const VEHICLE_NUMBER_BYTES: usize = 12;

    fn in_a_numbered_vehicle() -> PeerExtState {
        PeerExtState {
            veh_model: 0xFF88_4488,
            veh_pos: Vec3 { x: 1.0, y: 2.0, z: 3.0 },
            veh_seat: -1,
            vel: Vec3 { x: 4.0, y: 5.0, z: 6.0 },
            veh_id: 0x0123_4567_89AB_CDEF,
            veh_claim: 7,
            ..Default::default()
        }
    }

    #[test]
    fn a_vehicles_number_goes_behind_what_older_versions_read() {
        for env in [None, Some(WorldEnvState { valid: true, hour: 17, minute: 45, weather: 9 })] {
            let sent = encode_udp_client(&UdpClientMsg::State {
                udp_token: 5,
                ack_tick: 1,
                seq: 2,
                pos: Vec3::default(),
                heading: 90.0,
                health: 100.0,
                in_vehicle: true,
                aiming: false,
                ext: in_a_numbered_vehicle(),
                env,
            });
            let read = |buf: &[u8]| match decode_udp_client(buf).unwrap() {
                UdpClientMsg::State { ext, env, .. } => (ext, env.map(|e| (e.hour, e.weather))),
                _ => panic!("expected State"),
            };
            let (ext, got_env) = read(&sent);
            assert_eq!((ext.veh_id, ext.veh_claim), (0x0123_4567_89AB_CDEF, 7));
            assert_eq!(got_env, env.map(|e| (e.hour, e.weather)));
            let (ext, got_env) = read(&sent[..sent.len() - VEHICLE_NUMBER_BYTES]);
            assert_eq!((ext.veh_id, ext.veh_claim), (0, 0));
            assert_eq!((ext.veh_model, ext.veh_seat, ext.vel.z), (0xFF88_4488, -1, 6.0));
            assert_eq!(got_env, env.map(|e| (e.hour, e.weather)));
            assert!(decode_udp_client(&sent[..sent.len() - 1]).is_err(), "half a number is a broken datagram");
        }
    }

    #[test]
    fn snapshots_carry_the_numbers_of_all_vehicles_and_still_fit() {
        let player = |i: u32| NetPlayer {
            id: Uuid::from_u128(u128::from(i) + 1),
            name: "N".repeat(64),
            q: QuantizedState::from_world(Vec3::default(), 0.0, 100.0, true, false),
            last_input_seq: i,
            ext: PeerExtState { veh_claim: i, ..in_a_numbered_vehicle() },
        };
        let npc = EntityState {
            net_id: 9,
            kind: EntityKind::Npc,
            owner: Some(Uuid::nil()),
            pos: Vec3::default(),
            heading: 0.0,
            health: 1.0,
            max_health: 1.0,
            model_hash: 1,
            vel: Vec3::default(),
            weapon_hash: 0,
            action_flags: 0,
            target_peer: Some(Uuid::nil()),
        };
        let snap = Snapshot {
            tick: 1,
            server_time_ms: 2,
            players: (0..16).map(player).collect(),
            entities: vec![npc; 5],
            your_last_input_seq: 0,
            world_env: WorldEnvState::default(),
        };
        let read = |buf: &[u8]| match decode_udp_server(buf).unwrap() {
            UdpServerMsg::SnapshotChunk { players, entities, .. } => (players, entities.len()),
            _ => panic!("expected SnapshotChunk"),
        };
        let (mut claims, mut npcs) = (Vec::new(), 0);
        for sent in encode_udp_snapshot_chunks(&snap) {
            assert!(sent.len() <= UDP_MTU_SAFE_BYTES, "{} bytes", sent.len());
            let (players, entities) = read(&sent);
            assert!(players.iter().all(|p| p.ext.veh_id == 0x0123_4567_89AB_CDEF));
            let (old, old_entities) = read(&sent[..sent.len() - players.len() * VEHICLE_NUMBER_BYTES]);
            assert_eq!((old.len(), old_entities), (players.len(), entities), "as from an older server");
            assert!(old.iter().all(|p| p.ext.veh_id == 0 && p.ext.veh_model == 0xFF88_4488));
            claims.extend(players.iter().map(|p| p.ext.veh_claim));
            npcs += entities;
        }
        assert_eq!(claims, (0..16).collect::<Vec<_>>());
        assert_eq!(npcs, 5);
    }

    #[test]
    fn a_state_without_a_vehicle_number_is_still_read() {
        let mut old = serde_json::to_value(in_a_numbered_vehicle()).unwrap();
        for key in ["veh_id", "veh_claim"] {
            assert!(old.as_object_mut().unwrap().remove(key).is_some());
        }
        let read: PeerExtState = serde_json::from_value(old).unwrap();
        assert_eq!((read.veh_id, read.veh_claim, read.veh_seat), (0, 0, -1));
    }

    #[test]
    fn a_bundle_without_pages_is_the_message_older_versions_know() {
        let old = r#"{"ClientResources":{"scripts":[]}}"#;
        assert_eq!(serde_json::to_string(&ServerMsg::ClientResources { scripts: vec![], ui: vec![] }).unwrap(), old);
        assert!(matches!(
            decode::<ServerMsg>(old.as_bytes()).unwrap(),
            ServerMsg::ClientResources { ui, .. } if ui.is_empty()
        ));
    }

    #[test]
    fn screen_colors_are_three_plain_colours_at_most() {
        let of = |given: &[&str]| screen_colors(given.iter().copied());
        assert_eq!(of(&["#12aBcd", " #000000 ", "#ffffff", "#111111"]), ["#12aBcd", "#000000", "#ffffff"]);
        assert_eq!(of(&["", "#abc", "#ffffff"]), ["", "", "#ffffff"]);
        for bad in ["", "red", "#fff", "#12345g", "#1234567", "123456", "#١٢٣", "#fff;}*{", "##12345"] {
            assert!(of(&[bad]).is_empty(), "{bad}");
        }
    }

    #[test]
    fn page_resources_must_fit_a_host_name() {
        assert!(valid_ui_resource("00_ui_kit") && valid_ui_resource("player-radar"));
        for bad in ["", "Admin", "a b", "a/b", "a.b", "قائمة"] {
            assert!(!valid_ui_resource(bad), "{bad}");
        }
    }
}
