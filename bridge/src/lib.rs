#![cfg(windows)]

mod client_lua;
mod clothing;
mod diag;
mod logic;
mod outfit;
mod screen;
mod voice;
mod watch;

use logic::{
    catch_up_blend, catch_up_rate, find_vehicle_host, goto_lead_m, goto_reissue_m, heading_from_game, heading_gap_deg,
    heading_to_game, hold_if_stale, npc_lease_over, travel_dir, SpawnDesk, SpawnKey, Spawned, PUSH_M, may_remove_car, revive_cleanup, server_addr_candidates,
    vehicle_drive_velocity, vehicle_snap_m, AdaptiveDelay, Cadence, ClockSync, EntityStore, HeldCars, HitAccumulator,
    InterpBuffer, LocalCar, ReadyGate, ReplicaPed, WeaponSync, UNARMED, ShotLatch, SnapshotAssembler,
    SnapshotSample, TaskGoal, TaskThrottle, UdpLink, VehCandidate, VehHost, VelocityEstimator,
};

use rfo_shared::{
    decode, decode_udp_server, encode, encode_udp_client, now_ms, reconcile, Catalog, ClientMsg,
    ClientScript, EntityKind, EntityState, PeerExtState, RfoConfig, ServerMsg, Snapshot,
    UdpClientMsg, UdpServerMsg, Vec3, WorldEnvState, LOCAL_IPC_PORT, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;
use windows::core::{ PCSTR, PCWSTR };
use windows::Win32::Foundation::{BOOL, FILETIME, HMODULE, TRUE};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleA, GetProcAddress, LoadLibraryW,
};
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows::Win32::System::Threading::{
    CreateThread, GetCurrentThread, GetThreadTimes, THREAD_CREATION_FLAGS,
};

mod natives {
    pub const PLAYER_PED_ID: u64 = 0x6471_f11f_f69d_8a77;
    pub const GET_FRAME_COUNT: u64 = 0x030e_ff3e_8820_56a7; // ViceHook.dll name table, corroborated () -> int
    pub const GET_ENTITY_COORDS: u64 = 0x6c66_0bb2_5792_a0f9;
    pub const GET_ENTITY_HEADING: u64 = 0x91d0_aaf8_3dcf_226a;
    pub const GET_ENTITY_HEALTH: u64 = 0x158c_3f08_7dc9_7878;
    pub const GET_ENTITY_MAX_HEALTH: u64 = 0x92e8_f3c3_ea28_a89f;
    pub const SET_ENTITY_HEALTH: u64 = 0x7420_54ea_53d8_9812;
    pub const SET_ENTITY_INVINCIBLE: u64 = 0x3bd9_0347_5a3c_78c9;
    pub const SET_ENTITY_COORDS: u64 = 0xf9f5_fd94_f97b_c258;
    pub const CLEAR_PED_TASKS_IMMEDIATELY: u64 = 0x834c_df67_555c_b075;
    pub const CLEAR_PED_BLOOD_DAMAGE: u64 = 0x5a5b_a7e8_701d_d98a;
    pub const CLEAR_PLAYER_WANTED_LEVEL: u64 = 0x6d73_8559_b1b4_6693;
    pub const SET_PED_INTO_VEHICLE: u64 = 0x61e3_f9c2_08a4_f29d;
    pub const RESURRECT_PED: u64 = 0x7463_9fca_8e43_717c;
    pub const IS_PED_DEAD_OR_DYING: u64 = 0x7736_afc7_cce8_2124;
    pub const IS_ENTITY_DEAD: u64 = 0x18af_b445_82a4_e077;
    pub const IS_PED_FATALLY_INJURED: u64 = 0xa912_a57f_27c6_baf8;
    pub const GET_PED_CAUSE_OF_DEATH: u64 = 0x4d2d_23a6_e900_1bd5;
    pub const TASK_KNOCKED_OUT: u64 = 0xf5b6_a5d7_06fb_d80f;
    pub const TASK_KNOCKED_OUT_SET_DURATION: u64 = 0x1e90_8484_004a_df5c;
    pub const IS_PED_RAGDOLL: u64 = 0xa7e3_a4aa_b81b_1688;
    pub const WAS_PED_KNOCKED_OUT: u64 = 0x1531_12de_9e89_808c;
    pub const SET_PED_CAN_RAGDOLL: u64 = 0xa95a_b1d5_4ed7_c88f;
    pub const CLEAR_RAGDOLL_BLOCKING_FLAGS: u64 = 0x302f_f5b4_2792_efe0;
    pub const DISABLE_PLAYER_FIRING: u64 = 0x2a06_0376_d68f_6d60;
    pub const DISABLE_CONTROL_ACTION: u64 = 0xf863_0943_0166_4992;
    pub const REVOKE_SCREEN_FADE_OUT: u64 = 0x4cee_dcc2_4aa1_0604;
    pub const IS_PED_IN_ANY_VEHICLE: u64 = 0xe2da_35f4_6685_4298;
    pub const GET_VEHICLE_PED_IS_USING: u64 = 0xe5d1_5782_9f6b_52fe;
    pub const GET_ENTITY_MODEL: u64 = 0x6def_2c9a_2589_560c;
    pub const IS_PED_SHOOTING: u64 = 0x32f8_0e5e_cb9e_97d7;
    pub const IS_PLAYER_FREE_AIMING: u64 = 0xb41e_3162_6c90_6982;
    pub const GET_PLAYER_WANTED_LEVEL: u64 = 0xf674_0262_543a_cd06;
    pub const IS_PLAYER_BEING_ARRESTED: u64 = 0x9c3a_7c8b_37e7_c516;
    pub const RESET_PLAYER_ARREST_STATE: u64 = 0x3ce0_e8af_ed6e_86ce;
    pub const GET_PED_CURRENT_HELD_WEAPON: u64 = 0xa8fe_d254_7bda_3a0f;
    pub const IS_PED_RELOADING: u64 = 0x739b_a6ae_db4e_ff39;
    pub const IS_PED_IN_MELEE_COMBAT: u64 = 0xe152_aea6_b1df_64d3;
    pub const IS_PED_RUNNING_MELEE_TASK: u64 = 0x72ca_8a3b_6bec_d283;
    pub const TASK_COMBAT_PED: u64 = 0xf845_3b7b_0e99_1b7b;
    pub const SET_ENTITY_VELOCITY: u64 = 0x9169_2e90_e366_4484;
    pub const IS_PED_SWIMMING: u64 = 0xed6a_4b3d_621c_d89c;
    pub const IS_PED_SWIMMING_UNDER_WATER: u64 = 0xac66_d0cb_3fdb_7965;
    pub const IS_PED_FALLING: u64 = 0x0e3b_205c_046d_5efd;
    pub const IS_ENTITY_IN_WATER: u64 = 0x53bb_98dc_221a_3eda;
    pub const IS_ENTITY_ON_FIRE: u64 = 0x31da_83c1_e428_3c8e;
    pub const GET_ENTITY_SPEED: u64 = 0x5acc_207e_0494_5aef;
    pub const GET_VEHICLE_ENGINE_HEALTH: u64 = 0xbc4d_df7e_6f24_0053;
    pub const HAS_ENTITY_COLLIDED_WITH_ANYTHING: u64 = 0x38b0_6f00_20e7_8ae1;
    pub const DOES_ENTITY_EXIST: u64 = 0xd1f0_e988_2bd4_2914;
    pub const SET_ENTITY_COORDS_NO_OFFSET: u64 = 0x53e2_5c7a_dc65_ccae;
    pub const SET_ENTITY_HEADING: u64 = 0xba3b_9ae4_30d4_63f9;
    pub const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: u64 = 0x9268_240b_6075_56b2;
    pub const GET_FINAL_RENDERED_CAM_COORD: u64 = 0x13d4_be90_acad_1fda;
    pub const GET_FINAL_RENDERED_CAM_ROT: u64 = 0x7a22_d935_9fd9_7a42;
    pub const GET_FINAL_RENDERED_CAM_FOV: u64 = 0xe1af_7095_fb50_8868;
    pub const GET_CLOCK_HOURS: u64 = 0x3d4e_6e66_37d3_0df7;
    pub const GET_CLOCK_MINUTES: u64 = 0x47dc_2440_b1e9_ddce;
    pub const SET_CLOCK_TIME: u64 = 0x04d2_1127_c5ad_3a60;
    pub const GET_PREV_WEATHER_TYPE_HASH_NAME: u64 = 0x4358_cd16_b414_bd51;
    pub const SET_WEATHER_TYPE: u64 = 0x01f6_a4a5_a6e8_b0e5;
    pub const GET_WAYPOINT_COORDS: u64 = 0x3c08_78c4_d64c_f2f8;
    pub const GET_PLAYER_INDEX: u64 = 0x26a8_372b_b81c_7a4f;
    pub const CHANGE_PLAYER_TO_PED: u64 = 0x0ab7_68c9_0340_657c;
    // natives-gta6-merged.json (AUDIO), in ViceHook.dll's name table as (entity, int); the game's
    // scripts call it with 32-bit voice hashes, Hash("jason") and Hash("lucia") among them.
    pub const SET_AMBIENT_VOICE_NAME: u64 = 0x86d4_6eae_7127_a875;
    // handlers.tsv + ViceHook natives.h, (ped, bool); a per-ped flag, read at handler rva 0x4BF8C90.
    pub const SET_IS_SCRIPTED_SPEECH_DISABLED: u64 = 0x1cee_af1d_4d21_c514;
    pub const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xf7d1_a791_23e6_3d77;
    pub const PLACE_ENTITY_ON_GROUND_PROPERLY: u64 = 0x6188_d2d6_6a78_6ec4;
    pub const IS_PED_WALKING: u64 = 0xd464_f8e5_21b3_e7b4;
    pub const IS_PED_RUNNING: u64 = 0xe890_d75d_3ad7_9003;
    pub const IS_PED_SPRINTING: u64 = 0xd3f0_3e97_a81b_a832;
    pub const IS_PED_JUMPING: u64 = 0xff5f_4068_3125_43a6;
    pub const IS_PED_CLIMBING: u64 = 0xb740_19dc_ac17_34b0;
    pub const IS_PED_VAULTING: u64 = 0x0a8c_f4a1_ee83_8f2e;
    pub const IS_PED_DUCKING: u64 = 0x4a3a_1814_99f7_9ef6;
    pub const IS_AIM_CAM_ACTIVE: u64 = 0x46f6_1f88_9670_ba90;
    pub const IS_PED_USING_ANY_SCENARIO: u64 = 0x7f07_aebc_a854_b5cf;
    pub const IS_PED_ACTIVE_IN_SCENARIO: u64 = 0x7d37_d33c_55ec_a06b;
    pub const GET_SCENARIO_POINT_TYPE_PED_IS_USING: u64 = 0xaa78_625d_d2fa_8e44;
    pub const TASK_USE_NEAREST_SCENARIO_TO_COORD: u64 = 0x9991_d4f1_cdd4_0215;
    pub const TASK_USE_NEAREST_SCENARIO_TO_COORD_WARP: u64 = 0xc094_893c_a71d_1f0d;
    pub const TASK_START_SCENARIO_IN_PLACE_HASH: u64 = 0xedd6_eab0_adb4_abc9;
    pub const TASK_GO_TO_COORD_ANY_MEANS: u64 = 0x8705_c177_a43b_b734;
    pub const SET_PED_DESIRED_MOVE_BLEND_RATIO: u64 = 0x8e96_ed3a_e167_d537;
    pub const SET_PED_MOVE_RATE_OVERRIDE: u64 = 0x5af5_c62e_f7a4_07f0; // 0x05DFEEA1.cs:16134 (ped, 1.15)
    pub const SET_PED_KEEP_TASK: u64 = 0xf043_fd10_68e2_c789;
    pub const TASK_STAND_STILL: u64 = 0x126c_e6a6_6e64_1ec1;
    pub const TASK_ACHIEVE_HEADING: u64 = 0x6780_e0c2_6c46_c5c8;
    pub const TASK_JUMP: u64 = 0xfb1f_984e_f51b_f79e;
    pub const TASK_CLIMB: u64 = 0xbcae_ed0e_7626_033d;
    pub const SET_CURRENT_PED_WEAPON: u64 = 0xab68_83f3_5209_6d4d;
    pub const SHOOT_SINGLE_BULLET_BETWEEN_COORDS: u64 = 0x389f_90d3_7989_ab34;
    pub const TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD: u64 = 0xc7a4_753f_eece_a54c;
    pub const GET_ENTITY_ROTATION: u64 = 0x3cd3_4b70_1f63_5079;
    pub const SET_ENTITY_ROTATION: u64 = 0x0121_bbe1_6337_ceb2;
    pub const SET_VEHICLE_ENGINE_ON: u64 = 0x3465_d187_49b3_05eb;
    pub const GET_PED_IN_VEHICLE_SEAT: u64 = 0x8f49_ac99_44bf_22dd;
    pub const SET_ENTITY_CAN_BE_DAMAGED: u64 = 0x46f1_79e0_f2f9_2add;
    pub const SET_PED_MAX_HEALTH: u64 = 0xb0cb_e62c_0a09_c873;
    pub const HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY: u64 = 0xeebc_5379_8491_8413;
    pub const CLEAR_ENTITY_LAST_DAMAGE_ENTITY: u64 = 0xb231_02f0_44e6_5382;
    pub const FREEZE_ENTITY_POSITION: u64 = 0x294e_68ab_8261_0485;

    // Source: name table inside D:\63ahg-rflop\Game\mods\ViceHook.dll (same ids in Game\bin), game build
    // v1.0.2.1, table confidence "corroborated", not verified live. Call shape for the deletes (one pushed
    // pointer to a 128-bit handle copy) read from Game\mods\Kerosene.asi disassembly, not verified live.
    // GET_PREV_WEATHER_TYPE_HASH_NAME above was mistyped (..b251); the table value is ..bd51.
    pub const DELETE_ENTITY: u64 = 0x42e6_5b68_b32c_7387; // (Entity*)
    pub const DELETE_PED: u64 = 0x066c_9a3a_33f1_0ebf; // (Ped*)
    pub const DELETE_VEHICLE: u64 = 0x73b5_8f07_1df5_6f62; // (Vehicle*)
    pub const SET_ENTITY_AS_NO_LONGER_NEEDED: u64 = 0xe9d4_698b_b68e_2d07; // (Entity*)

    // Ambient population, one float each, effective for the current frame only.
    // [name table in %LOCALAPPDATA%\VODKA\mods\ViceHook.dll | game v1.0.2.1 | table confidence as
    // noted | not verified live]
    pub const SET_PED_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x20e1_0293_d13a_dd21; // inferred-medium
    pub const SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x1df5_91da_54f2_aac0; // guide
    pub const SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x5e3f_c767_85aa_9ebc; // corroborated
    pub const SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x03d8_4ecc_9f9c_8b14; // corroborated
    pub const SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0x6f1e_15f3_e06e_2bbb; // corroborated
    pub const SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME: u64 = 0xc729_e2b5_0120_5689; // corroborated

    // Ids present in the ViceHook name table; names, argument types and call shapes from the game's
    // decompiled scripts. [build 1794606036 | file:line per constant | not verified live]
    pub const REQUEST_OUTFIT_COLLECTION: u64 = 0xf3c8_7e2f_9f2f_f6b1; // gamemodes.cs:67170 () -> int
    pub const COPY_PED_OUTFIT_TO_COLLECTION: u64 = 0xb50c_7619_ae6b_8700; // gamemodes.cs:67171 (ped, int)
    pub const FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED: u64 = 0x445e_49c5_5e96_bd9e; // gamemodes.cs:67174 (int, any, ped, int)
    pub const INSERT_OUTFIT_COLLECTION_ITEM: u64 = 0x7022_29c7_0178_11f7; // gamemodes.cs:151888 (int, item key)
    pub const REMOVE_OUTFIT_COLLECTION_ITEM: u64 = 0x0154_5934_1c6a_1f83; // 0x9EDAAB12.cs:262152 (int, item hash)
    pub const RELEASE_OUTFIT_COLLECTION: u64 = 0x8d7f_c247_5110_7432; // gamemodes.cs:67181 (int)
    pub const SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT: u64 = 0x16f5_45da_2066_c11a; // 0x0253CA49.cs:175 (ped, false)
    pub const SET_PED_CAN_PLAY_AMBIENT_ANIMS: u64 = 0x66da_58f1_9c8c_2ecb; // 0x1EADE3C7.cs:5836 (ped, false)
    pub const SET_PED_CAN_PLAY_AMBIENT_BASE_ANIMS: u64 = 0xeada_b8bf_f14f_a7a2; // 0x4558298E.cs:2779 (ped, false)
}

/// Verified ground-surveyed fallback spawn point (Jason's House, Key Lento) for txAdmin Safe Respawn
const DEFAULT_SAFE_SPAWN: (f32, f32, f32) = (-2339.1, -5535.5, 3.2);

/// Slot-safe GTA VI tactical loadout (1 Pistol + 1 SMG + 1 Rifle + 1 Knife) for txAdmin / Launcher actions
const SAFE_LOADOUT: &[(&str, u32)] = &[
    ("Klose K17 (Pistol)", 0x5875_B5DC),
    ("Vom Feuer VF5 (SMG)", 0x9B87_7501),
    ("Duke 556 (Rifle)", 0x298D_4E30),
    ("Combat Knife", 0x4969_611C),
];

#[derive(Clone, Default)]
pub(crate) struct LiveState {
    pub pos: Vec3,
    pub heading: f32,
    pub health: f32,
    pub max_health: f32,
    pub speed_kmh: f32,
    pub in_vehicle: bool,
    pub vehicle_model: u32,
    pub vehicle_engine_hp: f32,
    pub vehicle_collided: bool,
    pub weapon_hash: u32,
    pub aiming: bool,
    pub shooting: bool,
    pub reloading: bool,
    pub melee_combat: bool,
    pub in_water: bool,
    pub underwater: bool,
    pub on_fire: bool,
    pub falling: bool,
    pub wanted_level: i32,
    pub being_arrested: bool,
    pub dead: bool,
    pub downed: bool,
    pub cause_of_death: u32,
    pub active: bool,
    pub ext: PeerExtState,
    pub env: WorldEnvState,
    /// When the script thread last read the position.
    pub captured: Option<Instant>,
}

#[derive(Clone, Deserialize)]
struct IpcAction {
    cmd: Option<String>,
    kind: Option<String>,
    hash: Option<u64>,
    label: Option<String>,
}

#[derive(Serialize)]
struct IpcStatus {
    connected: bool,
    role: String,
    active: bool,
    /// Why the server refused this player; empty once it lets them in.
    rejected: String,
}

/// Shown by the launcher, which cannot see the server's answer itself.
static LAST_REJECTION: Mutex<String> = Mutex::new(String::new());

fn note_rejection(reason: &str) {
    if let Ok(mut g) = LAST_REJECTION.lock() {
        *g = reason.chars().take(300).collect();
    }
}

#[derive(Clone)]
struct PendingAction {
    kind: String,
    hash: u64,
    label: String,
}

static OUR_MODULE: AtomicUsize = AtomicUsize::new(0);
static VICEHOOK_REGISTERED: AtomicBool = AtomicBool::new(false);
static NET_CONNECTED: AtomicBool = AtomicBool::new(false);
static IPC_STARTED: AtomicBool = AtomicBool::new(false);
static GOD_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static DOWNED_ACTIVE: AtomicBool = AtomicBool::new(false);
static PVP_ENABLED: AtomicBool = AtomicBool::new(false);
static CHAR_SELECT_FREEZE: AtomicBool = AtomicBool::new(false);
static HELD_SAVE_TOKEN: AtomicU32 = AtomicU32::new(0);
static CURRENT_PING_MS: AtomicU32 = AtomicU32::new(0);
static CUSTOM_SCENARIO_HASH: AtomicU32 = AtomicU32::new(0);
/// The local ped was revived: refresh the slow telemetry tier now.
static RESAMPLE_SLOW: AtomicBool = AtomicBool::new(false);
static RAW_KEY_DOWN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
static RAW_KEY_LATCH: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
static SERVER_WORLD_ENV: Mutex<WorldEnvState> = Mutex::new(WorldEnvState {
    valid: false,
    hour: 12,
    minute: 0,
    weather: 0,
});
static MY_ROLE: Mutex<String> = Mutex::new(String::new());
/// Bumped by the network thread when a session ends; the script fiber then releases everything it owns.
static SESSION_EPOCH: AtomicU64 = AtomicU64::new(0);
static PENDING_ACTIONS: Mutex<VecDeque<PendingAction>> = Mutex::new(VecDeque::new());
static OUTBOUND_REQUESTS: Mutex<VecDeque<PendingAction>> = Mutex::new(VecDeque::new());
static PENDING_CLIENT_SCRIPTS: Mutex<Option<Vec<ClientScript>>> = Mutex::new(None);
static INBOUND_LUA_EVENTS: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());
static OUTBOUND_LUA_EVENTS: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());
static LIVE_STATE: Mutex<LiveState> = Mutex::new(LiveState {
    pos: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
    heading: 0.0,
    health: 100.0,
    max_health: 100.0,
    speed_kmh: 0.0,
    in_vehicle: false,
    vehicle_model: 0,
    vehicle_engine_hp: 1000.0,
    vehicle_collided: false,
    weapon_hash: 0,
    aiming: false,
    shooting: false,
    reloading: false,
    melee_combat: false,
    in_water: false,
    underwater: false,
    on_fire: false,
    falling: false,
    wanted_level: 0,
    being_arrested: false,
    dead: false,
    downed: false,
    cause_of_death: 0,
    active: false,
    ext: PeerExtState {
        model_hash: 0,
        weapon_hash: 0,
        move_mode: 0,
        action_flags: 0,
        scenario_hash: 0,
        aim_target: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
        veh_model: 0,
        veh_pos: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
        veh_rot: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
        veh_speed: 0.0,
        veh_seat: -128,
        ping_ms: 0,
        vel: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
    },
    env: WorldEnvState {
        valid: false,
        hour: 12,
        minute: 0,
        weather: 0,
    },
    captured: None,
});

pub(crate) fn current_role() -> String {
    let r = MY_ROLE.lock().map(|g| g.clone()).unwrap_or_default();
    if r.is_empty() {
        "player".to_string()
    } else {
        r
    }
}

pub(crate) fn is_net_connected() -> bool {
    NET_CONNECTED.load(Ordering::Relaxed)
}

pub(crate) fn current_ping_ms() -> u32 {
    CURRENT_PING_MS.load(Ordering::Relaxed)
}

pub(crate) fn is_pvp_enabled() -> bool {
    PVP_ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn set_pvp_enabled(enabled: bool) {
    PVP_ENABLED.store(enabled, Ordering::Release);
}

#[derive(Clone)]
pub(crate) struct RemotePeerTarget {
    pub id: Uuid,
    pub name: String,
    pub pos: Vec3,
    pub heading: f32,
    pub health: f32,
    pub in_vehicle: bool,
    pub ext: PeerExtState,
}

static REMOTE_PEERS: Mutex<Vec<RemotePeerTarget>> = Mutex::new(Vec::new());
static DIAG: Mutex<diag::Diag> = Mutex::new(diag::Diag::new());
/// Whether player state currently leaves over UDP.
static TX_UDP: AtomicBool = AtomicBool::new(false);
const DIAG_PERIOD_MS: u64 = 5000;

fn diag_peer(id: Uuid, f: impl FnOnce(&mut diag::Peer)) {
    if let Ok(mut d) = DIAG.lock() {
        f(d.peer(id));
    }
}

/// Script fiber: writes the diagnostics of the window that just ended.
fn write_diag(peers: &[RemotePeerTarget]) {
    let source = INTERP_SOURCE.lock().ok().and_then(|g| g.clone());
    let link = diag::Link {
        clock_offset_ms: source.and_then(|(_, c)| c.lock().ok().map(|c| c.offset_ms())).unwrap_or(0),
        rtt_ms: CURRENT_PING_MS.load(Ordering::Relaxed),
        tx_udp: TX_UDP.load(Ordering::Relaxed),
    };
    let live: Vec<Uuid> = peers.iter().map(|p| p.id).collect();
    let lines = match DIAG.lock() {
        Ok(mut d) => d.report(now_ms(), &live, &link),
        Err(_) => return,
    };
    for line in lines {
        log_line(&line);
    }
}

/// The live session's interpolation buffers and clock; `None` while disconnected.
static INTERP_SOURCE: Mutex<Option<(Arc<Mutex<SnapshotSync>>, Arc<Mutex<ClockSync>>)>> = Mutex::new(None);

/// Script fiber, once per frame: sample every peer at this frame's time and publish for `current_remote_peers`.
fn sample_remote_peers() -> Vec<RemotePeerTarget> {
    let source = INTERP_SOURCE.lock().ok().and_then(|g| g.clone());
    let mut out = Vec::new();
    if let Some((snaps, clock)) = source {
        let now = now_ms();
        let rtt_ms = CURRENT_PING_MS.load(Ordering::Relaxed) as u64;
        if let Ok(mut sync) = snaps.lock() {
            let delay = sync.delay.step();
            let (render_time, offset) = clock
                .lock()
                .map(|c| (c.render_time(now, rtt_ms, delay), c.offset_ms()))
                .unwrap_or((now, 0));
            sync.tracks.retain(|_, tr| now.saturating_sub(tr.last_seen_ms) < 6000);
            out.reserve(sync.tracks.len());
            for (pid, tr) in sync.tracks.iter() {
                if let Some(newest) = tr.newest_server_ms {
                    diag_peer(*pid, |d| {
                        d.age_ms.add((now as i64 + offset - newest as i64) as f32);
                        d.samples += 1;
                        d.extrapolated += u32::from(render_time > newest);
                    });
                }
                if let Some(s) = tr.interp.sample(render_time) {
                    out.push(RemotePeerTarget {
                        id: *pid,
                        name: tr.name.clone(),
                        pos: s.pos,
                        heading: s.heading,
                        health: s.health,
                        in_vehicle: s.in_vehicle,
                        ext: s.ext,
                    });
                }
            }
        }
    }
    if let Ok(mut g) = REMOTE_PEERS.lock() {
        g.clone_from(&out);
    }
    out
}

/// `suppress_ambient` from rfo.toml.
static SUPPRESS_AMBIENT: AtomicBool = AtomicBool::new(true);
/// Outfits relayed by the server for the other players.
static PEER_OUTFITS: Mutex<Vec<(Uuid, outfit::Outfit)>> = Mutex::new(Vec::new());
/// What the local player last put on through `game.set_outfit`; survives reconnects.
static LOCAL_OUTFIT: Mutex<Option<outfit::Outfit>> = Mutex::new(None);

/// `sync_clothing` from rfo.toml.
static SYNC_CLOTHING: AtomicBool = AtomicBool::new(true);
/// Worn items of the other players, and of this one as last read from the game.
static PEER_CLOTHES: Mutex<Vec<(Uuid, outfit::Clothes)>> = Mutex::new(Vec::new());
static LOCAL_CLOTHES: Mutex<Option<String>> = Mutex::new(None);

fn peer_clothes(id: Uuid) -> Option<outfit::Clothes> {
    PEER_CLOTHES
        .lock()
        .ok()
        .and_then(|l| l.iter().find(|(p, _)| *p == id).map(|(_, c)| c.clone()))
}

/// Payload comes from another player by way of the server: anything malformed is dropped.
fn store_peer_outfit(payload: &str) {
    if let Some((id, c)) = outfit::parse_clothes_relay(payload) {
        if id != current_my_id() {
            if let Ok(mut list) = PEER_CLOTHES.lock() {
                list.retain(|(p, _)| *p != id);
                if list.len() < rfo_shared::MAX_PLAYERS * 2 {
                    list.push((id, c));
                }
            }
        }
        return;
    }
    let Some((id, o)) = outfit::parse_relay(payload) else {
        return;
    };
    if id == current_my_id() {
        return;
    }
    if let Ok(mut list) = PEER_OUTFITS.lock() {
        list.retain(|(p, _)| *p != id);
        if list.len() < rfo_shared::MAX_PLAYERS * 2 {
            list.push((id, o));
        }
    }
}

fn peer_outfit(id: Uuid) -> Option<outfit::Outfit> {
    PEER_OUTFITS
        .lock()
        .ok()
        .and_then(|l| l.iter().find(|(p, _)| *p == id).map(|(_, o)| *o))
}

fn send_local_outfit() {
    if let Some(wire) = LOCAL_CLOTHES.lock().ok().and_then(|g| g.clone()) {
        queue_outbound_lua_event(outfit::EVENT.into(), wire);
    }
    if let Some(o) = LOCAL_OUTFIT.lock().ok().and_then(|g| *g) {
        queue_outbound_lua_event(outfit::EVENT.into(), o.encode());
    }
}

pub(crate) fn current_remote_peers() -> Vec<RemotePeerTarget> {
    REMOTE_PEERS.lock().map(|g| g.clone()).unwrap_or_default()
}

pub(crate) fn current_live_state() -> LiveState {
    LIVE_STATE.lock().map(|s| s.clone()).unwrap_or_default()
}

fn push_bounded<T>(q: &mut VecDeque<T>, item: T, cap: usize) {
    while q.len() >= cap {
        q.pop_front();
    }
    q.push_back(item);
}

pub(crate) fn queue_outbound_lua_event(event: String, payload: String) {
    if let Ok(mut q) = OUTBOUND_LUA_EVENTS.lock() {
        push_bounded(&mut q, (event, payload), 256);
    }
}

#[derive(Clone)]
pub(crate) enum OutboundEntityMsg {
    Spawn {
        local_tag: u64,
        kind: EntityKind,
        model_hash: u64,
        pos: Vec3,
        heading: f32,
        health: f32,
        max_health: f32,
        weapon_hash: u32,
    },
    Update {
        net_id: u64,
        pos: Vec3,
        vel: Vec3,
        heading: f32,
        health: f32,
        weapon_hash: u32,
        action_flags: u16,
        target_peer: Option<Uuid>,
    },
    Damage {
        net_id: u64,
        damage: f32,
        weapon_hash: u32,
    },
    Despawn {
        net_id: u64,
    },
}

static MY_PLAYER_ID: Mutex<Uuid> = Mutex::new(Uuid::nil());
static SERVER_ENTITIES: OnceLock<Mutex<EntityStore>> = OnceLock::new();
static INBOUND_ENTITY_BINDS: Mutex<VecDeque<(u64, u64, Option<Uuid>)>> = Mutex::new(VecDeque::new());
static INBOUND_ENTITY_DAMAGES: Mutex<VecDeque<(u64, f32, f32, Option<Uuid>, u32)>> =
    Mutex::new(VecDeque::new());
static INBOUND_ENTITY_DESPAWNS: Mutex<VecDeque<u64>> = Mutex::new(VecDeque::new());
static OUTBOUND_ENTITY_MSGS: Mutex<VecDeque<OutboundEntityMsg>> = Mutex::new(VecDeque::new());

pub(crate) fn server_entities() -> &'static Mutex<EntityStore> {
    SERVER_ENTITIES.get_or_init(|| Mutex::new(EntityStore::default()))
}

pub(crate) fn current_my_id() -> Uuid {
    MY_PLAYER_ID.lock().map(|g| *g).unwrap_or_else(|_| Uuid::nil())
}

pub(crate) fn queue_outbound_entity_msg(m: OutboundEntityMsg) {
    if let Ok(mut q) = OUTBOUND_ENTITY_MSGS.lock() {
        push_bounded(&mut q, m, 256);
    }
}

pub(crate) mod vicehook {
    use super::*;
    use std::ffi::c_void;

