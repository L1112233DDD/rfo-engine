//! PvP loadout: the weapons a player picked, lent to them for as long as they are in PvP.
//!
//! The player's own guns are off the body for that time and stay in their inventory: whoever dies in PvP loses the gun
//! in their hand. Each weapon in an inventory has an id of its own, and a loan remembers which ones were there before.
//! So exactly what was added goes back, the player has as many of each as before, and the rounds are as many as they
//! were. The story's saves wait from the start (`holds_saves`, `SavingByHand`): a crash cannot leave PvP weapons in a
//! save.
//!
//! Of a gun the player owns the game may make no second one. Their own has to do then.
//! [0x142EC72C0 asks 0x1412007D0 for one like it unless the byte at rva 0x7ED56A0 is set | build 1794606036 | read in
//! the code]
//!
//! The body has room for two long guns. A third picked one waits in the bag until the player's key (`swap`) trades it
//! for the one they hold.
//!
//! No game calls here: `Arms` answers for the player's ped, see `PedArms` in lib.rs.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::logic::UNARMED;

/// Between two steps; each does one thing to the player's weapons.
const STEP_MS: u64 = 150;
/// A change of weapon needs a moment before it shows in the hand.
const SWITCH_MS: u64 = 500;
/// Steps spent on moving one weapon or getting it out of the inventory.
const MAX_TRIES: u32 = 20;
/// The game takes a moment to move a gun; it is asked again every so many steps.
const ASK_AGAIN: u32 = 4;
/// The guns each place on the body has room for. [both places seen full, a third long gun was never put on the body |
/// build 1794606036 | seen in the game]
const ROOM: usize = 2;
/// How often a weapon is asked for that does not come at all, and the steps in between: one the game has not in
/// memory yet takes a while. [the first pistol after a start was not there after 330 ms | seen in the game]
const GIVES: u32 = 3;
const GIVE_AGAIN: u32 = 13;
/// Steps a weapon has for itself: it reaches its place on the body through the hand, and the next one given takes the
/// hand away from it. [rifle, shotgun and pistol 150 ms apart, on a new body: only the pistol came out; one at a time
/// each needs up to 230 ms | build 1794606036 | seen in the game]
const ALONE: u32 = 6;
/// Steps the first weapon has to stay in the hand before the hand is the player's: a gun the game gives, it draws by
/// itself a moment later. [the pistol 320 ms after it was given | build 1794606036 | seen in the game]
const STAYS: u32 = 4;
const DRAW_STEPS: u32 = 12;
/// A save that was under way when PvP began is over by then. [the game writes one within a second or two | seen in the
/// game]
const SAVE_MS: u64 = 10_000;
/// The key for the other long gun is forgotten when nothing can be done by then: at the wheel, in the water.
const SWAP_MS: u64 = 1500;
/// A change of character waits this long for the loan.
const RECALL_MS: u64 = 6000;
/// Weapons lent to a character who never came back stop holding the story's saves after this.
const ABANDON_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub weapon: u32,
    /// Rounds to start with; `None`: as many as the game lets the player carry.
    pub most: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ammo {
    pub kind: u32,
    pub count: i32,
    pub max: i32,
}

pub type Id = [u64; 2];

/// One weapon out of the player's inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gun {
    pub weapon: u32,
    pub id: Id,
}

/// Where a gun is carried on the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Shoulder,
    Holster,
}

pub trait Arms {
    /// Which inventory the player's ped uses; `None` while their weapons cannot be touched at all.
    fn inventory(&mut self) -> Option<i32>;
    /// Standing on their own feet, where a weapon can be put in the hand.
    fn steady(&mut self) -> bool;
    /// The story is being saved right now.
    fn saving(&mut self) -> bool;
    /// On the body.
    fn has(&mut self, weapon: u32) -> bool;
    fn give(&mut self, weapon: u32);
    fn in_hand(&mut self) -> u32;
    fn take_in_hand(&mut self, weapon: u32);
    /// `None` for a weapon without rounds, or one the game cannot answer for.
    fn ammo(&mut self, weapon: u32) -> Option<Ammo>;
    fn set_ammo(&mut self, kind: u32, count: i32);
    fn rounds(&mut self, kind: u32) -> i32;
    /// Where a gun like this goes; `None` for a grenade, a knife and everything else that takes no gun's place.
    fn place(&mut self, weapon: u32) -> Option<Place>;
    /// The guns on the body, the one in the hand too.
    fn worn(&mut self) -> Vec<Gun>;
    /// Every one like it in the inventory, on the body or not; `None` when the game cannot tell right now.
    fn copies(&mut self, weapon: u32) -> Option<Vec<Id>>;
    /// Out of the inventory for good.
    fn remove(&mut self, gun: Gun);
    /// Off the body, to where the player keeps it.
    fn put_away(&mut self, gun: Gun);
    fn put_back(&mut self, gun: Gun);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The game would not give this weapon.
    Refused(u32),
    /// This weapon could not be taken back.
    Kept(u32),
    /// One of the player's own is not where it was, on the body or only in the inventory.
    Misplaced(u32),
    /// One of the player's own was lost, and the game gives no other for it.
    Gone(u32),
}

#[derive(Default)]
struct Loan {
    inventory: i32,
    /// What was handed out, and the ones like it that were in the inventory before.
    lent: Vec<(u32, Vec<Id>)>,
    /// The player's own guns, off the body.
    away: Vec<Gun>,
    /// Those of their own that were only in the inventory before.
    stash: Vec<Id>,
    /// Those of their own that do for a weapon the game makes no second one of.
    used: Vec<Gun>,
    /// Rounds of each kind before PvP.
    ammo: Vec<(u32, i32)>,
}

impl Loan {
    fn remember(&mut self, ammo: Ammo) {
        if !self.ammo.iter().any(|&(kind, _)| kind == ammo.kind) {
            self.ammo.push((ammo.kind, ammo.count));
        }
    }

    /// Whether this very gun was handed out.
    fn holds(&self, gun: &Gun) -> bool {
        self.lent.iter().any(|(weapon, before)| *weapon == gun.weapon && !before.contains(&gun.id))
    }

    /// The player keeps this one for one of theirs that is gone.
    fn replace(&mut self, gone: Id, new: Id) {
        let lent = self.lent.iter_mut().flat_map(|l| l.1.iter_mut());
        let ids = lent.chain(&mut self.stash).chain(self.away.iter_mut().map(|g| &mut g.id));
        ids.filter(|id| **id == gone).for_each(|id| *id = new);
    }

    /// This one of theirs does not come back.
    fn forget(&mut self, id: Id) {
        self.away.retain(|g| g.id != id);
        self.stash.retain(|i| *i != id);
    }
}

/// A weapon on its way to the player.
struct Asking {
    weapon: u32,
    steps: u32,
    /// Out of the bag: the kind and number of rounds it had.
    rounds: Option<(u32, i32)>,
}

/// The first weapon on its way to the hand.
#[derive(Clone, Copy)]
struct Drawing {
    /// Steps it has to stay there, and those it has been there without a break.
    stays: u32,
    there: u32,
    steps: u32,
}

#[derive(Default)]
pub struct Loadout {
    picks: Option<Vec<Pick>>,
    /// Handed out by an admin during PvP: part of the loan, allowed in the hand.
    extra: Vec<u32>,
    filled: Vec<u32>,
    /// What kind of rounds the weapons handed out take.
    kinds: Vec<(u32, u32)>,
    refused: Vec<u32>,
    asking: Vec<Asking>,
    drawing: Option<Drawing>,
    /// When the player wanted another long gun, and which one if not just the next.
    swap: Option<(u64, Option<u32>)>,
    /// The long gun on its way back into the bag, and the steps spent on it.
    leaving: Option<(Gun, u32)>,
    /// The weapon to hand out and take in the hand before all others.
    first: Option<u32>,
    /// The long gun the player held last.
    held: u32,
    bag: Option<u32>,
    /// The player's own guns on their way off the body or back, and the steps spent on each.
    moving: Vec<(Id, u32)>,
    /// Those of them the game does not take off the body.
    fixed: Vec<Id>,
    /// The weapon the player was just moved away from.
    pushed: u32,
    /// The weapon on its way back, and the steps spent on it.
    returning: (u32, u32),
    /// One of the player's own that is gone, the ones like it before they got another, and the steps spent on that.
    renewing: Option<(Id, Vec<Id>, u32)>,
    asked_ms: u64,
    recalled_ms: Option<u64>,
    released_ms: u64,
    inventory: Option<i32>,
    loans: Vec<Loan>,
    next_ms: u64,
}

impl Loadout {
    /// New picks, also to fill up the rounds again; `None` hands everything back.
    pub fn ask(&mut self, now: u64, picks: Option<Vec<Pick>>) {
        if picks.is_none() {
            self.extra.clear();
            if self.picks.is_some() {
                self.released_ms = now;
            }
        } else if self.picks.is_none() {
            self.asked_ms = now;
        }
        self.picks = picks;
        self.start_over();
        self.recalled_ms = None;
    }

