//! Clothing definitions that come and go.
//!
//! Most pieces are always in the game's clothing table. The parts of a character itself (head, body, hair, uniform)
//! come in a pack, one per model, which stays loaded while somebody wears an outfit from that model's own list. An
//! outfit put together piece by piece, as ours always is, does not count as one: after the first change nobody holds
//! the pack, the game unloads it, and the next change leaves out every piece it has no definition of. The player was
//! left with shoes and a gun. So the packs behind what a ped wears are held here, for as long as the game runs.
//!
//! Provenance: build 1794606036 (PE timestamp 0x6AF783D4) | layouts and functions read from the disassembly of
//! `game_scarlett_master.exe` | verified live 2026-12-25: with one holder more on the pack a body went through nine
//! changes and kept 23 pieces of 23, without it two changes left 16.

use crate::clothing::{is_known_build, matches, read_bytes};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// [rva] Hash table of packs: group count (u32), packs in it (u32), groups (pointer).
const PACKS: usize = 0x0AB5_6D50;
/// 16 control bytes, then 16 packs. A control byte with the top bit set marks an empty place.
const PLACES: usize = 16;
const PACK: usize = 0x30;
const PACK_ITEM_COUNT: usize = 0x0C;
const PACK_ITEMS: usize = 0x10;
const PACK_LOADED: usize = 0x2D;

/// [rva | menyoo-dx12 `g_metaped_item_catalogs`] The clothing tables; humans are the first.
pub(crate) const CATALOGS: usize = 0x0AB5_66C0;
/// Where the first table has its index: group count (u32), pieces (u32), groups (pointer).
const INDEX: usize = 0x18;
/// {item, place in the table, how often it was registered (u16)}: once for the game itself, once for every loaded pack.
const KNOWN: usize = 12;
const KNOWN_TIMES: usize = 8;

/// More than this is a wrong pointer: 32 groups of packs, 2048 of pieces and 500 pieces in a pack were seen.
const MAX_GROUPS: u32 = 0x1_0000;
const MAX_ITEMS: u32 = 20_000;
/// Thirteen characters can be picked, so this is only reached when something is wrong.
const MAX_HELD: usize = 48;

/// (name, rva, first bytes), each found once in `.text`. All three take the table's lock themselves.
const SIGNATURES: &[(&str, usize, &[u8])] = &[
    ("pack_is_loaded", 0x03E4_C5C0, &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xCE, 0x48, 0x8D, 0x0D, 0x2A, 0x80, 0xA8, 0x05, 0xE8, 0x6D]),
    // Called by the outfit a ped wears when it comes on (rva 0x2795AD3, 0x2795B79); makes an entry when there is none.
    ("pack_hold", 0x03E4_C840, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x78, 0xC5, 0x78, 0x29, 0x44, 0x24, 0x60, 0xC5, 0xF9, 0x7F, 0x7C, 0x24, 0x50, 0xC5, 0xF8, 0x29, 0x74, 0x24, 0x40, 0x89, 0xCE, 0x48, 0x8D, 0x0D, 0x8D, 0x7D, 0xA8, 0x05]),
    // Its counterpart, called when that outfit goes (rva 0xF6ADBD).
    ("pack_let_go", 0x03E4_C770, &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xCE, 0x48, 0x8D, 0x0D, 0x7A, 0x7E, 0xA8, 0x05, 0xE8, 0xBD]),
];

type FnLoaded = unsafe extern "system" fn(u32) -> u8;
type FnCount = unsafe extern "system" fn(u32);

