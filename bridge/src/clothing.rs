//! Worn-item sync: reads the local ped's items by calling game functions directly and dresses
//! replicas with the same ones through the outfit-collection natives (the caller supplies them as
//! `dress`, see `dress_ped_native` in lib.rs). Script thread only.
//!
//! Reading stays direct: `_GET_ELEMENTS_OF_OUTFIT` returns a managed script array, which a plugin
//! cannot receive.
//!
//! Provenance of every address below, unless a line says otherwise:
//! build 1794606036 (PE timestamp 0x6AF783D4) | key names from menyoo-dx12 `config/rvas.example.json`
//! (line given per constant) | values decoded from the table embedded in the installed Menyoo build
//! `Engine\bin\oden_modmenu.dll` (sha256 a40e7cc8d519ec3c..) with the mask in menyoo-dx12 `build.rs` |
//! verified statically against `game_scarlett_master.exe` (prologue, single match in .text, call
//! xrefs) | NOT verified live. See THIRD_PARTY_NOTICES.md.
//!
//! A game function that faults takes the process with it; nothing here can catch that. So nothing is
//! called unless the image stamp and every prologue match, and any surprise turns the feature off for
//! the rest of the session.

use crate::outfit::{dress_plan, Clothes, Item, MAX_ITEMS};
use std::collections::HashMap;
use uuid::Uuid;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

const STAMP: u32 = 0x6AF7_83D4;
const IMAGE_SIZE: u32 = 0x0B06_D000;

/// [rva | example:5] CPed* of the local player.
const LOCAL_PED: usize = 0x0AB5_6E38;
/// [rva | example:8] Ped pool. Layout read from the game's own handle lookups:
/// +0 storage, +8 element size, +0xC capacity, +0x28 flags (u32 each), +0x30 live mask.
const PED_POOL: usize = 0x0ABB_6918;
/// [field | example:430] Entity id inside CPed, as passed to `get_ped_metaped_data` at rva 0x2778569.
const PED_ENTITY_ID: usize = 0x9C;
/// [rva | example:103] Variation used when an item has no other valid one; same immediate in `build_handle`.
const DEFAULT_VAR: u32 = 0x44E2_1C90;
/// [menyoo-dx12 src/hook.rs `is_hidden_wear_var`; compared at rva 0x24B9204] Never a visible variation.
const HIDDEN_VAR: u32 = 0x026_594CD;

/// Item list layout, read from the game's loops at rva 0x24B9140..0x24B91C1 and 0x27A9AE2..0x27A9B15.
const DATA_COUNT: usize = 0x160;
const DATA_CHUNKS: usize = 0x168;
const SLOT_STRIDE: usize = 0x28;
const DEF_VAR: usize = 0x3C;
const DEF_ITEM: usize = 0x50;
const DEF_CAT: usize = 0x54;
/// The engine walks more than this only if the pointer is not what we think it is.
const MAX_COUNT: u32 = 192;

/// [menyoo-dx12 src/hook.rs `LOCKED_GROOMING_CAT_HASHES`, `HAIR_COLOR_TARGET_CATS`, rvas `metaped_cat_body*`]
/// Head, face, hair and body categories are never taken off a replica.
const KEEP_CATS: &[u32] = &[
    0x864B_03AE, 0x83BC_550A, 0x44D2_709F, 0x1A19_EE85, 0x129C_4311, 0x7C50_AD43, 0xA228_CC57, 0x83A6_64E7,
    0x378A_D10C, 0x80B6_FAB2, 0xEA24_B45E, 0x0EAF_8BBE, 0xDE72_533B, 0x96ED_AE5C, 0x53A1_EC2C, 0x2139_4AA2,
    0x4906_911C, 0xD206_FC24, 0x7D60_8C86, 0x3817_131D, 0x4492_5BFD, 0x560B_FB65, 0x2A7A_13A4, 0xC8BC_4E01,
    0xB2E7_C4A5,
];