    /// Another body, or everything anew for the same one.
    fn start_over(&mut self) {
        self.filled.clear();
        self.kinds.clear();
        self.refused.clear();
        self.asking.clear();
        self.moving.clear();
        self.fixed.clear();
        self.returning = (0, 0);
        self.renewing = None;
        self.drawing = Some(Drawing { stays: STAYS, there: 0, steps: 0 });
        (self.swap, self.leaving, self.first, self.bag) = (None, None, None, None);
    }

    pub fn active(&self) -> bool {
        self.picks.is_some()
    }

    /// The player's key: the long gun that has no room on the body, for the one they hold.
    pub fn swap(&mut self, now: u64) {
        self.swap = Some((now, None));
    }

    /// The long gun the key would bring out.
    pub fn in_bag(&self) -> Option<u32> {
        self.bag
    }

    pub fn lend(&mut self, now: u64, weapon: u32) {
        if !self.wanted().contains(&weapon) {
            self.extra.push(weapon);
        }
        self.refused.retain(|&w| w != weapon);
        self.filled.retain(|&w| w != weapon);
        self.swap = Some((now, Some(weapon)));
    }

    /// In PvP, and for as long as the character being played still carries something lent, at the wheel for an hour too.
    pub fn holds_saves(&self, now: u64) -> bool {
        let carries = self.loans.iter().any(|l| Some(l.inventory) == self.inventory);
        self.active() || carries || !self.loans.is_empty() && now < self.released_ms + ABANDON_MS
    }

    /// Before the player becomes another character: true while this one still holds something lent.
    pub fn recall(&mut self, now: u64, inventory: Option<i32>) -> bool {
        let since = *self.recalled_ms.get_or_insert(now);
        let owes = inventory.is_some_and(|inv| self.loans.iter().any(|l| l.inventory == inv));
        if owes && now < since + RECALL_MS {
            return true;
        }
        self.recalled_ms = None;
        self.start_over();
        false
    }

    /// Nothing can be handed back for now: the time for it begins anew.
    pub fn recall_later(&mut self) {
        self.recalled_ms = None;
    }

    fn wanted(&self) -> Vec<u32> {
        if self.recalled_ms.is_some() {
            return Vec::new();
        }
        let picks = self.picks.iter().flatten().map(|p| p.weapon);
        picks.chain(self.extra.iter().copied()).collect()
    }

    fn loan(&mut self, inventory: i32) -> &mut Loan {
        let at = self.loans.iter().position(|l| l.inventory == inventory).unwrap_or_else(|| {
            self.loans.push(Loan { inventory, ..Loan::default() });
            self.loans.len() - 1
        });
        &mut self.loans[at]
    }

    /// Handed out, or the player's own in place of such a one.
    fn is_for_pvp(&self, inventory: i32, gun: &Gun) -> bool {
        self.loans.iter().any(|l| l.inventory == inventory && (l.holds(gun) || l.used.contains(gun)))
    }

    /// On the body, ready to be taken in the hand. Of the player's own guns only one that has to do, or would not leave.
    fn carries(&self, inventory: i32, weapon: u32, worn: &[Gun], arms: &mut dyn Arms) -> bool {
        if arms.place(weapon).is_none() {
            return arms.has(weapon);
        }
        worn.iter().any(|g| g.weapon == weapon && (self.fixed.contains(&g.id) || self.is_for_pvp(inventory, g)))
    }

    /// One more step spent on moving this gun: whether to ask the game (again), or `None` when it is of no use.
    fn move_on(&mut self, id: Id) -> Option<bool> {
        let at = self.moving.iter().position(|m| m.0 == id).unwrap_or_else(|| {
            self.moving.push((id, 0));
            self.moving.len() - 1
        });
        let tries = self.moving[at].1;
        self.moving[at].1 += 1;
        (tries < MAX_TRIES).then_some(tries % ASK_AGAIN == 0)
    }

    /// `is_weapon` tells a real weapon from a phone, a ball or a camera in the hand.
    pub fn step(&mut self, now: u64, is_weapon: &dyn Fn(u32) -> bool, arms: &mut dyn Arms) -> Option<Event> {
        if now < self.next_ms || (!self.active() && self.loans.is_empty()) {
            return None;
        }
        let inventory = arms.inventory()?;
        self.next_ms = now + STEP_MS;
        if self.inventory != Some(inventory) {
            self.inventory = Some(inventory);
            self.start_over();
        }
        // From here on saves are held; the one that was on its way must not find anything lent.
        if self.loans.is_empty() && now < self.asked_ms + SAVE_MS && arms.saving() {
            return None;
        }
        let wanted = self.wanted();
        let worn = arms.worn();
        // What goes back goes by its id, for which a change of character does not wait until the player stands.
        if arms.steady() || self.recalled_ms.is_some() {
            match self.hand_back(inventory, &wanted, &worn, arms) {
                Progress::Busy(event) => return event,
                Progress::Done => {}
            }
            if !self.active() || self.recalled_ms.is_some() || self.make_room(now, inventory, &wanted, &worn, arms) {
                return None;
            }
            match self.hand_out(inventory, &wanted, &worn, arms) {
                Progress::Busy(event) => return event,
                Progress::Done => {}
            }
        }
        if self.active() && self.recalled_ms.is_none() {
            self.keep_to(now, inventory, &wanted, &worn, is_weapon, arms);
        }
        None
    }

    fn hand_back(&mut self, inventory: i32, wanted: &[u32], worn: &[Gun], arms: &mut dyn Arms) -> Progress {
        let Some(at) = self.loans.iter().position(|l| l.inventory == inventory) else { return Progress::Done };
        // What the game took in and never put on the body goes as well.
        let over = |weapon: u32| !wanted.contains(&weapon) || self.refused.contains(&weapon);
        while let Some((weapon, before)) = self.loans[at].lent.iter().find(|(w, _)| over(*w)).cloned() {
            if self.returning.0 != weapon {
                self.returning = (weapon, 0);
            }
            let all = arms.copies(weapon);
            let left = all.as_ref().and_then(|all| all.iter().copied().find(|id| !before.contains(id)));
            let gone = all.as_ref().and_then(|all| before.iter().copied().find(|id| !all.contains(id)));
            if let (Some(gone), Some(id)) = (gone, left) {
                self.loans[at].replace(gone, id);
                continue;
            }
            let settled = all.is_some() && left.is_none() && gone.is_none();
            let tries = self.returning.1;
            if !settled && tries < MAX_TRIES {
                self.returning.1 += 1;
                match left {
                    Some(id) => take(Gun { weapon, id }, tries + 1, arms),
                    None if gone.is_some() && tries % GIVE_AGAIN == 0 => arms.give(weapon),
                    None => {}
                }
                return Progress::Busy(None);
            }
            self.returning = (0, 0);
            self.loans[at].lent.retain(|(w, _)| *w != weapon);
            // What did for it is only the player's own again.
            self.loans[at].used.retain(|g| g.weapon != weapon);
            if let Some(id) = gone {
                self.loans[at].forget(id);
            }
            if !settled {
                return Progress::Busy(Some(if gone.is_some() { Event::Gone(weapon) } else { Event::Kept(weapon) }));
            }
        }
        if self.active() && self.recalled_ms.is_none() {
            return Progress::Done;
        }
        if let Some(progress) = self.renew(at, arms) {
            return progress;
        }
        // What did for a lent one makes room first for those that were on the body.
        let loan = &mut self.loans[at];
        loan.away.retain(|gun| !worn.contains(gun));
        let out: Vec<Gun> = worn.iter().copied().filter(|g| loan.stash.contains(&g.id)).collect();
        let moves = if out.is_empty() { loan.away.clone() } else { out.clone() };
        for &gun in &moves {
            match self.move_on(gun.id) {
                Some(true) if out.is_empty() => arms.put_back(gun),
                Some(true) => arms.put_away(gun),
                Some(false) => {}
                None => {
                    self.loans[at].forget(gun.id);
                    return Progress::Busy(Some(Event::Misplaced(gun.weapon)));
                }
            }
        }
        if !moves.is_empty() {
            return Progress::Busy(None);
        }
        for (kind, count) in self.loans.remove(at).ammo {
            arms.set_ammo(kind, count);
        }
        Progress::Done
    }

