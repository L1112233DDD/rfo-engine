//! Outfit sync rules: payload format, validation and apply throttling. No game calls.
//!
//! An outfit id is the `u32` argument of ViceHook's `outfitApply`.
//! [source: exports of %LOCALAPPDATA%\VODKA\mods\ViceHook.dll (2529792 bytes) | game v1.0.2.1 |
//! disassembly | not verified live]
//! Handles returned by `outfitSave` exist only inside the process that made them and must never
//! be sent. Only ids from the game's own outfit data mean the same thing on every machine.

use std::collections::VecDeque;
use uuid::Uuid;

/// Client to server: `1|<model hex16>|<outfit hex8>`. Server to client: `<sender uuid>|` + that.
pub const EVENT: &str = "rfo:outfit";
/// Client to server: asks for the stored outfits of everyone else.
pub const SYNC_EVENT: &str = "rfo:outfit_sync";

const WIRE_LEN: usize = 27;
const RELAY_LEN: usize = 36 + 1 + WIRE_LEN;
const MAX_ATTEMPTS: u8 = 2;
/// `outfitApply` can hold the script fiber for seconds, so a peer cannot trigger it more often.
const MIN_APPLY_INTERVAL_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outfit {
    pub model: u64,
    pub id: u32,
}

/// `outfitApply` itself refuses 0 and a low half of 0xFFFF.
pub fn is_valid_id(id: u32) -> bool {
    id != 0 && (id & 0xFFFF) != 0xFFFF
}

impl Outfit {
    pub fn new(model: u64, id: u32) -> Option<Self> {
        (model != 0 && is_valid_id(id)).then_some(Self { model, id })
    }

    pub fn encode(self) -> String {
        format!("1|{:016X}|{:08X}", self.model, self.id)
    }

    /// Models are compared on the low half because some hashes arrive as 32 bit.
    pub fn fits(self, ped_model: u64) -> bool {
        ped_model != 0 && ped_model as u32 == self.model as u32
    }
}

