//! Character design: the clothes the game itself knows, sorted into styles and colours for the player's
//! gender, and worn on the local ped through the outfit natives (`dress`, see `dress_ped_native` in lib.rs).
//! Friends see the result through the clothing sync, which reads the ped a moment later.
//!
//! Provenance: build 1794606036 (PE timestamp 0x6AF783D4) | table rvas from menyoo-dx12
//! `g_metaped_item_catalog_count` / `g_metaped_item_catalogs`, seen used by `metaped_lookup_item` at rva
//! 0x65FB0 | entry and tag layout read from rva 0x874560 and 0x3E49960 | read live 2026-12-24: 24031 entries,
//! 10235 of 10262 known wardrobe pieces present, gender tag right for every one of 1800 sampled.
//! `Game::open` refuses any other build, so none of this is read there.

use crate::clothing::{is_whole, read, read_bytes, Dress, Game, DEFAULT_VAR, HIDDEN_VAR};
use crate::outfit::{dress_as, dress_plan, parse_clothes, Clothes, Item};
use crate::packs::{Store, CATALOGS};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Mutex;

/// [rva | build 1794606036 | menyoo-dx12 | verified live 2026-12-24] Table count (u16), before the pointer to them.
const CATALOG_COUNT: usize = 0x0AB5_66BC;
const CATALOG_ITEM_COUNT: usize = 0x0C;
const CATALOG_ITEMS: usize = 0x10;
/// The table grows while the world streams (19827, 21240, 24031 seen); far more than that is a wrong pointer.
const MAX_ENTRIES: u32 = 200_000;

const ENTRY: usize = 0x58;
const ENTRY_PARENT: usize = 0x04;
const ENTRY_VAR_COUNT: usize = 0x0C;
const ENTRY_VARS: usize = 0x10;
const ENTRY_CAT: usize = 0x18;
const ENTRY_TAGS: usize = 0x30;
const ENTRY_TAG_COUNT: usize = 0x38;
const VAR: usize = 0xB8;
const TAG: usize = 24;
const TAG_VALUE_COUNT: usize = 0x0C;
const TAG_VALUES: usize = 0x10;
/// Which bodies a piece is made for; its values are joaat "male" and "female". The key's own name is unknown.
const TAG_GENDER: u32 = 0x3A57_A0FC;
/// Pieces inherit tags from their parent; real chains are two or three long.
const MAX_CHAIN: usize = 8;