    /// A gun that went off the player's body and is nowhere now: they get another one like it.
    fn renew(&mut self, at: usize, arms: &mut dyn Arms) -> Option<Progress> {
        let (gun, all) = self.loans[at].away.iter().find_map(|&gun| {
            let all = arms.copies(gun.weapon)?;
            (!all.contains(&gun.id)).then_some((gun, all))
        })?;
        let same = self.renewing.take().filter(|(id, ..)| *id == gun.id);
        let (_, before, tries) = same.unwrap_or_else(|| (gun.id, all.clone(), 0));
        if let Some(&new) = all.iter().find(|id| !before.contains(id)) {
            self.loans[at].replace(gun.id, new);
        } else if tries == GIVES * GIVE_AGAIN {
            self.loans[at].forget(gun.id);
            return Some(Progress::Busy(Some(Event::Gone(gun.weapon))));
        } else {
            if tries % GIVE_AGAIN == 0 {
                arms.give(gun.weapon);
            }
            self.renewing = Some((gun.id, before, tries + 1));
        }
        Some(Progress::Busy(None))
    }

    /// The player's own guns leave the body, and the key trades the long gun in the hand for the one in the bag. True
    /// while one is on its way.
    fn make_room(
        &mut self,
        now: u64,
        inventory: i32,
        wanted: &[u32],
        worn: &[Gun],
        arms: &mut dyn Arms,
    ) -> bool {
        self.see_what_came(inventory, wanted, worn, arms);
        let own: Vec<Gun> =
            worn.iter().copied().filter(|g| !self.is_for_pvp(inventory, g) && !self.fixed.contains(&g.id)).collect();
        self.moving.retain(|(id, _)| own.iter().any(|g| g.id == *id));
        for &gun in &own {
            match self.move_on(gun.id) {
                Some(true) => {
                    let ammo = arms.ammo(gun.weapon);
                    let loan = self.loan(inventory);
                    // One that was not on the body before has only come out in place of the lent one.
                    if !loan.stash.contains(&gun.id) && !loan.away.contains(&gun) {
                        // The rounds in its magazine leave with it.
                        if let Some(ammo) = ammo {
                            loan.remember(ammo);
                        }
                        loan.away.push(gun);
                    }
                    arms.put_away(gun);
                }
                Some(false) => {}
                None => {
                    self.fixed.push(gun.id);
                    self.loan(inventory).away.retain(|g| *g != gun);
                }
            }
        }
        if own.iter().any(|g| !self.fixed.contains(&g.id)) {
            return true;
        }

        let long: Vec<Gun> = worn.iter().copied().filter(|g| arms.place(g.weapon) == Some(Place::Shoulder)).collect();
        let on_body = |weapon: u32| long.iter().any(|g| g.weapon == weapon);
        let in_hand = arms.in_hand();
        if wanted.contains(&in_hand) && on_body(in_hand) {
            self.held = in_hand;
        }
        if self.leaving.is_none() && self.first.is_none() {
            let waits = |w: &u32| arms.place(*w) == Some(Place::Shoulder) && !on_body(*w) && !self.refused.contains(w);
            let waiting: Vec<u32> = wanted.iter().copied().filter(waits).collect();
            self.bag = None;
            if waiting.is_empty() {
                self.swap = None;
            } else if long.len() >= ROOM {
                let mut picked = [self.held].into_iter().chain(wanted.iter().copied()).filter(|w| wanted.contains(w));
                let out = picked.find_map(|w| long.iter().find(|g| g.weapon == w && self.is_for_pvp(inventory, g)));
                if let Some(out) = out {
                    let after = wanted.iter().position(|&w| w == out.weapon).map_or(0, |at| at + 1);
                    let next = wanted.iter().cycle().skip(after).copied().find(|w| waiting.contains(w));
                    self.bag = next;
                    let pressed = self.swap.take().filter(|&(at, _)| now <= at + SWAP_MS);
                    let asked = pressed.and_then(|(_, which)| which.map_or(next, |w| waiting.contains(&w).then_some(w)));
                    if asked.is_some() {
                        (self.first, self.drawing) = (asked, None);
                        self.leaving = Some((*out, 0));
                    }
                }
            }
        }
        let Some((gun, tries)) = self.leaving else { return false };
        if !worn.contains(&gun) {
            self.leaving = None;
            return false;
        }
        if tries >= MAX_TRIES {
            (self.leaving, self.first) = (None, None);
            return false;
        }
        self.leaving = Some((gun, tries + 1));
        if !self.loan(inventory).used.contains(&gun) {
            take(gun, tries + 1, arms);
        } else if tries % ASK_AGAIN == 0 {
            arms.put_away(gun);
        }
        true
    }

    /// Asked for a gun the player owns, the game may bring out theirs. That one does until another comes.
    fn see_what_came(&mut self, inventory: i32, wanted: &[u32], worn: &[Gun], arms: &mut dyn Arms) {
        let Some(loan) = self.loans.iter_mut().find(|l| l.inventory == inventory) else { return };
        for &gun in worn.iter().filter(|g| wanted.contains(&g.weapon)) {
            let asked = self.asking.iter().any(|a| a.weapon == gun.weapon && a.steps > 0);
            if !asked || loan.holds(&gun) || loan.used.contains(&gun) {
                continue;
            }
            let is_lent = |id| loan.holds(&Gun { weapon: gun.weapon, id });
            if arms.copies(gun.weapon).is_some_and(|all| !all.into_iter().any(is_lent)) {
                loan.used.push(gun);
            }
        }
        let came: Vec<u32> = worn.iter().filter(|g| loan.holds(g)).map(|g| g.weapon).collect();
        loan.used.retain(|g| wanted.contains(&g.weapon) && !came.contains(&g.weapon));
    }

    fn hand_out(&mut self, inventory: i32, wanted: &[u32], worn: &[Gun], arms: &mut dyn Arms) -> Progress {
        let others = wanted.iter().copied().filter(|&w| Some(w) != self.first);
        for weapon in self.first.into_iter().chain(others).collect::<Vec<_>>() {
            if self.refused.contains(&weapon) {
                continue;
            }
            if self.carries(inventory, weapon, worn, arms) {
                self.arrived(weapon, arms);
                continue;
            }
            if let Some(place) = arms.place(weapon) {
                let coming = self.asking.iter().map(|a| a.weapon);
                let coming = coming.filter(|&w| w != weapon && !worn.iter().any(|g| g.weapon == w));
                let taken = worn.iter().map(|g| g.weapon).chain(coming);
                let there: Vec<u32> = taken.filter(|&w| arms.place(w) == Some(place)).collect();
                if there.len() >= ROOM {
                    if place == Place::Shoulder && there.iter().any(|w| wanted.contains(w)) {
                        continue; // in the bag
                    }
                    return self.refuse(weapon);
                }
            }
            let at = self.asking.iter().position(|a| a.weapon == weapon).unwrap_or_else(|| {
                let kind = self.kinds.iter().find(|k| k.0 == weapon);
                let rounds = kind.map(|&(_, kind)| (kind, arms.rounds(kind)));
                self.asking.push(Asking { weapon, steps: 0, rounds });
                self.asking.len() - 1
            });
            let steps = self.asking[at].steps;
            if steps >= GIVES * GIVE_AGAIN {
                return self.refuse(weapon);
            }
            self.asking[at].steps += 1;
            let Some(copies) = arms.copies(weapon) else { continue };
            let ammo = arms.ammo(weapon);
            let loan = self.loan(inventory);
            if !loan.lent.iter().any(|(w, _)| *w == weapon) {
                // Before the weapon comes with rounds of its own, where the game can already tell.
                if let Some(ammo) = ammo {
                    loan.remember(ammo);
                }
                let off_the_body = copies.iter().filter(|id| !loan.away.iter().any(|g| g.id == **id));
                loan.stash.extend(off_the_body);
                loan.lent.push((weapon, copies.clone()));
            }
            let guns: Vec<Gun> = copies.into_iter().map(|id| Gun { weapon, id }).collect();
            if let Some(gun) = guns.iter().find(|g| loan.holds(g)) {
                // In the inventory, only not on the body yet. Out of the bag, or through the hand.
                match steps % ASK_AGAIN {
                    2 => arms.put_back(*gun),
                    3 => arms.take_in_hand(weapon),
                    _ => {}
                }
            } else if let Some(gun) = guns.iter().find(|g| loan.used.contains(g)) {
                if steps % ASK_AGAIN == 0 {
                    arms.put_back(*gun);
                }
            } else if steps % GIVE_AGAIN == 0 {
                arms.give(weapon);
                return Progress::Busy(None);
            } else if steps == ASK_AGAIN {
                // Rather the one they had on them than one from the bottom of the bag.
                let own = guns.iter().find(|g| loan.away.contains(g)).or(guns.first()).copied();
                if let Some(own) = own {
                    loan.used.push(own);
                    arms.put_back(own);
                }
            }
            if steps < ALONE {
                return Progress::Busy(None);
            }
        }
        let extra = self.extra.iter().map(|&weapon| Pick { weapon, most: None });
        for pick in self.picks.iter().flatten().copied().chain(extra).collect::<Vec<_>>() {
            if self.filled.contains(&pick.weapon) || !self.carries(inventory, pick.weapon, worn, arms) {
                continue;
            }
            self.filled.push(pick.weapon);
            let Some(ammo) = arms.ammo(pick.weapon) else { continue };
            self.loan(inventory).remember(ammo);
            self.kinds.push((pick.weapon, ammo.kind));
            let count = pick.most.map_or(ammo.max, |most| most.min(ammo.max));
            if count > ammo.count || pick.most.is_some() {
                arms.set_ammo(ammo.kind, count);
            }
        }
        if let Some(mut drawing) = self.drawing {
            let mut order = self.first.into_iter().chain(wanted.iter().copied());
            if let Some(weapon) = order.find(|&w| self.carries(inventory, w, worn, arms)) {
                drawing.there = if arms.in_hand() == weapon { drawing.there + 1 } else { 0 };
                if drawing.there < drawing.stays && drawing.steps < DRAW_STEPS {
                    if drawing.there == 0 && drawing.steps % 2 == 0 {
                        arms.take_in_hand(weapon);
                    }
                    drawing.steps += 1;
                    self.drawing = Some(drawing);
                    return Progress::Busy(None);
                }
                (self.drawing, self.first) = (None, None);
            }
        }
        Progress::Done
    }