fn hex(s: &str, len: usize) -> Option<u64> {
    if s.len() != len || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

pub fn parse(payload: &str) -> Option<Outfit> {
    if payload.len() != WIRE_LEN {
        return None;
    }
    let mut parts = payload.split('|');
    if parts.next()? != "1" {
        return None;
    }
    let model = hex(parts.next()?, 16)?;
    let id = u32::try_from(hex(parts.next()?, 8)?).ok()?;
    if parts.next().is_some() {
        return None;
    }
    Outfit::new(model, id)
}

pub fn parse_relay(payload: &str) -> Option<(Uuid, Outfit)> {
    if payload.len() != RELAY_LEN {
        return None;
    }
    let (sender, rest) = payload.split_once('|')?;
    let sender = Uuid::parse_str(sender).ok()?;
    if sender.is_nil() {
        return None;
    }
    Some((sender, parse(rest)?))
}

/// Worn items read from the game, sent on the same event as version 2:
/// `2|<model hex16>|<flags hex2>|<count hex2>|<count * (item hex8, variation hex8, category hex8)>`.
/// Flag 1: the list is complete, so the receiver may take off categories that are not in it.
pub const MAX_ITEMS: usize = 96;
const CLOTHES_HEAD: usize = 25;
const ITEM_LEN: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub item: u32,
    pub var: u32,
    pub cat: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clothes {
    pub model: u64,
    pub complete: bool,
    pub items: Vec<Item>,
}

impl Clothes {
    /// `None` when there is nothing valid to send.
    pub fn encode(&self) -> Option<String> {
        let n = self.items.len();
        if self.model == 0 || n == 0 || n > MAX_ITEMS {
            return None;
        }
        let mut s = format!("2|{:016X}|{:02X}|{n:02X}|", self.model, u8::from(self.complete));
        for i in &self.items {
            s.push_str(&format!("{:08X}{:08X}{:08X}", i.item, i.var, i.cat));
        }
        Some(s)
    }

    /// Same low-half comparison as [`Outfit::fits`].
    pub fn fits(&self, ped_model: u64) -> bool {
        ped_model != 0 && ped_model as u32 == self.model as u32
    }
}

pub fn parse_clothes(payload: &str) -> Option<Clothes> {
    let len = payload.len();
    if !payload.is_ascii() || len < CLOTHES_HEAD + ITEM_LEN || len > CLOTHES_HEAD + ITEM_LEN * MAX_ITEMS {
        return None;
    }
    let (head, body) = payload.split_at(CLOTHES_HEAD);
    let mut parts = head.split('|');
    if parts.next()? != "2" {
        return None;
    }
    let model = hex(parts.next()?, 16)?;
    let flags = hex(parts.next()?, 2)?;
    let n = hex(parts.next()?, 2)? as usize;
    if parts.next() != Some("") || model == 0 || flags > 1 || n == 0 || n > MAX_ITEMS || body.len() != n * ITEM_LEN {
        return None;
    }
    let mut items: Vec<Item> = Vec::with_capacity(n);
    for chunk in body.as_bytes().chunks_exact(ITEM_LEN) {
        let word = |at: usize| {
            let s = std::str::from_utf8(&chunk[at..at + 8]).ok()?;
            u32::try_from(hex(s, 8)?).ok()
        };
        let it = Item { item: word(0)?, var: word(8)?, cat: word(16)? };
        if it.item == 0 || it.var == 0 || items.iter().any(|x| x.item == it.item) {
            return None;
        }
        items.push(it);
    }
    Some(Clothes { model, complete: flags == 1, items })
}

pub fn parse_clothes_relay(payload: &str) -> Option<(Uuid, Clothes)> {
    if payload.len() > 37 + CLOTHES_HEAD + ITEM_LEN * MAX_ITEMS {
        return None;
    }
    let (sender, rest) = payload.split_once('|')?;
    let sender = Uuid::parse_str(sender).ok()?;
    if sender.is_nil() {
        return None;
    }
    Some((sender, parse_clothes(rest)?))
}

/// Key of one outfit-collection item: item hash in the low half, variation hash in the high half.
/// [script native.cs:24184 `func_02151F` writes {int item, int variation}; variation "base" is
/// joaat 0x44E21C90 | build 1794606036 | not verified live]
pub fn item_key(item: u32, var: u32) -> u64 {
    u64::from(item) | (u64::from(var) << 32)
}

/// What to take out of a replica's collection and what to put in.
///
/// An item goes out when the peer wears it in another variation, wears something else in its
/// category, or (complete list only) wears nothing there and `keep` does not protect the category.
pub fn dress_plan(have: &[Item], want: &[Item], complete: bool, keep: impl Fn(u32) -> bool) -> (Vec<u32>, Vec<Item>) {
    let same = |a: &Item, b: &Item| a.item == b.item && a.var == b.var;
    let remove = have
        .iter()
        .filter(|h| !want.iter().any(|w| same(w, h)))
        .filter(|h| {
            want.iter().any(|w| w.item == h.item || (h.cat != 0 && w.cat == h.cat))
                || (complete && h.cat != 0 && !keep(h.cat))
        })
        .map(|h| h.item)
        .collect();
    let add = want.iter().filter(|w| !have.iter().any(|h| same(w, h))).copied().collect();
    (remove, add)
}

/// [`dress_plan`] for a list that may hold pieces this machine cannot show. `here` answers with the piece as it can be
/// shown, or `None`: that one is left out, and what the ped wears in its place stays.
pub fn dress_as(
    have: &[Item],
    want: &[Item],
    complete: bool,
    keep: impl Fn(u32) -> bool,
    here: impl Fn(&Item) -> Option<Item>,
) -> (Vec<u32>, Vec<Item>) {
    let shown: Vec<Item> = want.iter().filter_map(&here).collect();
    let missing = |cat: u32| want.iter().any(|w| w.cat == cat && !shown.iter().any(|s| s.item == w.item));
    dress_plan(have, &shown, complete, |cat| keep(cat) || missing(cat))
}

/// One change of clothes waiting for the dressing fiber.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DressJob {
    pub ped: [u64; 2],
    pub remove: Vec<u32>,
    pub add: Vec<Item>,
}

/// Changes not started yet, at most one per ped, and the ped being dressed.
pub struct DressQueue {
    jobs: VecDeque<DressJob>,
    dressing: Option<[u64; 2]>,
}

impl DressQueue {
    pub const fn new() -> Self {
        Self { jobs: VecDeque::new(), dressing: None }
    }

