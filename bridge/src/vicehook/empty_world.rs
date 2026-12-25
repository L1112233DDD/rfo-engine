//! The game's side of an empty world for PvP. Whom and what to take away, and what to give back, is in crate::empty.

use super::*;
use crate::clothing::{is_known_build, matches, read, read_bytes};
use crate::empty::{Amount, Cleaner, Entity, People, Switch, Truce, World};

static WANTED: AtomicBool = AtomicBool::new(false);

/// Players only: no people, animals, police or vehicles of the story, and none coming back.
pub fn lua_empty_world(on: bool) {
    WANTED.store(on, Ordering::Release);
}

pub(super) fn world_is_empty() -> bool {
    WANTED.load(Ordering::Acquire)
}

/// For whoever asks for a vehicle where there are none.
pub(super) fn refuses_vehicles() -> bool {
    let refused = world_is_empty();
    if refused {
        crate::cover::note("المركبات مقفلة في وضع PvP");
    }
    refused
}

type Native = (u64, &'static str);
/// A native with what it is given.
type Call = (Native, &'static [u64]);

unsafe fn call(api: &Api, (native, name): Native, args: &[u64]) {
    if has_native(api, native, name) {
        (api.native_init)(native);
        push_all(api, args);
        (api.native_call)();
    }
}

/// `None` when the game cannot tell.
unsafe fn ask(api: &Api, (native, name): Native, it: Entity) -> Option<bool> {
    if !has_native(api, native, name) {
        return None;
    }
    read_i32(api, native, &it).map(|v| v != 0)
}

// How somebody or something can be noticed.
const SEEN: u8 = 1;
const SOLID: u8 = 2;
const MOVES: u8 = 4;
/// Of people and animals.
const VOICE: u8 = 8;
/// Of vehicles.
const ENGINE: u8 = 16;
const SIREN: u8 = 32;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    People,
    Vehicles,
}

struct Game<'a> {
    api: &'a Api,
    kind: Kind,
}

// SAFETY (every call below): script thread; a native this game lacks is left out.
impl World for Game<'_> {
    fn exists(&mut self, it: Entity) -> bool {
        unsafe { ped_exists(self.api, it) }
    }

    fn has_to_stay(&mut self, it: Entity) -> bool {
        unsafe { is_of_a_script(self.api, it) || self.kind == Kind::Vehicles && is_in_use(self.api, it) }
    }

    fn delete(&mut self, it: Entity) -> bool {
        let native = match self.kind {
            Kind::People => natives::DELETE_PED,
            Kind::Vehicles => natives::DELETE_VEHICLE,
        };
        unsafe { delete_spawned(self.api, it, native) }
    }

    fn release(&mut self, it: Entity) {
        unsafe { release_adopted(self.api, it) }
    }

    fn noticed(&mut self, it: Entity) -> u8 {
        let api = self.api;
        // What cannot be told counts as noticed, and is put out of the way again each time.
        let unless = |native: Native, answer: bool, way: u8| if unsafe { ask(api, native, it) } == Some(answer) { 0 } else { way };
        let ways = unless((natives::IS_ENTITY_VISIBLE, "IS_ENTITY_VISIBLE"), false, SEEN)
            | unless((natives::GET_ENTITY_COLLISION_DISABLED, "GET_ENTITY_COLLISION_DISABLED"), true, SOLID)
            | unless((natives::IS_ENTITY_FROZEN, "_IS_ENTITY_FROZEN"), true, MOVES);
        ways | match self.kind {
            Kind::People => unless((natives::IS_AMBIENT_SPEECH_DISABLED, "IS_AMBIENT_SPEECH_DISABLED"), true, VOICE),
            Kind::Vehicles => {
                unless((natives::GET_IS_VEHICLE_ENGINE_RUNNING, "GET_IS_VEHICLE_ENGINE_RUNNING"), false, ENGINE)
                    | unless((natives::IS_VEHICLE_SIREN_ON, "IS_VEHICLE_SIREN_ON"), false, SIREN)
            }
        }
    }

    // [arguments as the game's scripts pass them, except where the natives list says otherwise]
    fn set(&mut self, it: Entity, ways: u8, on: bool) {
        let [a, b] = it;
        let (yes, no) = (on as u64, !on as u64);
        let mut to_do: Vec<(u8, Native, Vec<u64>)> = vec![
            (SEEN, (natives::SET_ENTITY_VISIBLE, "SET_ENTITY_VISIBLE"), vec![a, b, yes]),
            (SOLID, (natives::SET_ENTITY_COLLISION, "SET_ENTITY_COLLISION"), vec![a, b, yes, 0, 0]),
            (MOVES, (natives::FREEZE_ENTITY_POSITION, "FREEZE_ENTITY_POSITION"), vec![a, b, no]),
            (VOICE, (natives::STOP_PED_SPEAKING, "STOP_PED_SPEAKING"), vec![a, b, no]),
            (VOICE, (natives::DISABLE_PED_PAIN_AUDIO, "DISABLE_PED_PAIN_AUDIO"), vec![a, b, no]),
            (ENGINE, (natives::SET_VEHICLE_ENGINE_ON, "SET_VEHICLE_ENGINE_ON"), vec![a, b, yes, 1, no]),
            (SIREN, (natives::SET_VEHICLE_SIREN, "SET_VEHICLE_SIREN"), vec![a, b, yes]),
        ];
        if !on {
            to_do.push((VOICE, (natives::STOP_CURRENT_PLAYING_SPEECH, "STOP_CURRENT_PLAYING_SPEECH"), vec![a, b, 0]));
            // Held in place before the ground stops holding it.
            to_do.swap(1, 2);
        }
        for (_, native, args) in to_do.iter().filter(|(way, ..)| ways & way != 0) {
            unsafe { call(self.api, *native, args) };
        }
    }
}