/// (name, rva, first bytes). Each byte string occurs exactly once in `.text` of build 1794606036.
const SIGNATURES: &[(&str, usize, &[u8])] = &[
    // main_tick_callsite (rva 0xB0C9BD, example:659) matched on disk but is not listed: mods patch it.
    // [rva | example:1010] 18 call xrefs.
    ("get_ped_data", 0x00FE_83B0, &[0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D, 0x00, 0x00, 0x06, 0x00, 0x75, 0x34, 0x81, 0xE1, 0xFF, 0xFF, 0x01, 0x00, 0x0F, 0xAF, 0x0D, 0x01]),
    // [derived: callee at +0x56 of get_script_handle_for_entity (example:923)] reads, never creates.
    ("script_handle_of", 0x0512_AEA0, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x89, 0xD6, 0x40, 0xB7, 0x01, 0x41, 0x83, 0xF8]),
    // [rva | example:1049] 11 xrefs.
    ("get_metaped_type", 0x0279_9490, &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x31, 0xD2, 0x45, 0x31, 0xC0, 0x31, 0xF6, 0xE8, 0x6F, 0x63, 0x92]),
    // [rva | example:1052] 17 xrefs, called by build_handle.
    ("validate_item_var", 0x03E4_7940, &[0x56, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x44, 0x89, 0xC6, 0x89, 0xCB, 0xE8, 0x60, 0xE6, 0x21, 0xFC]),
    // [rva | example:1011] 20 xrefs.
    ("is_base_body_cat", 0x011D_6060, &[0x56, 0x0F, 0xB7, 0x15, 0x98, 0x07, 0x98, 0x09, 0x48, 0x85, 0xD2, 0x74, 0x4F, 0x4C, 0x8B, 0x05]),
];

type FnPedData = unsafe extern "system" fn(u32) -> usize;
type FnHandleOf = unsafe extern "system" fn(usize, *mut ScriptHandle, u32);
type FnPedType = unsafe extern "system" fn(u64) -> u8;
type FnValidate = unsafe extern "system" fn(u8, u32, u32) -> u8;
type FnIsBase = unsafe extern "system" fn(u32) -> u8;

#[repr(C, align(16))]
struct ScriptHandle([u64; 2]);

/// A read that fails returns `None` instead of faulting.
pub(crate) fn read<T: Copy + Default>(addr: usize) -> Option<T> {
    if addr < 0x1_0000 || addr >= 0x7FFF_FFFF_0000 {
        return None;
    }
    let mut out = T::default();
    let mut got = 0usize;
    let size = std::mem::size_of::<T>();
    // SAFETY: the destination is a local of exactly `size` bytes; the source is checked by the kernel.
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            (&mut out as *mut T).cast(),
            size,
            Some(&mut got),
        )
        .ok()?;
    }
    (got == size).then_some(out)
}

pub(crate) struct Game {
    base: usize,
    ped_data: FnPedData,
    handle_of: FnHandleOf,
    ped_type: FnPedType,
    validate: FnValidate,
    is_base: FnIsBase,
}

struct Worn {
    items: Vec<Item>,
    complete: bool,
}

impl Game {
    pub(crate) fn open(base: usize) -> Result<Self, String> {
        let pe = read::<u32>(base + 0x3C).map(|o| base + o as usize).ok_or("image header unreadable")?;
        if read::<u32>(pe) != Some(0x0000_4550) {
            return Err("no PE header at the game base".into());
        }
        let stamp = read::<u32>(pe + 8).unwrap_or(0);
        let size = read::<u32>(pe + 0x50).unwrap_or(0);
        if stamp != STAMP || size != IMAGE_SIZE {
            return Err(format!("game image is {stamp:08X}/{size:X}, expected {STAMP:08X}/{IMAGE_SIZE:X}"));
        }
        for (name, rva, bytes) in SIGNATURES {
            for (i, want) in bytes.iter().enumerate() {
                if read::<u8>(base + rva + i) != Some(*want) {
                    return Err(format!("{name} does not match at rva 0x{rva:X} (patched or hooked)"));
                }
            }
        }
        let at = |name: &str| {
            SIGNATURES
                .iter()
                .find(|s| s.0 == name)
                .map(|s| (base + s.1) as *const ())
                .ok_or_else(|| format!("no signature for {name}"))
        };
        // SAFETY: each pointer is a function entry whose bytes were just matched; the signatures of
        // the types were read from the disassembly of the same build.
        unsafe {
            use std::mem::transmute as t;
            Ok(Self {
                base,
                ped_data: t::<*const (), FnPedData>(at("get_ped_data")?),
                handle_of: t::<*const (), FnHandleOf>(at("script_handle_of")?),
                ped_type: t::<*const (), FnPedType>(at("get_metaped_type")?),
                validate: t::<*const (), FnValidate>(at("validate_item_var")?),
                is_base: t::<*const (), FnIsBase>(at("is_base_body_cat")?),
            })
        }
    }