const fn joaat(s: &[u8]) -> u32 {
    let mut h = 0u32;
    let mut i = 0;
    while i < s.len() {
        h = h.wrapping_add(s[i] as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

const MALE: u32 = joaat(b"male");
const FEMALE: u32 = joaat(b"female");
const _: () = assert!(MALE == 0x1C2B_2213 && FEMALE == 0x6D15_5A1B);
// Category names whose hash was found in the live table.
const _: () = assert!(joaat(b"hats") == 0x9925_C067 && joaat(b"shoes") == 0xD7C6_BADD && joaat(b"pants") == 0x1D4C_528A);

struct SlotDef {
    id: &'static str,
    cats: &'static [u32],
    /// Can be worn as nothing.
    removable: bool,
}

const TOP: usize = 5;
const JACKET: usize = 6;
const BOTTOM: usize = 7;
const DRESS: usize = 8;

const SLOTS: [SlotDef; 13] = [
    SlotDef { id: "hair", cats: &[joaat(b"hair")], removable: false },
    SlotDef { id: "beard", cats: &[joaat(b"beard"), joaat(b"mustache"), joaat(b"stubble")], removable: true },
    SlotDef { id: "hat", cats: &[joaat(b"hats")], removable: true },
    SlotDef { id: "glasses", cats: &[joaat(b"shades")], removable: true },
    SlotDef { id: "mask", cats: &[joaat(b"masks")], removable: true },
    SlotDef {
        id: "top",
        cats: &[joaat(b"tshirts"), joaat(b"tanktops"), joaat(b"shirts"), joaat(b"sweatshirts")],
        removable: false,
    },
    SlotDef { id: "jacket", cats: &[joaat(b"jackets"), joaat(b"hoodies"), joaat(b"vests")], removable: true },
    SlotDef { id: "bottom", cats: &[joaat(b"pants"), joaat(b"shorts"), joaat(b"skirts")], removable: false },
    SlotDef { id: "dress", cats: &[joaat(b"dress")], removable: true },
    SlotDef { id: "shoes", cats: &[joaat(b"shoes"), joaat(b"boots")], removable: false },
    SlotDef { id: "gloves", cats: &[joaat(b"gloves")], removable: true },
    SlotDef { id: "watch", cats: &[joaat(b"watches")], removable: true },
    // 0xCB9390D3: a category whose pieces are all named as bags; its own name is unknown.
    SlotDef { id: "bag", cats: &[joaat(b"backpacks"), 0xCB93_90D3], removable: true },
];

fn slot_of(cat: u32) -> Option<usize> {
    SLOTS.iter().position(|s| s.cats.contains(&cat))
}

/// One wearable piece as the table describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Piece {
    item: u32,
    parent: u32,
    cat: u32,
    male: bool,
    female: bool,
    vars: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Entry {
    parent: u32,
    cat: u32,
    var_count: u32,
    vars: usize,
    tag_count: u16,
    tags: usize,
}

fn at<const N: usize>(b: &[u8], off: usize) -> [u8; N] {
    b[off..off + N].try_into().unwrap()
}

/// `blob` is the entry array as copied out of the game; a cut-off last entry is ignored.
fn entries(blob: &[u8]) -> HashMap<u32, Entry> {
    blob.chunks_exact(ENTRY)
        .map(|e| {
            let entry = Entry {
                parent: u32::from_le_bytes(at(e, ENTRY_PARENT)),
                cat: u32::from_le_bytes(at(e, ENTRY_CAT)),
                var_count: u32::from_le_bytes(at(e, ENTRY_VAR_COUNT)),
                vars: u64::from_le_bytes(at(e, ENTRY_VARS)) as usize,
                tag_count: u16::from_le_bytes(at(e, ENTRY_TAG_COUNT)),
                tags: u64::from_le_bytes(at(e, ENTRY_TAGS)) as usize,
            };
            (u32::from_le_bytes(at(e, 0)), entry)
        })
        .collect()
}

/// (male, female) as the entry itself says it, `None` when it leaves that to its parent.
fn own_gender(e: &Entry, get: &impl Fn(usize, usize) -> Option<Vec<u8>>) -> Option<(bool, bool)> {
    if e.tag_count == 0 || e.tag_count > 64 {
        return None;
    }
    let tags = get(e.tags, usize::from(e.tag_count) * TAG)?;
    let tag = tags.chunks_exact(TAG).find(|t| u32::from_le_bytes(at(t, 0)) == TAG_GENDER)?;
    let count = u32::from_le_bytes(at(tag, TAG_VALUE_COUNT)) as usize;
    if count == 0 || count > 32 {
        return None;
    }
    let values = get(u64::from_le_bytes(at(tag, TAG_VALUES)) as usize, count * 4)?;
    let has = |want: u32| values.chunks_exact(4).any(|v| u32::from_le_bytes(at(v, 0)) == want);
    Some((has(MALE), has(FEMALE)))
}

/// The wearable pieces of the slots above. An entry that others inherit from is a group, not a piece.
fn pieces(all: &HashMap<u32, Entry>, get: &impl Fn(usize, usize) -> Option<Vec<u8>>) -> Vec<Piece> {
    let groups: std::collections::HashSet<u32> = all.values().map(|e| e.parent).collect();
    let mut known: HashMap<u32, Option<(bool, bool)>> = HashMap::new();
    let mut out = Vec::new();
    for (&item, e) in all {
        if item == 0 || groups.contains(&item) || slot_of(e.cat).is_none() {
            continue;
        }
        let mut gender = None;
        let mut next = item;
        for _ in 0..MAX_CHAIN {
            let Some(step) = all.get(&next) else { break };
            gender = *known.entry(next).or_insert_with(|| own_gender(step, get));
            if gender.is_some() {
                break;
            }
            next = step.parent;
        }
        let Some((male, female)) = gender else { continue };
        let vars = match e.var_count {
            n @ 1..=64 => (0..n as usize)
                .filter_map(|i| get(e.vars + i * VAR, 4).map(|b| u32::from_le_bytes(at(&b, 0))))
                .filter(|&v| v != 0 && v != HIDDEN_VAR)
                .collect(),
            _ => Vec::new(),
        };
        out.push(Piece { item, parent: e.parent, cat: e.cat, male, female, vars });
    }
    out
}

/// Every piece the game knows at this moment, and which of them are only there because of somebody around.
struct Catalog {
    pieces: Vec<Piece>,
    store: Option<Store>,
}

fn read_table(base: usize) -> Result<Catalog, &'static str> {
    if read::<u16>(base + CATALOG_COUNT).unwrap_or(0) == 0 {
        return Err("the clothing table is empty");
    }
    let catalog = read::<usize>(base + CATALOGS).ok_or("clothing table pointer unreadable")?;
    let count = read::<u32>(catalog + CATALOG_ITEM_COUNT).ok_or("clothing table size unreadable")?;
    let items = read::<usize>(catalog + CATALOG_ITEMS).ok_or("clothing table entries unreadable")?;
    if count == 0 || count > MAX_ENTRIES {
        return Err("clothing table size is implausible");
    }
    let blob = read_bytes(items, count as usize * ENTRY).ok_or("clothing table moved while being read")?;
    let found = pieces(&entries(&blob), &read_bytes);
    if found.is_empty() {
        return Err("no wearable piece found");
    }
    Ok(Catalog { pieces: found, store: Store::read(base) })
}

/// Pieces of one cut: same parent, different colour or print. A piece without a parent stands alone.
type Style = Vec<Item>;

/// Styles per slot for one gender. The order is by hash, so it is the same every time the page opens.
fn styles(mut fits: Vec<(Piece, u32)>) -> Vec<Vec<Style>> {
    fits.sort_by_key(|(p, _)| {
        let slot = slot_of(p.cat).unwrap_or(SLOTS.len());
        let kind = SLOTS.get(slot).and_then(|s| s.cats.iter().position(|&c| c == p.cat));
        (slot, kind, if p.parent == 0 { p.item } else { p.parent }, p.item)
    });
    let mut out: Vec<Vec<Style>> = SLOTS.iter().map(|_| Vec::new()).collect();
    let mut last = None;
    for (p, var) in fits {
        let Some(slot) = slot_of(p.cat) else { continue };
        let key = (slot, p.cat, p.parent, if p.parent == 0 { p.item } else { 0 });
        if last != Some(key) {
            out[slot].push(Vec::new());
            last = Some(key);
        }
        if let Some(style) = out[slot].last_mut() {
            style.push(Item { item: p.item, var, cat: p.cat });
        }
    }
    out
}

/// The piece at a style and colour (1-based), or the next one the game still has. Those found gone leave the list.
fn pick_live(styles: &mut Vec<Style>, style: usize, color: usize, has: &dyn Fn(&Item) -> bool) -> Option<Item> {
    let (s0, c0) = (style.checked_sub(1)?, color.checked_sub(1)?);
    styles.get(s0)?.get(c0)?;
    let mut gone = Vec::new();
    let mut found = None;
    'all: for step in 0..styles.len() {
        let s = &styles[(s0 + step) % styles.len()];
        let from = if step == 0 { c0 } else { 0 };
        for i in 0..s.len() {
            let piece = s[(from + i) % s.len()];
            if has(&piece) {
                found = Some(piece);
                break 'all;
            }
            gone.push(piece.item);
        }
    }
    if !gone.is_empty() {
        for s in styles.iter_mut() {
            s.retain(|p| !gone.contains(&p.item));
        }
        styles.retain(|s| !s.is_empty());
    }
    found
}

fn worn_in(worn: &[Item], slot: usize) -> Option<Item> {
    worn.iter().copied().find(|i| slot_of(i.cat) == Some(slot))
}

/// What the ped wears after putting `pick` (or nothing) into `slot`. A dress stands for top, jacket and
/// bottom; taking it off, or putting one of those on, brings back `usual` for what would be left bare.
fn after(worn: &[Item], slot: usize, pick: Option<Item>, usual: &dyn Fn(usize) -> Option<Item>) -> Vec<Item> {
    let had_dress = worn_in(worn, DRESS).is_some();
    let gone: &[usize] = match (slot, pick) {
        (DRESS, Some(_)) => &[TOP, JACKET, BOTTOM, DRESS],
        (TOP | BOTTOM, _) => &[DRESS],
        _ => &[],
    };
    let mut out: Vec<Item> = worn
        .iter()
        .copied()
        .filter(|i| slot_of(i.cat).is_none_or(|s| s != slot && !gone.contains(&s)))
        .collect();
    out.extend(pick);
    if had_dress && worn_in(&out, DRESS).is_none() {
        for part in [TOP, BOTTOM] {
            if worn_in(&out, part).is_none() {
                out.extend(usual(part));
            }
        }
    }
    out
}

/// Only what this page can put on is ever taken off.
fn keep(cat: u32) -> bool {
    slot_of(cat).is_none()
}

pub struct SlotView {
    pub id: &'static str,
    /// Counts, and the 1-based place of what is worn; 0 when nothing, or a piece the page does not list.
    pub styles: usize,
    pub style: usize,
    pub colors: usize,
    pub color: usize,
    pub removable: bool,
}

struct Page {
    model: u64,
    before: Vec<Item>,
    worn: Vec<Item>,
    usual: HashMap<usize, Item>,
    styles: Vec<Vec<Style>>,
}

impl Page {
    fn view(&self) -> Vec<SlotView> {
        SLOTS
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.styles[*i].is_empty())
            .map(|(i, def)| {
                let on = worn_in(&self.worn, i);
                let place = on.and_then(|w| {
                    self.styles[i].iter().enumerate().find_map(|(s, style)| {
                        style.iter().position(|p| p.item == w.item).map(|c| (s + 1, c + 1, style.len()))
                    })
                });
                let (style, color, colors) = place.unwrap_or((0, 0, 0));
                SlotView { id: def.id, styles: self.styles[i].len(), style, colors, color, removable: def.removable }
            })
            .collect()
    }

    fn pick(&self, slot: usize, style: usize, color: usize) -> Option<Item> {
        self.styles[slot].get(style.checked_sub(1)?)?.get(color.checked_sub(1)?).copied()
    }

    fn usual(&self, slot: usize) -> Option<Item> {
        self.usual.get(&slot).copied().or_else(|| self.pick(slot, 1, 1))
    }
}