/// For a body that becomes the player's: the story and the empty world both put the ones they do not need out of the way.
pub(super) unsafe fn let_be_noticed(api: &Api, body: Entity) {
    Game { api, kind: Kind::People }.set(body, SEEN | SOLID | MOVES | VOICE, true);
}

/// Somebody sits in it, or it is part of a train, which the game only takes away as a whole.
unsafe fn is_in_use(api: &Api, car: Entity) -> bool {
    let model = ped_model_64_handle(api, car);
    ped_in_seat(api, car, AT_THE_WHEEL.into()).is_some()
        || read_i32(api, natives::GET_VEHICLE_NUMBER_OF_PASSENGERS, &car).is_some_and(|n| n > 0)
        || read_i32(api, natives::IS_THIS_MODEL_A_TRAIN, &[model]).is_some_and(|v| v != 0)
}

// SAFETY (every call below): as above.
impl People for Game<'_> {
    fn set_untouchable(&mut self, me: Entity, on: bool) {
        let [a, b] = me;
        unsafe {
            call(self.api, (natives::SET_POLICE_IGNORE_PLAYER, "SET_POLICE_IGNORE_PLAYER"), &[a, b, on as u64]);
            call(self.api, (natives::SET_EVERYONE_IGNORE_PLAYER, "SET_EVERYONE_IGNORE_PLAYER"), &[a, b, on as u64]);
            // Whoever of the police is here already may still get a shot off. What the players do to each other does not
            // go through the game.
            call(
                self.api,
                (
                    natives::SET_ENTITY_CAN_BE_DAMAGED_BY_RELATIONSHIP_GROUP,
                    "SET_ENTITY_CAN_BE_DAMAGED_BY_RELATIONSHIP_GROUP",
                ),
                &[a, b, !on as u64, joaat(b"cop") as u64],
            );
        }
    }

    fn fights(&mut self, it: Entity, me: Entity) -> bool {
        let args = [it[0], it[1], me[0], me[1]];
        unsafe {
            has_native(self.api, natives::IS_PED_IN_COMBAT, "IS_PED_IN_COMBAT")
                && read_i32(self.api, natives::IS_PED_IN_COMBAT, &args).is_some_and(|f| f != 0)
        }
    }

    fn end_fight(&mut self, it: Entity) {
        let native = (natives::CLEAR_PED_TASKS_IMMEDIATELY, "CLEAR_PED_TASKS_IMMEDIATELY");
        unsafe { call(self.api, native, &[it[0], it[1], 0, 0]) };
    }
}

/// Where the game keeps one of its switches.
/// [rva | build 1794606036 | read in the function that sets it | types 0 and 1, the subtypes, the cops and the police's
/// reports also seen changing in the running game on 2026-12-24]
#[derive(Clone, Copy)]
enum Kept {
    /// In a byte, which is this while it is off.
    Byte(usize, u8),
    /// In a byte at an offset behind a pointer.
    ByteBehind(usize, usize, u8),
    /// The same with a number.
    Behind(usize, usize, u32),
    /// In one bit of a number, which is set while it is off.
    Bit(usize, u32),
}

impl Kept {
    fn is_on(self, base: usize) -> Option<bool> {
        let behind = |rva: usize, field: usize| read::<usize>(base + rva)?.checked_add(field);
        match self {
            Kept::Byte(rva, off) => read::<u8>(base + rva).map(|v| v != off),
            Kept::ByteBehind(rva, field, off) => behind(rva, field).and_then(read::<u8>).map(|v| v != off),
            Kept::Behind(rva, field, off) => behind(rva, field).and_then(read::<u32>).map(|v| v != off),
            Kept::Bit(rva, bit) => read::<u64>(base + rva).map(|v| (v >> bit) & 1 == 0),
        }
    }
}

/// A switch of the game that stays the way it was put last, whoever did it.
struct Lasting {
    off: Call,
    on: Call,
    kept: Kept,
}

impl Lasting {
    const fn new(native: Native, off: &'static [u64], on: &'static [u64], kept: Kept) -> Self {
        Self { off: (native, off), on: (native, on), kept }
    }