    pub(crate) fn base(&self) -> usize {
        self.base
    }

    pub(crate) fn in_image(&self, addr: usize) -> bool {
        addr >= self.base && addr < self.base + IMAGE_SIZE as usize
    }

    /// The player's CPed*, when it is the ped behind `handle`.
    pub(crate) unsafe fn local_ped(&self, handle: [u64; 2]) -> Option<usize> {
        let ped = read::<usize>(self.base + LOCAL_PED).filter(|&p| p != 0)?;
        (self.script_handle(ped) == handle).then_some(ped)
    }

    unsafe fn script_handle(&self, ped: usize) -> [u64; 2] {
        let mut h = ScriptHandle([0; 2]);
        (self.handle_of)(ped, &mut h, 2);
        h.0
    }

    /// `(pool storage, element size, capacity, flags, mask)`.
    fn pool(&self) -> Result<(usize, usize, usize, usize, u32), &'static str> {
        let pool = read::<usize>(self.base + PED_POOL).ok_or("ped pool unreadable")?;
        let storage = read::<usize>(pool).ok_or("ped pool storage unreadable")?;
        let elem = read::<u32>(pool + 8).ok_or("ped pool element size unreadable")? as usize;
        let cap = read::<u32>(pool + 0xC).ok_or("ped pool capacity unreadable")? as usize;
        let flags = read::<usize>(pool + 0x28).ok_or("ped pool flags unreadable")?;
        let mask = read::<u32>(pool + 0x30).ok_or("ped pool mask unreadable")?;
        if storage < 0x1_0000 || !(0x100..=0x4_0000).contains(&elem) || !(1..=8192).contains(&cap) || mask == 0 {
            return Err("ped pool layout is implausible");
        }
        Ok((storage, elem, cap, flags, mask))
    }

    fn slot_live(flags: usize, mask: u32, i: usize) -> bool {
        read::<u32>(flags + i * 4).is_some_and(|f| f & mask == mask)
    }

    /// The CPed* behind a script handle, by walking the pool.
    pub(crate) unsafe fn find_ped(&self, handle: [u64; 2]) -> Result<Option<usize>, &'static str> {
        let (storage, elem, cap, flags, mask) = self.pool()?;
        for i in 0..cap {
            if !Self::slot_live(flags, mask, i) {
                continue;
            }
            let ped = storage + i * elem;
            if self.script_handle(ped) == handle {
                return Ok(Some(ped));
            }
        }
        Ok(None)
    }

    /// Still the same live ped as when it was found.
    unsafe fn same_ped(&self, ptr: usize, handle: [u64; 2]) -> bool {
        let Ok((storage, elem, cap, flags, mask)) = self.pool() else { return false };
        let Some(off) = ptr.checked_sub(storage) else { return false };
        off % elem == 0 && off / elem < cap && Self::slot_live(flags, mask, off / elem) && self.script_handle(ptr) == handle
    }

    unsafe fn variation(&self, kind: u8, item: u32, wanted: &[u32]) -> Option<(u8, u32)> {
        [kind, 0].iter().find_map(|&k| {
            wanted
                .iter()
                .copied()
                .find(|&v| v != 0 && v != HIDDEN_VAR && (self.validate)(k, item, v) != 0)
                .map(|v| (k, v))
        })
    }

    /// `Ok(None)` while the ped has no clothing data yet; the item list may be empty.
    unsafe fn worn(&self, ped: usize, kind: u8) -> Result<Option<Worn>, &'static str> {
        let id = read::<u32>(ped + PED_ENTITY_ID).ok_or("ped entity id unreadable")?;
        let data = (self.ped_data)(id);
        if data == 0 {
            return Ok(None);
        }
        let count = read::<u32>(data + DATA_COUNT).ok_or("item count unreadable")?;
        if count > MAX_COUNT {
            return Err("item count is implausible");
        }
        let mut out = Worn { items: Vec::new(), complete: true };
        for i in 0..count as usize {
            let chunk = read::<usize>(data + DATA_CHUNKS + (i / 3) * 8).ok_or("item chunk unreadable")?;
            if chunk == 0 {
                continue;
            }
            let slot = chunk + (i % 3) * SLOT_STRIDE;
            let def = read::<usize>(slot).ok_or("item slot unreadable")?;
            if def == 0 {
                continue;
            }
            let item = read::<u32>(def + DEF_ITEM).ok_or("item hash unreadable")?;
            let cat = read::<u32>(def + DEF_CAT).ok_or("item category unreadable")?;
            if item == 0 || out.items.iter().any(|x| x.item == item) {
                continue;
            }
            let meta = read::<usize>(slot + 8).ok_or("item handle unreadable")?;
            let chosen = if meta == 0 { 0 } else { read::<u32>(meta + 4).ok_or("item variation unreadable")? };
            let asset = read::<u32>(def + DEF_VAR).ok_or("item default variation unreadable")?;
            match self.variation(kind, item, &[chosen, asset, DEFAULT_VAR]) {
                Some((_, var)) if out.items.len() < MAX_ITEMS => out.items.push(Item { item, var, cat }),
                _ => out.complete = false,
            }
        }
        Ok(Some(out))
    }

}