    fn arrived(&mut self, weapon: u32, arms: &mut dyn Arms) {
        if self.first == Some(weapon) && self.drawing.is_none() {
            self.drawing = Some(Drawing { stays: 1, there: 0, steps: 0 });
        }
        let Some(at) = self.asking.iter().position(|a| a.weapon == weapon) else { return };
        if let Some((kind, count)) = self.asking.remove(at).rounds {
            arms.set_ammo(kind, count);
        }
    }

    fn refuse(&mut self, weapon: u32) -> Progress {
        self.asking.retain(|a| a.weapon != weapon);
        self.refused.push(weapon);
        if self.first == Some(weapon) {
            self.first = Some(self.held).filter(|held| self.wanted().contains(held));
        }
        Progress::Busy(Some(Event::Refused(weapon)))
    }

    /// Only the picked weapons are for PvP: one of the player's own goes back in the pocket.
    fn keep_to(
        &mut self,
        now: u64,
        inventory: i32,
        wanted: &[u32],
        worn: &[Gun],
        is_weapon: &dyn Fn(u32) -> bool,
        arms: &mut dyn Arms,
    ) {
        let held = arms.in_hand();
        if held == 0 || held == UNARMED || wanted.contains(&held) || !is_weapon(held) {
            self.pushed = 0;
            return;
        }
        let ready = |w: &u32| self.pushed != held && self.carries(inventory, *w, worn, arms);
        let first = wanted.iter().copied().find(ready);
        arms.take_in_hand(first.unwrap_or(UNARMED));
        self.pushed = held;
        self.next_ms = now + SWITCH_MS;
    }
}

enum Progress {
    Busy(Option<Event>),
    Done,
}

/// What the game's mark for a save by hand says while one is under way.
const UNDER_WAY: u32 = 1;

/// Whoever saves by hand, from the game's own menu, is not asked whether the story's saves wait. But the game begins no
/// second one while its mark says that one is under way.
#[derive(Default)]
pub struct SavingByHand {
    /// What the mark said before it was ours.
    before: Option<u32>,
}

impl SavingByHand {
    /// Every frame. True while one that the player began before is still under way.
    pub fn keep_shut(&mut self, shut: bool, mark: &AtomicU32) -> bool {
        if !shut {
            if let Some(before) = self.before.take() {
                let _ = mark.compare_exchange(UNDER_WAY, before, Ordering::AcqRel, Ordering::Relaxed);
            }
            return false;
        }
        let now = mark.load(Ordering::Acquire);
        if now != UNDER_WAY && mark.compare_exchange(now, UNDER_WAY, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            self.before = Some(now);
        }
        self.before.is_none()
    }

    pub fn is_shut(&self) -> bool {
        self.before.is_some()
    }
}