    type FnNativeInit = unsafe extern "C" fn(u64);
    type FnNativePush64 = unsafe extern "C" fn(u64);
    type FnNativeCall = unsafe extern "C" fn() -> *mut u64;
    type FnNativeExists = unsafe extern "C" fn(u64) -> bool;
    type FnScriptRegister = unsafe extern "C" fn(HMODULE, extern "C" fn());
    type FnScriptUnregister = unsafe extern "C" fn(HMODULE);
    type FnScriptWait = unsafe extern "C" fn(u32);
    type FnKeyboardHandler = extern "C" fn(u32, u16, u8, i32, i32, i32, i32);
    type FnKeyboardHandlerRegister = unsafe extern "C" fn(FnKeyboardHandler);
    type FnKeyboardHandlerUnregister = unsafe extern "C" fn(FnKeyboardHandler);
    type FnGetGameVersion = unsafe extern "C" fn() -> i32;
    type FnGiveWeapon = unsafe extern "C" fn(*const [u64; 2], u32) -> bool;
    type FnSpawnVehicle = unsafe extern "C" fn(u64, *const [f32; 3], f32, *mut [u64; 2]) -> bool;
    type FnSpawnPed = unsafe extern "C" fn(u64, *const [f32; 3], f32, *mut [u64; 2]) -> bool;
    /// `bool outfitApply(const Ped*, u32 outfit)`: rcx points at the 16 byte handle, edx is the id,
    /// al is the result. Script thread only; yields up to 300 frames while the outfit streams.
    /// [disassembly of the export, VODKA\mods\ViceHook.dll | game v1.0.2.1 | not verified live]
    type FnOutfitApply = unsafe extern "C" fn(*const [u64; 2], u32) -> bool;
    /// `void* getGameBase()`: the game image ViceHook runs on.
    type FnGetGameBase = unsafe extern "C" fn() -> usize;
    type FnMapMarkerAdd = unsafe extern "C" fn(*const [f32; 3], u32) -> i32;
    type FnMapMarkerMove = unsafe extern "C" fn(i32, *const [f32; 3]) -> bool;
    type FnMapMarkerScale = unsafe extern "C" fn(i32, f32) -> bool;
    type FnMapMarkerRemove = unsafe extern "C" fn(i32) -> bool;
    type FnGetFlowActiveNodes = unsafe extern "C" fn(*mut u32, i32) -> i32;
    type FnFlowRun = unsafe extern "C" fn(*const i8, *mut i8, i32) -> bool;
    type FnHudObjectiveGet = unsafe extern "C" fn(*mut i8, u32) -> i32;
    type FnHudObjective = unsafe extern "C" fn(*const i8, u32) -> bool;
    type FnHoldGameSaves = unsafe extern "C" fn(u32) -> u32;
    type FnDropHeldSaves = unsafe extern "C" fn(u32);
    type FnMoneyGet = unsafe extern "C" fn(i32) -> i64;
    type FnMoneyAdd = unsafe extern "C" fn(i32, i64) -> bool;
    type FnShowNotification = unsafe extern "C" fn(*const i8);
    type FnDrawRect = unsafe extern "C" fn(f32, f32, f32, f32, u32);
    type FnDrawBlur = unsafe extern "C" fn(f32, f32, f32, f32, f32, u32);
    type FnDrawText = unsafe extern "C" fn(*const i8, f32, f32, f32, u32, i32);
    type FnBlockGameKey = unsafe extern "C" fn(i32);
    type FnTimecycleVarSet = unsafe extern "C" fn(u32, f32) -> bool;
    type FnTimecycleVarClear = unsafe extern "C" fn(u32);
    type FnTimecycleClear = unsafe extern "C" fn();
    type FnWorldGetAll = unsafe extern "C" fn(i32, *mut [u64; 2], i32) -> i32;
    type FnCatalogGet = unsafe extern "C" fn(*const i8, *mut i8, usize) -> isize;

    struct Api {
        native_init: FnNativeInit,
        native_push64: FnNativePush64,
        native_call: FnNativeCall,
        native_exists: FnNativeExists,
        #[allow(dead_code)]
        script_register: FnScriptRegister,
        script_unregister: FnScriptUnregister,
        script_wait: FnScriptWait,
        keyboard_unregister: Option<FnKeyboardHandlerUnregister>,
        #[allow(dead_code)]
        get_game_version: FnGetGameVersion,
        give_weapon: Option<FnGiveWeapon>,
        spawn_vehicle: Option<FnSpawnVehicle>,
        spawn_ped: Option<FnSpawnPed>,
        outfit_apply: Option<FnOutfitApply>,
        get_game_base: Option<FnGetGameBase>,
        map_marker_add: Option<FnMapMarkerAdd>,
        map_marker_move: Option<FnMapMarkerMove>,
        map_marker_scale: Option<FnMapMarkerScale>,
        map_marker_remove: Option<FnMapMarkerRemove>,
        get_flow_active_nodes: Option<FnGetFlowActiveNodes>,
        flow_run: Option<FnFlowRun>,
        hud_objective_get: Option<FnHudObjectiveGet>,
        hud_objective: Option<FnHudObjective>,
        hold_game_saves: Option<FnHoldGameSaves>,
        drop_held_saves: Option<FnDropHeldSaves>,
        money_get: Option<FnMoneyGet>,
        money_add: Option<FnMoneyAdd>,
        show_notification: Option<FnShowNotification>,
        draw_rect: Option<FnDrawRect>,
        draw_blur: Option<FnDrawBlur>,
        draw_text: Option<FnDrawText>,
        block_game_key: Option<FnBlockGameKey>,
        #[allow(dead_code)]
        timecycle_var_set: Option<FnTimecycleVarSet>,
        #[allow(dead_code)]
        timecycle_var_clear: Option<FnTimecycleVarClear>,
        timecycle_clear: Option<FnTimecycleClear>,
        world_get_all: Option<FnWorldGetAll>,
        catalog_get: Option<FnCatalogGet>,
    }

    unsafe impl Send for Api {}
    unsafe impl Sync for Api {}

    static API: OnceLock<Api> = OnceLock::new();

    unsafe fn proc<T>(hmod: HMODULE, name: &[u8]) -> Option<T> {
        let addr = GetProcAddress(hmod, PCSTR(name.as_ptr()))?;
        Some(std::mem::transmute_copy::<_, T>(&addr))
    }

    unsafe fn ensure_vicehook_module() -> Option<HMODULE> {
        if let Ok(h) = GetModuleHandleA(PCSTR(b"ViceHook.dll\0".as_ptr())) {
            if !h.is_invalid() {
                return Some(h);
            }
        }
        // Only load ViceHook.dll inside actual game host processes (vodka.exe / GTA VI.exe / game_scarlett_master.exe),
        // never inside launcher UI processes.
        let mut exe_buf = [0u16; 1024];
        let elen = GetModuleFileNameW(HMODULE(core::ptr::null_mut()), &mut exe_buf) as usize;
        let exe_path = if elen > 0 && elen < exe_buf.len() {
            Some(PathBuf::from(String::from_utf16_lossy(&exe_buf[..elen])))
        } else {
            None
        };
        let exe_name = exe_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if exe_name.contains("launcher") {
            return None;
        }

        let mdir = crate::module_dir();
        let exe_dir = exe_path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let local_vodka = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("VODKA").join("mods").join("ViceHook.dll"));
        let cfg = crate::load_config();

        let candidates = [
            mdir.as_ref().map(|d| d.join("ViceHook.dll")),
            local_vodka,
            exe_dir.as_ref().map(|d| d.join("mods").join("ViceHook.dll")),
            exe_dir
                .as_ref()
                .and_then(|d| d.parent())
                .and_then(|d| d.parent())
                .map(|d| d.join("Game").join("mods").join("ViceHook.dll")),
            Some(PathBuf::from(&cfg.game_root).join("mods").join("ViceHook.dll")),
        ];