type Table = Result<Catalog, &'static str>;

enum Stage {
    Closed,
    Reading(Receiver<Table>),
    /// The game is asked about a few hundred pieces a frame.
    Checking { left: Vec<Piece>, fits: Vec<(Piece, u32)>, model: u64, kind: u8, worn: Vec<Item> },
    Open(Page),
}

struct Wardrobe {
    game: Option<Result<Game, ()>>,
    stage: Stage,
    wish: Wish,
}

static WARDROBE: Mutex<Wardrobe> = Mutex::new(Wardrobe { game: None, stage: Stage::Closed, wish: Wish::new() });
const CHECKS_PER_FRAME: usize = 600;

pub type Dresser<'a> = &'a dyn Fn([u64; 2], &[u32], &[Item]) -> Dress;

/// Starts reading the clothing table; false when this game build is not the known one.
///
/// # Safety
/// Game script thread only, like everything below. `base` is ViceHook's `getGameBase`.
pub unsafe fn open(base: usize) -> bool {
    let Ok(mut w) = WARDROBE.lock() else { return false };
    let game = w.game.get_or_insert_with(|| {
        Game::open(base).map_err(|e| crate::log_line(&format!("character design is off: {e}")))
    });
    if game.is_err() {
        return false;
    }
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let found = read_table(base);
        if let Ok(f) = &found {
            crate::log_line(&format!(
                "character design: {} pieces read in {} ms, {} are borrowed",
                f.pieces.len(),
                started.elapsed().as_millis(),
                f.store.as_ref().map_or("nobody knows which".into(), |s| s.borrowed().to_string())
            ));
        }
        let _ = tx.send(found);
    });
    w.stage = Stage::Reading(rx);
    true
}

pub fn close() {
    if let Ok(mut w) = WARDROBE.lock() {
        w.stage = Stage::Closed;
    }
}

/// Which body the worn pieces are made for: male, unless more of them are for women only.
fn is_female(worn: &[Item], all: &[Piece]) -> bool {
    let (mut male, mut female) = (0, 0);
    for p in all.iter().filter(|p| worn.iter().any(|w| w.item == p.item)) {
        male += usize::from(p.male && !p.female);
        female += usize::from(p.female && !p.male);
    }
    female > male
}

/// The table, once it is read and there is a body to use it on. It comes only once: not taken out before that.
fn table_for<P>(body: Option<P>, table: &Receiver<Table>) -> Result<Option<(P, Catalog)>, &'static str> {
    let Some(body) = body else { return Ok(None) };
    match table.try_recv() {
        Ok(found) => found.map(|all| Some((body, all))),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err("reading the clothing table stopped"),
    }
}