/// Out of the inventory. One that stays is taken in the hand first: from there the game takes it for sure.
fn take(gun: Gun, tries: u32, arms: &mut dyn Arms) {
    if tries % ASK_AGAIN == 0 && arms.has(gun.weapon) {
        arms.take_in_hand(gun.weapon);
    } else {
        arms.remove(gun);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const RIFLE: u32 = 0x298D_4E30;
    const SHOTGUN: u32 = 0xF238_661C;
    const SNIPER: u32 = 0xC4E9_D4ED;
    const OWN_RIFLE: u32 = 0x5EA6_E528;
    const OWN_SHOTGUN: u32 = 0xA4C5_1AAE;
    const PISTOL: u32 = 0x6370_1876;
    const OWN_PISTOL: u32 = 0x362C_337E;
    const OWN_SMG: u32 = 0x9B87_7501;
    const GRENADE: u32 = 0xC24E_18BF;
    const KNIFE: u32 = 0x99B5_07EA;
    const BALL: u32 = 0x665A_20B5;
    /// The player's own weapons have lower ids.
    const GIVEN: u64 = 1000;

    /// Pistol and submachine gun share their rounds; everything else has its own.
    fn kind_of(weapon: u32) -> u32 {
        if weapon == OWN_SMG { PISTOL } else { weapon }
    }

    fn place_of(weapon: u32) -> Option<Place> {
        match weapon {
            RIFLE | SHOTGUN | SNIPER | OWN_RIFLE | OWN_SHOTGUN => Some(Place::Shoulder),
            PISTOL | OWN_PISTOL | OWN_SMG => Some(Place::Holster),
            _ => None,
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Item {
        weapon: u32,
        id: Id,
        worn: bool,
    }

    #[derive(Default)]
    struct Ped {
        inventory: i32,
        away: bool,
        in_car: bool,
        items: Vec<Item>,
        hand: u32,
        rounds: HashMap<u32, i32>,
        gives: u32,
        /// Not even in the inventory after it was given; in it, but never on the body; never out of it again.
        refuses: Vec<u32>,
        strands: Vec<u32>,
        keeps: Vec<u32>,
        /// Steps until such a weapon is on the body after it was given.
        late: Vec<(u32, u32)>,
        coming: Vec<(Id, u32)>,
        /// What is on its way to the body stays in the inventory when another weapon goes to the hand, until it is
        /// taken in the hand itself.
        one_at_a_time: bool,
        stuck: Vec<Id>,
        overtaken: usize,
        /// The game draws a gun it gave by itself, this many steps after it is on the body.
        draws_late: Option<u32>,
        drawing: Option<(u32, u32)>,
        /// Whoever has one like it at home gets that one on the body.
        takes_the_old_one: bool,
        /// Nobody can have two of the same.
        one_of_each: bool,
        /// How many of their own guns were taken off the body so far.
        stowed: u32,
        /// Own guns that never leave the body.
        glued: bool,
        /// Lent guns only go from the hand.
        clings: bool,
        saving: bool,
        /// The inventory cannot be read.
        blind: bool,
    }

    impl Ped {
        fn with(own: &[(u32, bool)]) -> Self {
            let item = |(i, &(weapon, worn)): (usize, &(u32, bool))| Item { weapon, id: [i as u64 + 1, 7], worn };
            Ped { inventory: 1, items: own.iter().enumerate().map(item).collect(), ..Ped::default() }
        }

        fn worn_ones(&self) -> Vec<u32> {
            self.items.iter().filter(|i| i.worn).map(|i| i.weapon).collect()
        }

        fn long(&self) -> Vec<u32> {
            self.worn_ones().into_iter().filter(|&w| place_of(w) == Some(Place::Shoulder)).collect()
        }

        fn put_on(&mut self, id: Id) {
            let Some(at) = self.items.iter().position(|i| i.id == id && !i.worn) else { return };
            let weapon = self.items[at].weapon;
            let there = self.worn_ones().iter().filter(|&&w| place_of(w) == place_of(weapon)).count();
            if place_of(weapon).is_none() || there < 2 && !self.strands.contains(&weapon) {
                self.items[at].worn = true;
            }
        }

        fn settle(&mut self) {
            for (id, _) in self.coming.extract_if(.., |c| c.1 == 0).collect::<Vec<_>>() {
                self.put_on(id);
                let came = self.items.iter().find(|i| i.id == id && i.worn).map(|i| i.weapon);
                self.drawing = came.zip(self.draws_late).or(self.drawing);
            }
        }

        fn lose(&mut self, weapon: u32) {
            self.items.retain(|i| !(i.weapon == weapon && i.worn));
            self.hand = UNARMED;
        }

        fn overtake(&mut self) {
            if self.one_at_a_time {
                self.overtaken += self.coming.len();
                self.stuck.extend(self.coming.drain(..).map(|c| c.0));
            }
        }
    }

    impl Arms for Ped {
        fn inventory(&mut self) -> Option<i32> {
            (!self.away).then_some(self.inventory)
        }
        fn steady(&mut self) -> bool {
            if let Some((weapon, left)) = self.drawing.take() {
                match left {
                    0 if self.has(weapon) => self.hand = weapon,
                    0 => {}
                    _ => self.drawing = Some((weapon, left - 1)),
                }
            }
            self.coming.iter_mut().for_each(|c| c.1 = c.1.saturating_sub(1));
            self.settle();
            !self.in_car
        }
        fn saving(&mut self) -> bool {
            self.saving
        }
        fn has(&mut self, weapon: u32) -> bool {
            self.worn_ones().contains(&weapon)
        }
        fn give(&mut self, weapon: u32) {
            self.gives += 1;
            if self.refuses.contains(&weapon) {
                return;
            }
            self.overtake();
            let old = self.items.iter().find(|i| i.weapon == weapon && !i.worn).map(|i| i.id);
            let old = old.filter(|_| self.takes_the_old_one);
            *self.rounds.entry(kind_of(weapon)).or_default() += 12;
            let mut comes = old;
            if !self.one_of_each || !self.items.iter().any(|i| i.weapon == weapon) {
                let id = [GIVEN + u64::from(self.gives), 7];
                self.items.push(Item { weapon, id, worn: false });
                comes = Some(old.unwrap_or(id));
            }
            let late = self.late.iter().find(|l| l.0 == weapon).map_or(0, |l| l.1);
            self.coming.extend(comes.map(|id| (id, late)));
            self.settle();
        }
        fn in_hand(&mut self) -> u32 {
            self.hand
        }
        fn take_in_hand(&mut self, weapon: u32) {
            let is_this = |id: &Id| self.items.iter().any(|i| i.id == *id && i.weapon == weapon);
            if self.stuck.iter().any(is_this) {
                // All others come out with it.
                std::mem::take(&mut self.stuck).into_iter().for_each(|id| self.put_on(id));
            } else if !self.coming.iter().any(|c| is_this(&c.0)) {
                self.overtake();
            }
            if weapon == UNARMED || self.has(weapon) {
                self.hand = weapon;
            }
        }
        fn ammo(&mut self, weapon: u32) -> Option<Ammo> {
            let kind = kind_of(weapon);
            Some(Ammo { kind, count: self.rounds(kind), max: 250 })
        }
        fn set_ammo(&mut self, kind: u32, count: i32) {
            self.rounds.insert(kind, count);
        }
        fn rounds(&mut self, kind: u32) -> i32 {
            self.rounds.get(&kind).copied().unwrap_or(0)
        }
        fn place(&mut self, weapon: u32) -> Option<Place> {
            place_of(weapon)
        }
        fn worn(&mut self) -> Vec<Gun> {
            let guns = self.items.iter().filter(|i| i.worn && place_of(i.weapon).is_some());
            guns.map(|i| Gun { weapon: i.weapon, id: i.id }).collect()
        }
        fn copies(&mut self, weapon: u32) -> Option<Vec<Id>> {
            (!self.blind).then(|| self.items.iter().filter(|i| i.weapon == weapon).map(|i| i.id).collect())
        }
        fn remove(&mut self, gun: Gun) {
            assert!(gun.id[0] > GIVEN, "one of the player's own: {gun:x?}");
            let stays = self.clings && self.hand != gun.weapon;
            if !stays && !self.keeps.contains(&gun.weapon) {
                self.items.retain(|i| i.id != gun.id);
                if !self.has(self.hand) {
                    self.hand = UNARMED;
                }
            }
        }
        fn put_away(&mut self, gun: Gun) {
            let Some(item) = self.items.iter_mut().find(|i| i.id == gun.id && i.worn) else { return };
            if !self.glued {
                item.worn = false;
                self.stowed += 1;
                // The rounds in its magazine go with it.
                *self.rounds.entry(kind_of(gun.weapon)).or_default() -= 10;
                if self.hand == gun.weapon {
                    self.hand = UNARMED;
                }
            }
        }
        fn put_back(&mut self, gun: Gun) {
            if !self.coming.iter().any(|c| c.0 == gun.id) && !self.stuck.contains(&gun.id) {
                self.put_on(gun.id);
            }
        }
    }

    fn is_weapon(w: u32) -> bool {
        w != BALL
    }

    fn picks() -> Option<Vec<Pick>> {
        Some(vec![
            Pick { weapon: RIFLE, most: None },
            Pick { weapon: PISTOL, most: None },
            Pick { weapon: GRENADE, most: Some(3) },
        ])
    }

    /// The four weapons of the loadout page, three of them long.
    fn four() -> Option<Vec<Pick>> {
        Some([RIFLE, SHOTGUN, PISTOL, SNIPER].map(|weapon| Pick { weapon, most: None }).to_vec())
    }

    /// The player's key, and what they hold a moment later.
    fn press(l: &mut Loadout, ped: &mut Ped, now: &mut u64) -> u32 {
        l.swap(*now);
        assert!(run(l, ped, now, 8).is_empty());
        ped.hand
    }

    fn run(l: &mut Loadout, ped: &mut Ped, now: &mut u64, steps: u32) -> Vec<Event> {
        (0..steps)
            .filter_map(|_| {
                *now += SWITCH_MS;
                l.step(*now, &is_weapon, ped)
            })
            .collect()
    }

    /// Someone in the middle of the story: a pistol and a submachine gun on them, 40 rounds.
    fn story_ped() -> Ped {
        let own = Ped::with(&[(PISTOL, true), (OWN_SMG, true), (KNIFE, true)]);
        Ped { hand: OWN_SMG, rounds: HashMap::from([(PISTOL, 40)]), ..own }
    }

    /// What the player has now, to compare with later: every weapon, whether it is on the body, and the rounds.
    fn all_of(ped: &Ped) -> (Vec<Item>, Vec<(u32, i32)>) {
        let mut items = ped.items.clone();
        items.sort_by_key(|i| i.id);
        let mut rounds: Vec<(u32, i32)> = ped.rounds.iter().map(|(&k, &n)| (k, n)).filter(|r| r.1 != 0).collect();
        rounds.sort();
        (items, rounds)
    }

    #[test]
    fn what_was_lent_goes_back_and_the_players_own_stays() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        let before = all_of(&ped);
        run(&mut l, &mut ped, &mut now, 5);
        assert!(all_of(&ped) == before && ped.gives == 0 && !l.holds_saves(now), "nothing happens in the story");
        l.ask(now, picks());
        assert!(l.holds_saves(now), "before the first one is there");
        assert!(run(&mut l, &mut ped, &mut now, 10).is_empty());
        assert_eq!(ped.worn_ones(), [KNIFE, RIFLE, PISTOL, GRENADE]);
        assert!(ped.worn().iter().all(|g| g.id[0] > GIVEN), "their own pistol is not the one that gets lost in PvP");
        assert_eq!((ped.hand, ped.gives), (RIFLE, 3));
        assert_eq!((ped.rounds[&RIFLE], ped.rounds[&PISTOL], ped.rounds[&GRENADE]), (250, 250, 3));
        ped.rounds.insert(PISTOL, 7);
        l.ask(now, None);
        assert!(l.holds_saves(now));
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), before);
        assert!(!l.holds_saves(now));
    }

    #[test]
    fn nobody_saves_by_hand_until_everything_is_given_back() {
        for before in [0, 2] {
            let (mut by_hand, mark) = (SavingByHand::default(), AtomicU32::new(before));
            assert!(!by_hand.keep_shut(false, &mark));
            assert_eq!(mark.load(Ordering::Relaxed), before, "the story is not touched");
            for _ in 0..3 {
                assert!(!by_hand.keep_shut(true, &mark));
                assert!(mark.load(Ordering::Relaxed) == UNDER_WAY && by_hand.is_shut());
            }
            for _ in 0..3 {
                assert!(!by_hand.keep_shut(false, &mark));
                assert!(mark.load(Ordering::Relaxed) == before && !by_hand.is_shut());
            }
        }
    }

    #[test]
    fn a_save_the_player_has_begun_gets_done_first() {
        let (mut by_hand, mark) = (SavingByHand::default(), AtomicU32::new(UNDER_WAY));
        assert!(by_hand.keep_shut(true, &mark) && !by_hand.is_shut());
        // PvP is over before the save is: the mark is still the game's.
        by_hand.keep_shut(false, &mark);
        assert_eq!(mark.load(Ordering::Relaxed), UNDER_WAY);
        assert!(by_hand.keep_shut(true, &mark));
        mark.store(2, Ordering::Relaxed);
        assert!(!by_hand.keep_shut(true, &mark) && by_hand.is_shut());
        by_hand.keep_shut(false, &mark);
        assert_eq!(mark.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn only_the_picked_weapons_stay_in_the_hand() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        for (held, then) in [(KNIFE, RIFLE), (PISTOL, PISTOL), (UNARMED, UNARMED), (BALL, BALL)] {
            ped.hand = held;
            run(&mut l, &mut ped, &mut now, 1);
            assert_eq!(ped.hand, then, "{held:x}");
        }
        // Also at the wheel, where nothing is given or taken.
        (ped.hand, ped.in_car) = (KNIFE, true);
        run(&mut l, &mut ped, &mut now, 1);
        assert_eq!(ped.hand, RIFLE);
        // No weapon at all is a loadout too.
        ped.in_car = false;
        l.ask(now, Some(Vec::new()));
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(ped.worn_ones(), [KNIFE]);
        ped.hand = KNIFE;
        run(&mut l, &mut ped, &mut now, 1);
        assert_eq!(ped.hand, UNARMED);
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn another_loadout_replaces_the_first_and_asking_again_fills_up() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        l.ask(now, Some(vec![Pick { weapon: GRENADE, most: Some(3) }]));
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(ped.worn_ones(), [KNIFE, GRENADE]);
        ped.rounds.insert(GRENADE, 0);
        l.ask(now, Some(vec![Pick { weapon: GRENADE, most: Some(3) }]));
        run(&mut l, &mut ped, &mut now, 3);
        assert_eq!((ped.rounds[&GRENADE], ped.gives), (3, 3));
        // An admin's gift belongs to the loan.
        l.lend(now, RIFLE);
        run(&mut l, &mut ped, &mut now, 3);
        assert!(ped.long() == [RIFLE]);
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn a_weapon_that_takes_its_time_is_given_once() {
        for late in [1, 5, 20, 37] {
            let slow = [RIFLE, PISTOL, GRENADE].map(|w| (w, late)).to_vec();
            let (mut l, mut ped, mut now) = (Loadout::default(), Ped { late: slow, ..story_ped() }, 1000);
            l.ask(now, picks());
            assert!(run(&mut l, &mut ped, &mut now, 60).is_empty(), "{late}");
            assert_eq!((ped.worn_ones().len(), ped.gives, ped.hand), (4, 3, RIFLE), "{late}");
            l.ask(now, None);
            run(&mut l, &mut ped, &mut now, 10);
            assert_eq!(all_of(&ped), all_of(&story_ped()));
        }
    }

    #[test]
    fn no_gun_is_given_while_another_one_is_on_its_way_to_the_body() {
        // The last ones need longer than anything waits for them: the next is given, and they are stuck until later.
        for late in [1, 2, 5, 9, 20] {
            let slow = [RIFLE, SHOTGUN, PISTOL, SNIPER].map(|w| (w, late)).to_vec();
            let (mut l, mut now) = (Loadout::default(), 1000);
            let mut ped = Ped { late: slow, one_at_a_time: true, ..story_ped() };
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 50).is_empty(), "{late}");
            assert_eq!((ped.worn_ones(), ped.gives), (vec![KNIFE, RIFLE, SHOTGUN, PISTOL], 3), "{late}");
            assert!(late > 5 || ped.overtaken == 0, "{late}");
            ped.hand = RIFLE;
            l.swap(now);
            assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
            assert_eq!((ped.hand, ped.long()), (SNIPER, vec![SHOTGUN, SNIPER]), "{late}");
            l.ask(now, None);
            assert!(run(&mut l, &mut ped, &mut now, 20).is_empty());
            assert_eq!(all_of(&ped), all_of(&story_ped()), "{late}");
        }
    }

    #[test]
    fn the_first_weapon_ends_in_the_hand_whatever_the_game_draws_by_itself() {
        for late in 0..=4 {
            let (mut l, mut now) = (Loadout::default(), 1000);
            let mut ped = Ped { draws_late: Some(late), ..story_ped() };
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
            assert_eq!((ped.hand, ped.gives), (RIFLE, 3), "{late}");
            // From then on the hand is the player's.
            for choice in [PISTOL, SHOTGUN, UNARMED] {
                ped.hand = choice;
                run(&mut l, &mut ped, &mut now, 20);
                assert_eq!(ped.hand, choice, "{late}");
            }
            l.swap(now);
            run(&mut l, &mut ped, &mut now, 20);
            assert_eq!(ped.hand, SNIPER, "{late}");
        }
        // Whatever the game does instead, it does not go on for ever.
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 4);
        for step in 0..30 {
            ped.hand = PISTOL;
            run(&mut l, &mut ped, &mut now, 1);
            assert!(step < 20 || ped.hand == PISTOL);
        }
    }

    #[test]
    fn a_gift_of_what_the_player_has_already_brings_rounds_and_costs_none_of_theirs() {
        let own = Ped { rounds: HashMap::from([(GRENADE, 3)]), ..Ped::with(&[(GRENADE, true)]) };
        let (mut l, mut ped, mut now) = (Loadout::default(), own, 1000);
        l.ask(now, Some(vec![Pick { weapon: RIFLE, most: None }]));
        run(&mut l, &mut ped, &mut now, 10);
        for _ in 0..2 {
            l.lend(now, GRENADE);
            assert!(run(&mut l, &mut ped, &mut now, 5).is_empty());
            assert_eq!(ped.rounds[&GRENADE], 250);
            ped.rounds.insert(GRENADE, 1);
        }
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!((ped.rounds[&GRENADE], ped.worn_ones()), (3, vec![GRENADE]));
    }

    #[test]
    fn everything_goes_back_before_another_character_in_the_water_too() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 20);
        ped.in_car = true;
        let since = now;
        while l.recall(now, Some(1)) {
            run(&mut l, &mut ped, &mut now, 1);
        }
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        assert!(now < since + RECALL_MS, "it was not only given up");
    }

    #[test]
    fn a_wait_in_which_nothing_can_be_handed_back_does_not_use_up_the_time_for_it() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 20);
        assert!(l.recall(now, Some(1)));
        // Down on the ground: the weapon rules do not run, and the change of character waits.
        for _ in 0..3 {
            now += RECALL_MS;
            l.recall_later();
        }
        assert!(l.recall(now, Some(1)), "the guns are still owed");
        while l.recall(now, Some(1)) {
            run(&mut l, &mut ped, &mut now, 1);
        }
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn two_holsters_are_enough_for_two_that_arrive_the_other_way_round() {
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped::with(&[]), 1000);
        ped.late = vec![(OWN_SMG, 9), (PISTOL, 2)];
        l.ask(now, Some([OWN_SMG, PISTOL].map(|weapon| Pick { weapon, most: None }).to_vec()));
        assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
        assert_eq!((ped.worn_ones(), ped.gives), (vec![OWN_SMG, PISTOL], 2));
    }

    #[test]
    fn nothing_is_lent_while_the_story_is_being_saved() {
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped { saving: true, ..story_ped() }, 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        assert!(all_of(&ped) == all_of(&story_ped()) && l.holds_saves(now));
        ped.saving = false;
        run(&mut l, &mut ped, &mut now, 3);
        assert!(ped.gives > 0);
        // One that begins now is held already, and one that never ends does not keep anybody unarmed.
        (ped.saving, ped.gives) = (true, 0);
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 30);
        assert_eq!(ped.gives, 3);
    }

    #[test]
    fn guns_that_only_go_from_the_hand_go_back_too() {
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped { clings: true, ..story_ped() }, 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 12);
        ped.hand = PISTOL;
        l.swap(now);
        run(&mut l, &mut ped, &mut now, 14);
        assert_eq!((ped.hand, ped.long().len()), (SNIPER, 2));
        l.ask(now, None);
        assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn a_weapon_the_game_refuses_is_asked_for_three_times_and_holds_nothing_up() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        ped.refuses = vec![RIFLE];
        l.ask(now, picks());
        assert!(run(&mut l, &mut ped, &mut now, 12).is_empty());
        assert_eq!((ped.hand, ped.rounds[&GRENADE]), (PISTOL, 3), "the others are there in a second or two");
        assert_eq!(run(&mut l, &mut ped, &mut now, 60), [Event::Refused(RIFLE)]);
        assert_eq!((ped.gives, ped.hand), (5, PISTOL));
    }

    #[test]
    fn what_never_came_on_the_body_does_not_stay_in_the_inventory() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        ped.strands = vec![SNIPER];
        l.ask(now, Some([SNIPER, PISTOL].map(|weapon| Pick { weapon, most: None }).to_vec()));
        assert_eq!(run(&mut l, &mut ped, &mut now, 60), [Event::Refused(SNIPER)]);
        assert_eq!((ped.gives, ped.copies(SNIPER)), (2, Some(vec![])), "given once, and taken back");
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn one_like_it_from_the_players_stash_stays_theirs() {
        for takes_the_old_one in [false, true] {
            let own = [(OWN_PISTOL, true), (RIFLE, false), (RIFLE, false), (SNIPER, false)];
            let before = Ped { rounds: HashMap::from([(RIFLE, 60)]), takes_the_old_one, ..Ped::with(&own) };
            let mut ped = Ped { rounds: before.rounds.clone(), takes_the_old_one, ..Ped::with(&own) };
            let (mut l, mut now) = (Loadout::default(), 1000);
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
            assert!(ped.worn().iter().all(|g| g.id[0] > GIVEN) && ped.worn().len() == 3);
            assert_eq!(press(&mut l, &mut ped, &mut now), SNIPER);
            ped.lose(SNIPER);
            l.ask(now, None);
            assert!(run(&mut l, &mut ped, &mut now, 20).is_empty());
            assert_eq!(all_of(&ped), all_of(&before), "{takes_the_old_one}");
        }
    }

    /// What the player has, whichever one of its kind it is.
    fn kinds_of(ped: &Ped) -> (Vec<(u32, bool)>, Vec<(u32, i32)>) {
        let (items, rounds) = all_of(ped);
        let mut items: Vec<(u32, bool)> = items.iter().map(|i| (i.weapon, i.worn)).collect();
        items.sort();
        (items, rounds)
    }

    #[test]
    fn where_nobody_can_have_two_of_the_same_the_players_own_does() {
        for (worn, takes_the_old_one) in [(false, false), (false, true), (true, false), (true, true)] {
            let own = [(OWN_SHOTGUN, true), (RIFLE, worn), (SNIPER, false), (PISTOL, worn)];
            let start = || Ped {
                rounds: HashMap::from([(RIFLE, 60), (PISTOL, 21), (OWN_SHOTGUN, 14)]),
                takes_the_old_one,
                one_of_each: true,
                ..Ped::with(&own)
            };
            let (mut l, mut ped, mut now) = (Loadout::default(), start(), 1000);
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 20).is_empty(), "nothing was refused");
            assert_eq!(kinds_of(&ped).0.iter().filter(|i| i.1).count(), 3);
            assert!(ped.has(RIFLE) && ped.has(SHOTGUN) && ped.has(PISTOL));
            assert_eq!(ped.stowed, if worn { 3 } else { 1 }, "none came out only to go again");
            assert_eq!((ped.rounds[&RIFLE], ped.rounds[&PISTOL]), (250, 250));
            ped.hand = RIFLE;
            for next in [SNIPER, RIFLE, SNIPER] {
                assert!(press(&mut l, &mut ped, &mut now) == next && ped.long().len() == 2, "{next:x}");
            }
            l.ask(now, None);
            assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
            assert_eq!(all_of(&ped), all_of(&start()), "{worn} {takes_the_old_one}");
        }
    }

    #[test]
    fn a_gun_of_their_own_that_was_lost_in_pvp_is_replaced() {
        for (worn, again) in [(false, false), (false, true), (true, false), (true, true)] {
            let start = || Ped {
                rounds: HashMap::from([(RIFLE, 60)]),
                one_of_each: true,
                ..Ped::with(&[(RIFLE, worn), (OWN_PISTOL, true)])
            };
            let (mut l, mut ped, mut now) = (Loadout::default(), start(), 1000);
            l.ask(now, picks());
            run(&mut l, &mut ped, &mut now, 20);
            ped.lose(RIFLE);
            // They fight on with another one, or have had enough.
            if again {
                l.ask(now, picks());
                assert!(run(&mut l, &mut ped, &mut now, 20).is_empty() && ped.has(RIFLE));
            }
            l.ask(now, None);
            assert!(run(&mut l, &mut ped, &mut now, 30).is_empty());
            assert_eq!(kinds_of(&ped), kinds_of(&start()), "{worn} {again}");
            assert!(!l.holds_saves(now));
        }
        // The game has none left either.
        let mut ped = Ped { one_of_each: true, ..Ped::with(&[(RIFLE, true)]) };
        let (mut l, mut now) = (Loadout::default(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 20);
        ped.lose(RIFLE);
        ped.refuses = vec![RIFLE];
        l.ask(now, None);
        let told = run(&mut l, &mut ped, &mut now, MAX_TRIES * 4);
        assert_eq!(told, [Event::Gone(RIFLE)]);
        assert!(ped.items.is_empty() && !l.holds_saves(now));
    }

    #[test]
    fn a_gun_of_their_own_the_game_did_not_keep_is_given_anew() {
        for refuses in [vec![], vec![OWN_RIFLE]] {
            // One more like it at home, and one they find in the meantime.
            let own = [(OWN_RIFLE, true), (OWN_PISTOL, true), (OWN_RIFLE, false)];
            let start = || Ped { rounds: HashMap::from([(OWN_RIFLE, 60)]), ..Ped::with(&own) };
            let (mut l, mut ped, mut now) = (Loadout::default(), start(), 1000);
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 20).is_empty());
            assert_eq!(ped.worn_ones(), [RIFLE, SHOTGUN, PISTOL]);
            ped.items.retain(|i| i.weapon != OWN_RIFLE || i.id == [3, 7]);
            ped.items.push(Item { weapon: OWN_RIFLE, id: [50, 7], worn: false });
            ped.refuses = refuses.clone();
            l.ask(now, None);
            let told = run(&mut l, &mut ped, &mut now, 60);
            let there = ped.items.iter().filter(|i| i.weapon == OWN_RIFLE).map(|i| i.worn).collect::<Vec<_>>();
            if refuses.is_empty() {
                assert_eq!((told, there, ped.gives), (vec![], vec![false, false, true], 3 + 1));
            } else {
                assert_eq!((told, there, ped.gives), (vec![Event::Gone(OWN_RIFLE)], vec![false, false], 3 + GIVES));
            }
            assert!(ped.has(OWN_PISTOL) && !l.holds_saves(now));
            assert_eq!(ped.rounds[&OWN_RIFLE], 60);
        }
    }

    #[test]
    fn their_own_steps_back_for_a_lent_one_that_comes_late() {
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped::with(&[(RIFLE, false)]), 1000);
        ped.refuses = vec![RIFLE];
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 12);
        assert!(ped.has(RIFLE) && ped.items[0].worn, "the game gives none, so it is theirs");
        ped.items.push(Item { weapon: RIFLE, id: [GIVEN + 99, 7], worn: true });
        assert!(run(&mut l, &mut ped, &mut now, 10).is_empty());
        assert!(!ped.items[0].worn && ped.has(RIFLE));
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(ped.items, Ped::with(&[(RIFLE, false)]).items);
    }

    #[test]
    fn a_weapon_that_will_not_come_back_is_reported_and_does_not_block_the_rest() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        ped.keeps = vec![RIFLE];
        l.ask(now, None);
        assert_eq!(run(&mut l, &mut ped, &mut now, MAX_TRIES * 3), [Event::Kept(RIFLE)]);
        assert_eq!(ped.worn_ones(), [PISTOL, OWN_SMG, KNIFE, RIFLE]);
        assert!(!l.holds_saves(now));
    }

    #[test]
    fn a_new_character_leaves_the_loan_behind_and_gets_their_own() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        let mut waited = 0;
        while l.recall(now, Some(1)) {
            waited += 1;
            run(&mut l, &mut ped, &mut now, 1);
        }
        assert!((2..=8).contains(&waited), "{waited}");
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        let mut cop = Ped { inventory: 7, ..Ped::default() };
        run(&mut l, &mut cop, &mut now, 10);
        assert_eq!((cop.worn_ones(), cop.hand), (vec![RIFLE, PISTOL, GRENADE], RIFLE));
        // Someone who cannot let go does not stop the change for good.
        let mut waits = 0;
        while l.recall(now, Some(7)) {
            waits += 1;
            now += 1000;
        }
        assert_eq!(waits, RECALL_MS / 1000);
    }

    #[test]
    fn saves_wait_until_a_driver_can_give_the_weapons_back() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        ped.in_car = true;
        l.ask(now, None);
        now += ABANDON_MS * 10;
        run(&mut l, &mut ped, &mut now, 3);
        assert!(ped.long() == [RIFLE] && l.holds_saves(now));
        ped.in_car = false;
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        assert!(!l.holds_saves(now));
    }

    #[test]
    fn weapons_left_with_another_character_hold_the_saves_for_a_minute_at_most() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        let mut other = Ped { inventory: 9, ..Ped::default() };
        l.ask(now, None);
        run(&mut l, &mut other, &mut now, 4);
        assert!(l.holds_saves(now) && !l.holds_saves(now + ABANDON_MS));
        // They still go back when the player is that character again.
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        // Downed or loading: hands off.
        ped.away = true;
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn the_third_long_gun_waits_in_the_bag_and_the_key_brings_it_out() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, four());
        assert!(run(&mut l, &mut ped, &mut now, 12).is_empty(), "nothing was refused");
        assert_eq!((ped.worn_ones(), ped.gives), (vec![KNIFE, RIFLE, SHOTGUN, PISTOL], 3), "never asked for in vain");
        assert_eq!((ped.hand, l.in_bag()), (RIFLE, Some(SNIPER)));
        ped.rounds.insert(RIFLE, 90);
        assert_eq!(press(&mut l, &mut ped, &mut now), SNIPER);
        assert_eq!((ped.long(), l.in_bag()), (vec![SHOTGUN, SNIPER], Some(RIFLE)));
        assert_eq!(ped.rounds[&SNIPER], 250, "full the first time it comes out");
        ped.rounds.insert(SNIPER, 4);
        assert_eq!(press(&mut l, &mut ped, &mut now), RIFLE);
        assert_eq!(press(&mut l, &mut ped, &mut now), SNIPER);
        assert_eq!((ped.rounds[&RIFLE], ped.rounds[&SNIPER]), (90, 4), "changing is no way to get rounds");
        // The one in the hand goes; with the pistol in the hand it is the long gun held last.
        ped.hand = SHOTGUN;
        assert_eq!((press(&mut l, &mut ped, &mut now), l.in_bag()), (RIFLE, Some(SHOTGUN)));
        run(&mut l, &mut ped, &mut now, 1);
        ped.hand = PISTOL;
        assert_eq!((press(&mut l, &mut ped, &mut now), l.in_bag()), (SHOTGUN, Some(RIFLE)));
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 12);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
        assert!(!l.holds_saves(now) && l.in_bag().is_none());
    }

    #[test]
    fn after_a_death_the_gun_that_was_lost_is_replaced_and_everything_is_full_again() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 12);
        press(&mut l, &mut ped, &mut now);
        for lost in [SNIPER, RIFLE, SHOTGUN, PISTOL] {
            ped.lose(lost);
            ped.rounds.values_mut().for_each(|r| *r = 1);
            l.ask(now, four());
            assert!(run(&mut l, &mut ped, &mut now, 12).is_empty());
            assert_eq!((ped.long().len(), ped.has(PISTOL)), (2, true));
            assert!(ped.long().iter().all(|g| ped.rounds[g] == 250) && ped.rounds[&PISTOL] == 250);
            assert!(l.in_bag().is_some_and(|w| !ped.worn_ones().contains(&w)));
        }
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 12);
        assert_eq!(all_of(&ped), all_of(&story_ped()), "their own were never in the hand");
    }

    #[test]
    fn a_player_with_every_place_taken_gets_the_whole_loadout_and_theirs_back() {
        let own = [(OWN_RIFLE, true), (OWN_PISTOL, true), (OWN_SHOTGUN, true), (OWN_SMG, true)];
        let ped = || Ped {
            hand: OWN_RIFLE,
            rounds: HashMap::from([(OWN_RIFLE, 60), (OWN_SHOTGUN, 14), (PISTOL, 33)]),
            ..Ped::with(&own)
        };
        let (mut l, mut ped, before, mut now) = (Loadout::default(), ped(), all_of(&ped()), 1000);
        l.ask(now, four());
        assert!(run(&mut l, &mut ped, &mut now, 12).is_empty());
        assert_eq!(ped.worn_ones(), [RIFLE, SHOTGUN, PISTOL]);
        assert_eq!(press(&mut l, &mut ped, &mut now), SNIPER);
        l.ask(now, None);
        assert!(run(&mut l, &mut ped, &mut now, 12).is_empty());
        assert_eq!(all_of(&ped), before);
        assert!(!l.holds_saves(now));
    }

    #[test]
    fn a_long_gun_that_does_not_come_gives_way_to_the_one_that_was_there() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        ped.refuses = vec![SNIPER];
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 12);
        l.swap(now);
        assert_eq!(run(&mut l, &mut ped, &mut now, 60), [Event::Refused(SNIPER)]);
        assert_eq!((ped.long(), ped.hand, l.in_bag()), (vec![SHOTGUN, RIFLE], RIFLE, None));
    }

    #[test]
    fn own_guns_that_will_not_move_leave_the_rest_of_the_loadout_alone() {
        let own = [(OWN_RIFLE, true), (OWN_SHOTGUN, true)];
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped { glued: true, ..Ped::with(&own) }, 1000);
        l.ask(now, four());
        let mut told = run(&mut l, &mut ped, &mut now, MAX_TRIES * 3);
        told.sort_by_key(|e| format!("{e:?}"));
        assert_eq!(told, [Event::Refused(SNIPER), Event::Refused(SHOTGUN), Event::Refused(RIFLE)]);
        assert_eq!((ped.worn_ones(), ped.hand, ped.gives), (vec![OWN_RIFLE, OWN_SHOTGUN, PISTOL], PISTOL, 1));
        l.ask(now, None);
        assert!(run(&mut l, &mut ped, &mut now, MAX_TRIES * 2).is_empty());
        assert_eq!(ped.worn_ones(), [OWN_RIFLE, OWN_SHOTGUN]);
    }

    #[test]
    fn an_own_gun_that_will_not_move_can_still_be_the_picked_one() {
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped { glued: true, ..Ped::with(&[(RIFLE, true)]) }, 1000);
        l.ask(now, picks());
        assert!(run(&mut l, &mut ped, &mut now, MAX_TRIES * 3).is_empty());
        assert_eq!((ped.worn_ones(), ped.hand), (vec![RIFLE, PISTOL, GRENADE], RIFLE));
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(ped.items, Ped::with(&[(RIFLE, true)]).items);
    }

    #[test]
    fn an_own_gun_that_does_not_come_back_is_reported() {
        let own = [(OWN_RIFLE, true), (OWN_SHOTGUN, true)];
        let (mut l, mut ped, mut now) = (Loadout::default(), Ped::with(&own), 1000);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 20);
        ped.strands = vec![OWN_RIFLE];
        l.ask(now, None);
        assert_eq!(run(&mut l, &mut ped, &mut now, MAX_TRIES * 3), [Event::Misplaced(OWN_RIFLE)]);
        assert!(ped.worn_ones() == [OWN_SHOTGUN] && !l.holds_saves(now));
    }

    #[test]
    fn the_key_waits_for_nobody_at_the_wheel() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.swap(now);
        l.ask(now, four());
        run(&mut l, &mut ped, &mut now, 12);
        assert_eq!(ped.hand, RIFLE, "pressed before there was a loadout");
        ped.in_car = true;
        l.swap(now);
        run(&mut l, &mut ped, &mut now, 10);
        ped.in_car = false;
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!((ped.hand, l.in_bag()), (RIFLE, Some(SNIPER)));
        // Nothing in the bag: nothing to change.
        l.ask(now, picks());
        run(&mut l, &mut ped, &mut now, 12);
        assert_eq!((press(&mut l, &mut ped, &mut now), l.in_bag()), (RIFLE, None));
    }

    #[test]
    fn a_long_gun_from_an_admin_comes_out_at_once() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        l.ask(now, picks().map(|mut p| {
            p.push(Pick { weapon: SHOTGUN, most: None });
            p
        }));
        run(&mut l, &mut ped, &mut now, 12);
        l.lend(now, SNIPER);
        run(&mut l, &mut ped, &mut now, 8);
        assert_eq!((ped.hand, l.in_bag()), (SNIPER, Some(RIFLE)));
        // Round and round, one after the other.
        l.lend(now, OWN_RIFLE);
        run(&mut l, &mut ped, &mut now, 8);
        let mut seen: Vec<u32> = (0..3).map(|_| press(&mut l, &mut ped, &mut now)).collect();
        assert_eq!(ped.hand, OWN_RIFLE);
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3, "the shotgun stayed on the shoulder: {seen:x?}");
        // One that is there already, or goes somewhere else, moves no long gun.
        let long = ped.long();
        for gift in [SHOTGUN, OWN_PISTOL] {
            l.lend(now, gift);
            assert!(run(&mut l, &mut ped, &mut now, 8).is_empty());
            assert_eq!((ped.long(), ped.hand), (long.clone(), OWN_RIFLE), "{gift:x}");
        }
        l.lend(now, OWN_SMG);
        assert_eq!(run(&mut l, &mut ped, &mut now, 8), [Event::Refused(OWN_SMG)], "both holsters are taken");
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 20);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn what_could_not_be_told_from_the_players_own_is_not_given() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        ped.blind = true;
        l.ask(now, picks());
        assert_eq!(run(&mut l, &mut ped, &mut now, 60).len(), 3);
        assert_eq!(ped.gives, 0);
        l.ask(now, None);
        run(&mut l, &mut ped, &mut now, 10);
        assert_eq!(all_of(&ped), all_of(&story_ped()));
    }

    #[test]
    fn a_refusal_is_forgotten_with_the_character() {
        let (mut l, mut ped, mut now) = (Loadout::default(), story_ped(), 1000);
        ped.refuses = vec![GRENADE];
        l.ask(now, picks());
        assert_eq!(run(&mut l, &mut ped, &mut now, 60), [Event::Refused(GRENADE)]);
        while l.recall(now, Some(1)) {
            run(&mut l, &mut ped, &mut now, 1);
        }
        // Someone else with the same inventory, as in the real game.
        let mut other = Ped { inventory: 1, ..Ped::default() };
        run(&mut l, &mut other, &mut now, 20);
        assert_eq!(other.worn_ones(), [RIFLE, PISTOL, GRENADE]);
    }
}