pub struct Replica {
    pub id: Uuid,
    pub ped: [u64; 2],
    pub model: u64,
}

/// What the outfit natives did with one replica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dress {
    Applied,
    /// The game returned no collection or refused the apply.
    Refused,
    /// A native is missing; the reason was logged by the caller.
    Unavailable,
}

#[derive(Default)]
enum Status {
    #[default]
    Unchecked,
    Ready(Game),
    Off,
}

#[derive(Default)]
pub struct ClothingSync {
    status: Status,
    next_capture_ms: u64,
    done: HashMap<Uuid, ([u64; 2], u64)>,
    retry_at: HashMap<Uuid, u64>,
    /// Why the last capture produced nothing, so each reason is logged once.
    capture_miss: &'static str,
}

const CAPTURE_MS: u64 = 2000;
const RETRY_MS: u64 = 2000;

fn digest(c: &Clothes) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    c.model.hash(&mut h);
    c.complete.hash(&mut h);
    for i in &c.items {
        (i.item, i.var, i.cat).hash(&mut h);
    }
    h.finish()
}

impl ClothingSync {
    /// Once per frame while connected. `base` is ViceHook's `getGameBase`.
    ///
    /// # Safety
    /// Game script thread only.
    pub unsafe fn tick(
        &mut self,
        now: u64,
        base: usize,
        me: [u64; 2],
        my_model: fn() -> u64,
        replicas: &[Replica],
        dress: &dyn Fn([u64; 2], &[u32], &[Item]) -> Dress,
    ) {
        if matches!(self.status, Status::Unchecked) && base != 0 && me != [0, 0] {
            self.status = match Game::open(base) {
                Ok(g) => {
                    crate::log_line("clothing sync: game image and signatures verified");
                    Status::Ready(g)
                }
                Err(e) => {
                    crate::log_line(&format!("clothing sync disabled: {e}"));
                    Status::Off
                }
            };
        }
        if let Err(e) = self.run(now, me, my_model, replicas, dress) {
            crate::log_line(&format!("clothing sync disabled: {e}"));
            self.status = Status::Off;
        }
    }