    unsafe fn put(&self, api: &Api, on: bool) {
        let (native, args) = if on { self.on } else { self.off };
        call(api, native, args);
    }
}

const TYPE: Native = (natives::ENABLE_AMBIENT_POPULATION_TYPE, "_ENABLE_AMBIENT_POPULATION_TYPE");
const SUBTYPES: Native =
    (natives::SET_AMBIENT_POPULATION_SUBTYPES_ENABLED, "_SET_AMBIENT_POPULATION_SUBTYPES_ENABLED");
/// One of the states the game looks at before the story may begin something somewhere. [test in 0x14040F7E0]
const STATE: Native = (natives::SET_CONTENT_STATE, "0xB4856771BA4C94BC");
/// [rva | build 1794606036 | read in 0x140410080, seen changing in the running game on 2026-12-25]
const STATES_KEPT: usize = 0xA92_2EB0;

/// What fills the streets, the water, the rails and the air with more of them.
static LASTING: [Lasting; 17] = [
    Lasting::new(TYPE, &[0, 0], &[1, 0], Kept::Byte(0x6D3_1B5C, 0)),
    Lasting::new(TYPE, &[0, 1], &[1, 1], Kept::Byte(0x6D3_1B5D, 0)),
    Lasting::new(TYPE, &[0, 2], &[1, 2], Kept::Byte(0x6D3_1B5F, 0)),
    Lasting::new(TYPE, &[0, 3], &[1, 3], Kept::Byte(0x6D3_1B5E, 0)),
    Lasting::new(SUBTYPES, &[0, 1], &[1, 1], Kept::Byte(0x6D3_1B60, 0)),
    Lasting::new(SUBTYPES, &[0, 2], &[1, 2], Kept::Byte(0x6D3_1B61, 0)),
    Lasting::new(SUBTYPES, &[0, 4], &[1, 4], Kept::Byte(0x6D3_1B62, 0)),
    Lasting::new((natives::SET_CREATE_RANDOM_COPS, "SET_CREATE_RANDOM_COPS"), &[0], &[1], Kept::Byte(0x6DD_58A8, 0)),
    Lasting::new((natives::SET_RANDOM_BOATS, "SET_RANDOM_BOATS"), &[0], &[1], Kept::Byte(0xA21_B754, 0)),
    Lasting::new((natives::SET_RANDOM_TRAINS, "SET_RANDOM_TRAINS"), &[0], &[1], Kept::Byte(0x8FE_C900, 1)),
    Lasting::new(
        (natives::SET_IS_POLICE_REPORTING_ENABLED, "_SET_IS_POLICE_REPORTING_ENABLED"),
        &[0],
        &[1],
        Kept::Byte(0xA9F_BDD1, 0),
    ),
    Lasting::new(
        (natives::SET_ALL_POLICE_DISPATCH_DISABLED, "_SET_ALL_POLICE_DISPATCH_DISABLED"),
        &[1],
        &[0],
        Kept::Behind(0xA02_E2C8, 0x148, 7),
    ),
    // The story's own characters, who have their places, their cars and their animals, and come back there within the
    // second when they are deleted. [seen in the running game on 2026-12-25, as the amount below]
    Lasting {
        off: ((natives::PAUSE_PERSCHARS, "_PAUSE_ALL_PERSCHAR_SPAWNING"), &[]),
        on: ((natives::ALLOW_PERSCHARS, "_ALLOW_PERSCHAR_MANAGER_UPDATES"), &[]),
        kept: Kept::ByteBehind(0xA9E_C8E8, 0x10, 1),
    },
    // What the story begins along the way, with people, cars, talk and prompts of its own. The game has nothing like
    // that begin while a story character is with the player [3, shared.story000.cs:51532], nor on some journeys
    // [32, gamemodes.story000.cs:418837].
    Lasting::new(STATE, &[3, 1], &[3, 0], Kept::Bit(STATES_KEPT, 3)),
    Lasting::new(STATE, &[32, 1], &[32, 0], Kept::Bit(STATES_KEPT, 32)),
    // The missions: the story, the characters' own and the contacts'. Every one of their 261 records refuses to be
    // offered, and one that is offered but not begun is withdrawn, while this is set [record masks read on 2026-12-25;
    // test at 0x14040F92F]. The game sets it for as long as a cheat is on [shared.story000.cs:41183, 41189]. One that
    // runs would be withdrawn as well [0x142B2B380], so never while `MISSIONS` says one does.
    Lasting::new(STATE, &[22, 1], &[22, 0], Kept::Bit(STATES_KEPT, 22)),
    // The meetings with characters and some of what is found along the way, which the three above leave open. The
    // game sets and clears it itself.
    Lasting::new(STATE, &[25, 1], &[25, 0], Kept::Bit(STATES_KEPT, 25)),
];
/// Which of them must not be touched while a mission is engaged.
const MISSIONS: [u64; 2] = [22, 25];