/// `Ok(None)` while still reading. An error closes the page.
pub unsafe fn slots(me: [u64; 2], model: u64, dressing: bool) -> Result<Option<Vec<SlotView>>, &'static str> {
    let Ok(mut w) = WARDROBE.lock() else { return Err("the page's store is broken") };
    let Wardrobe { game: Some(Ok(game)), stage, .. } = &mut *w else { return Err("not opened") };
    match stage {
        Stage::Closed => return Err("not opened"),
        Stage::Open(page) => return Ok(Some(page.view())),
        // What is worn is only known once a kept look has arrived.
        Stage::Reading(_) if dressing => {}
        Stage::Reading(rx) => {
            let Some((ped, Catalog { pieces: mut all, store })) = table_for(game.local_ped(me), rx)? else {
                return Ok(None);
            };
            let kind = game.ped_type(model);
            let Some(worn) = game.worn(ped, kind)?.map(|w| w.items).filter(|i| !i.is_empty()) else {
                return Err("the character's clothes cannot be read");
            };
            let female = is_female(&worn, &all);
            all.retain(|p| if female { p.female } else { p.male });
            // A passer-by's clothes go when they go, and a friend never sees them.
            if let Some(store) = &store {
                let ids: Vec<u32> = worn.iter().map(|i| i.item).collect();
                let lasting = store.lasting(&ids);
                all.retain(|p| lasting(p.item));
            }
            *stage = Stage::Checking { left: all, fits: Vec::new(), model, kind, worn };
        }
        Stage::Checking { left, fits, model, kind, worn } => {
            for _ in 0..CHECKS_PER_FRAME {
                let Some(p) = left.pop() else { break };
                let wanted: Vec<u32> = std::iter::once(DEFAULT_VAR).chain(p.vars.iter().copied()).collect();
                if let Some((_, var)) = game.variation(*kind, p.item, &wanted) {
                    fits.push((p, var));
                }
            }
            if left.is_empty() {
                let styles = styles(std::mem::take(fits));
                let worn = std::mem::take(worn);
                let usual = worn.iter().filter_map(|i| Some((slot_of(i.cat)?, *i))).collect();
                let counts: Vec<String> = SLOTS
                    .iter()
                    .zip(&styles)
                    .map(|(s, l)| format!("{} {}/{}", s.id, l.len(), l.iter().map(Vec::len).sum::<usize>()))
                    .collect();
                crate::log_line(&format!("character design: styles/pieces {}", counts.join(", ")));
                *stage = Stage::Open(Page { model: *model, before: worn.clone(), worn, usual, styles });
            }
        }
    }
    Ok(None)
}

unsafe fn change(page: &mut Page, me: [u64; 2], want: Vec<Item>, dress: Dresser) -> bool {
    let (remove, add) = dress_plan(&page.worn, &want, true, keep);
    if (!remove.is_empty() || !add.is_empty()) && dress(me, &remove, &add) != Dress::Queued {
        return false;
    }
    page.worn = want;
    true
}

/// Puts the given style and colour (1-based) into a slot; style 0 takes the slot off.
pub unsafe fn wear(me: [u64; 2], model: u64, slot: &str, style: usize, color: usize, dress: Dresser) -> bool {
    let Ok(mut w) = WARDROBE.lock() else { return false };
    let Wardrobe { game: Some(Ok(game)), stage: Stage::Open(page), .. } = &mut *w else { return false };
    let Some(slot) = SLOTS.iter().position(|s| s.id == slot).filter(|_| page.model == model) else { return false };
    let kind = game.ped_type(model);
    let pick = pick_live(&mut page.styles[slot], style, color, &|p| game.variation(kind, p.item, &[p.var]).is_some());
    if pick.is_none() && !(style == 0 && SLOTS[slot].removable) {
        return false;
    }
    let want = after(&page.worn, slot, pick, &|s| page.usual(s));
    if !change(page, me, want, dress) {
        return false;
    }
    if let Some(p) = pick {
        page.usual.insert(slot, p);
    }
    true
}

/// Back to what was worn when the page opened.
pub unsafe fn undo(me: [u64; 2], model: u64, dress: Dresser) -> bool {
    let Ok(mut w) = WARDROBE.lock() else { return false };
    let Stage::Open(page) = &mut w.stage else { return false };
    let before = page.before.clone();
    page.model == model && change(page, me, before, dress)
}

/// The look as text, in the form the clothing sync sends (see `outfit::Clothes`), to be kept by the server.
pub fn look() -> Option<String> {
    let w = WARDROBE.lock().ok()?;
    let Stage::Open(page) = &w.stage else { return None };
    Clothes { model: page.model, complete: true, items: page.worn.clone() }.encode()
}

/// The same change is tried this many times.
const MAX_TRIES: u8 = 3;
/// From the end of a change until the ped is read again: what was put on may not show at once.
const SETTLE_MS: u64 = 900;
/// A look asked for again after this long is a new wish, not the old one still waiting.
const NEW_WISH_MS: u64 = 5_000;
/// The same once the tries are used up: nothing is on its way any more that a long frame could cut off.
const NEW_WISH_AFTER_NONE_MS: u64 = 1_500;
/// The game may not know a piece for a moment; one it refuses this often it does not take at all.
const REFUSED_FOR_GOOD: usize = 2;

/// The kept look that is being put on, and what came of it so far.
struct Wish {
    ped: [u64; 2],
    look: String,
    asked_ms: u64,
    /// The ped is not dressed again before this.
    quiet_ms: u64,
    plan: (Vec<u32>, Vec<Item>),
    tries: u8,
    /// What the ped wore before the first try.
    before: Vec<Item>,
    /// Pieces the game did not take, once for every time.
    refused: Vec<Item>,
}

impl Wish {
    const fn new() -> Self {
        Self {
            ped: [0, 0],
            look: String::new(),
            asked_ms: 0,
            quiet_ms: 0,
            plan: (Vec::new(), Vec::new()),
            tries: 0,
            before: Vec::new(),
            refused: Vec::new(),
        }
    }