    /// Reads the local ped's items and queues them when they changed; `Ok(Some(why))` when there
    /// is nothing to send.
    unsafe fn capture(
        game: &Game,
        me: [u64; 2],
        my_model: fn() -> u64,
    ) -> Result<Option<&'static str>, &'static str> {
        let ptr = read::<usize>(game.base + LOCAL_PED).ok_or("local ped pointer unreadable")?;
        if ptr == 0 || me == [0, 0] {
            return Ok(Some("no local ped yet"));
        }
        let handle = game.script_handle(ptr);
        if handle == [0, 0] {
            return Ok(Some("local ped has no script handle yet"));
        }
        if handle != me {
            return Err("local ped pointer does not match PLAYER_PED_ID");
        }
        let model = my_model();
        if model == 0 {
            return Ok(Some("player model unknown"));
        }
        let kind = (game.ped_type)(model);
        let Some(w) = game.worn(ptr, kind)? else { return Ok(Some("no clothing data yet")) };
        if w.items.is_empty() {
            return Ok(Some(if w.complete { "item list is empty" } else { "no item passed validation" }));
        }
        let (count, complete) = (w.items.len(), w.complete);
        let Some(wire) = (Clothes { model, complete, items: w.items }).encode() else {
            return Ok(Some("encode failed"));
        };
        let Ok(mut last) = crate::LOCAL_CLOTHES.lock() else { return Ok(Some("local outfit store poisoned")) };
        if last.as_ref() != Some(&wire) {
            *last = Some(wire.clone());
            drop(last);
            crate::queue_outbound_lua_event(crate::outfit::EVENT.into(), wire);
            crate::log_line(&format!("clothing sync: captured {count} items complete={complete}, queued"));
        }
        Ok(None)
    }

    unsafe fn run(
        &mut self,
        now: u64,
        me: [u64; 2],
        my_model: fn() -> u64,
        replicas: &[Replica],
        dress: &dyn Fn([u64; 2], &[u32], &[Item]) -> Dress,
    ) -> Result<(), &'static str> {
        let Status::Ready(game) = &self.status else { return Ok(()) };

        if now >= self.next_capture_ms {
            self.next_capture_ms = now + CAPTURE_MS;
            let miss = crate::vicehook::timed("clothing_capture", || unsafe { Self::capture(game, me, my_model) })?;
            match miss {
                Some(why) if why != self.capture_miss => {
                    crate::log_line(&format!("clothing sync: nothing captured: {why}"));
                    self.capture_miss = why;
                }
                Some(_) => {}
                None => self.capture_miss = "",
            }
        }

        self.done.retain(|id, _| replicas.iter().any(|r| r.id == *id));
        for r in replicas {
            if self.retry_at.get(&r.id).is_some_and(|&t| now < t) {
                continue;
            }
            let Some(clothes) = crate::peer_clothes(r.id) else { continue };
            let digest = digest(&clothes);
            if !clothes.fits(r.model) || self.done.get(&r.id) == Some(&(r.ped, digest)) {
                continue;
            }
            self.retry_at.insert(r.id, now + RETRY_MS);
            let Some(ptr) = game.find_ped(r.ped)? else { continue };
            let kind = (game.ped_type)(clothes.model);
            let Some(have) = game.worn(ptr, kind)?.filter(|w| !w.items.is_empty()) else { continue };
            let complete = clothes.complete && have.complete;
            // Head, face, hair and body categories are never stripped.
            let keep = |cat: u32| KEEP_CATS.contains(&cat) || (game.is_base)(cat) != 0;
            // Planned on the peer's full list, so an item that fails validation still protects its category.
            let (remove, add) = dress_plan(&have.items, &clothes.items, complete, keep);
            let add: Vec<Item> = add
                .iter()
                .filter_map(|w| {
                    let (_, var) = game.variation(kind, w.item, &[w.var, DEFAULT_VAR])?;
                    Some(Item { var, ..*w })
                })
                .collect();
            if !remove.is_empty() || !add.is_empty() {
                if !game.same_ped(ptr, r.ped) {
                    continue;
                }
                match dress(r.ped, &remove, &add) {
                    Dress::Applied => {}
                    Dress::Refused => {
                        crate::log_line(&format!("clothing sync: the game refused the outfit of peer {}", r.id))
                    }
                    Dress::Unavailable => return Err("an outfit native is missing"),
                }
            }
            self.done.insert(r.id, (r.ped, digest));
            break;
        }
        Ok(())
    }
}