/// How much of what stands about there is, birds on the wires and people on the benches, which the densities of a frame
/// do not touch. The game does the same for as long as the player is at an arcade machine [arcadegamesurvivor.cs:16106,
/// 18022]. The lists take the native for something about damage, but nothing except the function that counts these
/// spawns reads what it writes [0x140040580].
const STANDING: Native = (natives::SET_SPAWN_SHARE, "_SET_MODIFIER_FOR_AI_WEAPON_DAMAGE");
/// [rva | build 1794606036 | the native writes it in 0x143B6E478; 1.0 in the file]
const STANDING_KEPT: usize = 0x6D3_1B54;

/// What only counts for this script, or has a way back to the game's own: how it begins and how it ends.
static OURS: [[Call; 2]; 5] = [
    [
        ((natives::DISABLE_AMBIENT_ROAD_POPULATION, "DISABLE_AMBIENT_ROAD_POPULATION"), &[1, 1]),
        ((natives::ENABLE_AMBIENT_ROAD_POPULATION, "ENABLE_AMBIENT_ROAD_POPULATION"), &[]),
    ],
    // The density of the story's own characters.
    [
        ((natives::SET_PERSCHAR_DENSITY, "_POPULATION_SET_PERSCHAR_DENSITY"), &[0]),
        ((natives::RESET_PERSCHAR_DENSITY, "_POPULATION_RESET_PERSCHAR_DENSITY"), &[]),
    ],
    // The murmur of a crowd, which is heard without anybody being there.
    [
        ((natives::SET_PED_WALLA_FOR_THIS_SCRIPT, "_SET_PED_WALLA_OVERRIDE_FOR_THIS_SCRIPT"), &[0]),
        ((natives::SET_PED_WALLA_FOR_THIS_SCRIPT, "_SET_PED_WALLA_OVERRIDE_FOR_THIS_SCRIPT"), &[1]),
    ],
    [
        ((natives::SET_PED_WALLA_DENSITY, "SET_PED_WALLA_DENSITY"), &[0, 0]),
        ((natives::RESET_PED_WALLA_DENSITY, "_RESET_PED_WALLA_DENSITY"), &[]),
    ],
    // The police radio's own reports, which the reporting switch above does not reach: that one is asked in three
    // places only, and the maker of these [0x14035E1C0] is not one of them. Flag 7 empties the queue and holds it
    // [0x1448595E0]. Counted per script, so begun and ended by the same one.
    [((natives::SET_AUDIO_FLAG, "SET_AUDIO_FLAG"), &[7, 1]), ((natives::SET_AUDIO_FLAG, "SET_AUDIO_FLAG"), &[7, 0])],
];

/// What the story holds back by a "goal context" of its own, which a script raises and lowers: the police patrols and
/// their speed traps [0x50B38D40: shared.cs func_7E18D6, registered 810737] and the guarded car at a shop
/// [0x30A9D028: gamemodes.story000.cs 182064, 525531, 439144]. Raising one of these by itself does nothing: only the
/// children of what is raised are told [0x142A20210], so they are children of a context of ours, as the game's scripts
/// have them under theirs [story000.cs:9578-9590, with these priorities]. A mission may hold them at the same time:
/// each is let go when its last parent is [0x1429D3A60].
/// Also the calls and messages on the story's phone, which wait and are not lost [0x78626ED2: shared.cs:733090 holds
/// the queue; gamemodes.story000.cs:238986 does the same; 0 cancels nothing that runs], and the places of the
/// activities with their icons [0x5F9E7734: gamemodes.cs:282093-282107, back at 282360].
const HELD_BACK: [(u32, u64); 4] = [(0x50B3_8D40, 2), (0x30A9_D028, 1), (0x7862_6ED2, 0), (0x5F9E_7734, 2)];
const OUR_CONTEXT: u32 = joaat(b"rfo_pvp");
/// The kinds of places the story closes when it wants none of them about: shops, rentals, homes for sale, sports and
/// other pastimes, collectibles [story000.cs:22403-22416, open again from 22637; the last two airportheistdrone.cs:
/// 3432-3434, 13966]. Every script has a hold of its own, and a place opens with the last one [0x143CDD8A0], so what
/// the story closes itself stays closed. Whether the icons on the map go too was not seen yet.
const PLACES: [u32; 16] = [
    0x1C7A_8485,
    0x255E_422A,
    joaat(b"shops"),
    0xC8D9_5C91,
    0x9559_B6BD,
    0xBD25_851A,
    0x676E_B230,
    0x47D1_9306,
    joaat(b"basketball"),
    joaat(b"collectibles"),
    joaat(b"enterprises"),
    0xACEB_78B8,
    0x84ED_18E1,
    joaat(b"rentals"),
    joaat(b"realestate"),
    0xC7C9_27AF,
];
/// The names of the area and the street, and the place that is found by walking into it: the game shows none of them
/// while the player's body has this flag [asked in 0x143CBA3E0 before each of the three; set and taken back by
/// 0x0AB5C84D.cs:16916 and 16922, introprologue.cs:17957 and 17834].
const NO_PLACE_NAMES: u64 = 934;
/// [rva | build 1794606036 | pointer to the pool the size of which is named CDistantTrafficInstance in the game's
/// settings (0x145E8AE40); used places as u32 at 0x10 | not counted live yet]
const DISTANT_TRAFFIC: usize = 0xA04_EC10;