    /// Adds a change that was planned as if everything queued before it had been put on. `first`: ahead of the other
    /// peds, for the player, who is waiting for it.
    pub fn push(&mut self, ped: [u64; 2], remove: &[u32], add: &[Item], first: bool) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.ped == ped) else {
            let job = DressJob { ped, remove: remove.to_vec(), add: add.to_vec() };
            if first {
                self.jobs.push_front(job);
            } else {
                self.jobs.push_back(job);
            }
            return;
        };
        job.add.retain(|a| !remove.contains(&a.item) && !add.iter().any(|b| b.item == a.item));
        job.add.extend_from_slice(add);
        // What was queued may already be on the ped from the change before, so it is taken out all the same.
        job.remove.extend(remove.iter().filter(|r| !job.remove.contains(r)).copied().collect::<Vec<_>>());
    }

    pub fn start(&mut self) -> Option<DressJob> {
        let job = self.jobs.pop_front()?;
        self.dressing = Some(job.ped);
        Some(job)
    }

    pub fn finish(&mut self) {
        self.dressing = None;
    }

    pub fn busy(&self, ped: [u64; 2]) -> bool {
        self.dressing == Some(ped) || self.jobs.iter().any(|j| j.ped == ped)
    }
}

/// What has been tried on one replica ped.
#[derive(Clone, Copy, Debug, Default)]
pub struct ApplyState {
    ped: [u64; 2],
    id: u32,
    attempts: u8,
    done: bool,
    last_ms: u64,
}

impl ApplyState {
    pub fn wants(&self, ped: [u64; 2], id: u32, now: u64) -> bool {
        let same = self.ped == ped && self.id == id;
        if same && (self.done || self.attempts >= MAX_ATTEMPTS) {
            return false;
        }
        self.last_ms == 0 || now.saturating_sub(self.last_ms) >= MIN_APPLY_INTERVAL_MS
    }

    pub fn record(&mut self, ped: [u64; 2], id: u32, now: u64, ok: bool) {
        if self.ped != ped || self.id != id {
            self.attempts = 0;
        }
        self.ped = ped;
        self.id = id;
        self.attempts = self.attempts.saturating_add(1);
        self.done = ok;
        self.last_ms = now.max(1);
    }