    /// Every time a look is asked for. False while a change of the ped's clothes is on its way.
    fn ask(&mut self, ped: [u64; 2], look: &str, dressing: bool, now: u64) -> bool {
        let pause = if self.tries > MAX_TRIES { NEW_WISH_AFTER_NONE_MS } else { NEW_WISH_MS };
        if self.ped != ped || self.look != look || now.saturating_sub(self.asked_ms) > pause {
            *self = Self { ped, look: look.into(), ..Self::new() };
        }
        self.asked_ms = now;
        if dressing {
            self.quiet_ms = now + SETTLE_MS;
        }
        !dressing
    }

    /// What [`put_on`] answers for a ped that wears `have`. Asks for the change when it is time for a try.
    fn answer(
        &mut self,
        have: &[Item],
        want: &Clothes,
        keep: impl Fn(u32) -> bool,
        here: impl Fn(&Item) -> Option<Item>,
        dress: Dresser,
        now: u64,
    ) -> Option<bool> {
        if self.before.is_empty() && now >= self.quiet_ms {
            self.before = have.to_vec();
        }
        let taken = |i: &Item| {
            self.refused.iter().filter(|r| (r.item, r.var) == (i.item, i.var)).count() < REFUSED_FOR_GOOD
        };
        let here = |i: &Item| if have.contains(i) { Some(*i) } else { here(i).filter(taken) };
        let mut items = want.items.clone();
        items.extend(stand_ins(&self.before, &want.items, here));
        let (mut remove, add) = dress_as(have, &items, want.complete, keep, here);
        if remove.is_empty() && add.is_empty() {
            return Some(true);
        }
        if now < self.quiet_ms {
            return Some(false);
        }
        // The game lists what is worn in no fixed order.
        remove.sort_unstable();
        let plan = (remove, add);
        if self.plan != plan {
            self.plan = plan;
            self.tries = 0;
        }
        let (remove, add) = &self.plan;
        if self.tries >= MAX_TRIES {
            if self.tries == MAX_TRIES {
                self.tries += 1;
                crate::log_line(&format!(
                    "character design: a kept look is not on after {MAX_TRIES} tries (-{} +{} left)",
                    remove.len(),
                    add.len()
                ));
            }
            return None;
        }
        self.tries += 1;
        self.quiet_ms = now + SETTLE_MS;
        dress(self.ped, remove, add);
        Some(false)
    }
}

/// The pieces of `before` to wear for those of `want` that `here` cannot show, in places nothing else of `want` takes.
fn stand_ins(before: &[Item], want: &[Item], here: impl Fn(&Item) -> Option<Item>) -> Vec<Item> {
    let (shown, lost): (Vec<&Item>, Vec<&Item>) = want.iter().partition(|w| here(w).is_some());
    let same_place = |a: u32, b: u32| a == b || slot_of(a).is_some_and(|s| slot_of(b) == Some(s));
    let under_dress = |cat: u32| matches!(slot_of(cat), Some(TOP | BOTTOM));
    let fills = |cat: u32, lost: u32| same_place(cat, lost) || (slot_of(lost) == Some(DRESS) && under_dress(cat));
    before
        .iter()
        .filter(|b| lost.iter().any(|l| fills(b.cat, l.cat)) && !shown.iter().any(|s| same_place(b.cat, s.cat)))
        .copied()
        .collect()
}

/// Pieces the game did not take while `ped` was dressed.
pub fn refused(ped: [u64; 2], pieces: &[Item]) {
    if let Ok(mut w) = WARDROBE.lock() {
        if w.wish.ped == ped {
            w.wish.refused.extend_from_slice(pieces);
        }
    }
}