// The names against the numbers the game knows them by. [0x8035BC3A.cs:26605, seen on 2026-12-24 in the running game]
const _: () = assert!(joaat(b"input_enter") == 0xCEFD_9220 && joaat(b"cop") == 0xA49E_591C);

unsafe fn hold_places(api: &Api, on: bool) {
    for place in PLACES {
        call(api, (natives::HOLD_PLACES, "0x6DA2FD9E44C7B556"), &[place as u64, on as u64]);
    }
}

/// None of them, and nobody gets into one the story still has: for the current frame only.
unsafe fn keep_this_frame_empty(api: &Api) {
    const DENSITY: [Native; 7] = [
        (natives::SET_PED_DENSITY_MULTIPLIER_THIS_FRAME, "SET_PED_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME, "_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME, "SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"),
        (natives::SET_ROAD_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, "SET_ROAD_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME"),
    ];
    for native in DENSITY {
        call(api, native, &[f_bits(0.0)]);
    }
    call(api, (natives::SET_DISABLE_RANDOM_TRAINS_THIS_FRAME, "SET_DISABLE_RANDOM_TRAINS_THIS_FRAME"), &[1]);
    // [0x8035BC3A.cs:26605 does the same]
    call(api, (natives::DISABLE_CONTROL_ACTION, "DISABLE_CONTROL_ACTION"), &[0, joaat(b"input_enter") as u64, 1]);
}

/// Whether a character's guns fall to the ground when they die, wherever on the body they are.
/// [the game's scripts always switch all four bits: 0x05DFEEA1.cs:1351-1354, and 6187-6190 for the way back | the bits
/// go into one byte in 0x144AA0710 | build 1794606036]
unsafe fn drops_guns(api: &Api, it: Entity, on: bool) {
    const ANYWHERE: u64 = 1 | 2 | 4 | 8;
    let native = (natives::SET_PED_DROPS_WEAPONS_WHEN_DEAD, "SET_PED_DROPS_WEAPONS_WHEN_DEAD");
    call(api, native, &[it[0], it[1], ANYWHERE, on as u64]);
}

/// People and vehicles take turns, so that no frame has to do it all.
const LOOK_MS: u64 = 50;

/// [rva 0x2A6520 | build 1794606036 | ViceHook 0.27.0 keeps it as game function 0xF, read in the running game
/// 2026-12-25; disassembly | not confirmed live yet] The game's way from an entity to its script handle:
/// (entity, out, how). ViceHook's list of the world asks with 0, which only finds a handle somebody made before, so the
/// traffic that drives in from 225 m is not in that list: no script ever asked about it. With 1 the handle is made
/// [0x1402A6593], except for one the game is taking away [0x144EF4040, 0x144EF3FE0]; 2 makes it for those as well.
/// Seen on the game 2026-12-25 with 2: traffic gone 0.2 to 0.3 s after it came, 220 m away.
const HANDLE_OF: (&str, usize, &[u8]) = (
    "handle_of",
    0x02A_6520,
    &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0xC5, 0xF8, 0x57, 0xC0, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCF, 0xC5],
);
type FnHandleOf = unsafe extern "system" fn(usize, *mut [u32; 4], u32);
/// [rva | build 1794606036 | the pool ViceHook's worldGetAll(1) walks; read live with the population types] Pointer to
/// the vehicles: first (pointer), size of one (u32), places (u32); at 0x28 a u32 per place (pointer), at 0x30 the bits
/// that all have to be set in it for a place that is taken.
const VEHICLES: usize = 0xABB_E8C8;
/// [rva | build 1794606036 | same layout; read live 2026-12-25 with the player and every body in it] The people and
/// animals.
const PEOPLE: usize = 0xABB_6918;
/// [ViceHook 0.27.0, table at rva 0x1C81E4 = 03 02 04, compared with the byte at entity + 0x30 at 0x18008EAF4] What an
/// entity is: a person or animal, a vehicle.
const IS_PERSON: u8 = 3;
const IS_VEHICLE: u8 = 2;
const WHAT_IT_IS: usize = 0x30;
/// More places than this is a wrong pointer: 300 were seen.
const MAX_PLACES: usize = 4096;