    /// The ped is gone or about to be reused. The throttle survives.
    pub fn forget_ped(&mut self) {
        self.ped = [0, 0];
        self.attempts = 0;
        self.done = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUCIA: u64 = 0x6B13_B6B4_3F95_9856;

    #[test]
    fn waiting_changes_of_one_ped_become_one() {
        let it = |item, var| Item { item, var, cat: 1 };
        let (me, friend) = ([1, 0], [2, 0]);
        let mut q = DressQueue::new();
        q.push(me, &[10], &[it(11, 1)], false);
        q.push(friend, &[10], &[], false);
        q.push(me, &[11], &[it(12, 1), it(13, 1)], false);
        q.push(me, &[13], &[it(13, 2)], false);
        let job = q.start().unwrap();
        assert_eq!(job, DressJob { ped: me, remove: vec![10, 11, 13], add: vec![it(12, 1), it(13, 2)] });
        // one that arrives while its ped is being dressed waits for its own turn
        assert!(q.busy(me) && q.busy(friend));
        q.push(me, &[12], &[], false);
        q.finish();
        assert_eq!(q.start().unwrap().ped, friend);
        q.finish();
        assert!(!q.busy(friend) && q.busy(me));
        assert_eq!(q.start().unwrap().remove, [12]);
        q.finish();
        assert!(!q.busy(me) && q.start().is_none());
    }

    #[test]
    fn the_players_own_change_does_not_wait_behind_the_friends() {
        let (me, friends) = ([1, 0], [[2, 0], [3, 0], [4, 0]]);
        let mut q = DressQueue::new();
        for f in friends {
            q.push(f, &[10], &[], false);
        }
        assert_eq!(q.start().unwrap().ped, friends[0]);
        q.push(me, &[10], &[], true);
        q.push(me, &[11], &[], true);
        q.finish();
        assert_eq!(q.start().unwrap(), DressJob { ped: me, remove: vec![10, 11], add: vec![] });
        q.finish();
        assert_eq!([q.start().unwrap().ped, q.start().unwrap().ped], [friends[1], friends[2]]);
    }

    #[test]
    fn payload_round_trip() {
        let o = Outfit::new(LUCIA, 0x8AB4_E6C3).unwrap();
        assert_eq!(o.encode(), "1|6B13B6B43F959856|8AB4E6C3");
        assert_eq!(parse(&o.encode()), Some(o));
        let sender = Uuid::from_u128(7);
        assert_eq!(parse_relay(&format!("{sender}|{}", o.encode())), Some((sender, o)));
    }

    #[test]
    fn hostile_payloads_are_rejected() {
        for p in [
            "",
            "1|6B13B6B43F959856|00000000",
            "1|6B13B6B43F959856|1234FFFF",
            "1|0000000000000000|8AB4E6C3",
            "2|6B13B6B43F959856|8AB4E6C3",
            "1|6B13B6B43F959856|+AB4E6C3",
            "1|6B13B6B43F959856|8AB4E6C",
            "1|6B13B6B43F959856|8AB4E6C3|",
            "1|6B13B6B43F95985|68AB4E6C3",
            "1|6B13B6B43F95985é|8AB4E6C",
        ] {
            assert_eq!(parse(p), None, "{p}");
        }
        assert_eq!(parse(&"A".repeat(100_000)), None);
        let good = "1|6B13B6B43F959856|8AB4E6C3";
        assert_eq!(parse_relay(&format!("{}|{good}", Uuid::nil())), None);
        assert_eq!(parse_relay(good), None);
        assert_eq!(parse_relay(&format!("{}|{good}", "z".repeat(36))), None);
    }

    #[test]
    fn model_match_and_throttle() {
        let o = Outfit::new(LUCIA, 5).unwrap();
        assert!(o.fits(LUCIA) && o.fits(LUCIA & 0xFFFF_FFFF));
        assert!(!o.fits(0) && !o.fits(1));

        let ped = [1, 2];
        let mut s = ApplyState::default();
        assert!(s.wants(ped, 5, 0));
        s.record(ped, 5, 1_000, false);
        assert!(!s.wants(ped, 5, 2_000));
        assert!(s.wants(ped, 5, 11_000));
        s.record(ped, 5, 11_000, false);
        assert!(!s.wants(ped, 5, 60_000), "gives up after two failures");
        assert!(s.wants(ped, 6, 60_000), "a changed outfit is tried");
        s.record(ped, 6, 60_000, true);
        assert!(!s.wants(ped, 6, 90_000));
        assert!(!s.wants([3, 4], 6, 61_000), "respawn still honours the interval");
        assert!(s.wants([3, 4], 6, 90_000));
        s.forget_ped();
        assert!(s.wants(ped, 6, 90_000));
    }

    #[test]
    fn clothes_round_trip_and_bounds() {
        let it = |n: u32| Item { item: n, var: 0x44E2_1C90, cat: 0x864B_03AE };
        let c = Clothes { model: LUCIA, complete: true, items: vec![it(1), it(2)] };
        let wire = c.encode().unwrap();
        assert_eq!(wire.len(), CLOTHES_HEAD + 2 * ITEM_LEN);
        assert_eq!(parse_clothes(&wire), Some(c.clone()));
        let sender = Uuid::from_u128(9);
        assert_eq!(parse_clothes_relay(&format!("{sender}|{wire}")), Some((sender, c.clone())));
        assert_eq!(parse(&wire), None);
        assert_eq!(parse_clothes("1|6B13B6B43F959856|8AB4E6C3"), None);

        let full = Clothes { items: (1..=MAX_ITEMS as u32).map(it).collect(), ..c.clone() };
        let big = full.encode().unwrap();
        assert!(big.len() + 37 <= 4096, "server cuts event payloads at 4096 chars");
        assert_eq!(parse_clothes(&big), Some(full));
        let over = Clothes { items: (1..=MAX_ITEMS as u32 + 1).map(it).collect(), ..c.clone() };
        assert_eq!(over.encode(), None);

        let zero = Clothes { items: vec![it(0)], ..c.clone() }.encode().unwrap();
        let twice = Clothes { items: vec![it(1), it(1)], ..c.clone() }.encode().unwrap();
        for bad in [
            zero,
            twice,
            wire[..wire.len() - 1].to_owned(),
            format!("{wire}0"),
            wire.replacen("|02|", "|03|", 1),
            wire.replacen("|01|", "|02|", 1),
            format!("{}+", &wire[..wire.len() - 1]),
            "é".repeat(30),
            "A".repeat(100_000),
        ] {
            assert_eq!(parse_clothes(&bad), None);
        }
    }

    /// Runs the real server script against a stand-in `rfo` table.
    #[test]
    fn server_relay_script() {
        let lua = mlua::Lua::new();
        lua.load(
            r#"
            now, sent, net = 10000, {}, {}
            rfo = {
                side = "server",
                now_ms = function() return now end,
                on_net = function(e, f) net[e] = f end,
                on_tick = function(f) tick = f end,
                on_leave = function(f) leave = f end,
                emit_all_clients = function(e, p) sent[#sent + 1] = "*|" .. p end,
                emit_client = function(id, e, p) sent[#sent + 1] = id .. "|" .. p end,
            }
            "#,
        )
        .exec()
        .unwrap();
        lua.load(include_str!("../../resources/outfit_sync/server/main.lua"))
            .exec()
            .unwrap();
        lua.load(
            r#"
            local a, b = "1|6B13B6B43F959856|8AB4E6C3", "1|6B13B6B43F959856|00000005"
            net["rfo:outfit"]("A", "n", "junk")
            net["rfo:outfit"]("A", "n", "1|6B13B6B43F959856|1234ffff")
            net["rfo:outfit"]("A", "n", string.rep("x", 4096))
            assert(#sent == 0)
            net["rfo:outfit"]("A", "n", a)
            net["rfo:outfit"]("A", "n", b)
            assert(#sent == 1 and sent[1] == "*|A|" .. a)
            now = now + 2000
            tick()
            assert(#sent == 2 and sent[2] == "*|A|" .. b)
            net["rfo:outfit_sync"]("A")
            assert(#sent == 2)
            net["rfo:outfit_sync"]("B")
            assert(#sent == 3 and sent[3] == "B|A|" .. b)
            leave("A")
            now = now + 5000
            net["rfo:outfit_sync"]("B")
            assert(#sent == 3)

            local c = "2|6B13B6B43F959856|01|01|0000000144E21C90864B03AE"
            net["rfo:outfit"]("C", "n", c:sub(1, -2))
            net["rfo:outfit"]("C", "n", (c:gsub("|01|01|", "|01|02|")))
            assert(#sent == 3)
            net["rfo:outfit"]("C", "n", a)
            net["rfo:outfit"]("C", "n", c)
            assert(#sent == 5 and sent[4] == "*|C|" .. a and sent[5] == "*|C|" .. c)
            net["rfo:outfit_sync"]("D")
            assert(#sent == 7)
            "#,
        )
        .exec()
        .unwrap();
    }
}

#[cfg(test)]
mod dress_tests {
    use super::*;

    fn it(item: u32, var: u32, cat: u32) -> Item {
        Item { item, var, cat }
    }

    #[test]
    fn key_is_item_low_variation_high() {
        assert_eq!(item_key(0x1122_3344, 0x44E2_1C90), 0x44E2_1C90_1122_3344);
    }

    #[test]
    fn plan_replaces_and_strips() {
        let have = [it(1, 10, 100), it(2, 10, 200), it(3, 10, 300), it(4, 10, 400), it(5, 10, 500)];
        let want = [it(1, 10, 100), it(9, 10, 200), it(3, 11, 300)];
        let (remove, add) = dress_plan(&have, &want, true, |c| c == 500);
        assert_eq!(remove, vec![2, 3, 4]);
        assert_eq!(add, vec![it(9, 10, 200), it(3, 11, 300)]);
    }

    #[test]
    fn a_piece_that_cannot_be_shown_leaves_what_is_there() {
        // the friend wears a shirt nobody has here (3), trousers in a colour nobody has here (4) and no hat (6)
        let have = [it(1, 10, 100), it(2, 10, 200), it(6, 10, 600)];
        let want = [it(3, 10, 100), it(4, 99, 200)];
        let here = |i: &Item| (i.item != 3).then_some(Item { var: 10, ..*i });
        assert_eq!(dress_as(&have, &want, true, |_| false, here), (vec![2, 6], vec![it(4, 10, 200)]));
        // once it is on, there is nothing more to ask for
        assert_eq!(dress_as(&[it(1, 10, 100), it(4, 10, 200)], &want, true, |_| false, here), (vec![], vec![]));
        // two pieces in one place: the one that can be shown takes the place of both
        let have = [it(1, 10, 100), it(2, 10, 100)];
        assert_eq!(
            dress_as(&have, &[it(3, 10, 100), it(5, 10, 100)], true, |_| false, here),
            (vec![1, 2], vec![it(5, 10, 100)])
        );
    }

    #[test]
    fn plan_keeps_unmatched_when_list_is_partial() {
        let have = [it(4, 10, 400)];
        let (remove, add) = dress_plan(&have, &[it(1, 10, 100)], false, |_| false);
        assert!(remove.is_empty());
        assert_eq!(add, vec![it(1, 10, 100)]);
    }

    #[test]
    fn plan_is_empty_for_identical_lists() {
        let have = [it(1, 10, 100)];
        let (remove, add) = dress_plan(&have, &have, true, |_| false);
        assert!(remove.is_empty() && add.is_empty());
    }
}