/// Puts a kept look back on, to be asked until it is on. `Some(true)`: the ped wears it, as far as the game has the
/// pieces and takes them. `Some(false)`: not yet, or it belongs to another character. `None`: the same change was
/// tried [`MAX_TRIES`] times and did not get there, or this build's clothes cannot be read. `dressing`: a change is
/// queued or being put on. `made_anew`: the game makes this character another person every time, so a look with a body
/// of its own replaces everything; otherwise only what the page can put on is taken off.
#[allow(clippy::too_many_arguments)]
pub unsafe fn put_on(
    base: usize,
    me: [u64; 2],
    model: u64,
    made_anew: bool,
    look: &str,
    dressing: bool,
    dress: Dresser,
    now: u64,
) -> Option<bool> {
    let Some(want) = parse_clothes(look).filter(|c| c.fits(model)) else { return Some(false) };
    let Ok(mut w) = WARDROBE.lock() else { return Some(false) };
    let Wardrobe { game, wish, .. } = &mut *w;
    if !wish.ask(me, look, dressing, now) {
        return Some(false);
    }
    let game = game.get_or_insert_with(|| {
        Game::open(base).map_err(|e| crate::log_line(&format!("character design is off: {e}")))
    });
    let Ok(game) = game else { return None };
    let Some(ped) = game.local_ped(me) else { return Some(false) };
    let kind = game.ped_type(model);
    let Ok(Some(have)) = game.worn(ped, kind) else { return Some(false) };
    if have.items.is_empty() {
        return Some(false);
    }
    let person = made_anew && is_whole(&want.items);
    // A piece the game does not know (any more) must not leave its place empty.
    let here = |i: &Item| game.variation(kind, i.item, &[i.var, DEFAULT_VAR]).map(|(_, var)| Item { var, ..*i });
    wish.answer(&have.items, &want, |c| !person && keep(c), here, dress, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outfit::{DressJob, DressQueue};
    use std::cell::RefCell;

    const TEE: u32 = joaat(b"tshirts");
    const PANTS: u32 = joaat(b"pants");
    const GOWN: u32 = joaat(b"dress");

    fn it(item: u32, cat: u32) -> Item {
        Item { item, var: DEFAULT_VAR, cat }
    }

    /// Entry array, tag lists and values laid out as in the game, at made-up addresses.
    struct Memory(Vec<(usize, Vec<u8>)>);

    impl Memory {
        fn get(&self, addr: usize, len: usize) -> Option<Vec<u8>> {
            let (start, bytes) = self.0.iter().find(|(s, b)| addr >= *s && addr + len <= s + b.len())?;
            Some(bytes[addr - start..addr - start + len].to_vec())
        }

        fn entry(&mut self, blob: &mut Vec<u8>, item: u32, parent: u32, cat: u32, gender: &[u32]) {
            let mut e = vec![0u8; ENTRY];
            e[..4].copy_from_slice(&item.to_le_bytes());
            e[ENTRY_PARENT..ENTRY_PARENT + 4].copy_from_slice(&parent.to_le_bytes());
            e[ENTRY_CAT..ENTRY_CAT + 4].copy_from_slice(&cat.to_le_bytes());
            if !gender.is_empty() {
                let (tags, values) = (0x10_0000 + self.0.len() * 0x1000, 0x10_0800 + self.0.len() * 0x1000);
                let mut t = vec![0u8; TAG * 2];
                t[..4].copy_from_slice(&0x0100_0000u32.to_le_bytes());
                t[TAG..TAG + 4].copy_from_slice(&TAG_GENDER.to_le_bytes());
                t[TAG + TAG_VALUE_COUNT..TAG + TAG_VALUE_COUNT + 4].copy_from_slice(&(gender.len() as u32).to_le_bytes());
                t[TAG + TAG_VALUES..TAG + TAG_VALUES + 8].copy_from_slice(&(values as u64).to_le_bytes());
                self.0.push((tags, t));
                self.0.push((values, gender.iter().flat_map(|v| v.to_le_bytes()).collect()));
                e[ENTRY_TAGS..ENTRY_TAGS + 8].copy_from_slice(&(tags as u64).to_le_bytes());
                e[ENTRY_TAG_COUNT] = 2;
            }
            blob.extend(e);
        }
    }

    #[test]
    fn pieces_take_their_gender_from_the_group_and_groups_are_not_worn() {
        let (mut m, mut blob) = (Memory(Vec::new()), Vec::new());
        m.entry(&mut blob, 10, 0, TEE, &[MALE]);
        m.entry(&mut blob, 11, 10, TEE, &[]);
        m.entry(&mut blob, 12, 10, TEE, &[MALE, 5, FEMALE]);
        m.entry(&mut blob, 13, 0, 0xDEAD, &[MALE]); // a category the page does not show
        m.entry(&mut blob, 14, 0, PANTS, &[]); // nobody says who it is for
        m.entry(&mut blob, 15, 16, PANTS, &[]); // a ring of parents ends
        m.entry(&mut blob, 16, 15, PANTS, &[]);
        blob.extend([0xFF; 7]);
        let mut found = pieces(&entries(&blob), &|a, n| m.get(a, n));
        found.sort_by_key(|p| p.item);
        let got: Vec<_> = found.iter().map(|p| (p.item, p.male, p.female)).collect();
        assert_eq!(got, [(11, true, false), (12, true, true)]);
        assert!(!is_female(&[it(11, TEE), it(12, TEE)], &found));
    }

    #[test]
    fn the_table_waits_for_a_body_that_is_not_there_yet() {
        let (tx, rx) = channel();
        assert!(table_for(Some(1), &rx).unwrap().is_none(), "still reading");
        let piece = Piece { item: 5, parent: 0, cat: TEE, male: true, female: false, vars: vec![] };
        tx.send(Ok(Catalog { pieces: vec![piece], store: None })).unwrap();
        drop(tx);
        assert!(table_for(None::<u8>, &rx).unwrap().is_none(), "between two bodies");
        assert_eq!(table_for(Some(1), &rx).unwrap().map(|(body, all)| (body, all.pieces.len())), Some((1, 1)));
        assert!(table_for(Some(1), &rx).is_err(), "the reader is gone");
    }

    #[test]
    fn colours_of_one_cut_share_a_style() {
        let p = |item, parent, cat| (Piece { item, parent, cat, male: true, female: false, vars: vec![] }, 7);
        let s = styles(vec![p(5, 2, TEE), p(9, 0, TEE), p(3, 1, TEE), p(4, 2, TEE), p(8, 0, TEE), p(6, 1, PANTS)]);
        let tops: Vec<Vec<u32>> = s[TOP].iter().map(|c| c.iter().map(|i| i.item).collect()).collect();
        assert_eq!(tops, [vec![3], vec![4, 5], vec![8], vec![9]]);
        assert_eq!(s[BOTTOM].len(), 1);
        assert_eq!(s[TOP][1][0].var, 7);
    }

    #[test]
    fn a_piece_that_is_gone_gives_way_to_the_next_one() {
        let list = || vec![vec![it(1, TEE), it(2, TEE)], vec![it(3, TEE)], vec![it(4, TEE)]];
        let left = |s: &[Style]| s.iter().map(|c| c.iter().map(|p| p.item).collect()).collect::<Vec<Vec<u32>>>();
        let mut s = list();
        assert_eq!(pick_live(&mut s, 1, 2, &|_| true), Some(it(2, TEE)));
        assert_eq!(left(&s), [vec![1, 2], vec![3], vec![4]]);
        // another colour of the same cut first, then the next cut, round the end
        assert_eq!(pick_live(&mut s, 1, 2, &|p| p.item != 2), Some(it(1, TEE)));
        assert_eq!(left(&s), [vec![1], vec![3], vec![4]]);
        assert_eq!(pick_live(&mut s, 2, 1, &|p| p.item == 1), Some(it(1, TEE)));
        assert_eq!(left(&s), [vec![1]]);
        assert_eq!(pick_live(&mut s, 1, 1, &|_| false), None);
        assert!(s.is_empty() && pick_live(&mut s, 1, 1, &|_| true).is_none());
        for (style, color) in [(0, 0), (0, 1), (1, 0), (4, 1), (2, 2)] {
            assert_eq!(pick_live(&mut list(), style, color, &|_| true), None);
        }
    }

    #[test]
    fn a_dress_replaces_top_and_bottom_and_they_come_back() {
        let ids = |v: &[Item]| {
            let mut ids: Vec<u32> = v.iter().map(|i| i.item).collect();
            ids.sort();
            ids
        };
        let skin = it(99, 0x3817_131D);
        let worn = [skin, it(1, TEE), it(2, PANTS), it(3, joaat(b"jackets")), it(4, joaat(b"shoes"))];
        let usual = |s: usize| Some(if s == TOP { it(1, TEE) } else { it(2, PANTS) });
        let gown = after(&worn, DRESS, Some(it(7, GOWN)), &usual);
        assert_eq!(ids(&gown), [4, 7, 99]);
        assert_eq!(ids(&after(&gown, DRESS, None, &usual)), [1, 2, 4, 99]);
        assert_eq!(ids(&after(&gown, TOP, Some(it(8, TEE)), &usual)), [2, 4, 8, 99]);
        assert_eq!(ids(&after(&worn, JACKET, None, &usual)), [1, 2, 4, 99]);
        // Someone who wears neither is not dressed by a hat.
        assert_eq!(ids(&after(&[skin], 2, Some(it(6, joaat(b"hats"))), &usual)), [6, 99]);
    }

    #[test]
    fn the_body_and_unknown_things_are_never_taken_off() {
        let have = [it(99, 0x3817_131D), it(50, 0x1234), it(1, TEE), it(6, joaat(b"hats"))];
        let (remove, add) = dress_plan(&have, &[it(2, TEE)], true, keep);
        assert_eq!((remove, add), (vec![1, 6], vec![it(2, TEE)]));
    }

    /// A ped, its queue, and what the game takes: `put_on` without the game.
    struct Room {
        wish: Wish,
        queue: RefCell<DressQueue>,
        worn: Vec<Item>,
        refuses: Vec<u32>,
        now: u64,
    }

    impl Room {
        const ME: [u64; 2] = [7, 0];

        fn new(worn: &[Item]) -> Self {
            let queue = RefCell::new(DressQueue::new());
            Self { wish: Wish::new(), queue, worn: worn.to_vec(), refuses: Vec::new(), now: 1_000 }
        }

        /// The script asks again, 300 ms later.
        fn ask(&mut self, want: &[Item]) -> Option<bool> {
            self.now += 300;
            let want = Clothes { model: 1, complete: true, items: want.to_vec() };
            let dressing = self.queue.borrow().busy(Self::ME);
            if !self.wish.ask(Self::ME, &want.encode().unwrap(), dressing, self.now) {
                return Some(false);
            }
            let queue = |ped: [u64; 2], remove: &[u32], add: &[Item]| {
                self.queue.borrow_mut().push(ped, remove, add, true);
                Dress::Queued
            };
            self.wish.answer(&self.worn, &want, keep, |i| Some(*i), &queue, self.now)
        }

        /// The dressing fiber takes one job; `loads`: its pieces are there in time.
        fn dress(&mut self, loads: bool) -> Option<DressJob> {
            let job = self.queue.borrow_mut().start()?;
            let taken = |i: &&Item| !self.refuses.contains(&i.item);
            if loads {
                self.worn.retain(|w| !job.remove.contains(&w.item));
                self.worn.extend(job.add.iter().filter(taken));
            }
            self.wish.refused.extend(job.add.iter().filter(|i| !taken(i)));
            self.queue.borrow_mut().finish();
            Some(job)
        }

        /// Asks until the answer is another one than "not yet" and counts the changes that took.
        fn ask_on(&mut self, want: &[Item], loads: bool) -> (Option<bool>, usize) {
            let mut jobs = 0;
            for _ in 0..200 {
                match self.ask(want) {
                    Some(false) => jobs += usize::from(self.dress(loads).is_some()),
                    done => return (done, jobs),
                }
            }
            panic!("not yet, for ever");
        }
    }

    #[test]
    fn a_kept_look_counts_as_worn_only_once_it_is_on() {
        let (before, want) = ([it(1, TEE), it(2, PANTS)], [it(3, TEE), it(2, PANTS)]);
        let mut r = Room::new(&before);
        for _ in 0..20 {
            assert_eq!(r.ask(&want), Some(false), "still in the queue");
        }
        // it does not load in time: nobody wears it, and the same change is asked for once more
        let first = r.dress(false).unwrap();
        assert!(r.dress(true).is_none(), "asking often does not queue often");
        let mut second = None;
        while second.is_none() && r.now < 60_000 {
            assert_eq!(r.ask(&want), Some(false));
            second = r.dress(true);
        }
        assert_eq!(second, Some(first));
        assert_eq!(r.ask(&want), Some(true));
        assert!(r.dress(true).is_none() && r.worn.contains(&it(3, TEE)));
        // one that is worn already is not put on
        assert_eq!(Room::new(&want).ask(&want), Some(true));
    }

    #[test]
    fn a_look_that_never_loads_is_given_up_after_three_tries() {
        let want = [it(3, TEE)];
        let mut r = Room::new(&[it(1, TEE)]);
        crate::logged();
        assert_eq!(r.ask_on(&want, false), (None, 3));
        for _ in 0..50 {
            assert_eq!(r.ask(&want), None);
        }
        assert!(r.dress(true).is_none());
        let said = crate::logged();
        assert!(said.len() == 1 && said[0].contains("after 3 tries"), "{said:?}");
        // another look, or the same one some time later, starts over
        assert_eq!(r.ask_on(&[it(4, TEE)], true), (Some(true), 1));
        assert_eq!(r.ask_on(&want, false), (None, 3));
        r.now += NEW_WISH_MS;
        assert_eq!(r.ask_on(&want, true), (Some(true), 1));
        // the player chooses the character again right after reading that it did not work
        let mut r = Room::new(&[it(1, TEE)]);
        assert_eq!(r.ask_on(&want, false), (None, 3));
        r.now += 2_000;
        assert_eq!(r.ask_on(&want, true), (Some(true), 1));
        // the same pause before the tries are used up is only a long frame
        let mut r = Room::new(&[it(1, TEE)]);
        assert_eq!(r.ask(&want), Some(false));
        r.dress(false);
        r.now += 2_000;
        assert_eq!(r.ask_on(&want, false), (None, 2));
    }

    #[test]
    fn a_piece_the_game_never_takes_does_not_hold_up_the_look() {
        let hat = it(6, joaat(b"hats"));
        let want = [it(3, TEE), hat];
        let mut r = Room::new(&[it(1, TEE)]);
        r.refuses.push(hat.item);
        assert_eq!(r.ask_on(&want, true), (Some(true), 2), "the hat gets a second chance");
        assert_eq!(r.worn, [it(3, TEE)]);
        for _ in 0..20 {
            assert_eq!(r.ask(&want), Some(true), "and is not asked for again");
        }
        // one it did not know for a moment only is put on
        let mut r = Room::new(&[it(1, TEE)]);
        r.refuses.push(hat.item);
        assert_eq!(r.ask(&want), Some(false));
        r.dress(true);
        r.refuses.clear();
        assert_eq!(r.ask_on(&want, true), (Some(true), 1));
        assert!(r.worn.contains(&hat));
    }

    #[test]
    fn what_was_worn_comes_back_for_a_piece_the_game_never_takes() {
        const SHIRT: u32 = joaat(b"shirts");
        const HEAD: u32 = 0x3817_131D;
        let after = |worn: &[Item], want: &[Item], refuses: &[u32]| {
            let mut r = Room::new(worn);
            r.refuses = refuses.to_vec();
            assert_eq!(r.ask_on(want, true).0, Some(true));
            assert_eq!(r.ask(want), Some(true));
            let mut ids: Vec<u32> = r.worn.iter().map(|i| i.item).collect();
            ids.sort_unstable();
            ids
        };
        let worn = [it(1, TEE), it(2, PANTS), it(9, HEAD)];
        assert_eq!(after(&worn, &[it(3, TEE), it(4, PANTS)], &[3]), [1, 4, 9]);
        assert_eq!(after(&worn, &[it(3, TEE), it(4, PANTS), it(8, HEAD)], &[8]), [3, 4, 9]);
        // a shirt goes where the T-shirt was, a dress where both were
        assert_eq!(after(&worn, &[it(3, SHIRT), it(4, PANTS)], &[3]), [1, 4, 9]);
        assert_eq!(after(&worn, &[it(7, GOWN)], &[7]), [1, 2, 9]);
        // not where another piece of the look is, and not what the look leaves out
        assert_eq!(after(&worn, &[it(3, TEE), it(5, SHIRT), it(4, PANTS)], &[3]), [4, 5, 9]);
        let hat = it(6, joaat(b"hats"));
        assert_eq!(after(&[worn[0], worn[1], hat], &[it(3, TEE), it(4, PANTS)], &[3]), [1, 4]);
        // another colour of the same piece
        let red = Item { var: 5, ..it(1, TEE) };
        let mut r = Room::new(&[it(1, TEE)]);
        r.wish.refused = vec![red; REFUSED_FOR_GOOD];
        r.wish.ped = Room::ME;
        r.wish.look = Clothes { model: 1, complete: true, items: vec![red] }.encode().unwrap();
        r.wish.asked_ms = r.now;
        assert_eq!(r.ask(&[red]), Some(true));
        assert_eq!(r.worn, [it(1, TEE)]);
    }

    #[test]
    fn a_piece_the_game_does_not_know_leaves_what_is_worn_in_its_place() {
        let worn = [it(1, TEE), it(2, PANTS)];
        for lost in [it(3, joaat(b"shirts")), it(7, GOWN)] {
            let look = Clothes { model: 1, complete: true, items: vec![lost] };
            let mut plan = None;
            let asked = RefCell::new(&mut plan);
            let dress = |_: [u64; 2], remove: &[u32], add: &[Item]| {
                **asked.borrow_mut() = Some((remove.to_vec(), add.to_vec()));
                Dress::Queued
            };
            let mut w = Wish::new();
            w.answer(&worn, &look, keep, |i| (i.item != lost.item).then_some(*i), &dress, 1_000);
            assert!(plan.is_none_or(|(remove, _)| !remove.contains(&1)));
        }
    }

    #[test]
    fn the_page_shows_what_is_worn() {
        let styles = styles(
            [(3, 1, TEE), (4, 2, TEE), (5, 2, TEE), (6, 0, joaat(b"hats"))]
                .map(|(item, parent, cat)| (Piece { item, parent, cat, male: true, female: true, vars: vec![] }, DEFAULT_VAR))
                .to_vec(),
        );
        let worn = vec![it(5, TEE)];
        let page = Page { model: 1, before: worn.clone(), worn, usual: HashMap::new(), styles };
        let v: Vec<_> = page.view().iter().map(|s| (s.id, s.styles, s.style, s.colors, s.color, s.removable)).collect();
        assert_eq!(v, [("hat", 1, 0, 0, 0, true), ("top", 2, 2, 2, 2, false)]);
        assert_eq!(page.pick(TOP, 0, 0), None);
        assert_eq!(page.pick(TOP, 3, 1), None);
        assert_eq!(page.usual(TOP), Some(it(3, TEE)));
    }
}