/// Everything of one kind the game has, with a handle made for those that had none. Nothing when this is another game
/// build.
unsafe fn every(api: &Api, pool: usize, what: u8) -> Vec<Entity> {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    let Some(base) = game_base(api) else { return Vec::new() };
    let known = *KNOWN.get_or_init(|| match matches(base, &[HANDLE_OF]) {
        Ok(()) => true,
        Err(why) => {
            log_line(&format!("[pvp] traffic and people no script knows stay: {why}"));
            false
        }
    });
    let pool = read::<usize>(base + pool).filter(|_| known);
    let Some((pool, first)) = pool.and_then(|p| Some((p, read::<usize>(p)?))) else { return Vec::new() };
    let size = read::<u32>(pool + 8).unwrap_or(0) as usize;
    let places = read::<u32>(pool + 0xC).unwrap_or(0) as usize;
    let taken = read::<u32>(pool + 0x30).unwrap_or(0);
    if first < 0x1_0000 || size == 0 || size > 0x1_0000 || places > MAX_PLACES || taken == 0 {
        return Vec::new();
    }
    let Some(marks) = read::<usize>(pool + 0x28).and_then(|m| read_bytes(m, 4 * places)) else { return Vec::new() };
    // SAFETY: the entry whose bytes were compared; arguments read from the disassembly, called as ViceHook calls it.
    let handle_of = std::mem::transmute::<usize, FnHandleOf>(base + HANDLE_OF.1);
    let mut all = Vec::new();
    for (place, mark) in marks.chunks_exact(4).enumerate() {
        if u32::from_le_bytes([mark[0], mark[1], mark[2], mark[3]]) & taken != taken {
            continue;
        }
        let it = first + place * size;
        if read::<u8>(it + WHAT_IT_IS) != Some(what) {
            continue;
        }
        let mut out = [0u32; 4];
        handle_of(it, &mut out, 1);
        // As ViceHook tells a handle from none.
        if out.iter().all(|&half| half != u32::MAX) && (out[0] != 0 || out[1] != 0) && (out[2] != 0 || out[3] != 0) {
            let wide = |low: u32, high: u32| u64::from(low) | u64::from(high) << 32;
            all.push([wide(out[0], out[1]), wide(out[2], out[3])]);
        }
    }
    all
}

#[derive(Default)]
pub(super) struct EmptyWorld {
    on: bool,
    people: Cleaner,
    truce: Truce,
    /// The players' bodies that keep their guns when they die.
    keeping: Vec<Entity>,
    vehicles: Cleaner,
    switches: [Switch; LASTING.len()],
    standing: Amount,
    /// The most stars the story allows.
    max_wanted: Option<i32>,
    next_ms: u64,
    looks: u32,
    /// The player was in a vehicle at the last look too.
    still_inside: bool,
    /// A mission that ran already when this began, and still does. What it wants of the switches cannot be told from
    /// what is done to them here, so they are its own.
    on_a_mission: bool,
    deleted: [usize; 2],
    /// The traffic the game keeps far away was sent off, once.
    roads_cleared: bool,
    /// Our context is up, with what it holds back.
    holding_back: bool,
    /// The body that was told to show no place names, when it showed them before.
    unnamed: Vec<Entity>,
}

impl EmptyWorld {
    /// Every frame. `is_players` tells who of the people are players, and `kept` has the vehicles that could not be
    /// deleted and are out of the way already.
    pub(super) unsafe fn keep(
        &mut self,
        api: &Api,
        now: u64,
        me: Entity,
        is_players: &dyn Fn(Entity) -> bool,
        kept: &VehPool,
    ) {
        if !self.on {
            *self = Self { on: true, on_a_mission: true, ..Self::default() };
            call(api, (natives::DELETE_ALL_TRAINS, "DELETE_ALL_TRAINS"), &[]);
            // What they are in the middle of saying. [0xEE3186AF.cs:13998 before a scene]
            call(api, (natives::CANCEL_ALL_POLICE_REPORTS, "CANCEL_ALL_POLICE_REPORTS"), &[]);
            log_line("[pvp] emptying the world");
        }
        keep_this_frame_empty(api);
        // Without knowing who the player is, they could be taken for one of the others.
        if now < self.next_ms || me == [0, 0] {
            return;
        }
        self.next_ms = now + LOOK_MS;
        self.looks = self.looks.saturating_add(1);
        if self.looks % 2 == 1 {
            self.on_a_mission = self.on_a_mission && on_a_mission(api);
            if !self.on_a_mission {
                self.keep_switches_off(api);
            }
            self.keep_place_names_off(api, me);
            self.look_at_people(api, me, is_players);
            self.keep_police_away(api, me);
        } else {
            self.look_at_vehicles(api, me, kept);
        }
        // After the first seconds, and now and then during a long stay.
        if self.looks == 120 || self.looks % 6000 == 0 {
            self.report(api);
        }
    }