        for cand in candidates.into_iter().flatten() {
            if cand.is_file() {
                let mut wide: Vec<u16> = cand.as_os_str().encode_wide().collect();
                wide.push(0);
                if let Ok(h) = LoadLibraryW(PCWSTR(wide.as_ptr())) {
                    if !h.is_invalid() {
                        log_line(&format!("Auto-loaded ViceHook.dll from {}", cand.display()));
                        return Some(h);
                    }
                }
            }
        }
        None
    }

    pub fn try_attach_and_register() -> bool {
        if VICEHOOK_REGISTERED.load(Ordering::Acquire) {
            return true;
        }
        unsafe {
            let Some(hvh) = ensure_vicehook_module() else {
                return false;
            };
            let Some(native_init) = proc::<FnNativeInit>(hvh, b"nativeInit\0") else { return false };
            let Some(native_push64) = proc::<FnNativePush64>(hvh, b"nativePush64\0") else { return false };
            let Some(native_call) = proc::<FnNativeCall>(hvh, b"nativeCall\0") else { return false };
            let Some(native_exists) = proc::<FnNativeExists>(hvh, b"nativeExists\0") else { return false };
            let Some(script_register) = proc::<FnScriptRegister>(hvh, b"scriptRegister\0") else { return false };
            let Some(script_unregister) = proc::<FnScriptUnregister>(hvh, b"scriptUnregister\0") else { return false };
            let Some(script_wait) = proc::<FnScriptWait>(hvh, b"scriptWait\0") else { return false };
            let Some(get_game_version) = proc::<FnGetGameVersion>(hvh, b"getGameVersion\0") else { return false };

            let keyboard_register = proc::<FnKeyboardHandlerRegister>(hvh, b"keyboardHandlerRegister\0");
            let keyboard_unregister = proc::<FnKeyboardHandlerUnregister>(hvh, b"keyboardHandlerUnregister\0");

            let give_weapon = proc::<FnGiveWeapon>(hvh, b"giveWeapon\0");
            let spawn_vehicle = proc::<FnSpawnVehicle>(hvh, b"spawnVehicle\0");
            let spawn_ped = proc::<FnSpawnPed>(hvh, b"spawnPed\0");
            let outfit_apply = proc::<FnOutfitApply>(hvh, b"outfitApply\0");
            if outfit_apply.is_none() {
                log_line("ViceHook has no outfitApply export, outfit sync disabled");
            }
            let get_game_base = proc::<FnGetGameBase>(hvh, b"getGameBase\0");
            let map_marker_add = proc::<FnMapMarkerAdd>(hvh, b"mapMarkerAdd\0");
            let map_marker_move = proc::<FnMapMarkerMove>(hvh, b"mapMarkerMove\0");
            let map_marker_scale = proc::<FnMapMarkerScale>(hvh, b"mapMarkerScale\0");
            let map_marker_remove = proc::<FnMapMarkerRemove>(hvh, b"mapMarkerRemove\0");
            let get_flow_active_nodes = proc::<FnGetFlowActiveNodes>(hvh, b"getFlowActiveNodes\0");
            let flow_run = proc::<FnFlowRun>(hvh, b"flowRun\0");
            let hud_objective_get = proc::<FnHudObjectiveGet>(hvh, b"hudObjectiveGet\0");
            let hud_objective = proc::<FnHudObjective>(hvh, b"hudObjective\0");
            let hold_game_saves = proc::<FnHoldGameSaves>(hvh, b"holdGameSaves\0");
            let drop_held_saves = proc::<FnDropHeldSaves>(hvh, b"dropHeldSaves\0");
            let money_get = proc::<FnMoneyGet>(hvh, b"moneyGet\0");
            let money_add = proc::<FnMoneyAdd>(hvh, b"moneyAdd\0");
            let show_notification = proc::<FnShowNotification>(hvh, b"showNotification\0");
            let draw_rect = proc::<FnDrawRect>(hvh, b"drawRect\0");
            let draw_blur = proc::<FnDrawBlur>(hvh, b"drawBlur\0");
            let draw_text = proc::<FnDrawText>(hvh, b"drawText\0");
            let block_game_key = proc::<FnBlockGameKey>(hvh, b"blockGameKey\0");
            let timecycle_var_set = proc::<FnTimecycleVarSet>(hvh, b"timecycleVarSet\0");
            let timecycle_var_clear = proc::<FnTimecycleVarClear>(hvh, b"timecycleVarClear\0");
            let timecycle_clear = proc::<FnTimecycleClear>(hvh, b"timecycleClear\0");
            let world_get_all = proc::<FnWorldGetAll>(hvh, b"worldGetAll\0");
            let catalog_get = proc::<FnCatalogGet>(hvh, b"catalogGet\0");

            if get_game_version() <= 0 {
                return false;
            }

            let our_raw = OUR_MODULE.load(Ordering::Acquire);
            if our_raw == 0 {
                return false;
            }
            let our_hmod = HMODULE(our_raw as *mut c_void);

            let _ = API.set(Api {
                native_init,
                native_push64,
                native_call,
                native_exists,
                script_register,
                script_unregister,
                script_wait,
                keyboard_unregister,
                get_game_version,
                give_weapon,
                spawn_vehicle,
                spawn_ped,
                outfit_apply,
                get_game_base,
                map_marker_add,
                map_marker_move,
                map_marker_scale,
                map_marker_remove,
                get_flow_active_nodes,
                flow_run,
                hud_objective_get,
                hud_objective,
                hold_game_saves,
                drop_held_saves,
                money_get,
                money_add,
                show_notification,
                draw_rect,
                draw_blur,
                draw_text,
                block_game_key,
                timecycle_var_set,
                timecycle_var_clear,
                timecycle_clear,
                world_get_all,
                catalog_get,
            });
            load_vicehook_catalog_keys();

            if let Some(kb_reg) = keyboard_register {
                kb_reg(rfo_keyboard_handler);
            }
            script_register(our_hmod, rfo_script_main);
            // Same signature: in this ViceHook the export is a jump to scriptRegister, one fiber per call.
            // [rva 0x1D040 | ViceHook.dll sha256 a08738a5 | dumpbin | not verified live]
            match proc::<FnScriptRegister>(hvh, b"scriptRegisterAdditionalThread\0") {
                Some(additional) => additional(our_hmod, rfo_spawn_main),
                None => script_register(our_hmod, rfo_spawn_main),
            }
            VICEHOOK_REGISTERED.store(true, Ordering::Release);
            log_line("ViceHook.dll attached -> Raw KeyboardHandler + Client Lua 5.4 VM registered");
            true
        }
    }

    extern "C" fn rfo_keyboard_handler(
        key: u32,
        _repeats: u16,
        _scan_code: u8,
        _is_extended: i32,
        _is_with_alt: i32,
        _was_down_before: i32,
        is_up_now: i32,
    ) {
        let idx = key as usize;
        if idx < 256 {
            if is_up_now == 0 {
                RAW_KEY_DOWN[idx].store(true, Ordering::Release);
                RAW_KEY_LATCH[idx].store(true, Ordering::Release);
            } else {
                RAW_KEY_DOWN[idx].store(false, Ordering::Release);
            }
        }
    }

    pub fn unregister() {
        if !VICEHOOK_REGISTERED.swap(false, Ordering::AcqRel) {
            return;
        }
        let our_raw = OUR_MODULE.load(Ordering::Acquire);
        if our_raw == 0 {
            return;
        }
        if let Some(api) = API.get() {
            unsafe {
                if let Some(kb_unreg) = api.keyboard_unregister {
                    kb_unreg(rfo_keyboard_handler);
                }
                (api.script_unregister)(HMODULE(our_raw as *mut c_void));
            }
        }
    }

    pub fn is_game_focused() -> bool {
        true
    }

    pub fn lua_is_key_down(vk: i32) -> bool {
        let _at = crate::watch::mark("lua_is_key_down");
        if !(0..256).contains(&vk) {
            return false;
        }
        let idx = vk as usize;
        let down = RAW_KEY_DOWN[idx].load(Ordering::Acquire);
        let latched = RAW_KEY_LATCH[idx].swap(false, Ordering::AcqRel);
        down || latched
    }

    pub fn lua_block_key(vk: i32) {
        let _at = crate::watch::mark("lua_block_key");
        if crate::screen::game_menu_wanted(vk) {
            return;
        }
        if let Some(api) = API.get() {
            if let Some(f) = api.block_game_key {
                unsafe { f(vk) };
            }
        }
    }

    pub fn lua_draw_rect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        let _at = crate::watch::mark("lua_draw_rect");
        if let Some(api) = API.get() {
            if let Some(f) = api.draw_rect {
                unsafe { f(x, y, w, h, rgba) };
            }
        }
    }

    pub fn lua_draw_blur(x: f32, y: f32, w: f32, h: f32, amount: f32, tint_rgba: u32) {
        let _at = crate::watch::mark("lua_draw_blur");
        if let Some(api) = API.get() {
            if let Some(f) = api.draw_blur {
                unsafe { f(x, y, w, h, amount, tint_rgba) };
            }
        }
    }

    pub fn lua_set_grayscale_fx(enabled: bool) {
        let _at = crate::watch::mark("lua_set_grayscale_fx");
        if !enabled {
            if let Some(api) = API.get() {
                if let Some(tc) = api.timecycle_clear {
                    unsafe { tc() };
                }
            }
        }
    }

    pub fn lua_draw_text(s: &str, x: f32, y: f32, scale: f32, rgba: u32, align: i32) {
        let _at = crate::watch::mark("lua_draw_text");
        crate::watch::detail(format_args!("text={s:?}"));
        if let Some(api) = API.get() {
            if let Some(f) = api.draw_text {
                if let Ok(cs) = CString::new(s) {
                    unsafe { f(cs.as_ptr(), x, y, scale, rgba, align) };
                }
            }
        }
    }

    pub fn lua_notify(msg: &str) {
        let _at = crate::watch::mark("lua_notify");
        crate::watch::detail(format_args!("notify={msg:?}"));
        if let Some(api) = API.get() {
            unsafe { notify(api, msg) };
        }
    }

    static BLIPS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

    pub fn lua_map_add_blip(x: f32, y: f32, z: f32, sprite: u32) -> i32 {
        let _at = crate::watch::mark("lua_map_add_blip");
        if let Some(api) = API.get() {
            if let Some(f) = api.map_marker_add {
                let pos = [x, y, z];
                let handle = unsafe { f(&pos, sprite) };
                if handle != 0 {
                    if let Ok(mut b) = BLIPS.lock() {
                        b.push(handle);
                    }
                }
                return handle;
            }
        }
        0
    }

    /// Script handles die with the Lua VM, so its blips are removed with it.
    pub fn clear_script_blips() {
        let handles: Vec<i32> = BLIPS.lock().map(|mut b| b.drain(..).collect()).unwrap_or_default();
        for h in handles {
            lua_map_remove_blip(h);
        }
    }

    pub fn lua_map_move_blip(handle: i32, x: f32, y: f32, z: f32) -> bool {
        let _at = crate::watch::mark("lua_map_move_blip");
        if handle == 0 {
            return false;
        }
        if let Some(api) = API.get() {
            if let Some(f) = api.map_marker_move {
                let pos = [x, y, z];
                return unsafe { f(handle, &pos) };
            }
        }
        false
    }

    pub fn lua_map_set_scale(handle: i32, scale: f32) -> bool {
        let _at = crate::watch::mark("lua_map_set_scale");
        if handle == 0 {
            return false;
        }
        if let Some(api) = API.get() {
            if let Some(f) = api.map_marker_scale {
                return unsafe { f(handle, scale) };
            }
        }
        false
    }

    pub fn lua_map_remove_blip(handle: i32) -> bool {
        let _at = crate::watch::mark("lua_map_remove_blip");
        if handle == 0 {
            return false;
        }
        if let Ok(mut b) = BLIPS.lock() {
            b.retain(|h| *h != handle);
        }
        if let Some(api) = API.get() {
            if let Some(f) = api.map_marker_remove {
                return unsafe { f(handle) };
            }
        }
        false
    }

    /// Last flow-node scan: (HUD objective at scan time, when, nodes).
    static FLOW_NODES: std::sync::Mutex<Option<(String, u64, Vec<u32>)>> = std::sync::Mutex::new(None);

    /// `getFlowActiveNodes` burns ~360 ms of the script thread (measured in game, 2026-12-21), so
    /// it runs only when the HUD objective changes; otherwise the last result is returned.
    pub fn lua_story_active_nodes() -> Vec<u32> {
        let _at = crate::watch::mark("lua_story_active_nodes");
        let Some(api) = API.get() else { return Vec::new() };
        let Some(f) = api.get_flow_active_nodes else { return Vec::new() };
        let objective = lua_story_get_objective();
        let now = crate::now_ms();
        let Ok(mut cache) = FLOW_NODES.lock() else { return Vec::new() };
        if let Some((seen, at, nodes)) = cache.as_ref() {
            if !crate::logic::flow_rescan_due(seen, &objective, now.saturating_sub(*at)) {
                return nodes.clone();
            }
        }
        let mut buf = [0u32; 64];
        let count = timed_call("vh_flow_nodes", || unsafe { f(buf.as_mut_ptr(), 64) });
        let nodes = buf[..(count.max(0) as usize).min(buf.len())].to_vec();
        *cache = Some((objective, now, nodes.clone()));
        nodes
    }

    pub fn lua_story_run_flow(cmd: &str) -> (bool, String) {
        let _at = crate::watch::mark("lua_story_run_flow");
        crate::watch::detail(format_args!("flow={cmd:?}"));
        let Some(api) = API.get() else { return (false, "no api".into()) };
        let Some(f) = api.flow_run else { return (false, "no flowRun".into()) };
        let Ok(cstr) = CString::new(cmd) else { return (false, "invalid cmd".into()) };
        let mut out = vec![0i8; 2048];
        let ok = timed_call("vh_flow_run", || unsafe { f(cstr.as_ptr(), out.as_mut_ptr(), out.len() as i32) });
        let len = out.iter().position(|&b| b == 0).unwrap_or(out.len());
        let bytes: Vec<u8> = out[..len].iter().map(|&b| b as u8).collect();
        (ok, String::from_utf8_lossy(&bytes).trim().to_string())
    }

    pub fn lua_story_get_objective() -> String {
        let _at = crate::watch::mark("lua_story_get_objective");
        let Some(api) = API.get() else { return String::new() };
        let Some(f) = api.hud_objective_get else { return String::new() };
        let mut out = [0i8; 512];
        let n = timed_call("vh_hud_objective_get", || unsafe { f(out.as_mut_ptr(), out.len() as u32) });
        if n <= 0 {
            return String::new();
        }
        let len = (n as usize).min(out.len());
        let real_len = out[..len].iter().position(|&b| b == 0).unwrap_or(len);
        let bytes: Vec<u8> = out[..real_len].iter().map(|&b| b as u8).collect();
        String::from_utf8_lossy(&bytes).trim().to_string()
    }

    pub fn lua_story_set_objective(text: &str, duration_ms: u32) -> bool {
        let _at = crate::watch::mark("lua_story_set_objective");
        let Some(api) = API.get() else { return false };
        let Some(f) = api.hud_objective else { return false };
        let clean: String = text.chars().take(200).collect();
        let Ok(cs) = CString::new(clean) else { return false };
        timed_call("vh_hud_objective_set", || unsafe { f(cs.as_ptr(), duration_ms.clamp(500, 55000)) })
    }

    pub fn lua_story_protect_saves(protect: bool) {
        let _at = crate::watch::mark("lua_story_protect_saves");
        let Some(api) = API.get() else { return };
        unsafe {
            let prev = HELD_SAVE_TOKEN.swap(0, Ordering::AcqRel);
            if prev != 0 {
                if let Some(drop_fn) = api.drop_held_saves {
                    timed_call("vh_drop_saves", || drop_fn(prev));
                }
            }
            if protect {
                if let Some(hold_fn) = api.hold_game_saves {
                    let tok = timed_call("vh_hold_saves", || hold_fn(45000));
                    HELD_SAVE_TOKEN.store(tok, Ordering::Release);
                }
            }
        }
    }

    pub fn lua_story_get_env() -> (i32, i32, u32, Option<Vec3>) {
        let _at = crate::watch::mark("lua_story_get_env");
        let Some(api) = API.get() else { return (12, 0, 0, None) };
        unsafe {
            let mut h = 12i32;
            let mut m = 0i32;
            let mut w = 0u32;
            let mut wp = None;
            if (api.native_exists)(natives::GET_CLOCK_HOURS) {
                let p = call0(api, natives::GET_CLOCK_HOURS) as *const i32;
                if !p.is_null() {
                    h = (*p).clamp(0, 23);
                }
            }
            if (api.native_exists)(natives::GET_CLOCK_MINUTES) {
                let p = call0(api, natives::GET_CLOCK_MINUTES) as *const i32;
                if !p.is_null() {
                    m = (*p).clamp(0, 59);
                }
            }
            if (api.native_exists)(natives::GET_PREV_WEATHER_TYPE_HASH_NAME) {
                let p = call0(api, natives::GET_PREV_WEATHER_TYPE_HASH_NAME) as *const u32;
                if !p.is_null() {
                    w = *p;
                }
            }
            if (api.native_exists)(natives::GET_WAYPOINT_COORDS) {
                let p = call0(api, natives::GET_WAYPOINT_COORDS) as *const f32;
                if !p.is_null() {
                    let (wx, wy, wz) = (*p, *p.add(1), *p.add(2));
                    if wx.is_finite() && wy.is_finite() && (wx.abs() > 1.0 || wy.abs() > 1.0) {
                        wp = Some(Vec3 { x: wx, y: wy, z: if wz.is_finite() { wz } else { 0.0 } });
                    }
                }
            }
            (h, m, w, wp)
        }
    }

    pub fn lua_story_set_env(hour: i32, minute: i32, weather_hash: u32) {
        let _at = crate::watch::mark("lua_story_set_env");
        let Some(api) = API.get() else { return };
        unsafe {
            if (api.native_exists)(natives::SET_CLOCK_TIME) {
                (api.native_init)(natives::SET_CLOCK_TIME);
                (api.native_push64)(hour.clamp(0, 23) as u64);
                (api.native_push64)(minute.clamp(0, 59) as u64);
                (api.native_push64)(0);
                (api.native_push64)(0);
                (api.native_call)();
            }
            if weather_hash != 0 && (api.native_exists)(natives::SET_WEATHER_TYPE) {
                (api.native_init)(natives::SET_WEATHER_TYPE);
                (api.native_push64)(weather_hash as u64);
                (api.native_push64)(1);
                (api.native_push64)(1);
                (api.native_push64)(0);
                (api.native_push64)(0.0f32.to_bits() as u64);
                (api.native_push64)(0);
                (api.native_push64)(0);
                (api.native_call)();
            }
        }
    }

    pub const MODEL_LUCIA: u64 = 0x6B13_B6B4_3F95_9856;
    pub const MODEL_JASON: u64 = 0xFBF1_DAE4_1545_B75D;

    static KNOWN_MODELS_32_TO_64: OnceLock<HashMap<u32, u64>> = OnceLock::new();
    static VHOOK_CATALOG_32_TO_64: OnceLock<Mutex<HashMap<u32, u64>>> = OnceLock::new();
    static LOCAL_MODEL_64_HINT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static LOCAL_CUSTOM_PED: Mutex<([u64; 2], u64)> = Mutex::new(([0, 0], 0));
    /// The voice of the ped the player chose.
    #[derive(Clone, Copy, Default)]
    struct LocalVoice {
        ped: [u64; 2],
        /// The voice it should speak with, 0 while the game has not picked one for it.
        own: u32,
        story: bool,
        seen: crate::voice::Voice,
    }
    static LOCAL_VOICE: Mutex<LocalVoice> = Mutex::new(LocalVoice {
        ped: [0, 0],
        own: 0,
        story: true,
        seen: crate::voice::Voice { voice: 0, group: 0, story_lines_off: false },
    });

    unsafe fn ped_voice(api: &Api, ped: [u64; 2]) -> Option<crate::voice::Voice> {
        crate::voice::read_voice(api.get_game_base.map_or(0, |f| f() as usize), ped)
    }

    unsafe fn set_ped_voice(api: &Api, ped: [u64; 2], voice: u32) {
        if (api.native_exists)(natives::SET_AMBIENT_VOICE_NAME) {
            (api.native_init)(natives::SET_AMBIENT_VOICE_NAME);
            push_all(api, &[ped[0], ped[1], u64::from(voice)]);
            (api.native_call)();
        }
    }

    /// The game's scripts give the player's written lines to Lucia whenever the player is not Jason,
    /// and those lines were only recorded by the story characters. Anyone else stays out of them and
    /// keeps the everyday speech of their own voice.
    unsafe fn silence_story_lines(api: &Api, ped: [u64; 2]) {
        if has_native(api, natives::SET_IS_SCRIPTED_SPEECH_DISABLED, "SET_IS_SCRIPTED_SPEECH_DISABLED") {
            (api.native_init)(natives::SET_IS_SCRIPTED_SPEECH_DISABLED);
            push_all(api, &[ped[0], ped[1], 1]);
            (api.native_call)();
        }
    }

    /// The voice a character speaks with. `spawned` is what the game gave the ped when it made it.
    fn own_voice(model_hash64: u64, spawned: u32) -> u32 {
        match model_hash64 {
            MODEL_JASON => joaat(b"jason"),
            MODEL_LUCIA => joaat(b"lucia"),
            _ if is_story_voice(spawned) => 0,
            _ => spawned,
        }
    }

    fn is_story_voice(voice: u32) -> bool {
        voice == joaat(b"jason") || voice == joaat(b"lucia")
    }

    /// Keeps the chosen character on its own voice. The game picks a voice when a ped first speaks,
    /// so one that shows up later is adopted, unless it is a story character's.
    unsafe fn keep_voice(api: &Api, ped: [u64; 2]) {
        let Ok(mut local) = LOCAL_VOICE.lock() else { return };
        if local.ped != ped {
            return;
        }
        let Some(now) = ped_voice(api, ped) else { return };
        if local.own == 0 && now.voice != 0 && !is_story_voice(now.voice) {
            local.own = now.voice;
        }
        let wrong = local.own != 0 && now.voice != local.own;
        if now != local.seen {
            log_line(&format!(
                "voice: 0x{:08X} group 0x{:08X} -> 0x{:08X} group 0x{:08X}, own 0x{:08X}, story lines off: {}",
                local.seen.voice, local.seen.group, now.voice, now.group, local.own, now.story_lines_off
            ));
        }
        local.seen = now;
        if wrong {
            set_ped_voice(api, ped, local.own);
        }
        // Scripts switch their own lines back on for the player.
        let story_lines = !local.story && !now.story_lines_off;
        if story_lines {
            silence_story_lines(api, ped);
        }
        if wrong || story_lines {
            local.seen = ped_voice(api, ped).unwrap_or(now);
        }
    }

    fn vhook_catalog_map() -> &'static Mutex<HashMap<u32, u64>> {
        VHOOK_CATALOG_32_TO_64.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn load_vicehook_catalog_keys() {
        let Some(api) = API.get() else { return };
        let Some(cg) = api.catalog_get else { return };
        let mut buf = vec![0i8; 2 * 1024 * 1024];
        let mut added = 0usize;
        for kind in [&b"ped\0"[..], &b"vehicle\0"[..]] {
            let n = unsafe { cg(kind.as_ptr() as *const i8, buf.as_mut_ptr(), buf.len()) };
            if n <= 0 {
                continue;
            }
            let len = (n as usize).min(buf.len());
            let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, len) };
            let text = String::from_utf8_lossy(bytes);
            let mut rest = text.as_ref();
            while let Some(idx) = rest.find("\"key\":\"") {
                rest = &rest[idx + 7..];
                if let Some(end) = rest.find('"') {
                    let hex_s = rest[..end].trim_start_matches("0x");
                    if (8..=16).contains(&hex_s.len()) {
                        if let Ok(val) = u64::from_str_radix(hex_s, 16) {
                            if val != 0 {
                                if let Ok(mut map) = vhook_catalog_map().lock() {
                                    map.insert(val as u32, val);
                                    added += 1;
                                }
                            }
                        }
                    }
                    rest = &rest[end + 1..];
                } else {
                    break;
                }
            }
        }
        if added > 0 {
            log_line(&format!("Loaded {added} full GTA VI ped/vehicle model keys from ViceHook catalog"));
        }
    }

    fn model_32_to_64_map() -> &'static HashMap<u32, u64> {
        KNOWN_MODELS_32_TO_64.get_or_init(|| {
            let mut m = HashMap::with_capacity(512);
            let cat = Catalog::load();
            for v in cat.vehicles {
                m.insert(v.hash as u32, v.hash);
            }
            let peds: &[u64] = &[
                MODEL_LUCIA,
                MODEL_JASON,
                0xB6A8_EC0E_A3E4_1801, // Vice City Cop M
                0x2F9B_B2C2_BF20_D0C8, // Police Officer F
                0x3544_D53F_5E91_B166, // Deputy Giordano
                0xF1E4_4164_9D94_0C24, // Manny Muscles
                0xCCFF_C6CA_24EC_3DE3, // Ricky (Billy's Gang)
                0x4C77_34F5_0820_B5A9, // Airplane Pilot
                0x9558_BC9C_C4E7_FB41, // Gym Trainer M
                0x0237_0CF1_84B2_5628, // Gym Trainer F
                0x6BAF_D283_7072_9341, // Ocean Beach Athlete
                0x7A3E_D3A0_7493_3635, // Mountain Biker
                0x1010_6997_722B_9FDF, // Beach Club DJ
            ];
            for &ph in peds {
                m.insert(ph as u32, ph);
            }
            m
        })
    }

    fn resolve_model_64(raw: u64) -> u64 {
        if raw == 0 {
            return 0;
        }
        if raw > 0xFFFF_FFFF {
            return raw;
        }
        let low = raw as u32;
        if let Some(&full) = model_32_to_64_map().get(&low) {
            return full;
        }
        if let Ok(dyn_map) = vhook_catalog_map().lock() {
            if let Some(&full) = dyn_map.get(&low) {
                return full;
            }
        }
        let hint = LOCAL_MODEL_64_HINT.load(Ordering::Relaxed);
        if hint != 0 && (hint as u32) == low {
            return hint;
        }
        raw
    }

    pub fn lua_money_get(kind: i32) -> i64 {
        let _at = crate::watch::mark("lua_money_get");
        let Some(api) = API.get() else { return -1 };
        let Some(f) = api.money_get else { return -1 };
        timed_call("vh_money_get", || unsafe { f(kind) })
    }

    pub fn lua_money_add(kind: i32, amount: i64) -> bool {
        let _at = crate::watch::mark("lua_money_add");
        if amount == 0 {
            return true;
        }
        let Some(api) = API.get() else { return false };
        let Some(f) = api.money_add else { return false };
        unsafe {
            // GTA VI wallet holds up to $20,000; clamp positive cash grants so max-fill succeeds instead of refusing
            if kind == 0 && amount > 0 {
                let cur = api.money_get.map(|mg| mg(0)).unwrap_or(-1);
                if cur >= 0 {
                    let room = (20_000 - cur).max(0);
                    if room == 0 {
                        return true;
                    }
                    let clamped = amount.min(room);
                    return timed_call("vh_money_add", || f(0, clamped));
                }
            }
            timed_call("vh_money_add", || f(kind, amount))
        }
    }

    pub fn lua_set_char_freeze(freeze: bool) {
        let _at = crate::watch::mark("lua_set_char_freeze");
        CHAR_SELECT_FREEZE.store(freeze, Ordering::Release);
        let Some(api) = API.get() else { return };
        unsafe {
            if let Some(ped) = current_ped(api) {
                if (api.native_exists)(natives::FREEZE_ENTITY_POSITION) {
                    (api.native_init)(natives::FREEZE_ENTITY_POSITION);
                    (api.native_push64)(ped[0]);
                    (api.native_push64)(ped[1]);
                    (api.native_push64)(if freeze { 1 } else { 0 });
                    (api.native_call)();
                }
            }
        }
    }

    pub fn lua_get_player_model() -> u64 {
        let _at = crate::watch::mark("lua_get_player_model");
        let Some(api) = API.get() else { return 0 };
        unsafe {
            let Some(ped) = current_ped(api) else { return 0 };
            // If player switched to a wardrobe-kit ped (e.g. Ocean Beach Athlete, Cop, Pilot),
            // return the exact 64-bit kit hash so friends spawn the exact dressed look!
            if let Ok(g) = LOCAL_CUSTOM_PED.lock() {
                if g.0 == ped && g.1 != 0 {
                    return g.1;
                }
            }
            if !(api.native_exists)(natives::GET_ENTITY_MODEL) {
                return 0;
            }
            (api.native_init)(natives::GET_ENTITY_MODEL);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            let mp = (api.native_call)() as *const u64;
            if mp.is_null() {
                return 0;
            }
            resolve_model_64(*mp)
        }
    }

    fn set_player_model_now(model_hash64: u64) -> bool {
        if model_hash64 == 0 {
            return false;
        }
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(old_ped) = current_ped(api) else { return false };
            let cur_m = lua_get_player_model();
            if cur_m == model_hash64 {
                LOCAL_MODEL_64_HINT.store(model_hash64, Ordering::Release);
                return true;
            }
            // Protect singleplayer saves whenever playing as an NPC character model
            if model_hash64 != MODEL_JASON && model_hash64 != MODEL_LUCIA {
                lua_story_protect_saves(true);
            }
            let Some(sp) = api.spawn_ped else { return false };
            if !(api.native_exists)(natives::CHANGE_PLAYER_TO_PED)
                || !(api.native_exists)(natives::GET_PLAYER_INDEX)
            {
                return false;
            }
            let st = crate::current_live_state();
            let pos = [st.pos.x, st.pos.y, st.pos.z + 0.15];
            let mut new_ped = [0u64; 2];
            if !timed_call("vh_spawn_ped", || sp(model_hash64, &pos, heading_to_game(st.heading), &mut new_ped))
                || (new_ped[0] == 0 && new_ped[1] == 0)
            {
                return false;
            }
            if (api.native_exists)(natives::SET_ENTITY_AS_MISSION_ENTITY) {
                (api.native_init)(natives::SET_ENTITY_AS_MISSION_ENTITY);
                (api.native_push64)(new_ped[0]);
                (api.native_push64)(new_ped[1]);
                (api.native_push64)(1);
                (api.native_push64)(1);
                (api.native_call)();
            }
            let pidx_ptr = call0(api, natives::GET_PLAYER_INDEX) as *const i32;
            let pidx = if !pidx_ptr.is_null() { (*pidx_ptr).max(0) as u64 } else { 0 };
            // Read before the ped becomes the player's, so a voice given to the player is not taken for its own.
            let spawned = ped_voice(api, new_ped).unwrap_or_default();
            let own = own_voice(model_hash64, spawned.voice);

            (api.native_init)(natives::CHANGE_PLAYER_TO_PED);
            (api.native_push64)(pidx);
            (api.native_push64)(new_ped[0]);
            (api.native_push64)(new_ped[1]);
            (api.native_push64)(1);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_call)();

            let mut switched = false;
            for _ in 0..15 {
                if let Some(cp) = current_ped(api) {
                    if cp == new_ped {
                        switched = true;
                        break;
                    }
                }
                wait(api, 25);
            }

            if switched {
                LOCAL_MODEL_64_HINT.store(model_hash64, Ordering::Release);
                let mut old_was_ours = false;
                if let Ok(mut g) = LOCAL_CUSTOM_PED.lock() {
                    old_was_ours = g.0 == old_ped;
                    *g = (new_ped, model_hash64);
                }
                let as_player = ped_voice(api, new_ped).unwrap_or_default();
                if own != 0 && as_player.voice != own {
                    set_ped_voice(api, new_ped, own);
                }
                let story = matches!(model_hash64, MODEL_JASON | MODEL_LUCIA);
                if !story {
                    silence_story_lines(api, new_ped);
                }
                let seen = ped_voice(api, new_ped).unwrap_or_default();
                if let Ok(mut g) = LOCAL_VOICE.lock() {
                    *g = LocalVoice { ped: new_ped, own, story, seen };
                }
                log_line(&format!(
                    "voice of 0x{model_hash64:016X}: spawned 0x{:08X} group 0x{:08X}, as player 0x{:08X} group 0x{:08X}, now 0x{:08X}, story lines off: {}",
                    spawned.voice, spawned.group, as_player.voice, as_player.group, seen.voice, seen.story_lines_off
                ));
                // The story character is never deleted, only peds this bridge spawned.
                if old_ped != new_ped
                    && !(old_was_ours && delete_spawned(api, old_ped, natives::DELETE_PED))
                {
                    hide_and_park_ped(api, old_ped);
                }
                if (api.native_exists)(natives::PLACE_ENTITY_ON_GROUND_PROPERLY) {
                    (api.native_init)(natives::PLACE_ENTITY_ON_GROUND_PROPERLY);
                    (api.native_push64)(new_ped[0]);
                    (api.native_push64)(new_ped[1]);
                    (api.native_push64)(0);
                    (api.native_call)();
                }
                // The ped was spawned moments ago: wait for its health before writing to it.
                let mut gate = ReadyGate::default();
                for _ in 0..60 {
                    if gate.observe(new_ped, health_probe(api, new_ped)) {
                        heal_ped(api, new_ped);
                        break;
                    }
                    wait(api, 0);
                }
                if CHAR_SELECT_FREEZE.load(Ordering::Relaxed)
                    && (api.native_exists)(natives::FREEZE_ENTITY_POSITION)
                {
                    (api.native_init)(natives::FREEZE_ENTITY_POSITION);
                    (api.native_push64)(new_ped[0]);
                    (api.native_push64)(new_ped[1]);
                    (api.native_push64)(1);
                    (api.native_call)();
                }
                true
            } else {
                hide_and_park_ped(api, new_ped);
                false
            }
        }
    }

    /// Puts an outfit on the local ped and, only if the game took it, shares it with the session.
    fn set_outfit_now(id: u32) -> bool {
        let Some(api) = API.get() else { return false };
        let Some(apply) = api.outfit_apply else { return false };
        if !crate::outfit::is_valid_id(id) {
            return false;
        }
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if !timed_call("vh_outfit_apply", || apply(&ped, id)) {
                return false;
            }
        }
        let Some(o) = crate::outfit::Outfit::new(lua_get_player_model(), id) else {
            return true;
        };
        if let Ok(mut g) = crate::LOCAL_OUTFIT.lock() {
            *g = Some(o);
        }
        if crate::is_net_connected() {
            crate::send_local_outfit();
        }
        true
    }

    /// Dresses at most one replica per frame, because a single apply can wait for streaming.
    unsafe fn apply_peer_outfits(api: &Api, avatars: &mut HashMap<Uuid, SpawnedPeerAvatar>) {
        let Some(apply) = api.outfit_apply else { return };
        let now = now_ms();
        for (id, av) in avatars.iter_mut() {
            let Some(o) = crate::peer_outfit(*id) else { continue };
            if !o.fits(av.ped_real_model)
                || !av.outfit.wants(av.ped, o.id, now)
                || !ped_exists(api, av.ped)
            {
                continue;
            }
            let ok = timed_call("vh_outfit_apply", || apply(&av.ped, o.id));
            av.outfit.record(av.ped, o.id, now_ms(), ok);
            if !ok {
                log_line(&format!("outfit 0x{:08X} for peer {id} was not applied", o.id));
            }
            break;
        }
    }

    unsafe fn suppress_ambient(api: &Api) {
        const DENSITY: [(u64, &str); 6] = [
            (natives::SET_PED_DENSITY_MULTIPLIER_THIS_FRAME, "SET_PED_DENSITY_MULTIPLIER_THIS_FRAME"),
            (
                natives::SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME,
                "_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME",
            ),
            (
                natives::SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME,
                "SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME",
            ),
            (
                natives::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
                "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            ),
            (
                natives::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
                "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            ),
            (
                natives::SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
                "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            ),
        ];
        for (hash, name) in DENSITY {
            if has_native(api, hash, name) {
                (api.native_init)(hash);
                (api.native_push64)(0.0f32.to_bits() as u64);
                (api.native_call)();
            }
        }
    }

    pub fn lua_apply_pvp_damage(dmg_pct: f32) -> bool {
        let _at = crate::watch::mark("lua_apply_pvp_damage");
        if DOWNED_ACTIVE.load(Ordering::Relaxed) || GOD_MODE_ACTIVE.load(Ordering::Relaxed) {
            return false;
        }
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if !(api.native_exists)(natives::GET_ENTITY_HEALTH)
                || !(api.native_exists)(natives::SET_ENTITY_HEALTH)
            {
                return false;
            }
            let max_h = get_max_health(api, ped).max(100) as f32;
            (api.native_init)(natives::GET_ENTITY_HEALTH);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            let hp_ptr = (api.native_call)() as *const i32;
            let cur_h = if !hp_ptr.is_null() { (*hp_ptr).max(0) as f32 } else { max_h };
            let delta = (dmg_pct.clamp(1.0, 100.0) / 100.0) * max_h;
            let next_h = (cur_h - delta).max(0.0) as i32;
            set_entity_health_handle(api, ped, next_h);
            true
        }
    }

    pub fn lua_use_nearest_scenario(radius: f32) -> bool {
        let _at = crate::watch::mark("lua_use_nearest_scenario");
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if !(api.native_exists)(natives::TASK_USE_NEAREST_SCENARIO_TO_COORD) {
                return false;
            }
            let st = crate::current_live_state();
            let xy_packed = (st.pos.x.to_bits() as u64) | ((st.pos.y.to_bits() as u64) << 32);
            let z_bits = st.pos.z.to_bits() as u64;
            (api.native_init)(natives::TASK_USE_NEAREST_SCENARIO_TO_COORD);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(xy_packed);
            (api.native_push64)(z_bits);
            (api.native_push64)(radius.max(3.0).to_bits() as u64);
            (api.native_push64)(0);
            (api.native_push64)(1);
            (api.native_push64)(1);
            (api.native_push64)(1);
            (api.native_push64)(0);
            (api.native_call)();
            true
        }
    }

    pub fn lua_clear_ped_tasks() -> bool {
        let _at = crate::watch::mark("lua_clear_ped_tasks");
        CUSTOM_SCENARIO_HASH.store(0, Ordering::Release);
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_push64)(0);
                (api.native_push64)(0);
                (api.native_call)();
            }
            true
        }
    }

    unsafe fn current_ped(api: &Api) -> Option<[u64; 2]> {
        if !(api.native_exists)(natives::PLAYER_PED_ID) {
            return None;
        }
        let ped_ptr = call0(api, natives::PLAYER_PED_ID);
        if ped_ptr.is_null() {
            return None;
        }
        let lo = *ped_ptr;
        let hi = *ped_ptr.add(1);
        if lo == 0 && hi == 0 {
            None
        } else {
            Some([lo, hi])
        }
    }

    fn give_weapon_now(hash: u32) -> bool {
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            let Some(gw) = api.give_weapon else { return false };
            timed_call("vh_give_weapon", || gw(&ped, hash))
        }
    }

    fn spawn_vehicle_now(hash: u64, warp: bool) -> bool {
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            let Some(sv) = api.spawn_vehicle else { return false };
            let st = crate::current_live_state();
            let rad = st.heading.to_radians();
            let spawn_pos = [
                st.pos.x - rad.sin() * 4.5,
                st.pos.y + rad.cos() * 4.5,
                st.pos.z + 0.4,
            ];
            let mut out_veh = [0u64; 2];
            let ok = timed_call("vh_spawn_vehicle", || sv(hash, &spawn_pos, heading_to_game(st.heading), &mut out_veh));
            if ok
                && warp
                && (out_veh[0] != 0 || out_veh[1] != 0)
                && (api.native_exists)(natives::SET_PED_INTO_VEHICLE)
            {
                (api.native_init)(natives::SET_PED_INTO_VEHICLE);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_push64)(out_veh[0]);
                (api.native_push64)(out_veh[1]);
                (api.native_push64)((-1i32 as u32) as u64);
                (api.native_call)();
            }
            ok
        }
    }

    pub fn lua_heal() -> bool {
        let _at = crate::watch::mark("lua_heal");
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            heal_ped(api, ped);
            true
        }
    }

    /// The one way the local player gets up: ends the downed state with everything it switched on
    /// (grayscale, invincibility), then revives at the position `at` picks.
    fn revive_local(at: impl FnOnce(&LiveState) -> (f32, f32, f32)) -> bool {
        let was_downed = DOWNED_ACTIVE.swap(false, Ordering::AcqRel);
        let cleanup = revive_cleanup(was_downed, GOD_MODE_ACTIVE.load(Ordering::Relaxed));
        if cleanup.clear_downed {
            lua_set_grayscale_fx(false);
            if let Ok(mut st) = LIVE_STATE.lock() {
                st.downed = false;
            }
        }
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if cleanup.clear_invincible && (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
                (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_push64)(0);
                (api.native_call)();
            }
            let (x, y, z) = at(&crate::current_live_state());
            unstuck_and_revive(api, ped, x, y, z);
            true
        }
    }

    pub fn lua_unstuck_revive(x: Option<f32>, y: Option<f32>, z: Option<f32>) -> bool {
        let _at = crate::watch::mark("lua_unstuck_revive");
        revive_local(|st| (x.unwrap_or(st.pos.x), y.unwrap_or(st.pos.y), z.unwrap_or(st.pos.z + 0.8)))
    }

    pub fn lua_teleport(x: f32, y: f32, z: f32) -> bool {
        let _at = crate::watch::mark("lua_teleport");
        if model_pending() {
            return defer(Deferred::Teleport(x, y, z));
        }
        revive_local(|_| (x, y, z))
    }

    pub fn lua_set_invincible(enabled: bool) -> bool {
        let _at = crate::watch::mark("lua_set_invincible");
        GOD_MODE_ACTIVE.store(enabled, Ordering::Release);
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
                (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_push64)(if enabled { 1 } else { 0 });
                (api.native_call)();
            }
            if enabled {
                heal_ped(api, ped);
            }
            true
        }
    }

    pub fn lua_clear_wanted() -> bool {
        let _at = crate::watch::mark("lua_clear_wanted");
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if (api.native_exists)(natives::CLEAR_PLAYER_WANTED_LEVEL) {
                (api.native_init)(natives::CLEAR_PLAYER_WANTED_LEVEL);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_call)();
            }
            true
        }
    }

    pub fn lua_reset_arrest() -> bool {
        let _at = crate::watch::mark("lua_reset_arrest");
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if (api.native_exists)(natives::RESET_PLAYER_ARREST_STATE) {
                (api.native_init)(natives::RESET_PLAYER_ARREST_STATE);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_call)();
            }
            true
        }
    }

    unsafe fn apply_knockout_pose(api: &Api, ped: [u64; 2]) {
        if (api.native_exists)(natives::SET_PED_CAN_RAGDOLL) {
            (api.native_init)(natives::SET_PED_CAN_RAGDOLL);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(1);
            (api.native_call)();
        }
        if (api.native_exists)(natives::CLEAR_RAGDOLL_BLOCKING_FLAGS) {
            (api.native_init)(natives::CLEAR_RAGDOLL_BLOCKING_FLAGS);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(0xFFFF_FFFF);
            (api.native_call)();
        }
        if (api.native_exists)(natives::TASK_KNOCKED_OUT) {
            (api.native_init)(natives::TASK_KNOCKED_OUT);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(0);
            (api.native_push64)(1); // permanently = true until server clears task
            (api.native_call)();
        }
        if (api.native_exists)(natives::TASK_KNOCKED_OUT_SET_DURATION) {
            (api.native_init)(natives::TASK_KNOCKED_OUT_SET_DURATION);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(15000);
            (api.native_call)();
        }
    }

    pub fn lua_set_downed(enabled: bool) -> bool {
        let _at = crate::watch::mark("lua_set_downed");
        DOWNED_ACTIVE.store(enabled, Ordering::Release);
        lua_set_grayscale_fx(enabled);
        if let Ok(mut st) = LIVE_STATE.lock() {
            st.downed = enabled;
            if enabled {
                st.dead = false;
            }
        }
        let Some(api) = API.get() else { return false };
        unsafe {
            let Some(ped) = current_ped(api) else { return false };
            if enabled {
                if (api.native_exists)(natives::REVOKE_SCREEN_FADE_OUT) {
                    (api.native_init)(natives::REVOKE_SCREEN_FADE_OUT);
                    (api.native_push64)(0);
                    (api.native_push64)(0);
                    (api.native_push64)(0);
                    (api.native_call)();
                }
                let st = crate::current_live_state();
                if st.in_vehicle {
                    if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                        (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                        (api.native_push64)(ped[0]);
                        (api.native_push64)(ped[1]);
                        (api.native_push64)(0);
                        (api.native_push64)(0);
                        (api.native_call)();
                    }
                    teleport_ped(api, ped, st.pos.x + 1.4, st.pos.y, st.pos.z + 0.35);
                }
                // Resurrect immediately to prevent GTA VI story-mode Wasted/Hospital reload,
                // then immediately lock the character knocked-out flat on the ground!
                if (api.native_exists)(natives::RESURRECT_PED) {
                    (api.native_init)(natives::RESURRECT_PED);
                    (api.native_push64)(ped[0]);
                    (api.native_push64)(ped[1]);
                    (api.native_call)();
                }
                set_entity_health_handle(api, ped, 115);
                if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
                    (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
                    (api.native_push64)(ped[0]);
                    (api.native_push64)(ped[1]);
                    (api.native_push64)(1);
                    (api.native_call)();
                }
                apply_knockout_pose(api, ped);
            } else {
                let keep_god = GOD_MODE_ACTIVE.load(Ordering::Relaxed);
                if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
                    (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
                    (api.native_push64)(ped[0]);
                    (api.native_push64)(ped[1]);
                    (api.native_push64)(if keep_god { 1 } else { 0 });
                    (api.native_call)();
                }
                if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                    (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                    (api.native_push64)(ped[0]);
                    (api.native_push64)(ped[1]);
                    (api.native_push64)(0);
                    (api.native_push64)(0);
                    (api.native_call)();
                }
                heal_ped(api, ped);
            }
            true
        }
    }

    static SLOW_LOG: Mutex<crate::diag::SlowLog> = Mutex::new(crate::diag::SlowLog::new());

    /// Frames known to have passed while this thread waited, inside `wait` or a ViceHook call.
    static WAITED_FRAMES: AtomicU32 = AtomicU32::new(0);

    unsafe fn frame_count(api: &Api) -> Option<u32> {
        if !(api.native_exists)(natives::GET_FRAME_COUNT) {
            return None;
        }
        let p = call0(api, natives::GET_FRAME_COUNT) as *const u32;
        (!p.is_null()).then(|| *p)
    }

    /// Kernel plus user time of this thread, in the scheduler's steps of about 16 ms.
    fn thread_cpu_ms() -> Option<f64> {
        let mut t = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut t;
        // SAFETY: the pseudo handle is always valid and the four outputs are locals.
        unsafe { GetThreadTimes(GetCurrentThread(), created, exited, kernel, user).ok()? };
        let ticks = |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        Some((ticks(kernel) + ticks(user)) as f64 / 10_000.0)
    }

    /// Names `section` for the watchdog and logs it when it takes too long. Script thread only.
    pub(crate) fn timed<T>(section: &'static str, f: impl FnOnce() -> T) -> T {
        let _at = crate::watch::mark(section);
        let waited = WAITED_FRAMES.load(Ordering::Relaxed);
        let cpu = thread_cpu_ms();
        let start = Instant::now();
        let out = f();
        let wall_ms = start.elapsed().as_secs_f32() * 1000.0;
        if wall_ms > crate::diag::SLOW_SECTION_MS {
            let cpu_ms = cpu.zip(thread_cpu_ms()).map(|(a, b)| (b - a) as f32);
            let frames = WAITED_FRAMES.load(Ordering::Relaxed).wrapping_sub(waited);
            let line = SLOW_LOG.lock().ok().and_then(|mut l| l.note(section, now_ms(), wall_ms, cpu_ms, Some(frames)));
            if let Some(mut line) = line {
                if section.starts_with("lua_") {
                    line.push_str(&format!(" lua={}", crate::watch::current_label()));
                }
                log_line(&line);
            }
        }
        out
    }

    /// `timed` for a call into ViceHook, which may wait: the game's frame counter tells. `f` must not
    /// hand back a pointer to a native's result.
    pub(crate) fn timed_call<T>(section: &'static str, f: impl FnOnce() -> T) -> T {
        let Some(api) = API.get() else { return f() };
        timed(section, || {
            // SAFETY: a no-argument native on the script thread, between other calls.
            let before = unsafe { frame_count(api) };
            let out = f();
            // SAFETY: as above.
            if let Some((a, b)) = before.zip(unsafe { frame_count(api) }) {
                WAITED_FRAMES.fetch_add(b.wrapping_sub(a), Ordering::Relaxed);
            }
            out
        })
    }

    /// `scriptWait` from inside a section.
    unsafe fn wait(api: &Api, ms: u32) {
        let _at = crate::watch::mark("script_wait");
        (api.script_wait)(ms);
        WAITED_FRAMES.fetch_add(1, Ordering::Relaxed);
        crate::watch::beat();
    }

    /// Game calls a Lua script asked for. They may wait, so they run from the frame loop and never
    /// inside the VM.
    enum Deferred {
        Weapon(u32),
        Vehicle { hash: u64, warp: bool },
        Model(u64),
        Outfit(u32),
        /// Only queued behind a model change, to keep the order the script asked for.
        Teleport(f32, f32, f32),
    }

    const DEFERRED_CAP: usize = 16;
    const VOICE_CHECK_MS: u64 = 1000;
    static DEFERRED: Mutex<VecDeque<Deferred>> = Mutex::new(VecDeque::new());

    fn defer(call: Deferred) -> bool {
        let Ok(mut q) = DEFERRED.lock() else { return false };
        // Scrolling through characters asks for one model after another: only the last one counts.
        if matches!(call, Deferred::Model(_)) && matches!(q.back(), Some(Deferred::Model(_))) {
            q.pop_back();
        }
        if q.len() >= DEFERRED_CAP {
            return false;
        }
        q.push_back(call);
        true
    }

    fn model_pending() -> bool {
        DEFERRED.lock().is_ok_and(|q| q.iter().any(|c| matches!(c, Deferred::Model(_))))
    }

    /// One per frame, so a loadout does not pile several waits into the same one.
    unsafe fn run_deferred(api: &Api) {
        // The lock is released before the call: it may wait.
        let Some(call) = DEFERRED.lock().ok().and_then(|mut q| q.pop_front()) else { return };
        match call {
            Deferred::Weapon(hash) => {
                if !give_weapon_now(hash) {
                    log_line(&format!("giveWeapon 0x{hash:08x} failed"));
                    notify(api, "RFO: weapon was not given");
                }
            }
            Deferred::Vehicle { hash, warp } => {
                if !spawn_vehicle_now(hash, warp) {
                    log_line(&format!("spawnVehicle 0x{hash:x} failed"));
                    notify(api, "RFO: vehicle could not be spawned");
                }
            }
            Deferred::Model(hash) => {
                if !set_player_model_now(hash) {
                    log_line(&format!("set model 0x{hash:x} failed"));
                    notify(api, "RFO: character model could not be loaded here");
                }
            }
            Deferred::Outfit(id) => {
                if !set_outfit_now(id) {
                    log_line(&format!("outfit 0x{id:08X} was not applied"));
                }
            }
            Deferred::Teleport(x, y, z) => {
                lua_teleport(x, y, z);
            }
        }
    }

    pub fn lua_give_weapon(hash: u32) -> bool {
        let _at = crate::watch::mark("lua_give_weapon");
        crate::watch::detail(format_args!("weapon=0x{hash:08X}"));
        let Some(api) = API.get() else { return false };
        // SAFETY: script thread; reads the player ped.
        let ready = api.give_weapon.is_some() && unsafe { current_ped(api) }.is_some();
        ready && defer(Deferred::Weapon(hash))
    }

    pub fn lua_spawn_vehicle(hash: u64, warp: bool) -> bool {
        let _at = crate::watch::mark("lua_spawn_vehicle");
        crate::watch::detail(format_args!("vehicle=0x{hash:X}"));
        let Some(api) = API.get() else { return false };
        // SAFETY: script thread; reads the player ped.
        let ready = api.spawn_vehicle.is_some() && unsafe { current_ped(api) }.is_some();
        ready && defer(Deferred::Vehicle { hash, warp })
    }

    pub fn lua_set_player_model(model_hash64: u64) -> bool {
        let _at = crate::watch::mark("lua_set_player_model");
        crate::watch::detail(format_args!("model=0x{model_hash64:X}"));
        let Some(api) = API.get() else { return false };
        // SAFETY: script thread; reads the player ped and which natives exist.
        let ready = model_hash64 != 0
            && api.spawn_ped.is_some()
            && unsafe {
                current_ped(api).is_some()
                    && (api.native_exists)(natives::CHANGE_PLAYER_TO_PED)
                    && (api.native_exists)(natives::GET_PLAYER_INDEX)
            };
        ready && defer(Deferred::Model(model_hash64))
    }

    pub fn lua_set_outfit(id: u32) -> bool {
        let _at = crate::watch::mark("lua_set_outfit");
        crate::watch::detail(format_args!("outfit=0x{id:08X}"));
        let Some(api) = API.get() else { return false };
        // SAFETY: script thread; reads the player ped.
        let ready = api.outfit_apply.is_some()
            && crate::outfit::is_valid_id(id)
            && unsafe { current_ped(api) }.is_some();
        ready && defer(Deferred::Outfit(id))
    }

    unsafe fn call0(api: &Api, hash: u64) -> *mut u64 {
        (api.native_init)(hash);
        (api.native_call)()
    }

    unsafe fn notify(api: &Api, msg: &str) {
        if let Some(f) = api.show_notification {
            if let Ok(c) = CString::new(msg) {
                f(c.as_ptr());
            }
        }
    }

    unsafe fn get_max_health(api: &Api, ped: [u64; 2]) -> i32 {
        if (api.native_exists)(natives::GET_ENTITY_MAX_HEALTH) {
            (api.native_init)(natives::GET_ENTITY_MAX_HEALTH);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(0);
            let p = (api.native_call)() as *const i32;
            if !p.is_null() && *p > 0 {
                return *p;
            }
        }
        200
    }

    /// Health for the ready gate: a failed read counts as "not there yet".
    unsafe fn health_probe(api: &Api, ped: [u64; 2]) -> i32 {
        if !(api.native_exists)(natives::GET_ENTITY_HEALTH) {
            return 1;
        }
        (api.native_init)(natives::GET_ENTITY_HEALTH);
        (api.native_push64)(ped[0]);
        (api.native_push64)(ped[1]);
        let p = (api.native_call)() as *const i32;
        if p.is_null() {
            0
        } else {
            *p
        }
    }

    unsafe fn heal_ped(api: &Api, ped: [u64; 2]) {
        let max_h = get_max_health(api, ped);
        set_entity_health_handle(api, ped, max_h);
        if (api.native_exists)(natives::CLEAR_PED_BLOOD_DAMAGE) {
            (api.native_init)(natives::CLEAR_PED_BLOOD_DAMAGE);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_call)();
        }
    }

    unsafe fn teleport_ped(api: &Api, ped: [u64; 2], x: f32, y: f32, z: f32) {
        if (api.native_exists)(natives::SET_ENTITY_COORDS) {
            let xy_packed = (x.to_bits() as u64) | ((y.to_bits() as u64) << 32);
            let z_bits = z.to_bits() as u64;
            (api.native_init)(natives::SET_ENTITY_COORDS);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(xy_packed);
            (api.native_push64)(z_bits);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_push64)((-1.0f32).to_bits() as u64);
            (api.native_call)();
        }
    }

    unsafe fn unstuck_and_revive(api: &Api, ped: [u64; 2], x: f32, y: f32, z: f32) {
        if (api.native_exists)(natives::RESURRECT_PED) {
            (api.native_init)(natives::RESURRECT_PED);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_call)();
        }
        if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
            (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_call)();
        }
        teleport_ped(api, ped, x, y, z);
        heal_ped(api, ped);
        RESAMPLE_SLOW.store(true, Ordering::Release);
    }

    struct SpawnedPeerAvatar {
        ped: [u64; 2],
        ped_model: u64,
        /// What actually spawned (differs from `ped_model` after a fallback spawn).
        ped_real_model: u64,
        veh_host: Option<VehHost>,
        veh: [u64; 2],
        veh_model: u64,
        last_spawn_try_ms: u64,
        last_veh_try_ms: u64,
        engine_on_veh: [u64; 2],
        outfit: crate::outfit::ApplyState,
        /// Everything that was applied to `ped` itself.
        on: ReplicaPed,
    }

    impl SpawnedPeerAvatar {
        /// The only way the replica ped changes: nothing applied to the old one carries over.
        fn set_ped(&mut self, ped: [u64; 2]) {
            self.ped = ped;
            self.on = ReplicaPed::default();
            self.outfit.forget_ped();
        }
    }

    /// Puts `wanted` in a replica's hand; a failed give is tried again later, not every frame.
    unsafe fn sync_replica_weapon(api: &Api, ped: [u64; 2], sync: &mut WeaponSync, wanted: u32) {
        if !sync.due(now_ms(), wanted) {
            return;
        }
        let armed = wanted != 0 && wanted != UNARMED;
        let mut ok = !armed || ped_held_weapon_handle(api, ped) == wanted;
        if !ok {
            if let Some(gw) = api.give_weapon {
                ok = timed_call("vh_give_weapon", || gw(&ped, wanted));
            }
        }
        if (api.native_exists)(natives::SET_CURRENT_PED_WEAPON) {
            set_current_weapon(api, ped, if armed { wanted } else { UNARMED });
        }
        // giveWeapon may report failure for a weapon the ped already owns.
        ok = ok || ped_held_weapon_handle(api, ped) == wanted;
        sync.record(now_ms(), wanted, ok);
    }

    unsafe fn push_all(api: &Api, args: &[u64]) {
        for &a in args {
            (api.native_push64)(a);
        }
    }

    fn xy_bits(x: f32, y: f32) -> u64 {
        u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32)
    }

    fn f_bits(v: f32) -> u64 {
        u64::from(v.to_bits())
    }

    /// Walking style and last float are the constants every script call passes.
    /// [0x02724635.cs:1139 | build 1794606036 | not verified live]
    unsafe fn task_go_to(api: &Api, ped: [u64; 2], dest: Vec3, speed: f32) {
        const WALKING_STYLE: u64 = 0x0010_4083;
        (api.native_init)(natives::TASK_GO_TO_COORD_ANY_MEANS);
        push_all(api, &[ped[0], ped[1], xy_bits(dest.x, dest.y), f_bits(dest.z), f_bits(speed), 0, 0, 0]);
        push_all(api, &[WALKING_STYLE, f_bits(-1.0)]);
        (api.native_call)();
    }

    /// (ped, coords, aim at, target radius, slow distance, nav flags, blend, firing pattern, entity).
    /// There is no speed argument; the caller sets the move blend ratio.
    /// [0x12A06BC0.cs:9439, 0x0045711D.cs:13549 | build 1794606036 | not verified live]
    unsafe fn task_go_to_aiming(api: &Api, ped: [u64; 2], dest: Vec3, aim: Vec3) {
        const FIRING_PATTERN_BURST_FIRE: u64 = joaat(b"firing_pattern_burst_fire") as u64;
        (api.native_init)(natives::TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD);
        push_all(api, &[ped[0], ped[1], xy_bits(dest.x, dest.y), f_bits(dest.z), xy_bits(aim.x, aim.y), f_bits(aim.z)]);
        push_all(api, &[f_bits(1.0), f_bits(0.5), 0, 0, FIRING_PATTERN_BURST_FIRE, 0, 0]);
        (api.native_call)();
    }

    /// (ped, target, 0, 0, combat flags -1, threat response 0).
    /// [0x0417C7F5.cs:15215 | build 1794606036 | not verified live]
    unsafe fn task_combat(api: &Api, ped: [u64; 2], target: [u64; 2]) {
        (api.native_init)(natives::TASK_COMBAT_PED);
        push_all(api, &[ped[0], ped[1], target[0], target[1], 0, 0, u64::from(u32::MAX), 0]);
        (api.native_call)();
    }

    /// (ped, weapon, equip now, attach point, two bools, 4).
    /// [0x557D0EB1.cs:11962 | build 1794606036 | not verified live]
    unsafe fn set_current_weapon(api: &Api, ped: [u64; 2], weapon: u32) {
        (api.native_init)(natives::SET_CURRENT_PED_WEAPON);
        push_all(api, &[ped[0], ped[1], u64::from(weapon), 1, 0, 0, 0, 4]);
        (api.native_call)();
    }

    /// Keeps a replica from reacting on its own, or hands those reactions back.
    unsafe fn set_replica_lockdown(api: &Api, ped: [u64; 2], locked: bool) {
        const TOGGLES: [(u64, &str); 3] = [
            (natives::SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT, "SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT"),
            (natives::SET_PED_CAN_PLAY_AMBIENT_ANIMS, "SET_PED_CAN_PLAY_AMBIENT_ANIMS"),
            (natives::SET_PED_CAN_PLAY_AMBIENT_BASE_ANIMS, "SET_PED_CAN_PLAY_AMBIENT_BASE_ANIMS"),
        ];
        for (hash, name) in TOGGLES {
            if has_native(api, hash, name) {
                (api.native_init)(hash);
                push_all(api, &[ped[0], ped[1], u64::from(!locked)]);
                (api.native_call)();
            }
        }
    }

    /// Edits a replica's clothes through an outfit collection: copy what it wears, take out, put
    /// in, apply, release. [gamemodes.cs:67170-67181, 151888 | build 1794606036 | not verified live]
    unsafe fn dress_ped_native(
        api: &Api,
        ped: [u64; 2],
        remove: &[u32],
        add: &[crate::outfit::Item],
    ) -> crate::clothing::Dress {
        use crate::clothing::Dress;
        const NEEDED: [(u64, &str); 6] = [
            (natives::REQUEST_OUTFIT_COLLECTION, "_REQUEST_OUTFIT_COLLECTION"),
            (natives::COPY_PED_OUTFIT_TO_COLLECTION, "_COPY_PED_OUTFIT_TO_COLLECTION"),
            (natives::FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED, "_FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED"),
            (natives::INSERT_OUTFIT_COLLECTION_ITEM, "_INSERT_OUTFIT_COLLECTION_ITEM"),
            (natives::REMOVE_OUTFIT_COLLECTION_ITEM, "_REMOVE_OUTFIT_COLLECTION_ITEM"),
            (natives::RELEASE_OUTFIT_COLLECTION, "_RELEASE_OUTFIT_COLLECTION"),
        ];
        // All or nothing: a collection that cannot be released must not be requested.
        if NEEDED.iter().any(|&(hash, name)| !has_native(api, hash, name)) {
            return Dress::Unavailable;
        }
        if !ped_exists(api, ped) {
            return Dress::Refused;
        }
        let call = |hash: u64, args: &[u64]| -> i32 {
            (api.native_init)(hash);
            push_all(api, args);
            let p = (api.native_call)() as *const i32;
            if p.is_null() {
                0
            } else {
                *p
            }
        };
        (api.native_init)(natives::REQUEST_OUTFIT_COLLECTION);
        let p = (api.native_call)() as *const i32;
        if p.is_null() || *p == -1 || *p == 0 {
            return Dress::Refused;
        }
        let coll = u64::from(*p as u32);
        let mut ok = call(natives::COPY_PED_OUTFIT_TO_COLLECTION, &[ped[0], ped[1], coll]) != 0;
        if ok {
            for &item in remove {
                call(natives::REMOVE_OUTFIT_COLLECTION_ITEM, &[coll, u64::from(item)]);
            }
            let mut refused = 0;
            for it in add {
                let key = crate::outfit::item_key(it.item, it.var);
                if call(natives::INSERT_OUTFIT_COLLECTION_ITEM, &[coll, key]) == 0 {
                    refused += 1;
                }
            }
            if refused > 0 {
                log_line(&format!("clothing sync: the game refused {refused} of {} items", add.len()));
            }
            ok = call(natives::FORCE_APPLY_OUTFIT_FROM_COLLECTION_TO_PED, &[coll, 0, ped[0], ped[1], 0]) != 0;
        }
        (api.native_init)(natives::RELEASE_OUTFIT_COLLECTION);
        push_all(api, &[coll]);
        (api.native_call)();
        if ok {
            Dress::Applied
        } else {
            Dress::Refused
        }
    }

    const fn joaat(s: &[u8]) -> u32 {
        let mut h: u32 = 0;
        let mut i = 0;
        while i < s.len() {
            h = h.wrapping_add(s[i].to_ascii_lowercase() as u32);
            h = h.wrapping_add(h << 10);
            h ^= h >> 6;
            i += 1;
        }
        h = h.wrapping_add(h << 3);
        h ^= h >> 11;
        h.wrapping_add(h << 15)
    }

    const _: () = assert!(joaat(b"base") == 0x44E2_1C90);

    unsafe fn set_entity_velocity(api: &Api, ent: [u64; 2], vx: f32, vy: f32, vz: f32) {
        if (api.native_exists)(natives::SET_ENTITY_VELOCITY)
            && vx.is_finite()
            && vy.is_finite()
            && vz.is_finite()
        {
            let xy_p = (vx.clamp(-95.0, 95.0).to_bits() as u64)
                | ((vy.clamp(-95.0, 95.0).to_bits() as u64) << 32);
            let z_b = vz.clamp(-45.0, 45.0).to_bits() as u64;
            (api.native_init)(natives::SET_ENTITY_VELOCITY);
            (api.native_push64)(ent[0]);
            (api.native_push64)(ent[1]);
            (api.native_push64)(xy_p);
            (api.native_push64)(z_b);
            (api.native_call)();
        }
    }

    unsafe fn entity_coords(api: &Api, ent: [u64; 2]) -> Option<Vec3> {
        if !(api.native_exists)(natives::GET_ENTITY_COORDS) {
            return None;
        }
        (api.native_init)(natives::GET_ENTITY_COORDS);
        (api.native_push64)(ent[0]);
        (api.native_push64)(ent[1]);
        (api.native_push64)(0);
        let p = (api.native_call)() as *const f32;
        if p.is_null() {
            return None;
        }
        let (x, y, z) = (*p, *p.add(1), *p.add(2));
        if x.is_finite() && y.is_finite() && z.is_finite() {
            Some(Vec3 { x, y, z })
        } else {
            None
        }
    }

    unsafe fn place_on_ground(api: &Api, ent: [u64; 2]) {
        if (api.native_exists)(natives::PLACE_ENTITY_ON_GROUND_PROPERLY) {
            (api.native_init)(natives::PLACE_ENTITY_ON_GROUND_PROPERLY);
            (api.native_push64)(ent[0]);
            (api.native_push64)(ent[1]);
            (api.native_push64)(0);
            (api.native_call)();
        }
    }

    /// Damage flags only; safe on a ped whose health is not there yet.
    unsafe fn apply_avatar_pvp_flags(api: &Api, ped: [u64; 2], pvp: bool) {
        if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
            (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(if pvp { 0 } else { 1 });
            (api.native_call)();
        }
        if (api.native_exists)(natives::SET_ENTITY_CAN_BE_DAMAGED) {
            (api.native_init)(natives::SET_ENTITY_CAN_BE_DAMAGED);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(if pvp { 1 } else { 0 });
            (api.native_call)();
        }
    }

    /// Flags and, in PvP, the health pool. Only for a ped that passed its `ReadyGate`.
    unsafe fn apply_avatar_pvp_mode(api: &Api, ped: [u64; 2], pvp: bool) {
        apply_avatar_pvp_flags(api, ped, pvp);
        if pvp {
            if (api.native_exists)(natives::SET_PED_MAX_HEALTH) {
                (api.native_init)(natives::SET_PED_MAX_HEALTH);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_push64)(1000);
                (api.native_call)();
            }
            set_entity_health_handle(api, ped, 1000);
            if (api.native_exists)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY) {
                (api.native_init)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY);
                (api.native_push64)(ped[0]);
                (api.native_push64)(ped[1]);
                (api.native_call)();
            }
        }
    }

    unsafe fn ped_exists(api: &Api, ped: [u64; 2]) -> bool {
        if ped[0] == 0 && ped[1] == 0 {
            return false;
        }
        if !(api.native_exists)(natives::DOES_ENTITY_EXIST) {
            return true;
        }
        (api.native_init)(natives::DOES_ENTITY_EXIST);
        (api.native_push64)(ped[0]);
        (api.native_push64)(ped[1]);
        let p = (api.native_call)() as *const i32;
        !p.is_null() && *p != 0
    }

    unsafe fn hide_and_park_ped(api: &Api, ped: [u64; 2]) {
        if ped_exists(api, ped) && (api.native_exists)(natives::SET_ENTITY_COORDS_NO_OFFSET) {
            let xy_packed = (0.0f32.to_bits() as u64) | ((0.0f32.to_bits() as u64) << 32);
            let z_bits = (-500.0f32).to_bits() as u64;
            (api.native_init)(natives::SET_ENTITY_COORDS_NO_OFFSET);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(xy_packed);
            (api.native_push64)(z_bits);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_push64)(0);
            (api.native_push64)((-1.0f32).to_bits() as u64);
            (api.native_call)();
        }
    }

    const PED_POOL_CAP: usize = 8;
    const VEH_POOL_CAP: usize = 8;
    const NPC_POOL_CAP: usize = 14;

    /// `native_exists`, logging each missing native once.
    unsafe fn has_native(api: &Api, hash: u64, name: &str) -> bool {
        static LOGGED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        if (api.native_exists)(hash) {
            return true;
        }
        if let Ok(mut l) = LOGGED.lock() {
            if !l.contains(&hash) {
                l.push(hash);
                log_line(&format!("native {name} (0x{hash:016x}) unavailable, feature disabled"));
            }
        }
        false
    }

    unsafe fn call_with_entity_ptr(api: &Api, hash: u64, ent: [u64; 2]) {
        let mut handle = ent;
        (api.native_init)(hash);
        (api.native_push64)(handle.as_mut_ptr() as u64);
        (api.native_call)();
    }

    /// Deletes an entity this bridge spawned. `false` means it is still in the world.
    unsafe fn delete_spawned(api: &Api, ent: [u64; 2], delete_native: u64) -> bool {
        static FAILED_LOGGED: AtomicBool = AtomicBool::new(false);
        if ent == [0, 0] {
            return true;
        }
        if current_ped(api) == Some(ent)
            || !has_native(api, delete_native, "DELETE_PED/DELETE_VEHICLE")
            || !has_native(api, natives::SET_ENTITY_AS_MISSION_ENTITY, "SET_ENTITY_AS_MISSION_ENTITY")
            || !has_native(api, natives::DOES_ENTITY_EXIST, "DOES_ENTITY_EXIST")
        {
            return false;
        }
        if !ped_exists(api, ent) {
            return true;
        }
        (api.native_init)(natives::SET_ENTITY_AS_MISSION_ENTITY);
        (api.native_push64)(ent[0]);
        (api.native_push64)(ent[1]);
        (api.native_push64)(1);
        (api.native_push64)(1);
        (api.native_call)();
        call_with_entity_ptr(api, delete_native, ent);
        if ped_exists(api, ent) && has_native(api, natives::DELETE_ENTITY, "DELETE_ENTITY") {
            call_with_entity_ptr(api, natives::DELETE_ENTITY, ent);
        }
        if ped_exists(api, ent) {
            if !FAILED_LOGGED.swap(true, Ordering::AcqRel) {
                log_line("entity delete had no effect, parking and reusing instead");
            }
            return false;
        }
        true
    }

    /// Hands an ambient game ped we had claimed back to the game.
    unsafe fn release_adopted(api: &Api, ped: [u64; 2]) {
        if current_ped(api) != Some(ped)
            && ped_exists(api, ped)
            && has_native(api, natives::SET_ENTITY_AS_NO_LONGER_NEEDED, "SET_ENTITY_AS_NO_LONGER_NEEDED")
        {
            call_with_entity_ptr(api, natives::SET_ENTITY_AS_NO_LONGER_NEEDED, ped);
        }
    }

    /// Which vehicle the local player is inside right now, if that can be told.
    unsafe fn local_vehicle(api: &Api) -> LocalCar {
        let Some(ped) = current_ped(api) else { return LocalCar::Unknown };
        if !(api.native_exists)(natives::IS_PED_IN_ANY_VEHICLE)
            || !(api.native_exists)(natives::GET_VEHICLE_PED_IS_USING)
        {
            return LocalCar::Unknown;
        }
        (api.native_init)(natives::IS_PED_IN_ANY_VEHICLE);
        push_all(api, &[ped[0], ped[1], 0, 0, 0]);
        let inside = (api.native_call)() as *const i32;
        if inside.is_null() {
            return LocalCar::Unknown;
        }
        if *inside == 0 {
            return LocalCar::OnFoot;
        }
        (api.native_init)(natives::GET_VEHICLE_PED_IS_USING);
        push_all(api, &[ped[0], ped[1], 0]);
        let v = (api.native_call)();
        if v.is_null() || (*v == 0 && *v.add(1) == 0) {
            LocalCar::Unknown
        } else {
            LocalCar::In([*v, *v.add(1)])
        }
    }

    /// Delete, or failing that park off-map and keep for reuse by the same model.
    unsafe fn release_entity(
        api: &Api,
        pool: &mut Vec<(u64, [u64; 2])>,
        model: u64,
        ent: [u64; 2],
        delete_native: u64,
    ) {
        if !ped_exists(api, ent) || delete_spawned(api, ent, delete_native) {
            return;
        }
        hide_and_park_ped(api, ent);
        pool.retain(|(_, e)| ped_exists(api, *e));
        if !pool.iter().any(|(_, e)| *e == ent) {
            pool.push((model, ent));
        }
    }

    /// Replica cars nobody uses any more.
    #[derive(Default)]
    struct VehPool {
        /// Could not be deleted: off-map, reusable by model.
        parked: Vec<(u64, [u64; 2])>,
        /// The local player sits inside: deleted once they are out.
        held: HeldCars,
    }

    /// Never pulls a vehicle out from under the local player: that one waits in `held`.
    unsafe fn release_vehicle(api: &Api, pool: &mut VehPool, model: u64, veh: [u64; 2]) {
        if !ped_exists(api, veh) {
            return;
        }
        if may_remove_car(veh, local_vehicle(api)) {
            release_entity(api, &mut pool.parked, model, veh, natives::DELETE_VEHICLE);
        } else {
            pool.held.hold(model, veh);
        }
    }

    /// Every frame, connected or not, so a car held at session end still goes away.
    unsafe fn release_held_vehicles(api: &Api, pool: &mut VehPool) {
        if pool.held.is_empty() {
            return;
        }
        for (model, veh) in pool.held.take_free(local_vehicle(api)) {
            release_entity(api, &mut pool.parked, model, veh, natives::DELETE_VEHICLE);
        }
    }

    unsafe fn take_pooled(api: &Api, pool: &mut Vec<(u64, [u64; 2])>, model: u64) -> Option<[u64; 2]> {
        let idx = pool
            .iter()
            .position(|(m, e)| (*m as u32) == (model as u32) && ped_exists(api, *e))?;
        Some(pool.swap_remove(idx).1)
    }

    /// Only reachable when deletion is unavailable: stop spawning rather than hand out a wrong model.
    fn pool_full(pool: &[(u64, [u64; 2])], cap: usize, what: &str) -> bool {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        let full = pool.len() >= cap;
        if full && !LOGGED.swap(true, Ordering::AcqRel) {
            log_line(&format!("{what} reuse pool full ({cap}), not spawning more models"));
        }
        full
    }

    unsafe fn project_world_to_screen(api: &Api, world: Vec3) -> Option<(f32, f32)> {
        if !(api.native_exists)(natives::GET_FINAL_RENDERED_CAM_COORD)
            || !(api.native_exists)(natives::GET_FINAL_RENDERED_CAM_ROT)
        {
            return None;
        }
        let cp = call0(api, natives::GET_FINAL_RENDERED_CAM_COORD) as *const f32;
        if cp.is_null() {
            return None;
        }
        let cam_pos = Vec3 {
            x: *cp,
            y: *cp.add(1),
            z: *cp.add(2),
        };
        if !cam_pos.x.is_finite() || !cam_pos.y.is_finite() || !cam_pos.z.is_finite() {
            return None;
        }

        (api.native_init)(natives::GET_FINAL_RENDERED_CAM_ROT);
        (api.native_push64)(2);
        let rp = (api.native_call)() as *const f32;
        if rp.is_null() {
            return None;
        }
        let (rx, rz) = (*rp, *rp.add(2));
        if !rx.is_finite() || !rz.is_finite() {
            return None;
        }
        let (pitch, yaw) = if rx.abs() > 6.3 || rz.abs() > 6.3 {
            (rx.to_radians(), rz.to_radians())
        } else {
            (rx, rz)
        };

        let mut fov = 50.0f32.to_radians();
        if (api.native_exists)(natives::GET_FINAL_RENDERED_CAM_FOV) {
            let fp = call0(api, natives::GET_FINAL_RENDERED_CAM_FOV) as *const f32;
            if !fp.is_null() && (*fp).is_finite() && *fp > 0.05 {
                fov = if *fp > 3.2 { (*fp).to_radians() } else { *fp }.clamp(0.25, 2.2);
            }
        }

        let fwd = Vec3 {
            x: -yaw.sin() * pitch.cos(),
            y: yaw.cos() * pitch.cos(),
            z: pitch.sin(),
        };
        let right = Vec3 {
            x: yaw.cos(),
            y: yaw.sin(),
            z: 0.0,
        };
        let up = Vec3 {
            x: yaw.sin() * pitch.sin(),
            y: -yaw.cos() * pitch.sin(),
            z: pitch.cos(),
        };

        let dx = world.x - cam_pos.x;
        let dy = world.y - cam_pos.y;
        let dz = world.z - cam_pos.z;

        let cz = dx * fwd.x + dy * fwd.y + dz * fwd.z;
        if cz <= 0.25 {
            return None;
        }
        let cx = dx * right.x + dy * right.y + dz * right.z;
        let cy = dx * up.x + dy * up.y + dz * up.z;

        let tan_v = (fov * 0.5).tan();
        let tan_h = tan_v * (16.0 / 9.0);
        let sx = 0.5 + 0.5 * (cx / (cz * tan_h));
        let sy = 0.5 - 0.5 * (cy / (cz * tan_v));
        if (0.02..=0.98).contains(&sx) && (0.02..=0.95).contains(&sy) {
            Some((sx, sy))
        } else {
            None
        }
    }

    struct SpawnJob {
        key: SpawnKey,
        model: u64,
        /// Tried when `model` cannot be spawned; 0 for none.
        fallback: u64,
        pos: Vec3,
        heading_deg: f32,
    }

    static SPAWN_JOBS: Mutex<VecDeque<SpawnJob>> = Mutex::new(VecDeque::new());
    static SPAWN_DONE: Mutex<Vec<(SpawnKey, Spawned)>> = Mutex::new(Vec::new());

    fn queue_spawn(desk: &mut SpawnDesk, now: u64, job: SpawnJob) {
        if desk.request(job.key, now) {
            if let Ok(mut q) = SPAWN_JOBS.lock() {
                // Players first: an NPC can wait.
                if matches!(job.key, SpawnKey::Npc(_)) { q.push_back(job) } else { q.push_front(job) }
            }
        }
    }

    /// Second script fiber. ViceHook's spawn calls wait up to 300 frames for the model; here only
    /// this fiber waits, and the frame loop keeps driving everybody else. No `timed` or `watch`:
    /// both belong to the frame loop. No lock is held across a spawn.
    extern "C" fn rfo_spawn_main() {
        loop {
            let Some(api) = API.get() else {
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            let job = SPAWN_JOBS.lock().ok().and_then(|mut q| q.pop_front());
            if let Some(job) = job {
                let pos = [job.pos.x, job.pos.y, job.pos.z];
                let heading = heading_to_game(job.heading_deg);
                let spawn = match job.key {
                    SpawnKey::PeerVehicle(_) => api.spawn_vehicle,
                    SpawnKey::PeerPed(_) | SpawnKey::Npc(_) => api.spawn_ped,
                };
                let mut got = Spawned { wanted: job.model, model: 0, ent: [0, 0] };
                for model in [job.model, job.fallback] {
                    let mut ent = [0u64; 2];
                    // SAFETY: script fiber; both exports share this signature and write one handle.
                    let ok = model != 0 && spawn.is_some_and(|f| unsafe { f(model, &pos, heading, &mut ent) });
                    if ok && ent != [0, 0] {
                        got.model = model;
                        got.ent = ent;
                        break;
                    }
                }
                if got.ent == [0, 0] {
                    log_line(&format!("spawn of 0x{:X} failed for {:?}", job.model, job.key));
                }
                if let Ok(mut d) = SPAWN_DONE.lock() {
                    d.push((job.key, got));
                }
            }
            // SAFETY: script fiber.
            unsafe { (api.script_wait)(0) };
        }
    }

    /// Moves finished spawns to the desk and removes those nobody came for.
    unsafe fn collect_spawns(
        api: &Api,
        desk: &mut SpawnDesk,
        peds: &mut Vec<(u64, [u64; 2])>,
        vehs: &mut VehPool,
    ) {
        let now = now_ms();
        let done = SPAWN_DONE.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default();
        let mut orphans: Vec<_> = done.into_iter().filter_map(|(k, s)| desk.finish(k, s, now)).collect();
        orphans.extend(desk.unclaimed(now));
        for (key, s) in orphans {
            discard_spawn(api, key, s, peds, vehs);
        }
    }

    unsafe fn discard_spawn(
        api: &Api,
        key: SpawnKey,
        s: Spawned,
        peds: &mut Vec<(u64, [u64; 2])>,
        vehs: &mut VehPool,
    ) {
        if s.ent == [0, 0] {
            return;
        }
        match key {
            SpawnKey::PeerVehicle(_) => release_vehicle(api, vehs, s.model, s.ent),
            _ => release_entity(api, peds, s.model, s.ent, natives::DELETE_PED),
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn sync_and_draw_remote_peers(
        api: &Api,
        avatars: &mut HashMap<Uuid, SpawnedPeerAvatar>,
        net_npcs: &HashMap<u64, TrackedNetNpc>,
        recycled_peds: &mut Vec<(u64, [u64; 2])>,
        recycled_vehs: &mut VehPool,
        desk: &mut SpawnDesk,
        local_ped: [u64; 2],
        local: &LiveState,
        local_car: [u64; 2],
        peers: &[RemotePeerTarget],
    ) {
        let (local_weapon, my_pos, my_valid) = (local.weapon_hash, local.pos, local.active);
        let active_ids: HashSet<Uuid> = peers.iter().map(|p| p.id).collect();
        let pvp = PVP_ENABLED.load(Ordering::Relaxed);

        let stale_ids: Vec<Uuid> = avatars
            .keys()
            .filter(|id| !active_ids.contains(id))
            .copied()
            .collect();
        for sid in stale_ids {
            if let Some(av) = avatars.remove(&sid) {
                release_entity(api, recycled_peds, av.ped_real_model, av.ped, natives::DELETE_PED);
                release_vehicle(api, recycled_vehs, av.veh_model, av.veh);
            }
        }

        if !my_valid {
            return;
        }

        let now = now_ms();
        let mut veh_hosts: Vec<VehCandidate> = peers
            .iter()
            .map(|c| VehCandidate {
                host: VehHost::Peer(c.id),
                model: resolve_model_64(c.ext.veh_model),
                pos: c.ext.veh_pos,
                seat: c.ext.veh_seat,
            })
            .collect();
        veh_hosts.push(VehCandidate {
            host: VehHost::Local,
            model: local.ext.veh_model,
            pos: local.ext.veh_pos,
            seat: local.ext.veh_seat,
        });
        for peer in peers {
            if peer.pos.x.abs() < 1.0 && peer.pos.y.abs() < 1.0 {
                continue;
            }
            let dist = my_pos.dist2(peer.pos).sqrt();
            let desired_model = if peer.ext.model_hash != 0 {
                resolve_model_64(peer.ext.model_hash)
            } else {
                MODEL_LUCIA
            };

            // A passenger rides the driver's replica (or our own car) instead of getting a second one.
            let riding = if peer.in_vehicle && peer.ext.veh_seat >= 0 && peer.ext.veh_model != 0 {
                find_vehicle_host(
                    peer.id,
                    resolve_model_64(peer.ext.veh_model),
                    peer.ext.veh_pos,
                    avatars.get(&peer.id).and_then(|a| a.veh_host),
                    &veh_hosts,
                )
            } else {
                None
            };
            let host_car = match riding {
                Some(VehHost::Local) => local_car,
                Some(VehHost::Peer(h)) => avatars.get(&h).map_or([0, 0], |a| a.veh),
                None => [0, 0],
            };

            let entry = avatars.entry(peer.id).or_insert(SpawnedPeerAvatar {
                ped: [0, 0],
                ped_model: 0,
                ped_real_model: 0,
                veh_host: None,
                veh: [0, 0],
                veh_model: 0,
                last_spawn_try_ms: 0,
                last_veh_try_ms: 0,
                engine_on_veh: [0, 0],
                outfit: Default::default(),
                on: Default::default(),
            });

            // 1. Replicate Friend's Active OR Parked Personal Vehicle (visible to everyone!)
            let desired_vmodel = resolve_model_64(peer.ext.veh_model);
            let veh_pos_valid = peer.ext.veh_pos.x.abs() > 1.0 || peer.ext.veh_pos.y.abs() > 1.0;
            let veh_dist = if veh_pos_valid {
                my_pos.dist2(peer.ext.veh_pos).sqrt()
            } else {
                9999.0
            };

            entry.veh_host = riding;
            if riding.is_some() {
                if entry.veh != [0, 0] {
                    release_vehicle(api, recycled_vehs, entry.veh_model, entry.veh);
                    entry.veh = [0, 0];
                }
            } else if desired_vmodel != 0 && veh_pos_valid && veh_dist <= 360.0 {
                let mut veh_alive = ped_exists(api, entry.veh);
                if veh_alive && entry.veh_model != desired_vmodel {
                    release_vehicle(api, recycled_vehs, entry.veh_model, entry.veh);
                    entry.veh = [0, 0];
                    entry.on.in_veh_seat = -128;
                    veh_alive = false;
                    crate::diag_peer(peer.id, |d| d.spawn("veh:model-changed"));
                }
                if !veh_alive {
                    entry.veh = [0, 0];
                    if let Some(rv) = take_pooled(api, &mut recycled_vehs.parked, desired_vmodel) {
                        entry.veh = rv;
                        entry.veh_model = desired_vmodel;
                        crate::diag_peer(peer.id, |d| d.spawn("veh:pooled"));
                    }
                    let key = SpawnKey::PeerVehicle(peer.id);
                    if entry.veh == [0, 0] {
                        match desk.take(key) {
                            Some(got) if got.wanted == desired_vmodel && got.ent != [0, 0] => {
                                entry.veh = got.ent;
                                entry.veh_model = desired_vmodel;
                                place_on_ground(api, got.ent);
                            }
                            Some(got) => discard_spawn(api, key, got, recycled_peds, recycled_vehs),
                            None => {}
                        }
                    }
                    if entry.veh == [0, 0]
                        && now.saturating_sub(entry.last_veh_try_ms) > 2200
                        && !desk.busy(key, now)
                        && !pool_full(&recycled_vehs.parked, VEH_POOL_CAP, "vehicle")
                        && recycled_vehs.held.len() < VEH_POOL_CAP
                    {
                        entry.last_veh_try_ms = now;
                        crate::diag_peer(peer.id, |d| d.spawn("veh:spawn-call"));
                        queue_spawn(desk, now, SpawnJob {
                            key,
                            model: desired_vmodel,
                            fallback: 0,
                            pos: peer.ext.veh_pos,
                            // The vehicle rotation is in radians on the wire.
                            heading_deg: heading_from_game(peer.ext.veh_rot.z),
                        });
                    }
                }
                if !veh_alive {
                    veh_alive = ped_exists(api, entry.veh);
                    entry.engine_on_veh = [0, 0];
                }
                let local_at_wheel = local.ext.veh_seat == -1 && local.in_vehicle && local_car == entry.veh;
                if veh_alive && !local_at_wheel {
                    let v_cur = entity_coords(api, entry.veh).unwrap_or(peer.ext.veh_pos);
                    let v_drift = v_cur.dist2(peer.ext.veh_pos).sqrt();
                    crate::diag_peer(peer.id, |d| d.veh_err_m.add(v_drift));
                    let mut snapped = false;
                    if (peer.in_vehicle && v_drift > vehicle_snap_m(peer.ext.vel)) || (!peer.in_vehicle && v_drift > 2.0) {
                        if (api.native_exists)(natives::SET_ENTITY_COORDS_NO_OFFSET) {
                            snapped = true;
                            crate::diag_peer(peer.id, |d| d.veh_snaps += 1);
                            let xy_packed = (peer.ext.veh_pos.x.to_bits() as u64)
                                | ((peer.ext.veh_pos.y.to_bits() as u64) << 32);
                            let z_bits = peer.ext.veh_pos.z.to_bits() as u64;
                            (api.native_init)(natives::SET_ENTITY_COORDS_NO_OFFSET);
                            (api.native_push64)(entry.veh[0]);
                            (api.native_push64)(entry.veh[1]);
                            (api.native_push64)(xy_packed);
                            (api.native_push64)(z_bits);
                            (api.native_push64)(0);
                            (api.native_push64)(0);
                            (api.native_push64)(0);
                            (api.native_push64)((-1.0f32).to_bits() as u64);
                            (api.native_call)();
                        }
                        if !peer.in_vehicle {
                            place_on_ground(api, entry.veh);
                        }
                    }
                    if peer.in_vehicle || v_drift > 2.0 {
                        if (api.native_exists)(natives::SET_ENTITY_ROTATION) {
                            let pr_packed = (peer.ext.veh_rot.x.to_bits() as u64)
                                | ((peer.ext.veh_rot.y.to_bits() as u64) << 32);
                            let yaw_bits = peer.ext.veh_rot.z.to_bits() as u64;
                            (api.native_init)(natives::SET_ENTITY_ROTATION);
                            (api.native_push64)(entry.veh[0]);
                            (api.native_push64)(entry.veh[1]);
                            (api.native_push64)(pr_packed);
                            (api.native_push64)(yaw_bits);
                            (api.native_push64)(2);
                            // p5: false in every script call [0x05DFEEA1.cs:1715, not verified live]
                            (api.native_push64)(0);
                            (api.native_call)();
                        }
                    }
                    if peer.in_vehicle {
                        // Velocity spring-damper keeps suspension & tire physics natural with zero lag!
                        let v = vehicle_drive_velocity(v_cur, peer.ext.veh_pos, peer.ext.vel, snapped);
                        set_entity_velocity(api, entry.veh, v.x, v.y, v.z);
                        if entry.engine_on_veh != entry.veh && (api.native_exists)(natives::SET_VEHICLE_ENGINE_ON) {
                            entry.engine_on_veh = entry.veh;
                            (api.native_init)(natives::SET_VEHICLE_ENGINE_ON);
                            (api.native_push64)(entry.veh[0]);
                            (api.native_push64)(entry.veh[1]);
                            (api.native_push64)(1);
                            (api.native_push64)(1);
                            (api.native_push64)(0);
                            (api.native_call)();
                        }
                    } else {
                        entry.engine_on_veh = [0, 0];
                    }
                }
            } else if ped_exists(api, entry.veh) {
                release_vehicle(api, recycled_vehs, entry.veh_model, entry.veh);
                entry.veh = [0, 0];
                entry.on.in_veh_seat = -128;
            }

            // 2. Spawn & Animate Friend's Chosen 3D Character Model with Natural Locomotion & Actions!
            if dist <= 350.0 {
                if ped_exists(api, entry.ped) && entry.ped_model != desired_model {
                    release_entity(api, recycled_peds, entry.ped_real_model, entry.ped, natives::DELETE_PED);
                    crate::diag_peer(peer.id, |d| d.spawn("ped:model-changed"));
                    entry.set_ped([0, 0]);
                }

                if !ped_exists(api, entry.ped) {
                    if entry.ped != [0, 0] {
                        crate::diag_peer(peer.id, |d| d.spawn("ped:vanished"));
                    }
                    entry.set_ped([0, 0]);
                    if let Some(reused) = take_pooled(api, recycled_peds, desired_model) {
                        entry.set_ped(reused);
                        // It may still hold a weapon or lie knocked out from its last use.
                        entry.on.weapon = WeaponSync::unknown();
                        crate::diag_peer(peer.id, |d| d.spawn("ped:pooled"));
                        entry.ped_model = desired_model;
                        entry.ped_real_model = desired_model;
                        if (api.native_exists)(natives::RESURRECT_PED) {
                            (api.native_init)(natives::RESURRECT_PED);
                            (api.native_push64)(reused[0]);
                            (api.native_push64)(reused[1]);
                            (api.native_call)();
                        }
                        if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                            (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                            push_all(api, &[reused[0], reused[1], 0, 0]);
                            (api.native_call)();
                        }
                        teleport_ped(api, reused, peer.pos.x, peer.pos.y, peer.pos.z);
                        place_on_ground(api, reused);
                        set_replica_lockdown(api, reused, true);
                    }
                    let key = SpawnKey::PeerPed(peer.id);
                    if entry.ped == [0, 0] {
                        match desk.take(key) {
                            Some(got) if got.wanted == desired_model && got.ent != [0, 0] => {
                                entry.set_ped(got.ent);
                                entry.ped_model = desired_model;
                                entry.ped_real_model = got.model;
                                for hash in [natives::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, natives::SET_PED_KEEP_TASK] {
                                    if (api.native_exists)(hash) {
                                        (api.native_init)(hash);
                                        push_all(api, &[got.ent[0], got.ent[1], 1]);
                                        (api.native_call)();
                                    }
                                }
                                set_replica_lockdown(api, got.ent, true);
                                // The peer walked on while the model was loading.
                                teleport_ped(api, got.ent, peer.pos.x, peer.pos.y, peer.pos.z);
                                place_on_ground(api, got.ent);
                            }
                            Some(got) => discard_spawn(api, key, got, recycled_peds, recycled_vehs),
                            None => {}
                        }
                    }
                    if entry.ped == [0, 0]
                        && now.saturating_sub(entry.last_spawn_try_ms) > 2200
                        && !desk.busy(key, now)
                        && !pool_full(recycled_peds, PED_POOL_CAP, "player ped")
                    {
                        entry.last_spawn_try_ms = now;
                        crate::diag_peer(peer.id, |d| d.spawn("ped:spawn-call"));
                        queue_spawn(desk, now, SpawnJob {
                            key,
                            model: desired_model,
                            fallback: if desired_model == MODEL_LUCIA { 0 } else { MODEL_LUCIA },
                            pos: peer.pos,
                            heading_deg: peer.heading,
                        });
                    }
                }

                if ped_exists(api, entry.ped) {
                    // Apply PvP damageable state & detect real hits dealt by local player!
                    let hp_ready = entry.on.health.is_ready(entry.ped)
                        || entry.on.health.observe(entry.ped, health_probe(api, entry.ped));
                    if entry.on.pvp_applied != Some(pvp) {
                        if pvp && !hp_ready {
                            apply_avatar_pvp_flags(api, entry.ped, pvp);
                        } else {
                            apply_avatar_pvp_mode(api, entry.ped, pvp);
                            entry.on.pvp_applied = Some(pvp);
                        }
                    } else if pvp && (local_ped[0] != 0 || local_ped[1] != 0) {
                        if (api.native_exists)(natives::GET_ENTITY_HEALTH) {
                            (api.native_init)(natives::GET_ENTITY_HEALTH);
                            (api.native_push64)(entry.ped[0]);
                            (api.native_push64)(entry.ped[1]);
                            let hp_ptr = (api.native_call)() as *const i32;
                            if !hp_ptr.is_null() {
                                let cur_hp = *hp_ptr;
                                if cur_hp < 995 {
                                    let mut hit_by_me = false;
                                    if (api.native_exists)(natives::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY) {
                                        (api.native_init)(natives::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(local_ped[0]);
                                        (api.native_push64)(local_ped[1]);
                                        (api.native_push64)(1);
                                        (api.native_push64)(1);
                                        let dp = (api.native_call)() as *const i32;
                                        hit_by_me = !dp.is_null() && *dp != 0;
                                    }
                                    apply_avatar_pvp_mode(api, entry.ped, true);
                                    if hit_by_me && cur_hp > 0 {
                                        let raw_loss = (1000 - cur_hp).clamp(10, 200) as f32;
                                        let dmg_pct = (raw_loss * 0.45).clamp(10.0, 55.0);
                                        crate::queue_outbound_lua_event(
                                            "pvp:hit".into(),
                                            format!("{}|{:.1}|0x{:X}", peer.id, dmg_pct, local_weapon),
                                        );
                                    } else if cur_hp <= 0 {
                                        if (api.native_exists)(natives::RESURRECT_PED) {
                                            (api.native_init)(natives::RESURRECT_PED);
                                            (api.native_push64)(entry.ped[0]);
                                            (api.native_push64)(entry.ped[1]);
                                            (api.native_call)();
                                        }
                                        apply_avatar_pvp_mode(api, entry.ped, true);
                                        if hit_by_me {
                                            crate::queue_outbound_lua_event(
                                                "pvp:hit".into(),
                                                format!("{}|100.0|0x{:X}", peer.id, local_weapon),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Equip friend's exact held weapon in hand
                    let peer_w = peer.ext.weapon_hash;
                    sync_replica_weapon(api, entry.ped, &mut entry.on.weapon, peer_w);

                    // A) Inside Vehicle
                    let desired_seat = if peer.in_vehicle {
                        if peer.ext.veh_seat >= -1 { peer.ext.veh_seat } else { -1 }
                    } else {
                        -128
                    };

                    let car = if riding.is_some() { host_car } else { entry.veh };
                    if desired_seat >= -1 && ped_exists(api, car) {
                        let mut already_in = entry.on.in_veh_seat == desired_seat && entry.on.seated_car == car;
                        if already_in && (api.native_exists)(natives::IS_PED_IN_ANY_VEHICLE) {
                            (api.native_init)(natives::IS_PED_IN_ANY_VEHICLE);
                            (api.native_push64)(entry.ped[0]);
                            (api.native_push64)(entry.ped[1]);
                            (api.native_push64)(0);
                            (api.native_push64)(0);
                            (api.native_push64)(0);
                            let vp = (api.native_call)() as *const i32;
                            if !vp.is_null() && *vp == 0 {
                                already_in = false;
                            }
                        }
                        if !already_in && (api.native_exists)(natives::SET_PED_INTO_VEHICLE) {
                            (api.native_init)(natives::SET_PED_INTO_VEHICLE);
                            (api.native_push64)(entry.ped[0]);
                            (api.native_push64)(entry.ped[1]);
                            (api.native_push64)(car[0]);
                            (api.native_push64)(car[1]);
                            (api.native_push64)((desired_seat as i32 as u32) as u64);
                            (api.native_call)();
                            entry.on.in_veh_seat = desired_seat;
                            entry.on.seated_car = car;
                            entry.on.move_task.reset();
                        }
                    } else {
                        // Just exited vehicle -> step out cleanly onto ground!
                        if entry.on.in_veh_seat != -128 {
                            entry.on.in_veh_seat = -128;
                            entry.on.move_task.reset();
                            if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                (api.native_push64)(entry.ped[0]);
                                (api.native_push64)(entry.ped[1]);
                                (api.native_push64)(0);
                                (api.native_push64)(0);
                                (api.native_call)();
                            }
                            teleport_ped(api, entry.ped, peer.pos.x, peer.pos.y, peer.pos.z);
                            place_on_ground(api, entry.ped);
                            crate::diag_peer(peer.id, |d| d.ped_snaps += 1);
                        }

                        // B) On-Foot Actions & Zero-Lag Velocity-Blended Locomotion!
                        let flags = peer.ext.action_flags;
                        let peer_downed = (flags & 256) != 0 || peer.health <= 1.0;
                        let peer_scenario = (flags & 512) != 0;
                        let peer_melee = (flags & 64) != 0;
                        let peer_aiming = (flags & 8) != 0;
                        let peer_shooting = (flags & 16) != 0;
                        let peer_jumping = (flags & 1) != 0;
                        let peer_climbing = (flags & 2) != 0;

                        let av_pos = entity_coords(api, entry.ped).unwrap_or(peer.pos);
                        let dx = peer.pos.x - av_pos.x;
                        let dy = peer.pos.y - av_pos.y;
                        let dz = (peer.pos.z - av_pos.z).abs();
                        let d_xy = (dx * dx + dy * dy).sqrt();
                        crate::diag_peer(peer.id, |d| d.ped_err_m.add((d_xy * d_xy + dz * dz).sqrt()));

                        if peer_downed || peer_scenario {
                            entry.on.move_task.reset();
                        }
                        if peer_downed {
                            if !entry.on.was_downed {
                                entry.on.was_downed = true;
                                apply_knockout_pose(api, entry.ped);
                            }
                        } else {
                            if entry.on.was_downed {
                                entry.on.was_downed = false;
                                if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                    (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                    (api.native_push64)(entry.ped[0]);
                                    (api.native_push64)(entry.ped[1]);
                                    (api.native_push64)(0);
                                    (api.native_push64)(0);
                                    (api.native_call)();
                                }
                                place_on_ground(api, entry.ped);
                            }

                            if peer_scenario {
                                if !entry.on.was_in_scenario || now.saturating_sub(entry.on.last_task_ms) > 4000 {
                                    entry.on.was_in_scenario = true;
                                    entry.on.last_task_ms = now;
                                    crate::diag_peer(peer.id, |d| d.tasks += 1);
                                    if d_xy > 1.2 {
                                        crate::diag_peer(peer.id, |d| d.ped_snaps += 1);
                                        teleport_ped(api, entry.ped, peer.pos.x, peer.pos.y, peer.pos.z);
                                        place_on_ground(api, entry.ped);
                                    }
                                    if (api.native_exists)(natives::SET_ENTITY_HEADING) {
                                        (api.native_init)(natives::SET_ENTITY_HEADING);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(f_bits(heading_to_game(peer.heading)));
                                        (api.native_call)();
                                    }
                                    if (api.native_exists)(natives::TASK_USE_NEAREST_SCENARIO_TO_COORD_WARP) {
                                        let xy_p = (peer.pos.x.to_bits() as u64) | ((peer.pos.y.to_bits() as u64) << 32);
                                        (api.native_init)(natives::TASK_USE_NEAREST_SCENARIO_TO_COORD_WARP);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(xy_p);
                                        (api.native_push64)(peer.pos.z.to_bits() as u64);
                                        (api.native_push64)(3.2f32.to_bits() as u64);
                                        (api.native_push64)(0);
                                        (api.native_push64)(1);
                                        (api.native_push64)(1);
                                        (api.native_push64)(1);
                                        (api.native_push64)(1);
                                        (api.native_call)();
                                    } else if peer.ext.scenario_hash != 0
                                        && (api.native_exists)(natives::TASK_START_SCENARIO_IN_PLACE_HASH)
                                    {
                                        (api.native_init)(natives::TASK_START_SCENARIO_IN_PLACE_HASH);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(peer.ext.scenario_hash as u64);
                                        (api.native_push64)(0);
                                        (api.native_push64)(1);
                                        (api.native_push64)(0);
                                        // heading -1.0 in scripts [0x4EA76DD6.cs:272, not verified live]
                                        (api.native_push64)((-1.0f32).to_bits() as u64);
                                        (api.native_push64)(0);
                                        (api.native_call)();
                                    }
                                }
                            } else {
                                if entry.on.was_in_scenario {
                                    entry.on.was_in_scenario = false;
                                    if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                        (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(0);
                                        (api.native_push64)(0);
                                        (api.native_call)();
                                    }
                                }

                                // Warp only when far off, or stuck behind something for a while.
                                if entry.on.warp.should_warp(now, d_xy, dz) {
                                    crate::diag_peer(peer.id, |d| d.ped_snaps += 1);
                                    teleport_ped(api, entry.ped, peer.pos.x, peer.pos.y, peer.pos.z);
                                    place_on_ground(api, entry.ped);
                                } else if d_xy > PUSH_M && !peer_jumping && !peer_climbing {
                                    // Too far for the legs alone: push as well.
                                    let vx = peer.ext.vel.x * 0.85 + dx * 4.4;
                                    let vy = peer.ext.vel.y * 0.85 + dy * 4.4;
                                    let z_err = peer.pos.z - av_pos.z;
                                    let vz = if z_err > 0.40 { (z_err * 3.5).min(5.0) } else { -0.35 };
                                    set_entity_velocity(api, entry.ped, vx, vy, vz);
                                }

                                // Clear melee combat immediately when friend stops punching
                                if !peer_melee && entry.on.was_melee {
                                    entry.on.was_melee = false;
                                    entry.on.move_task.reset();
                                    if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                        (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(0);
                                        (api.native_push64)(0);
                                        (api.native_call)();
                                    }
                                }

                                // Jump / Climb edge trigger
                                if (peer_jumping || peer_climbing) && !entry.on.was_jumping {
                                    entry.on.was_jumping = true;
                                    let j_native = if peer_climbing && (api.native_exists)(natives::TASK_CLIMB) {
                                        natives::TASK_CLIMB
                                    } else {
                                        natives::TASK_JUMP
                                    };
                                    if (api.native_exists)(j_native) {
                                        (api.native_init)(j_native);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(1);
                                        (api.native_call)();
                                    }
                                } else if !peer_jumping && !peer_climbing {
                                    if entry.on.was_jumping {
                                        entry.on.move_task.reset();
                                    }
                                    entry.on.was_jumping = false;
                                }

                                // Real Melee Punching / Fighting Sync (targets nearest networked NPC or local player!)
                                if peer_melee && (api.native_exists)(natives::TASK_COMBAT_PED) {
                                    let mut best_target: Option<([u64; 2], f32)> = None;
                                    for npc in net_npcs.values() {
                                        if ped_exists(api, npc.ped) {
                                            if let Some(np) = entity_coords(api, npc.ped) {
                                                let d2 = peer.pos.dist2(np);
                                                if d2 <= 36.0 && best_target.map_or(true, |(_, bd2)| d2 < bd2) {
                                                    best_target = Some((npc.ped, d2));
                                                }
                                            }
                                        }
                                    }
                                    if (local_ped[0] != 0 || local_ped[1] != 0) && dist <= 5.5 {
                                        let d2_me = dist * dist;
                                        if best_target.map_or(true, |(_, bd2)| d2_me < bd2) {
                                            best_target = Some((local_ped, d2_me));
                                        }
                                    }
                                    entry.on.move_task.reset();
                                    if let Some((target_ped, _)) = best_target {
                                        if !entry.on.was_melee || now.saturating_sub(entry.on.last_task_ms) >= 900 {
                                            entry.on.was_melee = true;
                                            entry.on.last_task_ms = now;
                                            crate::diag_peer(peer.id, |d| d.tasks += 1);
                                            task_combat(api, entry.ped, target_ped);
                                        }
                                    }
                                } else if peer_aiming || peer_shooting {
                                    let aim_t = if peer.ext.aim_target.x.abs() > 1.0 || peer.ext.aim_target.y.abs() > 1.0 {
                                        peer.ext.aim_target
                                    } else {
                                        let r = peer.heading.to_radians();
                                        Vec3 {
                                            x: peer.pos.x - r.sin() * 25.0,
                                            y: peer.pos.y + r.cos() * 25.0,
                                            z: peer.pos.z + 0.5,
                                        }
                                    };
                                    let spd = match peer.ext.move_mode {
                                        0 => 0.0f32,
                                        1 => 1.0f32,
                                        _ => 2.0f32,
                                    };
                                    let goal = TaskGoal { aiming: true, speed: spd, dest: peer.pos, aim: aim_t };
                                    if entry.on.move_task.should_issue(now, 160, goal) {
                                        crate::diag_peer(peer.id, |d| d.tasks += 1);
                                        if (api.native_exists)(natives::TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD) {
                                            task_go_to_aiming(api, entry.ped, peer.pos, aim_t);
                                            if (api.native_exists)(natives::SET_PED_DESIRED_MOVE_BLEND_RATIO) {
                                                (api.native_init)(natives::SET_PED_DESIRED_MOVE_BLEND_RATIO);
                                                push_all(api, &[entry.ped[0], entry.ped[1], f_bits(spd)]);
                                                (api.native_call)();
                                            }
                                        }
                                    }
                                    if peer_shooting
                                        && now.saturating_sub(entry.on.last_bullet_ms) >= 120
                                        && (api.native_exists)(natives::SHOOT_SINGLE_BULLET_BETWEEN_COORDS)
                                    {
                                        entry.on.last_bullet_ms = now;
                                        let from_xy = (av_pos.x.to_bits() as u64) | ((av_pos.y.to_bits() as u64) << 32);
                                        let from_z = (av_pos.z + 0.65).to_bits() as u64;
                                        let to_xy = (aim_t.x.to_bits() as u64) | ((aim_t.y.to_bits() as u64) << 32);
                                        let to_z = aim_t.z.to_bits() as u64;
                                        let wh = if peer_w == 0 { 0x5875_B5DC } else { peer_w };
                                        (api.native_init)(natives::SHOOT_SINGLE_BULLET_BETWEEN_COORDS);
                                        (api.native_push64)(from_xy);
                                        (api.native_push64)(from_z);
                                        (api.native_push64)(to_xy);
                                        (api.native_push64)(to_z);
                                        (api.native_push64)(0); // visual/audible tracer; PvP damage is server-validated!
                                        (api.native_push64)(1);
                                        (api.native_push64)(wh as u64);
                                        (api.native_push64)(entry.ped[0]);
                                        (api.native_push64)(entry.ped[1]);
                                        (api.native_push64)(1);
                                        (api.native_push64)((-1.0f32).to_bits() as u64);
                                        (api.native_push64)(0);
                                        (api.native_call)();
                                    }
                                } else if peer.ext.move_mode >= 1 || d_xy > 0.45 {
                                    // Natural RAGE walking / running / sprinting on ground mesh!
                                    entry.on.last_move_mode = peer.ext.move_mode.max(1);
                                    let (fx, fy) = travel_dir(peer.ext.vel, peer.heading);
                                    // A destination well ahead keeps the walk cycle running between reissues.
                                    // None when the peer stands: the ped only closes the gap.
                                    let mode = peer.ext.move_mode;
                                    let lead = goto_lead_m(mode);
                                    let dest = Vec3 { x: peer.pos.x + fx * lead, y: peer.pos.y + fy * lead, z: peer.pos.z };
                                    let base = match mode {
                                        1 => 1.0f32,
                                        2 => 2.0f32,
                                        3 => 3.0f32,
                                        _ => if d_xy > 1.8 { 2.0f32 } else { 1.0f32 },
                                    };
                                    let goal = TaskGoal { aiming: false, speed: base, dest, aim: Vec3::default() };
                                    if entry.on.move_task.should_issue_moved(now, 300, goto_reissue_m(mode), goal)
                                        && (api.native_exists)(natives::TASK_GO_TO_COORD_ANY_MEANS)
                                    {
                                        crate::diag_peer(peer.id, |d| d.tasks += 1);
                                        task_go_to(api, entry.ped, dest, base);
                                    }
                                    let behind = if mode == 0 { 0.0 } else { dx * fx + dy * fy };
                                    if now.saturating_sub(entry.on.last_task_ms) >= 100
                                        && (api.native_exists)(natives::SET_PED_DESIRED_MOVE_BLEND_RATIO)
                                    {
                                        entry.on.last_task_ms = now;
                                        (api.native_init)(natives::SET_PED_DESIRED_MOVE_BLEND_RATIO);
                                        push_all(api, &[entry.ped[0], entry.ped[1], f_bits(catch_up_blend(base, behind))]);
                                        (api.native_call)();
                                    }
                                    if has_native(api, natives::SET_PED_MOVE_RATE_OVERRIDE, "SET_PED_MOVE_RATE_OVERRIDE") {
                                        (api.native_init)(natives::SET_PED_MOVE_RATE_OVERRIDE);
                                        push_all(api, &[entry.ped[0], entry.ped[1], f_bits(catch_up_rate(behind))]);
                                        (api.native_call)();
                                    }
                                } else {
                                    // Standing idle naturally on ground facing exact heading
                                    entry.on.move_task.reset();
                                    if entry.on.last_move_mode != 0 {
                                        entry.on.last_move_mode = 0;
                                        if (api.native_exists)(natives::TASK_STAND_STILL) {
                                            (api.native_init)(natives::TASK_STAND_STILL);
                                            (api.native_push64)(entry.ped[0]);
                                            (api.native_push64)(entry.ped[1]);
                                            (api.native_push64)(400);
                                            (api.native_call)();
                                        }
                                    }
                                    // Turning restarts the idle pose, so only for a turn one can see.
                                    if now.saturating_sub(entry.on.last_task_ms) >= 300
                                        && heading_gap_deg(entity_heading_handle(api, entry.ped), peer.heading).abs() > 8.0
                                    {
                                        entry.on.last_task_ms = now;
                                        if (api.native_exists)(natives::TASK_ACHIEVE_HEADING) {
                                            (api.native_init)(natives::TASK_ACHIEVE_HEADING);
                                            (api.native_push64)(entry.ped[0]);
                                            (api.native_push64)(entry.ped[1]);
                                            (api.native_push64)(f_bits(heading_to_game(peer.heading)));
                                            (api.native_push64)(350);
                                            (api.native_call)();
                                        } else if (api.native_exists)(natives::SET_ENTITY_HEADING) {
                                            (api.native_init)(natives::SET_ENTITY_HEADING);
                                            (api.native_push64)(entry.ped[0]);
                                            (api.native_push64)(entry.ped[1]);
                                            (api.native_push64)(f_bits(heading_to_game(peer.heading)));
                                            (api.native_call)();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if ped_exists(api, entry.ped) {
                release_entity(api, recycled_peds, entry.ped_real_model, entry.ped, natives::DELETE_PED);
                entry.set_ped([0, 0]);
            }

            // 3. Draw 3D Floating Nametag + Ping + Action Status + HP bar above friend's head
            if dist <= 250.0 {
                let head_pos = Vec3 {
                    x: peer.pos.x,
                    y: peer.pos.y,
                    z: if peer.in_vehicle { peer.pos.z + 1.35 } else { peer.pos.z + 1.15 },
                };
                if let Some((sx, sy)) = project_world_to_screen(api, head_pos) {
                    let flags = peer.ext.action_flags;
                    let ping_lbl = if peer.ext.ping_ms > 0 {
                        format!(" • {}ms", peer.ext.ping_ms)
                    } else {
                        String::new()
                    };
                    let tag = if peer.health <= 1.0 || (flags & 256) != 0 {
                        format!("{} [مسقط • {:.0}م{}]", peer.name, dist, ping_lbl)
                    } else if peer.in_vehicle {
                        format!("{} [مركبة • {:.0}م{}]", peer.name, dist, ping_lbl)
                    } else if (flags & 512) != 0 {
                        format!("{} [يتمرن/أكشن • {:.0}م{}]", peer.name, dist, ping_lbl)
                    } else if (flags & 16) != 0 {
                        format!("{} [يطلق النار • {:.0}م{}]", peer.name, dist, ping_lbl)
                    } else if (flags & 64) != 0 {
                        format!("{} [يشتبك • {:.0}م{}]", peer.name, dist, ping_lbl)
                    } else {
                        format!("{} [{:.0}م{}]", peer.name, dist, ping_lbl)
                    };
                    lua_draw_rect(sx - 0.068, sy - 0.004, 0.136, 0.030, 0x0B0D14C8);
                    let hp_w = 0.128 * (peer.health.clamp(0.0, 100.0) / 100.0);
                    let hp_col = if peer.health > 35.0 { 0x2ECC71FF } else { 0xE74C3CFF };
                    lua_draw_rect(sx - 0.064, sy + 0.019, 0.128, 0.004, 0x1E2433FF);
                    if hp_w > 0.001 {
                        lua_draw_rect(sx - 0.064, sy + 0.019, hp_w, 0.004, hp_col);
                    }
                    lua_draw_text(&tag, sx, sy, 0.0132, 0xFFFFFFFF, 1);
                }
            }
        }
    }

    const MAX_OWNED_NPCS: usize = 8;

    struct PendingLocalNpc {
        ped: [u64; 2],
        model_hash: u64,
        claimed_ms: u64,
    }

    struct TrackedNetNpc {
        ped: [u64; 2],
        model_hash: u64,
        adopted_from_pool: bool,
        weapon: WeaponSync,
        prev_pos: Vec3,
        prev_vel_ms: u64,
        last_net_send_ms: u64,
        last_spawn_try_ms: u64,
        last_task_ms: u64,
        last_bullet_ms: u64,
        last_move_mode: u8,
        was_melee: bool,
        was_ragdoll: bool,
        was_dead: bool,
        ai_blocked: Option<bool>,
        health: ReadyGate,
        move_task: TaskThrottle,
        last_known_game_hp: i32,
        hits: HitAccumulator,
        /// Last fight, hit or change of owner.
        last_active_ms: u64,
    }

    unsafe fn call_ped_bool_handle(api: &Api, ped: [u64; 2], native_hash: u64) -> bool {
        if !(api.native_exists)(native_hash) {
            return false;
        }
        (api.native_init)(native_hash);
        (api.native_push64)(ped[0]);
        (api.native_push64)(ped[1]);
        if native_hash == natives::IS_PED_DEAD_OR_DYING {
            (api.native_push64)(1);
        }
        let p = (api.native_call)() as *const i32;
        !p.is_null() && *p != 0
    }

    unsafe fn ped_model_64_handle(api: &Api, ped: [u64; 2]) -> u64 {
        if !(api.native_exists)(natives::GET_ENTITY_MODEL) {
            return 0;
        }
        (api.native_init)(natives::GET_ENTITY_MODEL);
        (api.native_push64)(ped[0]);
        (api.native_push64)(ped[1]);
        let mp = (api.native_call)() as *const u64;
        if mp.is_null() {
            0
        } else {
            resolve_model_64(*mp)
        }
    }

    /// Degrees, 0..360.
    unsafe fn entity_heading_handle(api: &Api, ent: [u64; 2]) -> f32 {
        if !(api.native_exists)(natives::GET_ENTITY_HEADING) {
            return 0.0;
        }
        (api.native_init)(natives::GET_ENTITY_HEADING);
        (api.native_push64)(ent[0]);
        (api.native_push64)(ent[1]);
        let hp = (api.native_call)() as *const f32;
        if hp.is_null() { 0.0 } else { heading_from_game(*hp) }
    }

    unsafe fn entity_health_handle(api: &Api, ent: [u64; 2]) -> i32 {
        if !(api.native_exists)(natives::GET_ENTITY_HEALTH) {
            return 200;
        }
        (api.native_init)(natives::GET_ENTITY_HEALTH);
        (api.native_push64)(ent[0]);
        (api.native_push64)(ent[1]);
        let hp = (api.native_call)() as *const i32;
        if !hp.is_null() {
            (*hp).max(0)
        } else {
            200
        }
    }

    /// The only health write: (entity, health, no killer, true, true), the shape 1383 of 1528 script
    /// calls end with. [0x05DFEEA1.cs:1307 | build 1794606036 | not verified live]
    unsafe fn set_entity_health_handle(api: &Api, ent: [u64; 2], hp: i32) {
        if (api.native_exists)(natives::SET_ENTITY_HEALTH) {
            (api.native_init)(natives::SET_ENTITY_HEALTH);
            push_all(api, &[ent[0], ent[1], u64::from(hp.max(0) as u32), 0, 0, 1, 1]);
            (api.native_call)();
        }
    }

    unsafe fn entity_damaged_by(api: &Api, victim: [u64; 2], attacker: [u64; 2]) -> bool {
        if (victim[0] == 0 && victim[1] == 0)
            || (attacker[0] == 0 && attacker[1] == 0)
            || !(api.native_exists)(natives::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY)
        {
            return false;
        }
        (api.native_init)(natives::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY);
        (api.native_push64)(victim[0]);
        (api.native_push64)(victim[1]);
        (api.native_push64)(attacker[0]);
        (api.native_push64)(attacker[1]);
        (api.native_push64)(1);
        (api.native_push64)(1);
        let dp = (api.native_call)() as *const i32;
        !dp.is_null() && *dp != 0
    }

    unsafe fn ped_held_weapon_handle(api: &Api, ped: [u64; 2]) -> u32 {
        if !(api.native_exists)(natives::GET_PED_CURRENT_HELD_WEAPON) {
            return 0;
        }
        (api.native_init)(natives::GET_PED_CURRENT_HELD_WEAPON);
        (api.native_push64)(ped[0]);
        (api.native_push64)(ped[1]);
        let wp = (api.native_call)() as *const u32;
        if !wp.is_null() { *wp } else { 0 }
    }

    unsafe fn mark_mission_and_damageable(api: &Api, ped: [u64; 2]) {
        if (api.native_exists)(natives::SET_ENTITY_AS_MISSION_ENTITY) {
            (api.native_init)(natives::SET_ENTITY_AS_MISSION_ENTITY);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(1);
            (api.native_push64)(1);
            (api.native_call)();
        }
        if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
            (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(0);
            (api.native_call)();
        }
        if (api.native_exists)(natives::SET_ENTITY_CAN_BE_DAMAGED) {
            (api.native_init)(natives::SET_ENTITY_CAN_BE_DAMAGED);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(1);
            (api.native_call)();
        }
    }

    /// Only for a ped whose health component exists.
    unsafe fn set_ped_max_health(api: &Api, ped: [u64; 2], max_hp: i32) {
        if max_hp >= 100 && (api.native_exists)(natives::SET_PED_MAX_HEALTH) {
            (api.native_init)(natives::SET_PED_MAX_HEALTH);
            (api.native_push64)(ped[0]);
            (api.native_push64)(ped[1]);
            (api.native_push64)(max_hp as u64);
            (api.native_call)();
        }
    }

    unsafe fn drop_net_npc(api: &Api, recycled_npcs: &mut Vec<(u64, [u64; 2])>, npc: &TrackedNetNpc) {
        if npc.adopted_from_pool {
            // An ambient ped goes back to the game able to react again.
            if npc.ai_blocked == Some(true) && ped_exists(api, npc.ped) {
                set_replica_lockdown(api, npc.ped, false);
            }
            release_adopted(api, npc.ped);
        } else {
            release_entity(api, recycled_npcs, npc.model_hash, npc.ped, natives::DELETE_PED);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn sync_network_entities(
        api: &Api,
        net_npcs: &mut HashMap<u64, TrackedNetNpc>,
        recycled_npcs: &mut Vec<(u64, [u64; 2])>,
        desk: &mut SpawnDesk,
        pending_local: &mut HashMap<u64, PendingLocalNpc>,
        next_local_tag: &mut u64,
        last_pool_scan_ms: &mut u64,
        avatars: &HashMap<Uuid, SpawnedPeerAvatar>,
        recycled_peer_peds: &[(u64, [u64; 2])],
        local_ped: [u64; 2],
        local_st: &LiveState,
        peers: &[RemotePeerTarget],
    ) {
        let now = now_ms();
        let my_id = crate::current_my_id();

        // 1. Drain server despawns & entity ownership binds
        let despawns: Vec<u64> = INBOUND_ENTITY_DESPAWNS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for nid in despawns {
            if let Some(old) = net_npcs.remove(&nid) {
                drop_net_npc(api, recycled_npcs, &old);
            }
        }

        let binds: Vec<(u64, u64, Option<Uuid>)> = INBOUND_ENTITY_BINDS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for (ltag, nid, _owner) in binds {
            if let Some(pend) = pending_local.remove(&ltag) {
                if ped_exists(api, pend.ped) {
                    if let Some(existing) = net_npcs.get(&nid) {
                        if existing.ped != pend.ped {
                            drop_net_npc(api, recycled_npcs, existing);
                        }
                    }
                    let hp_now = entity_health_handle(api, pend.ped);
                    let c_now = entity_coords(api, pend.ped).unwrap_or(local_st.pos);
                    net_npcs.insert(
                        nid,
                        TrackedNetNpc {
                            ped: pend.ped,
                            model_hash: pend.model_hash,
                            adopted_from_pool: true,
                            weapon: WeaponSync::holding(ped_held_weapon_handle(api, pend.ped)),
                            prev_pos: c_now,
                            prev_vel_ms: now,
                            last_net_send_ms: 0,
                            last_spawn_try_ms: now,
                            last_task_ms: 0,
                            last_bullet_ms: 0,
                            last_move_mode: 0,
                            was_melee: false,
                            was_ragdoll: false,
                            was_dead: hp_now <= 0,
                            ai_blocked: None,
                            health: if hp_now > 0 { ReadyGate::ready(pend.ped) } else { ReadyGate::default() },
                            move_task: Default::default(),
                            last_known_game_hp: hp_now,
                            hits: Default::default(),
                            last_active_ms: now,
                        },
                    );
                }
            }
        }
        pending_local.retain(|_, p| {
            let keep = now.saturating_sub(p.claimed_ms) < 4000 && ped_exists(api, p.ped);
            if !keep {
                release_adopted(api, p.ped);
            }
            keep
        });

        // 2. Apply authoritative shared damage broadcasts (Step 4: hits from friends apply to owner & all peers!)
        let damages: Vec<(u64, f32, f32, Option<Uuid>, u32)> = INBOUND_ENTITY_DAMAGES
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for (nid, new_hp, _dmg, attacker, _wh) in damages {
            if let Some(npc) = net_npcs.get_mut(&nid) {
                npc.last_active_ms = now;
                if npc.health.is_ready(npc.ped)
                    && ped_exists(api, npc.ped)
                    && (attacker != Some(my_id) || new_hp <= 0.0)
                {
                    let target_hp = if new_hp <= 0.0 { 0 } else { (new_hp.round() as i32).max(1) };
                    set_entity_health_handle(api, npc.ped, target_hp);
                    npc.last_known_game_hp = target_hp;
                    if target_hp == 0 {
                        npc.was_dead = true;
                    }
                }
            }
        }

        if !local_st.active || my_id.is_nil() {
            return;
        }

        let (srv_entities, protected_nids): (HashMap<u64, EntityState>, HashSet<u64>) =
            crate::server_entities()
                .lock()
                .map(|s| {
                    let kept = net_npcs.keys().copied().filter(|n| s.is_protected(*n, now)).collect();
                    (s.snapshot_map(), kept)
                })
                .unwrap_or_default();

        // Remove any local tracked NPC whose net_id expired on server
        let stale_nids: Vec<u64> = net_npcs
            .keys()
            .filter(|nid| !srv_entities.contains_key(nid) && !protected_nids.contains(nid))
            .copied()
            .collect();
        for nid in stale_nids {
            if let Some(old) = net_npcs.remove(&nid) {
                drop_net_npc(api, recycled_npcs, &old);
            }
        }

        // Snapshot current RAGE ped pool for ambient NPC discovery & smart local adoption
        let mut pool_buf = [[0u64; 2]; 160];
        let mut pool_count = 0usize;
        let scan_due = now.saturating_sub(*last_pool_scan_ms) >= 220;
        // Same conditions under which step 4 will try to adopt a pool ped.
        let adoption_due = srv_entities.values().any(|e| {
            e.kind == EntityKind::Npc
                && e.owner != Some(my_id)
                && local_st.pos.dist2(e.pos) <= 235.0 * 235.0
                && net_npcs.get(&e.net_id).map_or(true, |n| {
                    now.saturating_sub(n.last_spawn_try_ms) >= 1500 && !ped_exists(api, n.ped)
                })
        });
        if let Some(wga) = api.world_get_all.filter(|_| scan_due || adoption_due) {
            let n = timed_call("vh_world_get_all", || wga(0, pool_buf.as_mut_ptr(), pool_buf.len() as i32));
            if n > 0 {
                pool_count = (n as usize).min(pool_buf.len());
            }
        }

        let spawned: Vec<[u64; 2]> = pool_buf[..pool_count].iter().copied().filter(|p| desk.holds(*p)).collect();
        let is_reserved_ped = |cand: [u64; 2],
                               net_map: &HashMap<u64, TrackedNetNpc>,
                               rec_npcs: &[(u64, [u64; 2])],
                               pend_map: &HashMap<u64, PendingLocalNpc>|
         -> bool {
            if (cand[0] == 0 && cand[1] == 0) || cand == local_ped {
                return true;
            }
            if avatars.values().any(|a| a.ped == cand) {
                return true;
            }
            if recycled_peer_peds.iter().any(|(_, p)| *p == cand) || spawned.contains(&cand) {
                return true;
            }
            if rec_npcs.iter().any(|(_, p)| *p == cand) {
                return true;
            }
            if net_map.values().any(|n| n.ped == cand) {
                return true;
            }
            if pend_map.values().any(|p| p.ped == cand) {
                return true;
            }
            false
        };

        // 3. Share only the NPCs we are in a fight with. Every game fills its own streets: sharing
        // bystanders too would put a copy of ours next to each of theirs.
        let has_nearby_friend = peers.iter().any(|p| {
            (p.pos.x.abs() > 1.0 || p.pos.y.abs() > 1.0) && p.pos.dist2(local_st.pos) <= 160.0 * 160.0
        });
        let my_owned_count = srv_entities
            .values()
            .filter(|e| e.owner == Some(my_id))
            .count()
            + pending_local.len();

        if pool_count > 0 && scan_due {
            *last_pool_scan_ms = now;
            let mut room = if has_nearby_friend { MAX_OWNED_NPCS.saturating_sub(my_owned_count) } else { 0 };
            for &cand in &pool_buf[..pool_count] {
                if room == 0 {
                    break;
                }
                if is_reserved_ped(cand, net_npcs, recycled_npcs, pending_local) || !ped_exists(api, cand) {
                    continue;
                }
                let Some(cpos) = entity_coords(api, cand) else { continue };
                if cpos.x.abs() < 1.0 && cpos.y.abs() < 1.0 {
                    continue;
                }
                let dist = local_st.pos.dist2(cpos).sqrt();
                if dist > 55.0 {
                    continue;
                }
                // Skip if server already tracks an NPC right here
                if srv_entities.values().any(|e| e.pos.dist2(cpos) <= 9.0) {
                    continue;
                }

                let hit_by_me = entity_damaged_by(api, cand, local_ped);
                let hit_me = entity_damaged_by(api, local_ped, cand);
                let npc_fighting = call_ped_bool_handle(api, cand, natives::IS_PED_IN_MELEE_COMBAT)
                    || call_ped_bool_handle(api, cand, natives::IS_PED_RUNNING_MELEE_TASK)
                    || call_ped_bool_handle(api, cand, natives::IS_PED_SHOOTING);
                // `hit_me` stays set long after the fight, so it needs a fight to go with it.
                if hit_by_me || (hit_me && npc_fighting) {
                    room -= 1;
                    if hit_by_me && (api.native_exists)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY) {
                        (api.native_init)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY);
                        (api.native_push64)(cand[0]);
                        (api.native_push64)(cand[1]);
                        (api.native_call)();
                    }
                    let mhash = ped_model_64_handle(api, cand);
                    let max_h = get_max_health(api, cand).max(100);
                    let cur_h = entity_health_handle(api, cand);
                    let dead = cur_h <= 0
                        || call_ped_bool_handle(api, cand, natives::IS_PED_DEAD_OR_DYING)
                        || call_ped_bool_handle(api, cand, natives::IS_ENTITY_DEAD);
                    let wh = ped_held_weapon_handle(api, cand);
                    mark_mission_and_damageable(api, cand);
                    if cur_h > 0 {
                        set_ped_max_health(api, cand, max_h);
                    }
                    *next_local_tag = next_local_tag.wrapping_add(1).max(1);
                    let ltag = *next_local_tag;
                    pending_local.insert(
                        ltag,
                        PendingLocalNpc {
                            ped: cand,
                            model_hash: mhash,
                            claimed_ms: now,
                        },
                    );
                    crate::queue_outbound_entity_msg(OutboundEntityMsg::Spawn {
                        local_tag: ltag,
                        kind: EntityKind::Npc,
                        model_hash: mhash,
                        pos: cpos,
                        heading: entity_heading_handle(api, cand),
                        health: if dead { 0.0 } else { cur_h as f32 },
                        max_health: max_h as f32,
                        weapon_hash: wh,
                    });
                }
            }
        }

        // 4. Synchronize Every Networked NPC (Adopt/Spawn, Owner Telemetry, Non-Owner Puppet & Shared Hits!)
        for ent in srv_entities.values() {
            if ent.kind != EntityKind::Npc {
                continue;
            }
            let dist = local_st.pos.dist2(ent.pos).sqrt();
            let i_am_owner = ent.owner == Some(my_id);

            if dist > 235.0 && !i_am_owner {
                if let Some(old) = net_npcs.remove(&ent.net_id) {
                    drop_net_npc(api, recycled_npcs, &old);
                }
                continue;
            }

            // Adopt matching nearby local pool ped or reuse/spawn exact NPC on non-owner clients!
            let need_ped = net_npcs
                .get(&ent.net_id)
                .map_or(true, |n| !ped_exists(api, n.ped));
            if need_ped {
                if i_am_owner {
                    if net_npcs.remove(&ent.net_id).is_some() {
                        crate::queue_outbound_entity_msg(OutboundEntityMsg::Despawn {
                            net_id: ent.net_id,
                        });
                    }
                    continue;
                }
                let can_try = net_npcs
                    .get(&ent.net_id)
                    .map_or(true, |n| now.saturating_sub(n.last_spawn_try_ms) >= 1500);
                let key = SpawnKey::Npc(ent.net_id);
                let delivered = desk.take(key);
                if delivered.is_none() && (!can_try || desk.busy(key, now)) {
                    continue;
                }

                // Step 3a: Try adopting an already-present local ambient ped at the exact spot & model
                let mut adopted_ped = delivered.map_or([0, 0], |s| s.ent);
                let mut from_pool = false;
                for &cand in &pool_buf[..pool_count] {
                    if adopted_ped != [0, 0] {
                        break;
                    }
                    if is_reserved_ped(cand, net_npcs, recycled_npcs, pending_local) || !ped_exists(api, cand) {
                        continue;
                    }
                    if let Some(cpos) = entity_coords(api, cand) {
                        // A corpse adopted for a living entity would never pass the health gate.
                        if cpos.dist2(ent.pos) <= 10.24 && (ent.health <= 0.0 || health_probe(api, cand) > 0) {
                            let cm = ped_model_64_handle(api, cand);
                            if ent.model_hash == 0 || cm == 0 || (cm as u32) == (ent.model_hash as u32) {
                                adopted_ped = cand;
                                from_pool = true;
                                break;
                            }
                        }
                    }
                }

                // Step 3b: Reuse a parked ped of the same model, else spawnPed. Never another model.
                let primary = resolve_model_64(ent.model_hash);
                let fallback: u64 = if ent.weapon_hash != 0 && ent.weapon_hash != 0xA271_9263 {
                    0x3544_D53F_5E91_B166 // Armed Deputy fallback
                } else {
                    0x6BAF_D283_7072_9341 // Civilian fallback
                };
                let mut real_model = if primary != 0 { primary } else { fallback };
                if let Some(s) = delivered.filter(|s| s.ent != [0, 0]) {
                    real_model = s.model;
                }
                let mut reused = false;
                if adopted_ped == [0, 0] {
                    recycled_npcs.retain(|(_, p)| ped_exists(api, *p));
                    if let Some(rp) = take_pooled(api, recycled_npcs, real_model) {
                        adopted_ped = rp;
                        reused = true;
                    }
                }

                if adopted_ped == [0, 0] && delivered.is_none() && !pool_full(recycled_npcs, NPC_POOL_CAP, "npc") {
                    queue_spawn(desk, now, SpawnJob {
                        key,
                        model: real_model,
                        fallback: if real_model == fallback { 0 } else { fallback },
                        pos: ent.pos,
                        heading_deg: ent.heading,
                    });
                    continue;
                }
                if delivered.is_some_and(|s| s.ent != [0, 0]) {
                    // The owner's ped moved on while the model was loading.
                    teleport_ped(api, adopted_ped, ent.pos.x, ent.pos.y, ent.pos.z);
                    place_on_ground(api, adopted_ped);
                }
                if reused {
                    if (api.native_exists)(natives::RESURRECT_PED) {
                        (api.native_init)(natives::RESURRECT_PED);
                        (api.native_push64)(adopted_ped[0]);
                        (api.native_push64)(adopted_ped[1]);
                        (api.native_call)();
                    }
                    teleport_ped(api, adopted_ped, ent.pos.x, ent.pos.y, ent.pos.z);
                    place_on_ground(api, adopted_ped);
                }

                let init_h = if ent.health <= 0.0 {
                    0
                } else {
                    (ent.health.round() as i32).max(1)
                };
                if adopted_ped != [0, 0] {
                    // Health and max health are written by the gate below, frames from now.
                    mark_mission_and_damageable(api, adopted_ped);
                    if (api.native_exists)(natives::SET_PED_KEEP_TASK) {
                        (api.native_init)(natives::SET_PED_KEEP_TASK);
                        (api.native_push64)(adopted_ped[0]);
                        (api.native_push64)(adopted_ped[1]);
                        (api.native_push64)(1);
                        (api.native_call)();
                    }
                }

                net_npcs.insert(
                    ent.net_id,
                    TrackedNetNpc {
                        ped: adopted_ped,
                        model_hash: if from_pool { ent.model_hash } else { real_model },
                        adopted_from_pool: from_pool,
                        weapon: Default::default(),
                        prev_pos: ent.pos,
                        prev_vel_ms: now,
                        last_net_send_ms: 0,
                        last_spawn_try_ms: now,
                        last_task_ms: 0,
                        last_bullet_ms: 0,
                        last_move_mode: 0,
                        was_melee: false,
                        was_ragdoll: false,
                        was_dead: init_h == 0,
                        ai_blocked: None,
                        health: Default::default(),
                        move_task: Default::default(),
                        last_known_game_hp: init_h,
                        hits: Default::default(),
                        last_active_ms: now,
                    },
                );
            }

            let Some(entry) = net_npcs.get_mut(&ent.net_id) else { continue };
            if !ped_exists(api, entry.ped) {
                continue;
            }

            let mut hp_ready = entry.health.is_ready(entry.ped);
            if !hp_ready && entry.health.observe(entry.ped, health_probe(api, entry.ped)) {
                hp_ready = true;
                if !i_am_owner {
                    let hp = if ent.health <= 0.0 { 0 } else { (ent.health.round() as i32).max(1) };
                    set_ped_max_health(api, entry.ped, ent.max_health.max(100.0).round() as i32);
                    set_entity_health_handle(api, entry.ped, hp);
                    entry.last_known_game_hp = hp;
                    entry.was_dead = hp == 0;
                }
            }

            if i_am_owner {
                // The ped's own health, which we now broadcast, already carries unreported hits.
                entry.hits.clear();
                // Owner keeps natural RAGE AI active and broadcasts authoritative 22Hz EntityUpdate!
                if entry.ai_blocked != Some(false) {
                    if entry.ai_blocked == Some(true) {
                        set_replica_lockdown(api, entry.ped, false);
                    }
                    entry.ai_blocked = Some(false);
                    if (api.native_exists)(natives::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS) {
                        (api.native_init)(natives::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS);
                        (api.native_push64)(entry.ped[0]);
                        (api.native_push64)(entry.ped[1]);
                        (api.native_push64)(0);
                        (api.native_call)();
                    }
                }
                if now.saturating_sub(entry.last_net_send_ms) >= 45 {
                    entry.last_net_send_ms = now;
                    if let Some(cpos) = entity_coords(api, entry.ped) {
                        let mut vel = Vec3::default();
                        if entry.prev_vel_ms > 0 && now > entry.prev_vel_ms {
                            let dt_s = ((now - entry.prev_vel_ms) as f32 / 1000.0).max(0.01);
                            let d = cpos.dist2(entry.prev_pos).sqrt();
                            if dt_s <= 0.6 && d <= 20.0 {
                                vel = Vec3 {
                                    x: ((cpos.x - entry.prev_pos.x) / dt_s).clamp(-60.0, 60.0),
                                    y: ((cpos.y - entry.prev_pos.y) / dt_s).clamp(-60.0, 60.0),
                                    z: ((cpos.z - entry.prev_pos.z) / dt_s).clamp(-45.0, 45.0),
                                };
                            }
                        }
                        entry.prev_pos = cpos;
                        entry.prev_vel_ms = now;

                        let cur_hp = entity_health_handle(api, entry.ped);
                        let dead = cur_hp <= 0
                            || call_ped_bool_handle(api, entry.ped, natives::IS_PED_DEAD_OR_DYING)
                            || call_ped_bool_handle(api, entry.ped, natives::IS_ENTITY_DEAD);
                        let mut flags: u16 = 0;
                        if dead {
                            flags |= 256;
                        } else {
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_WALKING) {
                                flags |= 1;
                            }
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_RUNNING) {
                                flags |= 2;
                            }
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_SPRINTING) {
                                flags |= 4;
                            }
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_SHOOTING) {
                                flags |= 16;
                            }
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_IN_MELEE_COMBAT)
                                || call_ped_bool_handle(api, entry.ped, natives::IS_PED_RUNNING_MELEE_TASK)
                            {
                                flags |= 64;
                            }
                            if call_ped_bool_handle(api, entry.ped, natives::IS_PED_RAGDOLL)
                                || call_ped_bool_handle(api, entry.ped, natives::WAS_PED_KNOCKED_OUT)
                            {
                                flags |= 128;
                            }
                        }

                        if (flags & (16 | 64 | 128)) != 0 || cur_hp != entry.last_known_game_hp {
                            entry.last_active_ms = now;
                        }
                        entry.last_known_game_hp = cur_hp;
                        if npc_lease_over(now, entry.last_active_ms) {
                            // Over: everyone drops their copy, ours walks on as an ordinary ped.
                            if (api.native_exists)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY) {
                                (api.native_init)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY);
                                push_all(api, &[entry.ped[0], entry.ped[1]]);
                                (api.native_call)();
                            }
                            crate::queue_outbound_entity_msg(OutboundEntityMsg::Despawn { net_id: ent.net_id });
                            if let Some(old) = net_npcs.remove(&ent.net_id) {
                                drop_net_npc(api, recycled_npcs, &old);
                            }
                            continue;
                        }

                        let mut target_peer = None;
                        if (flags & (16 | 64)) != 0 {
                            let mut best: Option<(Uuid, f32)> = Some((my_id, cpos.dist2(local_st.pos)));
                            for p in peers {
                                let d2 = cpos.dist2(p.pos);
                                if best.map_or(true, |(_, bd2)| d2 < bd2) {
                                    best = Some((p.id, d2));
                                }
                            }
                            if let Some((tid, d2)) = best {
                                if d2 <= 900.0 {
                                    target_peer = Some(tid);
                                }
                            }
                        }

                        crate::queue_outbound_entity_msg(OutboundEntityMsg::Update {
                            net_id: ent.net_id,
                            pos: cpos,
                            vel,
                            heading: entity_heading_handle(api, entry.ped),
                            health: if dead { 0.0 } else { cur_hp as f32 },
                            weapon_hash: ped_held_weapon_handle(api, entry.ped),
                            action_flags: flags,
                            target_peer,
                        });
                    }
                }
            } else {
                entry.last_active_ms = now;
                // Non-Owner Adopter: Lock random AI, detect OUR hits -> EntityDamage, and replicate owner state!
                if entry.ai_blocked != Some(true) {
                    entry.ai_blocked = Some(true);
                    set_replica_lockdown(api, entry.ped, true);
                    if (api.native_exists)(natives::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS) {
                        (api.native_init)(natives::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS);
                        (api.native_push64)(entry.ped[0]);
                        (api.native_push64)(entry.ped[1]);
                        (api.native_push64)(1);
                        (api.native_call)();
                    }
                }

                let cur_hp = entity_health_handle(api, entry.ped);
                let dead_locally = cur_hp <= 0
                    || call_ped_bool_handle(api, entry.ped, natives::IS_PED_DEAD_OR_DYING)
                    || call_ped_bool_handle(api, entry.ped, natives::IS_ENTITY_DEAD);
                let auth_dead = ent.health <= 0.0 || (ent.action_flags & 256) != 0;

                // Step 4: Detect local player punch / gunshot on adopted NPC and send EntityDamage!
                if !hp_ready {
                    // No health reads or writes until the spawn has settled.
                } else if auth_dead {
                    entry.hits.clear();
                    if !entry.was_dead || !dead_locally {
                        entry.was_dead = true;
                        set_entity_health_handle(api, entry.ped, 0);
                        entry.last_known_game_hp = 0;
                    }
                } else {
                    let hit = entity_damaged_by(api, entry.ped, local_ped);
                    if hit {
                        if (api.native_exists)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY) {
                            (api.native_init)(natives::CLEAR_ENTITY_LAST_DAMAGE_ENTITY);
                            (api.native_push64)(entry.ped[0]);
                            (api.native_push64)(entry.ped[1]);
                            (api.native_call)();
                        }
                        let lost = entry.last_known_game_hp - cur_hp;
                        entry.hits.add(lost, dead_locally.then_some(ent.health), local_st.weapon_hash);
                    }
                    // Health to show: what the server last said, less the hits it has not been told about.
                    let target_hp = entry.hits.predicted_hp(ent.health);
                    if let Some((damage, weapon_hash)) = entry.hits.flush(now) {
                        crate::queue_outbound_entity_msg(OutboundEntityMsg::Damage {
                            net_id: ent.net_id,
                            damage,
                            weapon_hash,
                        });
                    }
                    entry.was_dead = false;
                    if dead_locally && target_hp > 0 && (api.native_exists)(natives::RESURRECT_PED) {
                        (api.native_init)(natives::RESURRECT_PED);
                        (api.native_push64)(entry.ped[0]);
                        (api.native_push64)(entry.ped[1]);
                        (api.native_call)();
                        mark_mission_and_damageable(api, entry.ped);
                        set_ped_max_health(api, entry.ped, ent.max_health.max(100.0) as i32);
                    }
                    if (hit && cur_hp != target_hp) || (cur_hp - target_hp).abs() >= 3 {
                        set_entity_health_handle(api, entry.ped, target_hp);
                    }
                    entry.last_known_game_hp = target_hp;
                }

                if !auth_dead {
                    // Equip weapon
                    sync_replica_weapon(api, entry.ped, &mut entry.weapon, ent.weapon_hash);

                    let np_pos = entity_coords(api, entry.ped).unwrap_or(ent.pos);
                    let dx = ent.pos.x - np_pos.x;
                    let dy = ent.pos.y - np_pos.y;
                    let dz = (ent.pos.z - np_pos.z).abs();
                    let d_xy = (dx * dx + dy * dy).sqrt();

                    if d_xy > 3.0 || dz > 2.8 {
                        teleport_ped(api, entry.ped, ent.pos.x, ent.pos.y, ent.pos.z);
                        place_on_ground(api, entry.ped);
                    } else if d_xy > PUSH_M {
                        let vx = ent.vel.x * 0.85 + dx * 4.2;
                        let vy = ent.vel.y * 0.85 + dy * 4.2;
                        let z_err = ent.pos.z - np_pos.z;
                        let vz = if z_err > 0.4 { (z_err * 3.5).min(5.0) } else { -0.35 };
                        set_entity_velocity(api, entry.ped, vx, vy, vz);
                    }

                    let is_rag = (ent.action_flags & 128) != 0;
                    let is_melee = (ent.action_flags & 64) != 0;
                    let is_shoot = (ent.action_flags & 16) != 0;

                    if is_rag {
                        if !entry.was_ragdoll {
                            entry.was_ragdoll = true;
                            entry.move_task.reset();
                            apply_knockout_pose(api, entry.ped);
                        }
                    } else {
                        if entry.was_ragdoll {
                            entry.was_ragdoll = false;
                            if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                (api.native_push64)(entry.ped[0]);
                                (api.native_push64)(entry.ped[1]);
                                (api.native_push64)(0);
                                (api.native_push64)(0);
                                (api.native_call)();
                            }
                        }

                        if !is_melee && entry.was_melee {
                            entry.was_melee = false;
                            entry.move_task.reset();
                            if (api.native_exists)(natives::CLEAR_PED_TASKS_IMMEDIATELY) {
                                (api.native_init)(natives::CLEAR_PED_TASKS_IMMEDIATELY);
                                (api.native_push64)(entry.ped[0]);
                                (api.native_push64)(entry.ped[1]);
                                (api.native_push64)(0);
                                (api.native_push64)(0);
                                (api.native_call)();
                            }
                        }

                        let target_ped = match ent.target_peer {
                            Some(tid) if tid == my_id => Some(local_ped),
                            Some(tid) => avatars.get(&tid).map(|a| a.ped),
                            None => None,
                        };

                        if is_melee
                            && target_ped.map_or(false, |tp| ped_exists(api, tp))
                            && (api.native_exists)(natives::TASK_COMBAT_PED)
                        {
                            if !entry.was_melee || now.saturating_sub(entry.last_task_ms) >= 950 {
                                entry.was_melee = true;
                                entry.move_task.reset();
                                entry.last_task_ms = now;
                                let tp = target_ped.unwrap();
                                task_combat(api, entry.ped, tp);
                            }
                        } else if is_shoot
                            && now.saturating_sub(entry.last_bullet_ms) >= 160
                            && (api.native_exists)(natives::SHOOT_SINGLE_BULLET_BETWEEN_COORDS)
                        {
                            entry.last_bullet_ms = now;
                            let aim_p = target_ped
                                .and_then(|tp| entity_coords(api, tp))
                                .unwrap_or_else(|| {
                                    let r = ent.heading.to_radians();
                                    Vec3 {
                                        x: ent.pos.x - r.sin() * 20.0,
                                        y: ent.pos.y + r.cos() * 20.0,
                                        z: ent.pos.z + 0.4,
                                    }
                                });
                            let from_xy = (np_pos.x.to_bits() as u64) | ((np_pos.y.to_bits() as u64) << 32);
                            let from_z = (np_pos.z + 0.65).to_bits() as u64;
                            let to_xy = (aim_p.x.to_bits() as u64) | ((aim_p.y.to_bits() as u64) << 32);
                            let to_z = (aim_p.z + 0.35).to_bits() as u64;
                            let wh = if ent.weapon_hash == 0 { 0x5875_B5DC } else { ent.weapon_hash };
                            (api.native_init)(natives::SHOOT_SINGLE_BULLET_BETWEEN_COORDS);
                            (api.native_push64)(from_xy);
                            (api.native_push64)(from_z);
                            (api.native_push64)(to_xy);
                            (api.native_push64)(to_z);
                            (api.native_push64)(0);
                            (api.native_push64)(1);
                            (api.native_push64)(wh as u64);
                            (api.native_push64)(entry.ped[0]);
                            (api.native_push64)(entry.ped[1]);
                            (api.native_push64)(1);
                            (api.native_push64)((-1.0f32).to_bits() as u64);
                            (api.native_push64)(0);
                            (api.native_call)();
                        } else if (ent.action_flags & (1 | 2 | 4)) != 0 || d_xy > 0.45 {
                            entry.last_move_mode = 1;
                            let spd = if (ent.action_flags & 4) != 0 {
                                3.0f32
                            } else if (ent.action_flags & 2) != 0 || d_xy > 1.8 {
                                2.0f32
                            } else {
                                1.0f32
                            };
                            let mode = match ent.action_flags & (1 | 2 | 4) {
                                0 => 0,
                                f if f & 4 != 0 => 3,
                                f if f & 2 != 0 => 2,
                                _ => 1,
                            };
                            let (fx, fy) = travel_dir(ent.vel, ent.heading);
                            let lead = goto_lead_m(mode);
                            let dest = Vec3 { x: ent.pos.x + fx * lead, y: ent.pos.y + fy * lead, z: ent.pos.z };
                            let goal = TaskGoal { aiming: false, speed: spd, dest, aim: Vec3::default() };
                            if entry.move_task.should_issue_moved(now, 300, goto_reissue_m(mode), goal)
                                && (api.native_exists)(natives::TASK_GO_TO_COORD_ANY_MEANS)
                            {
                                task_go_to(api, entry.ped, dest, spd);
                            }
                        } else {
                            entry.move_task.reset();
                            if entry.last_move_mode != 0 {
                                entry.last_move_mode = 0;
                                if (api.native_exists)(natives::TASK_STAND_STILL) {
                                    (api.native_init)(natives::TASK_STAND_STILL);
                                    (api.native_push64)(entry.ped[0]);
                                    (api.native_push64)(entry.ped[1]);
                                    (api.native_push64)(350);
                                    (api.native_call)();
                                }
                            }
                            if now.saturating_sub(entry.last_task_ms) >= 320
                                && heading_gap_deg(entity_heading_handle(api, entry.ped), ent.heading).abs() > 8.0
                                && (api.native_exists)(natives::SET_ENTITY_HEADING)
                            {
                                entry.last_task_ms = now;
                                (api.native_init)(natives::SET_ENTITY_HEADING);
                                (api.native_push64)(entry.ped[0]);
                                (api.native_push64)(entry.ped[1]);
                                (api.native_push64)(f_bits(heading_to_game(ent.heading)));
                                (api.native_call)();
                            }
                        }
                    }
                }
            }

            // Draw compact shared NPC HP bar when NPC is damaged or in active combat within 40m!
            let max_h = ent.max_health.max(100.0);
            let show_bar = dist <= 40.0
                && ent.health > 0.0
                && (ent.health < max_h - 1.0 || (ent.action_flags & (16 | 64 | 128)) != 0);
            if show_bar {
                let draw_p = entity_coords(api, entry.ped).unwrap_or(ent.pos);
                let head = Vec3 {
                    x: draw_p.x,
                    y: draw_p.y,
                    z: draw_p.z + 1.08,
                };
                if let Some((sx, sy)) = project_world_to_screen(api, head) {
                    let pct = (ent.health / max_h).clamp(0.0, 1.0);
                    lua_draw_rect(sx - 0.036, sy, 0.072, 0.008, 0x0B0D14D8);
                    let w = 0.068 * pct;
                    if w > 0.001 {
                        lua_draw_rect(sx - 0.034, sy + 0.0018, w, 0.0044, 0xE74C3CFF);
                    }
                }
            }
        }
    }

    /// Runs on the script fiber after a disconnect or kick: nothing from the old session stays behind.
    #[allow(clippy::too_many_arguments)]
    unsafe fn release_session(
        api: &Api,
        avatars: &mut HashMap<Uuid, SpawnedPeerAvatar>,
        net_npcs: &mut HashMap<u64, TrackedNetNpc>,
        pending_local: &mut HashMap<u64, PendingLocalNpc>,
        recycled_peds: &mut Vec<(u64, [u64; 2])>,
        recycled_vehs: &mut VehPool,
        recycled_npcs: &mut Vec<(u64, [u64; 2])>,
    ) {
        for (_, av) in avatars.drain() {
            release_entity(api, recycled_peds, av.ped_real_model, av.ped, natives::DELETE_PED);
            release_vehicle(api, recycled_vehs, av.veh_model, av.veh);
        }
        for (_, npc) in net_npcs.drain() {
            drop_net_npc(api, recycled_npcs, &npc);
        }
        for (_, pend) in pending_local.drain() {
            release_adopted(api, pend.ped);
        }
        recycled_peds.retain(|(_, e)| !delete_spawned(api, *e, natives::DELETE_PED));
        recycled_npcs.retain(|(_, e)| !delete_spawned(api, *e, natives::DELETE_PED));
        recycled_vehs.parked.retain(|(_, e)| !delete_spawned(api, *e, natives::DELETE_VEHICLE));

        if DOWNED_ACTIVE.load(Ordering::Relaxed) {
            lua_set_downed(false);
        }
        if GOD_MODE_ACTIVE.load(Ordering::Relaxed) {
            lua_set_invincible(false);
        }
        if CHAR_SELECT_FREEZE.load(Ordering::Relaxed) {
            lua_set_char_freeze(false);
        }
        CUSTOM_SCENARIO_HASH.store(0, Ordering::Release);
        crate::set_pvp_enabled(false);
        lua_story_protect_saves(false);
        clear_script_blips();
        if let Ok(mut q) = DEFERRED.lock() {
            q.clear();
        }
    }

    /// Locomotion flags, seat and vehicle condition.
    const MID_TIER_MS: u64 = 50;
    /// Max health, weapon, model, scenario, wanted, fire, water, death checks, world environment.
    const SLOW_TIER_MS: u64 = 200;
    const ENV_CORRECT_MS: u64 = 1800;

    unsafe fn read_vec3(api: &Api, hash: u64, ent: [u64; 2], extra: u64) -> Option<Vec3> {
        if !(api.native_exists)(hash) {
            return None;
        }
        (api.native_init)(hash);
        (api.native_push64)(ent[0]);
        (api.native_push64)(ent[1]);
        (api.native_push64)(extra);
        let p = (api.native_call)() as *const f32;
        if p.is_null() {
            return None;
        }
        let (x, y, z) = (*p, *p.add(1), *p.add(2));
        (x.is_finite() && y.is_finite() && z.is_finite()).then_some(Vec3 { x, y, z })
    }

    unsafe fn read_i32(api: &Api, hash: u64, args: &[u64]) -> Option<i32> {
        if !(api.native_exists)(hash) {
            return None;
        }
        (api.native_init)(hash);
        for &a in args {
            (api.native_push64)(a);
        }
        let p = (api.native_call)() as *const i32;
        (!p.is_null()).then(|| *p)
    }

    unsafe fn read_f32(api: &Api, hash: u64, args: &[u64]) -> Option<f32> {
        read_i32(api, hash, args)
            .map(|v| f32::from_bits(v as u32))
            .filter(|v| v.is_finite())
    }

    unsafe fn ped_flag(api: &Api, ped: [u64; 2], hash: u64) -> bool {
        read_i32(api, hash, &[ped[0], ped[1]]).is_some_and(|v| v != 0)
    }

    #[derive(Default)]
    struct MidTier {
        reloading: bool,
        melee_combat: bool,
        falling: bool,
        walking: bool,
        running: bool,
        sprinting: bool,
        jumping: bool,
        climbing: bool,
        ducking: bool,
        ragdoll: bool,
    }

    #[derive(Default)]
    struct SlowTier {
        max_h: f32,
        weapon_hash: u32,
        model: u64,
        in_water: bool,
        underwater: bool,
        on_fire: bool,
        in_scenario: bool,
        scenario_type: u32,
        wanted_level: i32,
        being_arrested: bool,
        natives_dead: bool,
        env: (i32, i32, u32),
    }

    /// The vehicle the local player sits in.
    struct VehCache {
        handle: [u64; 2],
        raw_model: u32,
        model: u64,
        seat: i8,
        engine_hp: f32,
        collided: bool,
    }

    impl Default for VehCache {
        fn default() -> Self {
            Self { handle: [0, 0], raw_model: 0, model: 0, seat: -128, engine_hp: 1000.0, collided: false }
        }
    }

    struct LocalSampler {
        ped: [u64; 2],
        was_downed: bool,
        mid_due: Cadence,
        slow_due: Cadence,
        env_due: Cadence,
        mid: MidTier,
        slow: SlowTier,
        veh: VehCache,
        /// Position and rotation of the car the player stepped out of.
        parked: Option<(Vec3, Vec3)>,
        cause_of_death: u32,
        velocity: VelocityEstimator,
        started: Instant,
        last_driven_veh: [u64; 2],
        last_driven_vmodel: u64,
    }

    impl LocalSampler {
        fn new() -> Self {
            Self {
                ped: [0, 0],
                was_downed: false,
                mid_due: Cadence::default(),
                slow_due: Cadence::default(),
                env_due: Cadence::default(),
                mid: MidTier::default(),
                slow: SlowTier::default(),
                veh: VehCache::default(),
                parked: None,
                cause_of_death: 0,
                velocity: VelocityEstimator::default(),
                started: Instant::now(),
                last_driven_veh: [0, 0],
                last_driven_vmodel: 0,
            }
        }
    }

    struct LocalFrame {
        ped: Option<[u64; 2]>,
        pos: Vec3,
        car: Option<[u64; 2]>,
    }

    unsafe fn seat_of(api: &Api, veh: [u64; 2], ped: [u64; 2]) -> i8 {
        if !(api.native_exists)(natives::GET_PED_IN_VEHICLE_SEAT) {
            return -1;
        }
        for s_try in -1i32..=7i32 {
            (api.native_init)(natives::GET_PED_IN_VEHICLE_SEAT);
            (api.native_push64)(veh[0]);
            (api.native_push64)(veh[1]);
            (api.native_push64)((s_try as u32) as u64);
            let sp = (api.native_call)();
            if !sp.is_null() && *sp == ped[0] && *sp.add(1) == ped[1] {
                return s_try as i8;
            }
        }
        // Inside, but in no listed seat (still getting in): reads as driver, as before.
        -1
    }

    /// `true` when the ped is in the driver's seat, not merely inside a car.
    unsafe fn is_driver(api: &Api, veh: [u64; 2], ped: [u64; 2]) -> bool {
        if !(api.native_exists)(natives::GET_PED_IN_VEHICLE_SEAT) {
            return true;
        }
        (api.native_init)(natives::GET_PED_IN_VEHICLE_SEAT);
        (api.native_push64)(veh[0]);
        (api.native_push64)(veh[1]);
        (api.native_push64)((-1i32 as u32) as u64);
        let sp = (api.native_call)();
        !sp.is_null() && *sp == ped[0] && *sp.add(1) == ped[1]
    }

    /// Reads the local ped in three tiers (every frame, 50 ms, 200 ms) and publishes `LIVE_STATE`.
    unsafe fn sample_local_state(
        api: &Api,
        my_ped: Option<[u64; 2]>,
        is_downed: bool,
        shot_held: bool,
        now: u64,
        s: &mut LocalSampler,
        peer_avatars: &HashMap<Uuid, SpawnedPeerAvatar>,
    ) -> LocalFrame {
        let Some(ped) = my_ped else {
            return LocalFrame { ped: None, pos: Vec3::default(), car: None };
        };
        let (ped_lo, ped_hi) = (ped[0], ped[1]);
        let both = [ped_lo, ped_hi];

        let revived = RESAMPLE_SLOW.swap(false, Ordering::AcqRel);
        if ped != s.ped || is_downed != s.was_downed || revived {
            s.ped = ped;
            s.was_downed = is_downed;
            s.mid_due.force();
            s.slow_due.force();
        }
        let mid_due = s.mid_due.due(now, MID_TIER_MS);
        let slow_due = s.slow_due.due(now, SLOW_TIER_MS);

        if slow_due {
            s.slow.max_h = get_max_health(api, ped).max(100) as f32;
        }
        let max_h = s.slow.max_h;

        // ---- fast tier: every frame ----
        let pos = read_vec3(api, natives::GET_ENTITY_COORDS, ped, 0);
        let cur_pos = pos.unwrap_or_default();
        let cur_heading = read_f32(api, natives::GET_ENTITY_HEADING, &both).map_or(0.0, heading_from_game);
        let raw_h = read_i32(api, natives::GET_ENTITY_HEALTH, &both).map_or(max_h, |h| h.max(0) as f32);
        let mut health_pct = ((raw_h / max_h) * 100.0).clamp(0.0, 100.0);
        if is_downed {
            health_pct = 0.0;
        }

        if mid_due && (is_downed || GOD_MODE_ACTIVE.load(Ordering::Relaxed)) {
            if (api.native_exists)(natives::SET_ENTITY_INVINCIBLE) {
                (api.native_init)(natives::SET_ENTITY_INVINCIBLE);
                (api.native_push64)(ped_lo);
                (api.native_push64)(ped_hi);
                (api.native_push64)(1);
                (api.native_call)();
            }
            if is_downed {
                let still_down = ped_flag(api, ped, natives::IS_PED_RAGDOLL)
                    || ped_flag(api, ped, natives::WAS_PED_KNOCKED_OUT);
                if !still_down {
                    apply_knockout_pose(api, ped);
                }
            } else if health_pct < 95.0 {
                heal_ped(api, ped);
            }
        }

        let in_vehicle = read_i32(api, natives::IS_PED_IN_ANY_VEHICLE, &[ped_lo, ped_hi, 0, 0, 0])
            .is_some_and(|v| v != 0);
        let mut car = None;
        if in_vehicle && (api.native_exists)(natives::GET_VEHICLE_PED_IS_USING) {
            (api.native_init)(natives::GET_VEHICLE_PED_IS_USING);
            (api.native_push64)(ped_lo);
            (api.native_push64)(ped_hi);
            (api.native_push64)(0);
            let v = (api.native_call)();
            if !v.is_null() && (*v != 0 || *v.add(1) != 0) {
                car = Some([*v, *v.add(1)]);
            }
        }

        let mut veh_model_64 = 0u64;
        let mut vehicle_model = 0u32;
        let mut veh_pos = Vec3::default();
        let mut veh_rot = Vec3::default();
        let mut veh_seat: i8 = -128;
        let mut vehicle_engine_hp = 1000.0f32;
        let mut vehicle_collided = false;
        if let Some(veh) = car {
            let entered = s.veh.handle != veh;
            if entered {
                s.veh = VehCache { handle: veh, ..VehCache::default() };
                if (api.native_exists)(natives::GET_ENTITY_MODEL) {
                    (api.native_init)(natives::GET_ENTITY_MODEL);
                    (api.native_push64)(veh[0]);
                    (api.native_push64)(veh[1]);
                    let mp = (api.native_call)() as *const u64;
                    if !mp.is_null() {
                        s.veh.raw_model = *mp as u32;
                        s.veh.model = resolve_model_64(*mp);
                    }
                }
            }
            if entered || mid_due {
                s.veh.seat = seat_of(api, veh, ped);
                if let Some(hp) = read_f32(api, natives::GET_VEHICLE_ENGINE_HEALTH, &[veh[0], veh[1]]) {
                    s.veh.engine_hp = hp;
                }
                s.veh.collided = read_i32(api, natives::HAS_ENTITY_COLLIDED_WITH_ANYTHING, &[veh[0], veh[1]])
                    .is_some_and(|v| v != 0);
                // Only a car we drive, and not another player's replica, counts as ours.
                if s.veh.model != 0
                    && s.veh.seat == -1
                    && is_driver(api, veh, ped)
                    && !peer_avatars.values().any(|a| a.veh == veh)
                {
                    s.last_driven_veh = veh;
                    s.last_driven_vmodel = s.veh.model;
                }
            }
            s.parked = None;
            veh_model_64 = s.veh.model;
            vehicle_model = s.veh.raw_model;
            veh_seat = s.veh.seat;
            vehicle_engine_hp = s.veh.engine_hp;
            vehicle_collided = s.veh.collided;
            veh_pos = read_vec3(api, natives::GET_ENTITY_COORDS, veh, 0).unwrap_or_default();
            veh_rot = read_vec3(api, natives::GET_ENTITY_ROTATION, veh, 2).unwrap_or_default();
        } else {
            // A stale cache would survive a handle reused by another vehicle.
            s.veh = VehCache::default();
            // Keep broadcasting player's personal parked car when they step out nearby!
            if mid_due || s.parked.is_none() {
                s.parked = None;
                if s.last_driven_vmodel != 0 && ped_exists(api, s.last_driven_veh) {
                    if let Some(vp) = entity_coords(api, s.last_driven_veh) {
                        let rot = read_vec3(api, natives::GET_ENTITY_ROTATION, s.last_driven_veh, 2);
                        s.parked = Some((vp, rot.unwrap_or_default()));
                    }
                }
            }
            if let Some((vp, rot)) = s.parked {
                if cur_pos.dist2(vp).sqrt() <= 220.0 {
                    veh_model_64 = s.last_driven_vmodel;
                    veh_pos = vp;
                    veh_rot = rot;
                }
            }
        }

        let speed_ent = car.unwrap_or(ped);
        let speed_mps =
            read_f32(api, natives::GET_ENTITY_SPEED, &[speed_ent[0], speed_ent[1]]).map_or(0.0, |v| v.max(0.0));

        let mut aiming = read_i32(api, natives::IS_PLAYER_FREE_AIMING, &[0]).is_some_and(|v| v != 0);
        if !aiming {
            aiming = read_i32(api, natives::IS_AIM_CAM_ACTIVE, &[]).is_some_and(|v| v != 0);
        }
        let shooting = !is_downed && shot_held;

        let mut aim_target = Vec3::default();
        if (aiming || shooting)
            && (api.native_exists)(natives::GET_FINAL_RENDERED_CAM_COORD)
            && (api.native_exists)(natives::GET_FINAL_RENDERED_CAM_ROT)
        {
            let cp = call0(api, natives::GET_FINAL_RENDERED_CAM_COORD) as *const f32;
            (api.native_init)(natives::GET_FINAL_RENDERED_CAM_ROT);
            (api.native_push64)(2);
            let rp = (api.native_call)() as *const f32;
            if !cp.is_null() && !rp.is_null() {
                let (cx, cy, cz) = (*cp, *cp.add(1), *cp.add(2));
                let (rx, rz) = (*rp, *rp.add(2));
                if cx.is_finite() && cy.is_finite() && cz.is_finite() && rx.is_finite() && rz.is_finite() {
                    let (pitch, yaw) = if rx.abs() > 6.3 || rz.abs() > 6.3 {
                        (rx.to_radians(), rz.to_radians())
                    } else {
                        (rx, rz)
                    };
                    aim_target = Vec3 {
                        x: cx - yaw.sin() * pitch.cos() * 45.0,
                        y: cy + yaw.cos() * pitch.cos() * 45.0,
                        z: cz + pitch.sin() * 45.0,
                    };
                }
            }
        }

        // ---- mid tier ----
        if mid_due {
            let f = |hash: u64| ped_flag(api, ped, hash);
            let foot = !in_vehicle;
            s.mid = MidTier {
                reloading: !is_downed && f(natives::IS_PED_RELOADING),
                melee_combat: !is_downed
                    && (f(natives::IS_PED_IN_MELEE_COMBAT) || f(natives::IS_PED_RUNNING_MELEE_TASK)),
                falling: f(natives::IS_PED_FALLING),
                walking: foot && f(natives::IS_PED_WALKING),
                running: foot && f(natives::IS_PED_RUNNING),
                sprinting: foot && f(natives::IS_PED_SPRINTING),
                jumping: foot && f(natives::IS_PED_JUMPING),
                climbing: foot && (f(natives::IS_PED_CLIMBING) || f(natives::IS_PED_VAULTING)),
                ducking: foot && f(natives::IS_PED_DUCKING),
                ragdoll: f(natives::IS_PED_RAGDOLL),
            };
        }

        // ---- slow tier ----
        if slow_due {
            let slow = &mut s.slow;
            slow.weapon_hash =
                read_i32(api, natives::GET_PED_CURRENT_HELD_WEAPON, &both).map_or(0, |v| v as u32);
            slow.model = lua_get_player_model();
            slow.in_water = ped_flag(api, ped, natives::IS_ENTITY_IN_WATER)
                || ped_flag(api, ped, natives::IS_PED_SWIMMING);
            slow.underwater = ped_flag(api, ped, natives::IS_PED_SWIMMING_UNDER_WATER);
            slow.on_fire = ped_flag(api, ped, natives::IS_ENTITY_ON_FIRE);
            let with_zero = [ped_lo, ped_hi, 0];
            slow.in_scenario = !in_vehicle
                && (read_i32(api, natives::IS_PED_USING_ANY_SCENARIO, &with_zero).is_some_and(|v| v != 0)
                    || read_i32(api, natives::IS_PED_ACTIVE_IN_SCENARIO, &with_zero).is_some_and(|v| v != 0));
            slow.scenario_type = 0;
            if slow.in_scenario {
                if let Some(t) = read_i32(api, natives::GET_SCENARIO_POINT_TYPE_PED_IS_USING, &both) {
                    if t != 0 && t != -1 {
                        slow.scenario_type = t as u32;
                    }
                }
            }
            slow.wanted_level =
                read_i32(api, natives::GET_PLAYER_WANTED_LEVEL, &both).filter(|w| *w >= 0).unwrap_or(0);
            slow.being_arrested =
                read_i32(api, natives::IS_PLAYER_BEING_ARRESTED, &with_zero).is_some_and(|v| v != 0);
            slow.natives_dead = !is_downed
                && (read_i32(api, natives::IS_PED_DEAD_OR_DYING, &[ped_lo, ped_hi, 1]).is_some_and(|v| v != 0)
                    || ped_flag(api, ped, natives::IS_ENTITY_DEAD)
                    || ped_flag(api, ped, natives::IS_PED_FATALLY_INJURED));
            let (h, m, w, _) = lua_story_get_env();
            slow.env = (h, m, w);
        }

        // Zero health is caught on the frame it happens; the other death checks run in the slow tier.
        let dead = !is_downed && (raw_h <= 1.0 || s.slow.natives_dead);
        if !dead {
            s.cause_of_death = 0;
        } else if s.cause_of_death == 0 {
            s.cause_of_death =
                read_i32(api, natives::GET_PED_CAUSE_OF_DEATH, &both).map_or(0, |v| v as u32);
        }

        let (env_h, env_m, env_w) = s.slow.env;
        // Real-time world clock & weather synchronization for all players!
        if s.env_due.due(now, ENV_CORRECT_MS) {
            let srv_env = SERVER_WORLD_ENV.lock().ok().map(|e| *e).unwrap_or_default();
            if srv_env.valid && crate::current_role() != "admin" {
                let my_mins = env_h * 60 + env_m;
                let srv_mins = (srv_env.hour as i32) * 60 + (srv_env.minute as i32);
                let mut diff = (my_mins - srv_mins).abs();
                if diff > 720 {
                    diff = 1440 - diff;
                }
                if diff >= 2 || (srv_env.weather != 0 && srv_env.weather != env_w) {
                    lua_story_set_env(srv_env.hour as i32, srv_env.minute as i32, srv_env.weather);
                }
            }
        }

        if pos.is_some() {
            let track_pos = if in_vehicle && veh_model_64 != 0 { veh_pos } else { cur_pos };
            let cur_vel = s.velocity.update(s.started.elapsed().as_micros() as u64, track_pos);
            let (mid, slow) = (&s.mid, &s.slow);
            let foot = !in_vehicle;
            let in_scenario = foot && slow.in_scenario;
            let mut scenario_hash = CUSTOM_SCENARIO_HASH.load(Ordering::Relaxed);
            if in_scenario && slow.scenario_type != 0 {
                scenario_hash = slow.scenario_type;
            }
            let move_mode: u8 = if slow.in_water || slow.underwater {
                4
            } else if foot && (mid.sprinting || speed_mps > 5.0) {
                3
            } else if foot && (mid.running || speed_mps > 2.1) {
                2
            } else if foot && (mid.walking || speed_mps > 0.35) {
                1
            } else {
                0
            };

            let mut action_flags: u16 = 0;
            if foot && mid.jumping { action_flags |= 1; }
            if foot && mid.climbing { action_flags |= 2; }
            if foot && mid.ducking { action_flags |= 4; }
            if aiming { action_flags |= 8; }
            if shooting { action_flags |= 16; }
            if mid.reloading { action_flags |= 32; }
            if mid.melee_combat { action_flags |= 64; }
            if mid.ragdoll { action_flags |= 128; }
            if is_downed || dead { action_flags |= 256; }
            if in_scenario || scenario_hash != 0 { action_flags |= 512; }

            if let Ok(mut st) = LIVE_STATE.lock() {
                st.pos = cur_pos;
                st.heading = cur_heading;
                st.health = health_pct;
                st.max_health = max_h;
                st.speed_kmh = speed_mps * 3.6;
                st.in_vehicle = in_vehicle;
                st.vehicle_model = vehicle_model;
                st.vehicle_engine_hp = vehicle_engine_hp;
                st.vehicle_collided = vehicle_collided;
                st.weapon_hash = slow.weapon_hash;
                st.aiming = aiming;
                st.shooting = shooting;
                st.reloading = mid.reloading;
                st.melee_combat = mid.melee_combat;
                st.in_water = slow.in_water;
                st.underwater = slow.underwater;
                st.on_fire = slow.on_fire;
                st.falling = mid.falling;
                st.wanted_level = slow.wanted_level;
                st.being_arrested = slow.being_arrested;
                st.dead = dead;
                st.downed = is_downed;
                if dead && s.cause_of_death != 0 {
                    st.cause_of_death = s.cause_of_death;
                }
                st.ext = PeerExtState {
                    model_hash: slow.model,
                    weapon_hash: slow.weapon_hash,
                    move_mode,
                    action_flags,
                    scenario_hash,
                    aim_target,
                    veh_model: veh_model_64,
                    veh_pos,
                    veh_rot,
                    veh_speed: if in_vehicle { speed_mps } else { 0.0 },
                    veh_seat,
                    ping_ms: CURRENT_PING_MS.load(Ordering::Relaxed),
                    vel: cur_vel,
                };
                st.env = WorldEnvState {
                    valid: true,
                    hour: env_h.clamp(0, 23) as u8,
                    minute: env_m.clamp(0, 59) as u8,
                    weather: env_w,
                };
                st.active = true;
                st.captured = Some(Instant::now());
            }
        }

        LocalFrame { ped: Some(ped), pos: cur_pos, car }
    }

    extern "C" fn rfo_script_main() {
        log_line("ViceHook script fiber started (LARP-safe Client Lua 5.4 + 3D Peer & NPC Entity Sync)");
        let mut lua_vm = crate::client_lua::ClientLuaVm::new();
        let mut peer_avatars: HashMap<Uuid, SpawnedPeerAvatar> = HashMap::new();
        let mut net_npcs: HashMap<u64, TrackedNetNpc> = HashMap::new();
        let mut recycled_npc_peds: Vec<(u64, [u64; 2])> = Vec::new();
        let mut pending_local_npcs: HashMap<u64, PendingLocalNpc> = HashMap::new();
        let mut next_local_entity_tag: u64 = 1;
        let mut last_npc_pool_scan_ms: u64 = 0;
        let mut recycled_peds: Vec<(u64, [u64; 2])> = Vec::new();
        let mut recycled_vehs = VehPool::default();
        let mut desk = SpawnDesk::default();
        let mut sampler = LocalSampler::new();
        let mut seen_epoch = SESSION_EPOCH.load(Ordering::Acquire);
        let mut shot_latch = ShotLatch::default();
        let mut next_voice_ms = 0u64;
        let mut diag_due = Cadence::default();
        let mut clothes = crate::clothing::ClothingSync::default();
        crate::watch::start(log_line);

        loop {
            crate::watch::beat();
            let Some(api) = API.get() else {
                thread::sleep(Duration::from_millis(50));
                continue;
            };

            let epoch = SESSION_EPOCH.load(Ordering::Acquire);
            if epoch != seen_epoch {
                seen_epoch = epoch;
                unsafe {
                    timed("session_release", || {
                        release_session(
                            api,
                            &mut peer_avatars,
                            &mut net_npcs,
                            &mut pending_local_npcs,
                            &mut recycled_peds,
                            &mut recycled_vehs,
                            &mut recycled_npc_peds,
                        )
                    });
                }
                timed("script_reload", || lua_vm.reload_scripts(&[]));
            }

            let frame_start = Instant::now();
            // SAFETY: script fiber.
            unsafe { collect_spawns(api, &mut desk, &mut recycled_peds, &mut recycled_vehs) };
            // Before the Lua tick, so scripts and replicas see the same peer positions.
            let peers = timed("peer_sample", crate::sample_remote_peers);

            // 1. Hot-load or reload Client Lua 5.4 bundle received from server
            let pending_scripts = PENDING_CLIENT_SCRIPTS.lock().ok().and_then(|mut g| g.take());
            if let Some(scripts) = pending_scripts {
                timed("script_reload", || lua_vm.reload_scripts(&scripts));
                // The server sends the bundle on join and on reload, when its outfit store is empty.
                queue_outbound_lua_event(crate::outfit::SYNC_EVENT.into(), String::new());
                crate::send_local_outfit();
            }

            // 2. Dispatch inbound server -> client Lua network events
            let inbound_events: Vec<(String, String)> = INBOUND_LUA_EVENTS
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            timed("net_events", || {
                for (ev, pl) in inbound_events {
                    if ev == crate::outfit::EVENT {
                        crate::store_peer_outfit(&pl);
                    } else {
                        lua_vm.dispatch_net_event(&ev, &pl);
                    }
                }
            });

            unsafe {
                // Per-frame Downed enforcement: keep screen unfaded & lock player movement/combat while leaving camera & F8 free
                let is_downed = DOWNED_ACTIVE.load(Ordering::Relaxed);
                let is_char_freeze = CHAR_SELECT_FREEZE.load(Ordering::Relaxed);
                timed("downed_enforce", || if is_downed || is_char_freeze {
                    if (api.native_exists)(natives::REVOKE_SCREEN_FADE_OUT) {
                        (api.native_init)(natives::REVOKE_SCREEN_FADE_OUT);
                        (api.native_push64)(0);
                        (api.native_push64)(0);
                        (api.native_push64)(0);
                        (api.native_call)();
                    }
                    if (api.native_exists)(natives::DISABLE_PLAYER_FIRING) {
                        (api.native_init)(natives::DISABLE_PLAYER_FIRING);
                        (api.native_push64)(0);
                        (api.native_push64)(1);
                        (api.native_call)();
                    }
                    if (api.native_exists)(natives::DISABLE_CONTROL_ACTION) {
                        const BLOCKED_CTRLS: &[u64] = &[
                            21, 22, 23, 24, 25, 30, 31, 32, 33, 34, 35, 36, 44, 45, 55, 71, 72, 75,
                        ];
                        for &ctrl in BLOCKED_CTRLS {
                            (api.native_init)(natives::DISABLE_CONTROL_ACTION);
                            (api.native_push64)(0);
                            (api.native_push64)(ctrl);
                            (api.native_push64)(1);
                            (api.native_call)();
                        }
                    }
                    if let Some(block_key) = api.block_game_key {
                        // Block WASD, Space, Shift, Ctrl, E, F, Q, R, Tab, Mouse Fire/Aim (keep F8 & arrows free)
                        const DOWNED_VKS: &[i32] = &[
                            0x57, 0x41, 0x53, 0x44, 0x20, 0x10, 0xA0, 0x11, 0xA2,
                            0x45, 0x46, 0x51, 0x52, 0x09, 0x01, 0x02,
                        ];
                        for &vk in DOWNED_VKS {
                            block_key(vk);
                        }
                    }
                });

                // IS_PED_SHOOTING is a one-frame edge: latch it for several packets.
                let (my_ped, shooting_now) = timed("ped_query", || {
                    let ped = current_ped(api);
                    (ped, ped.is_some_and(|c| call_ped_bool_handle(api, c, natives::IS_PED_SHOOTING)))
                });
                let shot_held = shot_latch.update(now_ms(), shooting_now);
                if let Some(ped) = my_ped.filter(|_| now_ms() >= next_voice_ms) {
                    next_voice_ms = now_ms() + VOICE_CHECK_MS;
                    timed("voice", || keep_voice(api, ped));
                }

                // 3. Per-frame ped/vehicle telemetry (tiered), then queued actions
                let now = now_ms();
                let frame = timed("local_sample", || {
                    sample_local_state(api, my_ped, is_downed, shot_held, now, &mut sampler, &peer_avatars)
                });
                let (valid_ped, ped_pair, cur_pos) = (frame.ped.is_some(), frame.ped.unwrap_or([0, 0]), frame.pos);

                // Drain direct ServerMsg::ExecAction requests (from txAdmin web panel / Launcher)
                let actions: Vec<PendingAction> = if let Ok(mut q) = PENDING_ACTIONS.lock() {
                    q.drain(..).collect()
                } else {
                    Vec::new()
                };
                timed("actions", || {
                    for act in actions {
                        match act.kind.as_str() {
                            "give_weapon" if valid_ped => {
                                if let Some(gw) = api.give_weapon {
                                    let ok = timed_call("vh_give_weapon", || gw(&ped_pair, act.hash as u32));
                                    log_line(&format!("giveWeapon {} (0x{:x}) -> {}", act.label, act.hash, ok));
                                    notify(api, &format!("RFO: Weapon {}", act.label));
                                }
                            }
                            "give_safe_loadout" | "give_all_weapons" if valid_ped => {
                                if let Some(gw) = api.give_weapon {
                                    for &(_, whash) in SAFE_LOADOUT {
                                        let _ = timed_call("vh_give_weapon", || gw(&ped_pair, whash));
                                    }
                                    notify(api, "RFO: Tactical Loadout Added (4 Safe Weapons)");
                                }
                            }
                            "heal_full" if valid_ped => {
                                heal_ped(api, ped_pair);
                                notify(api, "RFO: Full Health Restored");
                            }
                            "heal_fix" if valid_ped => {
                                revive_local(|_| (cur_pos.x, cur_pos.y, cur_pos.z + 0.6));
                                notify(api, "RFO: Character Fixed & Healed");
                            }
                            "safe_respawn" | "respawn_here" if valid_ped => {
                                let dest = if act.kind == "safe_respawn" {
                                    DEFAULT_SAFE_SPAWN
                                } else {
                                    (cur_pos.x, cur_pos.y, cur_pos.z + 1.0)
                                };
                                revive_local(|_| dest);
                                notify(api, &format!("RFO: {}", act.label));
                            }
                            "spawn_vehicle" if valid_ped => {
                                let ok = spawn_vehicle_now(act.hash, true);
                                log_line(&format!("spawnVehicle {} (0x{:x}) -> {}", act.label, act.hash, ok));
                                notify(api, &format!("RFO: Spawned {}", act.label));
                            }
                            "notify" => {
                                notify(api, &act.label);
                            }
                            _ => {}
                        }
                    }
                });

                // 4. Smooth 60 FPS 3D Remote Friend Avatars, Vehicles, Actions, PvP & Floating Nametags
                let cur_st = crate::current_live_state();
                let my_ped_now = ped_pair;
                let my_car = frame.car.unwrap_or(sampler.last_driven_veh);
                timed("held_vehicles", || release_held_vehicles(api, &mut recycled_vehs));
                timed("remote_peers", || {
                    sync_and_draw_remote_peers(
                        api,
                        &mut peer_avatars,
                        &net_npcs,
                        &mut recycled_peds,
                        &mut recycled_vehs,
                        &mut desk,
                        my_ped_now,
                        &cur_st,
                        my_car,
                        &peers,
                    )
                });

                timed("peer_outfits", || apply_peer_outfits(api, &mut peer_avatars));

                if crate::SYNC_CLOTHING.load(Ordering::Relaxed) && crate::is_net_connected() {
                    let replicas: Vec<crate::clothing::Replica> = peer_avatars
                        .iter()
                        .map(|(id, a)| crate::clothing::Replica { id: *id, ped: a.ped, model: a.ped_real_model })
                        .filter(|r| r.ped != [0, 0] && ped_exists(api, r.ped))
                        .collect();
                    if let Some(base) = api.get_game_base {
                        let dress = |ped: [u64; 2], remove: &[u32], add: &[crate::outfit::Item]| {
                            dress_ped_native(api, ped, remove, add)
                        };
                        timed("clothing", || {
                            clothes.tick(now_ms(), base(), my_ped_now, lua_get_player_model, &replicas, &dress)
                        });
                    }
                }

                if crate::SUPPRESS_AMBIENT.load(Ordering::Relaxed) && crate::is_net_connected() {
                    timed("ambient_suppress", || suppress_ambient(api));
                }

                // 4b. FiveM-style Authoritative NPC Entity Ownership, Adoption & Shared Damage Sync!
                timed("npc_sync", || {
                    sync_network_entities(
                        api,
                        &mut net_npcs,
                        &mut recycled_npc_peds,
                        &mut desk,
                        &mut pending_local_npcs,
                        &mut next_local_entity_tag,
                        &mut last_npc_pool_scan_ms,
                        &peer_avatars,
                        &recycled_peds,
                        my_ped_now,
                        &cur_st,
                        &peers,
                    )
                });

                // 5. Execute Client Lua 5.4 on_tick hooks EVERY frame (flicker-free UI + F8 Menu!)
                timed("client_lua_tick", || lua_vm.tick());
                // Outside the VM: what the scripts asked for may wait.
                timed("deferred", || run_deferred(api));
                crate::watch::beat();

                if let Ok(mut d) = crate::DIAG.lock() {
                    d.frame(frame_start.elapsed().as_secs_f32() * 1000.0);
                }
                if diag_due.due(now_ms(), crate::DIAG_PERIOD_MS) {
                    timed("diag_write", || crate::write_diag(&peers));
                }

                {
                    // The watchdog reports this one when the game stops running scripts.
                    let _at = crate::watch::mark("script_wait");
                    (api.script_wait)(0);
                }
            }
        }
    }
}

fn start_local_ipc() {
    if IPC_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    thread::spawn(|| {
        let addr = format!("127.0.0.1:{LOCAL_IPC_PORT}");
        let Ok(listener) = TcpListener::bind(&addr) else {
            log_line(&format!("IPC bind {addr} failed"));
            return;
        };
        log_line(&format!("IPC listening on {addr}"));
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            let mut line = String::new();
            let mut reader = BufReader::new((&stream).take(4096));
            if reader.read_line(&mut line).is_ok() {
                if let Ok(req) = serde_json::from_str::<IpcAction>(line.trim()) {
                    if req.cmd.as_deref() == Some("status") {
                        let active = LIVE_STATE.lock().map(|s| s.active).unwrap_or(false);
                        let st = IpcStatus {
                            connected: NET_CONNECTED.load(Ordering::Relaxed),
                            role: current_role(),
                            active,
                            rejected: LAST_REJECTION.lock().map(|g| g.clone()).unwrap_or_default(),
                        };
                        if let Ok(json) = serde_json::to_string(&st) {
                            let _ = writeln!(stream, "{json}");
                        }
                    } else if let Some(kind) = req.kind {
                        if let Ok(mut q) = OUTBOUND_REQUESTS.lock() {
                            push_bounded(
                                &mut q,
                                PendingAction {
                                    kind,
                                    hash: req.hash.unwrap_or(0),
                                    label: req.label.unwrap_or_default(),
                                },
                                64,
                            );
                        }
                        let _ = writeln!(stream, r#"{{"ok":true}}"#);
                    }
                }
            }
        }
    });
}

fn log_path() -> PathBuf {
    std::env::temp_dir().join("rfo-bridge.log")
}

pub(crate) fn log_line(msg: &str) {
    let line = format!("[{}] {msg}\n", now_ms());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn module_dir() -> Option<PathBuf> {
    let raw = OUR_MODULE.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let hmod = HMODULE(raw as *mut core::ffi::c_void);
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(hmod, &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    path.parent().map(|p| p.to_path_buf())
}

fn load_config() -> RfoConfig {
    let mdir = module_dir();
    let local_vodka_cfg = std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("VODKA").join("mods").join("rfo.toml"));
    let candidates = [
        std::env::var_os("RFO_CONFIG_PATH").map(PathBuf::from),
        mdir.as_ref().map(|p| p.join("rfo.toml")),
        mdir.as_ref().and_then(|p| p.parent()).map(|p| p.join("rfo.toml")),
        local_vodka_cfg,
        std::env::current_dir().ok().map(|p| p.join("rfo.toml")),
        std::env::current_dir().ok().map(|p| p.join("config").join("rfo.toml")),
        Some(PathBuf::from(r"D:\63ahg-rflop\rfo-engine\config\rfo.toml")),
    ];
    for c in candidates.into_iter().flatten() {
        if c.exists() {
            if let Ok(text) = fs::read_to_string(&c) {
                if let Ok(mut cfg) = toml::from_str::<RfoConfig>(&text) {
                    if cfg.player_token.trim().is_empty() {
                        cfg.player_token = Uuid::new_v4().to_string();
                        if let Ok(updated) = toml::to_string_pretty(&cfg) {
                            let _ = fs::write(&c, updated);
                        }
                    }
                    log_line(&format!("loaded config {}", c.display()));
                    return cfg;
                }
            }
        }
    }
    log_line("using default config");
    let mut def = RfoConfig::default();
    def.player_token = Uuid::new_v4().to_string();
    def
}

fn read_local_state() -> (Vec3, f32, f32, bool, bool, PeerExtState, Option<WorldEnvState>) {
    if let Ok(st) = LIVE_STATE.lock() {
        if st.active {
            let mut ext = st.ext.clone();
            ext.ping_ms = CURRENT_PING_MS.load(Ordering::Relaxed);
            hold_if_stale(&mut ext, st.captured.map(|t| t.elapsed().as_millis() as u64));
            return (
                st.pos,
                st.heading,
                st.health,
                st.in_vehicle,
                st.aiming,
                ext,
                if st.env.valid { Some(st.env) } else { None },
            );
        }
    }
    let mut ext = PeerExtState::default();
    ext.ping_ms = CURRENT_PING_MS.load(Ordering::Relaxed);
    (Vec3::default(), 0.0, 100.0, false, false, ext, None)
}

struct PeerInterpTrack {
    name: String,
    last_seen_ms: u64,
    newest_server_ms: Option<u64>,
    interp: InterpBuffer,
}

/// Orders and applies snapshots from both transports.
struct SnapshotSync {
    delay: AdaptiveDelay,
    assembler: SnapshotAssembler,
    tracks: HashMap<Uuid, PeerInterpTrack>,
    predicted_pos: Vec3,
    /// Transport of the snapshot being applied.
    via_udp: bool,
}

impl SnapshotSync {
    fn apply(&mut self, ready: Vec<(Snapshot, bool)>, my_id: Uuid, last_ack: &AtomicU32) {
        for (snap, complete) in ready {
            self.delay.observe(now_ms(), snap.server_time_ms);
            last_ack.store(snap.tick, Ordering::Relaxed);
            handle_snapshot(&snap, complete, my_id, self.via_udp, &mut self.tracks, &mut self.predicted_pos);
        }
    }
}

/// Network-side teardown for every way a welcomed session can end.
struct SessionGuard {
    udp_stop: Arc<AtomicBool>,
    udp_rx: Option<thread::JoinHandle<()>>,
}

fn clear_queue<T>(q: &Mutex<VecDeque<T>>) {
    if let Ok(mut q) = q.lock() {
        q.clear();
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.udp_stop.store(true, Ordering::Release);
        if let Some(h) = self.udp_rx.take() {
            let _ = h.join();
        }
        NET_CONNECTED.store(false, Ordering::Release);
        CURRENT_PING_MS.store(0, Ordering::Release);
        if let Ok(mut g) = INTERP_SOURCE.lock() {
            *g = None;
        }
        if let Ok(mut g) = REMOTE_PEERS.lock() {
            g.clear();
        }
        if let Ok(mut store) = server_entities().lock() {
            store.clear();
        }
        if let Ok(mut g) = MY_PLAYER_ID.lock() {
            *g = Uuid::nil();
        }
        if let Ok(mut g) = MY_ROLE.lock() {
            g.clear();
        }
        if let Ok(mut g) = SERVER_WORLD_ENV.lock() {
            *g = WorldEnvState::default();
        }
        if let Ok(mut g) = PENDING_CLIENT_SCRIPTS.lock() {
            *g = None;
        }
        // Keep queued notices (the kick reason); drop actions that would still change the game.
        if let Ok(mut q) = PENDING_ACTIONS.lock() {
            q.retain(|a| a.kind == "notify");
        }
        clear_queue(&OUTBOUND_REQUESTS);
        clear_queue(&OUTBOUND_LUA_EVENTS);
        clear_queue(&INBOUND_LUA_EVENTS);
        clear_queue(&OUTBOUND_ENTITY_MSGS);
        clear_queue(&INBOUND_ENTITY_BINDS);
        clear_queue(&INBOUND_ENTITY_DAMAGES);
        clear_queue(&INBOUND_ENTITY_DESPAWNS);
        if let Ok(mut g) = PEER_OUTFITS.lock() {
            g.clear();
        }
        if let Ok(mut g) = PEER_CLOTHES.lock() {
            g.clear();
        }
        if let Ok(mut d) = DIAG.lock() {
            d.clear();
        }
        SESSION_EPOCH.fetch_add(1, Ordering::AcqRel);
    }
}

const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);

fn connect_and_run(cfg: RfoConfig) {
    let resolve = |a: &str| a.to_socket_addrs().map(|it| it.collect());
    let candidates = match server_addr_candidates(&cfg.server_addr, resolve) {
        Ok(c) => c,
        Err(e) => {
            log_line(&e);
            return;
        }
    };
    let mut connected = None;
    for addr in candidates {
        log_line(&format!(
            "bridge connecting to {addr} (TCP+UDP) as {} proto={PROTOCOL_VERSION}",
            cfg.player_name
        ));
        match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Ok(s) => {
                connected = Some((s, addr));
                break;
            }
            Err(e) => log_line(&format!("connect to {addr} failed: {e}")),
        }
    }
    let Some((mut stream, server_sock_addr)) = connected else { return };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(WELCOME_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let hello = ClientMsg::Hello {
        protocol: PROTOCOL_VERSION,
        name: cfg.player_name.clone(),
        build: rfo_shared::extracted::IDENTITY_VERSION.into(),
        token: cfg.player_token.clone(),
    };
    let hello_sent = Instant::now();
    if stream.write_all(&encode(&hello).unwrap()).is_err() {
        log_line("hello send failed");
        return;
    }

    let mut my_id = Uuid::nil();
    let mut server_tick_hz: u32 = rfo_shared::TICK_HZ;
    let mut udp_port: u16 = server_sock_addr.port();
    let mut udp_token: u128 = 0;
    let mut seq: u32 = 0;
    let mut ent_seq: u32 = 0;
    let last_ack_tick = Arc::new(AtomicU32::new(0));
    let udp_alive_ms = Arc::new(AtomicU64::new(0));
    let snaps = Arc::new(Mutex::new(SnapshotSync {
        delay: AdaptiveDelay::default(),
        assembler: SnapshotAssembler::default(),
        tracks: HashMap::new(),
        predicted_pos: Vec3::default(),
        via_udp: false,
    }));
    let clock = Arc::new(Mutex::new(ClockSync::default()));
    let mut reader = FrameReader::new();
    let conn_epoch = Instant::now();

    if let Some(msg) = reader.read_blocking(&mut stream) {
        match msg {
            ServerMsg::Welcome {
                id,
                tick_hz,
                udp_port: w_uport,
                udp_token: w_utok,
                server_time_ms,
                ..
            } => {
                if id.is_nil() {
                    log_line("welcome carried a nil player id");
                    return;
                }
                if let Ok(mut c) = clock.lock() {
                    c.add(hello_sent.elapsed().as_millis() as u64, server_time_ms, now_ms());
                }
                my_id = id;
                server_tick_hz = tick_hz;
                if w_uport != 0 {
                    udp_port = w_uport;
                }
                udp_token = u128::from_str_radix(&w_utok, 16).unwrap_or(0);
                if let Ok(mut g) = MY_PLAYER_ID.lock() {
                    *g = id;
                }
                NET_CONNECTED.store(true, Ordering::Release);
                note_rejection("");
                log_line(&format!(
                    "welcome id={id} tick_hz={tick_hz} udp_port={udp_port} udp_enabled={}",
                    udp_token != 0
                ));
            }
            ServerMsg::Rejected { reason } => {
                log_line(&format!("rejected: {reason}"));
                note_rejection(&reason);
                if let Ok(mut q) = PENDING_ACTIONS.lock() {
                    push_bounded(
                        &mut q,
                        PendingAction {
                            kind: "notify".into(),
                            hash: 0,
                            label: format!("RFO: {reason}"),
                        },
                        64,
                    );
                }
                return;
            }
            other => {
                log_line(&format!("unexpected first msg: {other:?}"));
                return;
            }
        }
    } else {
        log_line("welcome read failed");
        return;
    }

    // Bind low-latency UDP gameplay socket + dedicated zero-sleep UDP receiver thread!
    let udp_target = SocketAddr::new(server_sock_addr.ip(), udp_port);
    let udp_sock: Option<UdpSocket> = if udp_token != 0 {
        let bind_any = if server_sock_addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        UdpSocket::bind(bind_any).ok().and_then(|s| {
            s.connect(udp_target).ok()?;
            Some(s)
        })
    } else {
        None
    };

    let udp_stop = Arc::new(AtomicBool::new(false));
    let mut udp_rx_handle = None;
    if let Some(ref usock) = udp_sock {
        // Send immediate initial UDP Ping to establish NAT mapping & measure true bare-metal RTT!
        let ping_pkt = encode_udp_client(&UdpClientMsg::Ping {
            udp_token,
            client_time_us: conn_epoch.elapsed().as_micros() as u64,
        });
        let _ = usock.send(&ping_pkt);

        if let Ok(rx_sock) = usock.try_clone() {
            let _ = rx_sock.set_read_timeout(Some(Duration::from_millis(150)));
            let stop_flag = udp_stop.clone();
            let alive_ref = udp_alive_ms.clone();
            let ack_ref = last_ack_tick.clone();
            let snaps_ref = snaps.clone();
            let clock_ref = clock.clone();
            udp_rx_handle = Some(thread::spawn(move || {
                let mut ubuf = [0u8; 2048];
                while !stop_flag.load(Ordering::Relaxed) {
                    let Ok(n) = rx_sock.recv(&mut ubuf) else {
                        continue;
                    };
                    let Ok(umsg) = decode_udp_server(&ubuf[..n]) else {
                        continue;
                    };
                    alive_ref.store(now_ms(), Ordering::Relaxed);
                    match umsg {
                        UdpServerMsg::Pong { client_time_us, server_time_ms } => {
                            let now_us = conn_epoch.elapsed().as_micros() as u64;
                            let sample_ms = ((now_us.saturating_sub(client_time_us) + 500) / 1000).max(1) as u32;
                            if let Ok(mut c) = clock_ref.lock() {
                                c.add(sample_ms as u64, server_time_ms, now_ms());
                            }
                            let prev = CURRENT_PING_MS.load(Ordering::Relaxed);
                            let smoothed = if prev == 0 {
                                sample_ms
                            } else {
                                ((prev * 3 + sample_ms + 2) / 4).max(1)
                            };
                            CURRENT_PING_MS.store(smoothed, Ordering::Release);
                        }
                        UdpServerMsg::SnapshotChunk {
                            tick,
                            server_time_ms,
                            chunk_idx,
                            total_chunks,
                            world_env,
                            players,
                            entities,
                        } => {
                            if let Ok(mut sync) = snaps_ref.lock() {
                                let ready = sync.assembler.push_chunk(
                                    tick,
                                    server_time_ms,
                                    chunk_idx,
                                    total_chunks,
                                    world_env,
                                    players,
                                    entities,
                                );
                                sync.via_udp = true;
                                sync.apply(ready, my_id, &ack_ref);
                            }
                        }
                    }
                }
            }));
        }
    }
    let _session = SessionGuard { udp_stop, udp_rx: udp_rx_handle };
    if let Ok(mut g) = INTERP_SOURCE.lock() {
        *g = Some((snaps.clone(), clock.clone()));
    }

    let connect_ms = now_ms();
    let mut udp_link = UdpLink::new(connect_ms);
    let mut last_ping_ms = 0u64;
    let mut last_tcp_hb_ms = now_ms();
    let tick_sleep = Duration::from_micros(1_000_000 / server_tick_hz.max(1) as u64);
    loop {
        if !VICEHOOK_REGISTERED.load(Ordering::Relaxed) {
            vicehook::try_attach_and_register();
        }

        // 1. Send Reliable Control Events FIRST over TCP (so teleport_grace / spawns arrive in order!)
        let reqs: Vec<PendingAction> = OUTBOUND_REQUESTS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for r in reqs {
            let msg = ClientMsg::RequestAction {
                id: my_id,
                kind: r.kind,
                hash: r.hash,
                label: r.label,
            };
            if let Ok(buf) = encode(&msg) {
                let _ = stream.write_all(&buf);
            }
        }

        let lua_evs: Vec<(String, String)> = OUTBOUND_LUA_EVENTS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for (event, payload) in lua_evs {
            let msg = ClientMsg::LuaEvent {
                id: my_id,
                event,
                payload,
            };
            if let Ok(buf) = encode(&msg) {
                let _ = stream.write_all(&buf);
            }
        }

        let now = now_ms();
        let last_u_ms = udp_alive_ms.load(Ordering::Relaxed);
        let udp_plan = udp_link.plan(now, last_u_ms);
        let udp_active = udp_sock.is_some() && udp_plan.send_state;
        TX_UDP.store(udp_active, Ordering::Relaxed);

        // 2. Send Authoritative Entity Messages (high-rate EntityUpdate over UDP; Spawn/Damage/Despawn over TCP!)
        let ent_msgs: Vec<OutboundEntityMsg> = OUTBOUND_ENTITY_MSGS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for em in ent_msgs {
            match em {
                OutboundEntityMsg::Update {
                    net_id,
                    pos,
                    vel,
                    heading,
                    health,
                    weapon_hash,
                    action_flags,
                    target_peer,
                } if udp_active => {
                    if let Some(ref usock) = udp_sock {
                        ent_seq = ent_seq.wrapping_add(1).max(1);
                        let pkt = encode_udp_client(&UdpClientMsg::EntityUpdate {
                            udp_token,
                            seq: ent_seq,
                            net_id,
                            pos,
                            vel,
                            heading,
                            health,
                            weapon_hash,
                            action_flags,
                            target_peer,
                        });
                        let _ = usock.send(&pkt);
                    }
                }
                other => {
                    let cmsg = match other {
                        OutboundEntityMsg::Spawn {
                            local_tag,
                            kind,
                            model_hash,
                            pos,
                            heading,
                            health,
                            max_health,
                            weapon_hash,
                        } => ClientMsg::EntitySpawn {
                            id: my_id,
                            local_tag,
                            kind,
                            model_hash,
                            pos,
                            heading,
                            health,
                            max_health,
                            weapon_hash,
                        },
                        OutboundEntityMsg::Update {
                            net_id,
                            pos,
                            vel,
                            heading,
                            health,
                            weapon_hash,
                            action_flags,
                            target_peer,
                        } => ClientMsg::EntityUpdate {
                            id: my_id,
                            net_id,
                            pos,
                            vel,
                            heading,
                            health,
                            weapon_hash,
                            action_flags,
                            target_peer,
                        },
                        OutboundEntityMsg::Damage {
                            net_id,
                            damage,
                            weapon_hash,
                        } => ClientMsg::EntityDamage {
                            id: my_id,
                            net_id,
                            damage,
                            weapon_hash,
                        },
                        OutboundEntityMsg::Despawn { net_id } => ClientMsg::EntityDespawn {
                            id: my_id,
                            net_id,
                        },
                    };
                    if let Ok(buf) = encode(&cmsg) {
                        let _ = stream.write_all(&buf);
                    }
                }
            }
        }

        // 3. Send 60Hz Player & Vehicle State over Low-Latency Binary UDP (with automatic TCP fallback!)
        let (pos, heading, health, in_vehicle, aiming, ext, env) = read_local_state();
        if let Ok(mut sync) = snaps.lock() {
            sync.predicted_pos = pos;
        }
        seq = seq.wrapping_add(1).max(1);
        let cur_ack = last_ack_tick.load(Ordering::Relaxed);

        if udp_active {
            if let Some(ref usock) = udp_sock {
                let pkt = encode_udp_client(&UdpClientMsg::State {
                    udp_token,
                    ack_tick: cur_ack,
                    seq,
                    pos,
                    heading,
                    health,
                    in_vehicle,
                    aiming,
                    ext,
                    env,
                });
                let _ = usock.send(&pkt);
            }
        } else {
            let state = ClientMsg::State {
                id: my_id,
                ack_tick: cur_ack,
                seq,
                pos,
                heading,
                health,
                in_vehicle,
                aiming,
                ext,
                env,
            };
            if let Ok(buf) = encode(&state) {
                if stream.write_all(&buf).is_err() {
                    log_line("tcp fallback state send failed");
                    break;
                }
            }
        }

        // 4. Send 1Hz UDP Microsecond Ping + Lightweight TCP Keepalive Heartbeat
        if now.saturating_sub(last_ping_ms) >= 1000 {
            last_ping_ms = now;
            if let Some(usock) = udp_sock.as_ref().filter(|_| udp_plan.send_ping) {
                let ping_pkt = encode_udp_client(&UdpClientMsg::Ping {
                    udp_token,
                    client_time_us: conn_epoch.elapsed().as_micros() as u64,
                });
                let _ = usock.send(&ping_pkt);
            }
            if !udp_active || now.saturating_sub(last_tcp_hb_ms) >= 8000 {
                last_tcp_hb_ms = now;
                let hb = ClientMsg::Heartbeat {
                    id: my_id,
                    client_time_ms: now,
                };
                if let Ok(buf) = encode(&hb) {
                    if stream.write_all(&buf).is_err() {
                        log_line("tcp keepalive failed");
                        break;
                    }
                }
            }
        }

        let _ = stream.set_nonblocking(true);
        if let Err(e) = reader.pump_nonblocking(&mut stream) {
            log_line(&format!("socket read error: {e}"));
            break;
        }
        let mut protocol_err = false;
        loop {
            let next = match reader.next_msg() {
                Ok(m) => m,
                Err(e) => {
                    log_line(&format!("frame error: {e}"));
                    protocol_err = true;
                    break;
                }
            };
            match next {
                Some(ServerMsg::Pong {
                    client_time_ms,
                    server_time_ms,
                }) => {
                    let now = now_ms();
                    if let Ok(mut c) = clock.lock() {
                        c.add(now.saturating_sub(client_time_ms), server_time_ms, now);
                    }
                    if !udp_active {
                        let tcp_rtt = now.saturating_sub(client_time_ms) as u32;
                        CURRENT_PING_MS.store(tcp_rtt.max(1), Ordering::Release);
                    }
                }
                Some(ServerMsg::Snapshot(snap)) => {
                    if let Ok(mut sync) = snaps.lock() {
                        let ready = sync.assembler.push_full(snap);
                        sync.via_udp = false;
                        sync.apply(ready, my_id, &last_ack_tick);
                    }
                }
                Some(ServerMsg::RoleAssigned { role }) => {
                    log_line(&format!("[role] assigned -> {role}"));
                    if role != "admin" {
                        GOD_MODE_ACTIVE.store(false, Ordering::Release);
                    }
                    if let Ok(mut g) = MY_ROLE.lock() {
                        *g = role.clone();
                    }
                    if let Ok(mut q) = INBOUND_LUA_EVENTS.lock() {
                        push_bounded(&mut q, ("rfo:role_changed".into(), role.clone()), 256);
                    }
                    if let Ok(mut q) = PENDING_ACTIONS.lock() {
                        push_bounded(
                            &mut q,
                            PendingAction {
                                kind: "notify".into(),
                                hash: 0,
                                label: if role == "admin" {
                                    "RFO Role: admin (Press F8 for SMSM Lua Menu)".into()
                                } else {
                                    format!("RFO Role: {role}")
                                },
                            },
                            64,
                        );
                    }
                }
                Some(ServerMsg::ClientResources { scripts, .. }) => {
                    log_line(&format!(
                        "[lua] received {} client script(s) from server",
                        scripts.len()
                    ));
                    if let Ok(mut slot) = PENDING_CLIENT_SCRIPTS.lock() {
                        *slot = Some(scripts);
                    }
                }
                Some(ServerMsg::LuaEvent { event, payload }) => {
                    if let Ok(mut q) = INBOUND_LUA_EVENTS.lock() {
                        push_bounded(&mut q, (event, payload), 256);
                    }
                }
                Some(ServerMsg::ExecAction { kind, hash, label }) => {
                    log_line(&format!("[action] queued {kind} ({label})"));
                    if let Ok(mut q) = PENDING_ACTIONS.lock() {
                        push_bounded(&mut q, PendingAction { kind, hash, label }, 64);
                    }
                }
                Some(ServerMsg::Chat { from, text }) => {
                    log_line(&format!("[chat] {from}: {text}"));
                    if from == "[txAdmin]" {
                        if let Ok(mut q) = PENDING_ACTIONS.lock() {
                            push_bounded(
                                &mut q,
                                PendingAction {
                                    kind: "notify".into(),
                                    hash: 0,
                                    label: format!("txAdmin: {text}"),
                                },
                                64,
                            );
                        }
                    }
                }
                Some(ServerMsg::PlayerJoined { name, .. }) => log_line(&format!("[+] {name} joined")),
                Some(ServerMsg::PlayerLeft { id, name }) => {
                    log_line(&format!("[-] {name} left"));
                    if let Ok(mut l) = PEER_OUTFITS.lock() {
                        l.retain(|(p, _)| *p != id);
                    }
                    if let Ok(mut l) = PEER_CLOTHES.lock() {
                        l.retain(|(p, _)| *p != id);
                    }
                    if let Ok(mut sync) = snaps.lock() {
                        sync.tracks.remove(&id);
                    }
                }
                Some(ServerMsg::EntitySpawn { entity }) => {
                    if let Ok(mut store) = server_entities().lock() {
                        store.spawn(entity, now_ms());
                    }
                }
                Some(ServerMsg::EntityBind {
                    local_tag,
                    net_id,
                    owner,
                }) => {
                    if let Ok(mut store) = server_entities().lock() {
                        store.protect(net_id, now_ms());
                    }
                    if let Ok(mut q) = INBOUND_ENTITY_BINDS.lock() {
                        push_bounded(&mut q, (local_tag, net_id, owner), 256);
                    }
                }
                Some(ServerMsg::EntityDamaged {
                    net_id,
                    health,
                    damage,
                    attacker,
                    weapon_hash,
                }) => {
                    if let Ok(mut map) = server_entities().lock() {
                        if let Some(e) = map.get_mut(net_id) {
                            e.health = health;
                            if health <= 0.0 {
                                e.action_flags |= 256;
                            }
                        }
                    }
                    if let Ok(mut q) = INBOUND_ENTITY_DAMAGES.lock() {
                        push_bounded(&mut q, (net_id, health, damage, attacker, weapon_hash), 256);
                    }
                }
                Some(ServerMsg::EntityDespawn { net_id }) => {
                    if let Ok(mut store) = server_entities().lock() {
                        store.despawn(net_id, now_ms());
                    }
                    if let Ok(mut q) = INBOUND_ENTITY_DESPAWNS.lock() {
                        push_bounded(&mut q, net_id, 256);
                    }
                }
                Some(ServerMsg::Welcome { .. }) => {}
                Some(ServerMsg::Rejected { reason }) => {
                    log_line(&format!("rejected: {reason}"));
                    note_rejection(&reason);
                    return;
                }
                None => break,
            }
        }
        let _ = stream.set_nonblocking(false);
        if protocol_err {
            break;
        }

        thread::sleep(tick_sleep);
    }

    let bye = ClientMsg::Disconnect { id: my_id };
    if let Ok(buf) = encode(&bye) {
        let _ = stream.write_all(&buf);
    }
    log_line("bridge disconnected");
}

fn handle_snapshot(
    snap: &Snapshot,
    complete: bool,
    my_id: Uuid,
    via_udp: bool,
    peer_tracks: &mut HashMap<Uuid, PeerInterpTrack>,
    predicted_pos: &mut Vec3,
) {
    if snap.world_env.valid {
        if let Ok(mut wenv) = SERVER_WORLD_ENV.lock() {
            *wenv = snap.world_env;
        }
    }
    if let Ok(mut emap) = server_entities().lock() {
        emap.apply(&snap.entities, complete, now_ms());
    }
    let now_t = now_ms();
    let mut present = HashSet::with_capacity(snap.players.len());
    for p in &snap.players {
        let (pos, heading, health) = p.q.to_world();
        let in_vehicle = (p.q.flags & 1) != 0;
        if p.id == my_id {
            *predicted_pos = reconcile(*predicted_pos, pos, 5.0);
        } else {
            present.insert(p.id);
            let tr = peer_tracks.entry(p.id).or_insert_with(|| PeerInterpTrack {
                name: p.name.clone(),
                last_seen_ms: now_t,
                newest_server_ms: None,
                interp: InterpBuffer::new(),
            });
            diag_peer(p.id, |d| d.received(now_t, via_udp));
            tr.newest_server_ms = tr.newest_server_ms.max(Some(snap.server_time_ms));
            tr.name = p.name.clone();
            tr.last_seen_ms = now_t;
            tr.interp.push(SnapshotSample {
                server_time_ms: snap.server_time_ms,
                tick: snap.tick,
                pos,
                heading,
                health,
                in_vehicle,
                ext: p.ext.clone(),
            });
        }
    }
    if complete {
        peer_tracks.retain(|id, _| present.contains(id));
    }
}

struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(65536),
        }
    }

    fn read_blocking(&mut self, stream: &mut TcpStream) -> Option<ServerMsg> {
        let mut tmp = [0u8; 8192];
        let deadline = Instant::now() + WELCOME_TIMEOUT;
        while Instant::now() < deadline {
            match self.next_msg() {
                Ok(Some(msg)) => return Some(msg),
                Ok(None) => {}
                Err(e) => {
                    log_line(&format!("blocking frame error: {e}"));
                    return None;
                }
            }
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
            }
        }
        None
    }

    fn pump_nonblocking(&mut self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut tmp = [0u8; 16384];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "server closed connection",
                    ));
                }
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn next_msg(&mut self) -> Result<Option<ServerMsg>, String> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len == 0 || len > 1024 * 512 {
            return Err(format!("invalid frame len {len}"));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let decoded = decode::<ServerMsg>(&self.buf[4..4 + len])
            .map_err(|e| format!("decode error: {e}"))?;
        self.buf.drain(..4 + len);
        Ok(Some(decoded))
    }
}

unsafe extern "system" fn bridge_thread(_param: *mut core::ffi::c_void) -> u32 {
    log_line("=== RFO bridge v2 (Server/Client Lua 5.4 Resources) loaded ===");
    let cfg = load_config();
    SUPPRESS_AMBIENT.store(cfg.suppress_ambient, Ordering::Release);
    SYNC_CLOTHING.store(cfg.sync_clothing, Ordering::Release);
    start_local_ipc();

    for _ in 0..40 {
        if vicehook::try_attach_and_register() {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }

    loop {
        connect_and_run(cfg.clone());
        log_line("reconnect in 5s");
        thread::sleep(Duration::from_secs(5));
    }
}

#[no_mangle]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(
    module: HMODULE,
    reason: u32,
    reserved: *mut (),
) -> BOOL {
    match reason {
        DLL_PROCESS_ATTACH => {
            OUR_MODULE.store(module.0 as usize, Ordering::Release);
            let _ = CreateThread(
                None,
                0,
                Some(bridge_thread),
                None,
                THREAD_CREATION_FLAGS(0),
                None,
            );
        }
        // Non-null `reserved` means the process is exiting: touch nothing under the loader lock.
        DLL_PROCESS_DETACH if reserved.is_null() => vicehook::unregister(),
        _ => {}
    }
    TRUE
}