fn at<const N: usize>(b: &[u8], off: usize) -> [u8; N] {
    b[off..off + N].try_into().unwrap()
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(at(b, off))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pack {
    pub(crate) hash: u32,
    pub(crate) items: Vec<u32>,
}

type Get<'a> = &'a dyn Fn(usize, usize) -> Option<Vec<u8>>;

/// The filled places of a hash table whose head (group count, count, groups) stands at `head`.
fn places(head: usize, size: usize, get: Get) -> Option<Vec<Vec<u8>>> {
    let h = get(head, 16)?;
    let (groups, from) = (word(&h, 0), u64::from_le_bytes(at(&h, 8)) as usize);
    if groups == 0 {
        return Some(Vec::new());
    }
    if groups > MAX_GROUPS {
        return None;
    }
    let group = PLACES * (size + 1);
    let blob = get(from, groups as usize * group)?;
    let mut out = Vec::new();
    for g in blob.chunks_exact(group) {
        for (i, place) in g[PLACES..].chunks_exact(size).enumerate() {
            if g[i] & 0x80 == 0 {
                out.push(place.to_vec());
            }
        }
    }
    Some(out)
}

fn packs(base: usize, get: Get) -> Option<Vec<Pack>> {
    let mut out: Vec<Pack> = places(base + PACKS, PACK, get)?
        .into_iter()
        .filter(|p| p[PACK_LOADED] != 0)
        .filter_map(|p| {
            let n = word(&p, PACK_ITEM_COUNT);
            if n == 0 || n > MAX_ITEMS {
                return None;
            }
            let items = get(u64::from_le_bytes(at(&p, PACK_ITEMS)) as usize, n as usize * 4)?;
            Some(Pack { hash: word(&p, 0), items: items.chunks_exact(4).map(|b| word(b, 0)).collect() })
        })
        .collect();
    out.sort_by_key(|p| p.hash);
    Some(out)
}

/// The packs that are loaded now.
pub(crate) struct Store {
    packs: Vec<Pack>,
    /// Pieces that go when these packs go: the game itself does not have them.
    borrowed: HashSet<u32>,
}

impl Store {
    fn read_with(base: usize, get: Get) -> Option<Self> {
        let table = u64::from_le_bytes(at(&get(base + CATALOGS, 8)?, 0)) as usize;
        let times: HashMap<u32, u16> = places(table + INDEX, KNOWN, get)?
            .into_iter()
            .map(|p| (word(&p, 0), u16::from_le_bytes(at(&p, KNOWN_TIMES))))
            .collect();
        let packs = packs(base, get)?;
        let mut brought: HashMap<u32, u16> = HashMap::new();
        for item in packs.iter().flat_map(|p| p.items.iter().collect::<HashSet<_>>()) {
            *brought.entry(*item).or_default() += 1;
        }
        let borrowed = brought.into_iter().filter(|(i, n)| times.get(i).is_none_or(|t| t <= n)).map(|(i, _)| i).collect();
        Some(Self { packs, borrowed })
    }

    /// Any thread; about half a megabyte is copied.
    pub(crate) fn read(base: usize) -> Option<Self> {
        Self::read_with(base, &read_bytes)
    }

    pub(crate) fn borrowed(&self) -> usize {
        self.borrowed.len()
    }

    /// Whether somebody who wears `worn` can have the piece for good, here and on a friend's machine: the game has it
    /// itself, or it comes with the character.
    pub(crate) fn lasting(&self, worn: &[u32]) -> impl Fn(u32) -> bool + '_ {
        let own = self.behind(worn, &[]).first().and_then(|h| self.packs.iter().find(|p| p.hash == *h));
        let own: HashSet<u32> = own.into_iter().flat_map(|p| p.items.iter().copied()).collect();
        move |item| !self.borrowed.contains(&item) || own.contains(&item)
    }

    /// The packs that together have every borrowed piece of `worn`: those in `held` first, then the one with the most
    /// pieces, which for a body from the game is its model's own.
    pub(crate) fn behind(&self, worn: &[u32], held: &[u32]) -> Vec<u32> {
        let mut left: Vec<u32> = worn.iter().copied().filter(|i| self.borrowed.contains(i)).collect();
        let mut out = Vec::new();
        while !left.is_empty() {
            let has = |p: &Pack| left.iter().filter(|i| p.items.contains(i)).count();
            let best = self.packs.iter().max_by_key(|p| match has(p) {
                0 => (false, 0, Reverse(p.hash)),
                n => (held.contains(&p.hash), n, Reverse(p.hash)),
            });
            let Some(best) = best.filter(|p| has(p) > 0) else { break };
            left.retain(|i| !best.items.contains(i));
            out.push(best.hash);
        }
        out
    }
}

/// The game's own count of who needs a pack, with this bridge as one more.
pub(crate) struct Holder {
    base: usize,
    is_loaded: FnLoaded,
    hold: FnCount,
    let_go: FnCount,
    /// The one needed last stands last.
    held: Vec<u32>,
}