    unsafe fn keep_switches_off(&mut self, api: &Api) {
        let base = game_base(api);
        // One that began after this did: the player is on the way back to the story with it.
        let engaged = on_a_mission(api);
        for (l, s) in LASTING.iter().zip(&mut self.switches) {
            if engaged && l.off.0 == STATE && l.off.1.first().is_some_and(|bit| MISSIONS.contains(bit)) {
                continue;
            }
            if s.keep_off(base.and_then(|b| l.kept.is_on(b))) {
                l.put(api, false);
            }
        }
        if self.standing.keep_at_none(base.and_then(|b| read::<f32>(b + STANDING_KEPT))) {
            call(api, STANDING, &[f_bits(0.0)]);
        }
        for [(native, args), _] in &OURS {
            call(api, *native, args);
        }
        if !std::mem::replace(&mut self.roads_cleared, true) {
            let before = self.distant_traffic(api);
            // The cars that are kept far away, to drive in one by one, stay when the roads are closed: only new ones are
            // refused [0x14092D9F0]. This sends them all off [0x141580F60], as 0x1B8BD131.cs:114824 does right after
            // closing its roads. Those a script made are left alone [0x1450C1170].
            call(api, (natives::CLEAR_AMBIENT_ROAD_POPULATION, "_CLEAR_AMBIENT_ROAD_POPULATION"), &[]);
            log_line(&format!("[pvp] traffic kept far away sent off, {before:?} of it"));
        }
        if !std::mem::replace(&mut self.holding_back, true) {
            let ours = OUR_CONTEXT as u64;
            for (child, priority) in HELD_BACK {
                call(api, (natives::ADD_CHILD_GOAL_CONTEXT, "_ADD_CHILD_GOAL_CONTEXT"), &[ours, child as u64, priority]);
            }
            let raised = read_i32(api, natives::ACTIVATE_GOAL_CONTEXT, &[ours]);
            hold_places(api, true);
            log_line(&format!("[pvp] patrols and guarded cars held back: {raised:x?}, now {:?}", self.held_back(api)));
        }
    }

    unsafe fn distant_traffic(&self, api: &Api) -> Option<u32> {
        let pool = read::<usize>(game_base(api)? + DISTANT_TRAFFIC).filter(|&p| p > 0x1_0000)?;
        read::<u32>(pool + 0x10)
    }

    /// Whether the game has each of them up.
    unsafe fn held_back(&self, api: &Api) -> Vec<Option<bool>> {
        let is_up = |(child, _): (u32, u64)| read_i32(api, natives::IS_CONTEXT_GOAL_ACTIVE, &[child as u64]).map(|v| v & 0xFF != 0);
        HELD_BACK.into_iter().map(is_up).collect()
    }

    /// The player's body changes with every character, and a new one shows the names again.
    unsafe fn keep_place_names_off(&mut self, api: &Api, me: Entity) {
        if self.unnamed.contains(&me) {
            return;
        }
        let [a, b] = me;
        // One that a scene of the story has taken the names from already is the story's to give them back to.
        if read_i32(api, natives::GET_PED_CONFIG_FLAG, &[a, b, NO_PLACE_NAMES]).map(|v| v & 0xFF) == Some(0) {
            call(api, (natives::SET_PED_CONFIG_FLAG, "SET_PED_CONFIG_FLAG"), &[a, b, NO_PLACE_NAMES, 1]);
            self.unnamed.push(me);
        }
    }

    unsafe fn look_at_people(&mut self, api: &Api, me: Entity, is_players: &dyn Fn(Entity) -> bool) {
        const TELL_AT_MOST: usize = 12;
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        // With the passengers, the people on foot and the animals no script has asked about.
        let mut all = everything(api, WORLD_PEDS);
        for it in every(api, PEOPLE, IS_PERSON) {
            if !all.contains(&it) {
                all.push(it);
            }
        }
        // A gun on the ground would be one more than the players have chosen.
        for &it in all.iter().filter(|&&it| is_players(it)) {
            drops_guns(api, it, false);
            if !self.keeping.contains(&it) {
                self.keeping.push(it);
            }
        }
        let game = &mut Game { api, kind: Kind::People };
        self.deleted[0] += self.people.clear(&all, is_players, game).deleted;
        for it in self.truce.keep(self.people.hidden(), me, game) {
            if TOLD.fetch_add(1, Ordering::Relaxed) < TELL_AT_MOST {
                let read = |native| read_i32(api, native, &it).unwrap_or(0) as u32;
                let (model, group) = (read(natives::GET_ENTITY_MODEL), read(natives::GET_PED_RELATIONSHIP_GROUP_HASH));
                log_line(&format!("[pvp] hidden but fighting the player: model 0x{model:08x}, group 0x{group:08x}"));
            }
        }
    }

    unsafe fn look_at_vehicles(&mut self, api: &Api, me: Entity, kept: &VehPool) {
        let inside = match local_vehicle(api) {
            LocalCar::OnFoot => None,
            LocalCar::In(car) => Some(car),
            LocalCar::Unknown => return,
        };
        if let Some(car) = inside {
            if !self.still_inside && has_native(api, natives::WARP_PED_OUT_OF_VEHICLE, "WARP_PED_OUT_OF_VEHICLE") {
                let flies = ask(api, (natives::IS_ENTITY_IN_AIR, "IS_ENTITY_IN_AIR"), car) == Some(true)
                    && ask(api, (natives::IS_ENTITY_IN_WATER, "IS_ENTITY_IN_WATER"), car) == Some(false);
                call(api, (natives::WARP_PED_OUT_OF_VEHICLE, "WARP_PED_OUT_OF_VEHICLE"), &me);
                if flies {
                    place_on_ground(api, me);
                }
            } else {
                Game { api, kind: Kind::People }.end_fight(me);
            }
        }
        self.still_inside = inside.is_some();
        // Not from under the player: at the next look they are out of it.
        let stays = |it: Entity| inside == Some(it) || kept.has(it);
        let game = &mut Game { api, kind: Kind::Vehicles };
        let mut all = everything(api, WORLD_VEHICLES);
        for it in every(api, VEHICLES, IS_VEHICLE) {
            if !all.contains(&it) {
                all.push(it);
            }
        }
        self.deleted[1] += self.vehicles.clear(&all, &stays, game).deleted;
    }

    unsafe fn keep_police_away(&mut self, api: &Api, me: Entity) {
        let max = read_i32(api, natives::GET_MAX_WANTED_LEVEL, &[]).filter(|_| !self.on_a_mission);
        if let Some(max) = max.filter(|m| (1..=6).contains(m)) {
            self.max_wanted = Some(max);
            read_i32(api, natives::SET_MAX_WANTED_LEVEL, &[0]);
        }
        if read_i32(api, natives::GET_PLAYER_WANTED_LEVEL, &me).is_some_and(|w| w > 0) {
            lua_clear_wanted();
        }
    }

    /// For whoever looks into why somebody was still seen.
    unsafe fn report(&self, api: &Api) {
        let (people, vehicles) = (self.people.hidden().count(), self.vehicles.hidden().count());
        let base = game_base(api);
        let mut on: Vec<String> = LASTING
            .iter()
            .filter(|l| base.and_then(|b| l.kept.is_on(b)) != Some(false))
            .map(|l| format!("{}{:?}", l.off.0 .1, l.off.1))
            .collect();
        if base.and_then(|b| read::<f32>(b + STANDING_KEPT)) != Some(0.0) {
            on.push(STANDING.1.into());
        }
        log_line(&format!(
            "[pvp] the world is empty: {} people and {} vehicles removed, {people} and {vehicles} of the story hidden, \
             {} and {} not deleted yet; still on: {on:?}",
            self.deleted[0],
            self.deleted[1],
            self.people.stuck(),
            self.vehicles.stuck(),
        ));
    }

    /// Every frame while the story has its world. Everything is as it would have been without PvP.
    pub(super) unsafe fn give_back(&mut self, api: &Api) {
        if !std::mem::take(&mut self.on) {
            return;
        }
        let game = &mut Game { api, kind: Kind::People };
        self.people.bring_back(game);
        self.truce.end(game);
        for it in std::mem::take(&mut self.keeping) {
            if ped_exists(api, it) {
                drops_guns(api, it, true);
            }
        }
        self.vehicles.bring_back(&mut Game { api, kind: Kind::Vehicles });
        for (l, s) in LASTING.iter().zip(&mut self.switches) {
            if s.give_back() {
                l.put(api, true);
            }
        }
        if let Some(as_before) = self.standing.give_back() {
            call(api, STANDING, &[f_bits(as_before)]);
        }
        for [_, (native, args)] in &OURS {
            call(api, *native, args);
        }
        if std::mem::take(&mut self.holding_back) {
            let ours = OUR_CONTEXT as u64;
            call(api, (natives::DEACTIVATE_GOAL_CONTEXT, "DEACTIVATE_GOAL_CONTEXT"), &[ours]);
            for (child, _) in HELD_BACK {
                call(api, (natives::REMOVE_CHILD_GOAL_CONTEXT, "_REMOVE_CHILD_GOAL_CONTEXT"), &[ours, child as u64]);
            }
            hold_places(api, false);
            log_line(&format!("[pvp] patrols and guarded cars let go, now {:?}", self.held_back(api)));
        }
        // The story's own body too, which only waits while another character is played.
        for it in std::mem::take(&mut self.unnamed) {
            if ped_exists(api, it) {
                call(api, (natives::SET_PED_CONFIG_FLAG, "SET_PED_CONFIG_FLAG"), &[it[0], it[1], NO_PLACE_NAMES, 0]);
            }
        }
        if let Some(max) = self.max_wanted.take() {
            read_i32(api, natives::SET_MAX_WANTED_LEVEL, &[max as u64]);
        }
        log_line("[pvp] the story has its world back");
    }
}

/// Where the game is, if it is the one the addresses above are from.
pub(super) fn game_base(api: &Api) -> Option<usize> {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    // SAFETY: returns the image ViceHook runs on.
    let base = unsafe { api.get_game_base?() };
    KNOWN.get_or_init(|| is_known_build(base).is_ok()).then_some(base)
}