impl Holder {
    pub(crate) fn open(base: usize) -> Result<Self, String> {
        is_known_build(base)?;
        matches(base, SIGNATURES)?;
        let at = |i: usize| (base + SIGNATURES[i].1) as *const ();
        // SAFETY: function entries whose bytes were just compared; argument and answer read from the disassembly.
        unsafe {
            use std::mem::transmute as t;
            Ok(Self {
                base,
                is_loaded: t::<*const (), FnLoaded>(at(0)),
                hold: t::<*const (), FnCount>(at(1)),
                let_go: t::<*const (), FnCount>(at(2)),
                held: Vec::new(),
            })
        }
    }

    /// Keeps the definitions of these pieces in the game. Before a change, while the ped's own outfit still has them.
    ///
    /// # Safety
    /// Script thread only.
    pub(crate) unsafe fn keep(&mut self, pieces: &[u32]) {
        let Some(store) = Store::read(self.base) else { return };
        for hash in store.behind(pieces, &self.held) {
            if let Some(i) = self.held.iter().position(|&h| h == hash) {
                let hash = self.held.remove(i);
                self.held.push(hash);
                continue;
            }
            if (self.is_loaded)(hash) == 0 {
                continue;
            }
            (self.hold)(hash);
            // Unloaded between the two calls: what was held is an empty entry.
            if (self.is_loaded)(hash) == 0 {
                (self.let_go)(hash);
                continue;
            }
            self.held.push(hash);
            crate::log_line(&format!("clothes: pack 0x{hash:08X} is kept, {} in all", self.held.len()));
            if self.held.len() > MAX_HELD {
                let oldest = self.held.remove(0);
                (self.let_go)(oldest);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The two hash tables as the game lays them out, at made-up addresses.
    pub(crate) struct Memory(Vec<(usize, Vec<u8>)>);

    const BASE: usize = 0x1000_0000;

    impl Memory {
        /// `packs`: hash, loaded, pieces. `times`: piece, how often it is registered.
        pub(crate) fn new(packs: &[(u32, bool, &[u32])], times: &[(u32, u16)]) -> Self {
            let mut m = Vec::new();
            let table = 0x5000_0000usize;
            m.push((BASE + CATALOGS, (table as u64).to_le_bytes().to_vec()));
            let mut put = |head: usize, groups: usize, size: usize, all: Vec<Vec<u8>>| {
                let group = PLACES * (size + 1);
                let mut blob = vec![0u8; groups * group];
                for g in blob.chunks_exact_mut(group) {
                    g[..PLACES].fill(0x80);
                }
                for (n, place) in all.iter().enumerate() {
                    // spread out, so that empty places lie in between
                    let (g, i) = (n % groups, (n / groups * 3) % PLACES);
                    let from = g * group;
                    assert_eq!(blob[from + i], 0x80, "the test's table is too small");
                    blob[from + i] = place[0] & 0x7F;
                    blob[from + PLACES + i * size..][..size].copy_from_slice(place);
                }
                let mut h = vec![0u8; 16];
                h[..4].copy_from_slice(&(groups as u32).to_le_bytes());
                h[8..].copy_from_slice(&((head + 0x1000_0000) as u64).to_le_bytes());
                m.push((head, h));
                m.push((head + 0x1000_0000, blob));
            };
            let mut lists = Vec::new();
            let all = packs
                .iter()
                .enumerate()
                .map(|(n, (hash, loaded, items))| {
                    let list = 0x7000_0000 + n * 0x1_0000;
                    let mut p = vec![0u8; PACK];
                    p[..4].copy_from_slice(&hash.to_le_bytes());
                    p[PACK_ITEM_COUNT..][..4].copy_from_slice(&(items.len() as u32).to_le_bytes());
                    p[PACK_ITEMS..][..8].copy_from_slice(&(list as u64).to_le_bytes());
                    p[PACK_LOADED] = u8::from(*loaded);
                    lists.push((list, items.iter().flat_map(|i| i.to_le_bytes()).collect()));
                    p
                })
                .collect();
            put(BASE + PACKS, 2, PACK, all);
            let all = times
                .iter()
                .map(|(item, n)| {
                    let mut p = vec![0u8; KNOWN];
                    p[..4].copy_from_slice(&item.to_le_bytes());
                    p[KNOWN_TIMES..][..2].copy_from_slice(&n.to_le_bytes());
                    p
                })
                .collect();
            put(table + INDEX, 4, KNOWN, all);
            m.extend(lists);
            Self(m)
        }

        fn get(&self, addr: usize, len: usize) -> Option<Vec<u8>> {
            let (start, bytes) = self.0.iter().find(|(s, b)| addr >= *s && addr + len <= s + b.len())?;
            Some(bytes[addr - start..][..len].to_vec())
        }

        pub(crate) fn store(&self) -> Option<Store> {
            Store::read_with(BASE, &|a, n| self.get(a, n))
        }
    }

    /// 1..=4 are the parts of a deputy, 5 a watch anybody can wear that is in a pack as well, 6 a shirt in no pack.
    fn town() -> Memory {
        let (deputy, tourist, gone): (&[u32], &[u32], &[u32]) = (&[1, 2, 3, 4, 5], &[3, 7, 8], &[1, 2, 3, 4, 7]);
        Memory::new(
            &[(0x9D9B_4E97, true, deputy), (0x50B3_34F0, true, tourist), (0x1111_1111, false, gone)],
            &[(1, 1), (2, 1), (3, 2), (4, 1), (5, 2), (6, 1), (7, 1), (8, 1)],
        )
    }

    #[test]
    fn a_body_from_the_game_is_kept_by_its_own_pack() {
        let s = town().store().unwrap();
        assert_eq!(s.packs.iter().map(|p| p.hash).collect::<Vec<_>>(), [0x50B3_34F0, 0x9D9B_4E97], "only loaded ones");
        assert_eq!((1..=9).filter(|i| s.borrowed.contains(i)).collect::<Vec<_>>(), [1, 2, 3, 4, 7, 8]);
        assert_eq!(s.behind(&[1, 2, 3, 4, 5, 6], &[]), [0x9D9B_4E97]);
        assert_eq!(s.behind(&[5, 6, 9], &[]), Vec::<u32>::new(), "the game keeps these itself");
        // a piece borrowed from a passer-by needs that one's pack too
        assert_eq!(s.behind(&[1, 2, 6, 7], &[]), [0x9D9B_4E97, 0x50B3_34F0]);
    }

    #[test]
    fn only_what_stays_is_offered() {
        let s = town().store().unwrap();
        let offered = |worn: &[u32]| (1..=9).filter(|&i| s.lasting(worn)(i)).collect::<Vec<u32>>();
        assert_eq!(offered(&[1, 2, 5, 6]), [1, 2, 3, 4, 5, 6, 9], "the deputy's own and what the game has");
        assert_eq!(offered(&[3, 7, 8, 6]), [3, 5, 6, 7, 8, 9], "a tourist");
        assert_eq!(offered(&[5, 6]), [5, 6, 9]);
        // the one shirt of a passer-by does not bring that one's wardrobe along
        assert_eq!(offered(&[1, 2, 4, 7]), [1, 2, 3, 4, 5, 6, 9]);
    }

    #[test]
    fn a_pack_that_is_held_already_comes_first() {
        let s = town().store().unwrap();
        assert_eq!(s.behind(&[3], &[]), [0x50B3_34F0]);
        assert_eq!(s.behind(&[3], &[0x9D9B_4E97]), [0x9D9B_4E97]);
        assert_eq!(s.behind(&[1, 3], &[0x50B3_34F0]), [0x50B3_34F0, 0x9D9B_4E97]);
        assert_eq!(s.behind(&[1], &[0x50B3_34F0]), [0x9D9B_4E97], "one that has nothing of it is no help");
    }

    #[test]
    fn a_table_that_makes_no_sense_is_not_read() {
        let none = Memory(Vec::new());
        assert!(none.store().is_none());
        let mut m = town();
        let head = m.0.iter_mut().find(|(a, _)| *a == BASE + PACKS).unwrap();
        head.1[..4].copy_from_slice(&(MAX_GROUPS + 1).to_le_bytes());
        assert!(m.store().is_none());
        let head = m.0.iter_mut().find(|(a, _)| *a == BASE + PACKS).unwrap();
        head.1[..4].fill(0);
        assert!(m.store().is_some_and(|s| s.packs.is_empty() && s.behind(&[1, 2], &[]).is_empty()));
    }
}
