//! One look for a vehicle in every game: whoever has it tells its parts, and the others fit them to theirs.
//!
//! No game calls here, see `sync_looks` in lib.rs.

use crate::cars::Car;
use rfo_shared::cars::Look;
use std::collections::HashMap;

const READ_MS: u64 = 2_000;
/// A part shows a frame after it was fitted, or once the game has loaded it.
const SHOWS_MS: u64 = 500;
/// The game does not take every part.
const TRIES: u8 = 2;
const AT_ONCE: usize = 8;
/// The server may have had no room for a look, or taken the vehicle for somebody else's. It keeps quiet about one it has.
const AGAIN_MS: u64 = 30_000;

#[derive(Debug, PartialEq)]
pub enum Job {
    /// Its parts, for `seen`.
    Read,
    Dirt(f32),
    /// Parts to put on (true) or take off.
    Fit(Vec<(u32, bool)>),
}

#[derive(Default)]
struct Worn {
    car: Car,
    dirty: bool,
    todo: Vec<(u32, bool)>,
    tries: HashMap<(u32, bool), u8>,
    /// It looks as told, as far as the game lets it.
    done: bool,
    /// The own vehicle, as the others know it, and when they were told.
    known: Option<Look>,
    told_ms: u64,
    next_ms: u64,
}

#[derive(Default)]
pub struct Looks {
    told: HashMap<u64, Look>,
    worn: HashMap<u64, Worn>,
}

impl Looks {
    /// `whole` when these are all there are.
    pub fn news(&mut self, looks: Vec<Look>, whole: bool) {
        let before = if whole { std::mem::take(&mut self.told) } else { HashMap::new() };
        for look in looks {
            if before.get(&look.id).or(self.told.get(&look.id)) != Some(&look) {
                self.worn.remove(&look.id);
            }
            self.told.insert(look.id, look);
        }
    }

    /// `car` is the one that was told of, so nothing is left to do about it. Only one that stands for it later has to get
    /// its look.
    pub fn is_it(&mut self, id: u64, car: Car) {
        self.worn.insert(id, Worn { car, done: true, dirty: true, ..Worn::default() });
    }

    pub fn end_session(&mut self) {
        *self = Self::default();
    }

    pub fn plate(&self, id: u64) -> Option<&str> {
        self.told.get(&id).map(|l| l.plate.as_str()).filter(|p| !p.is_empty())
    }

    /// The next thing to do about one of the vehicles that are here. `own` is this player's.
    pub fn next_job(&mut self, cars: &[(u64, Car)], own: Option<u64>, now: u64) -> Option<(u64, Car, Job)> {
        self.worn.retain(|id, _| cars.iter().any(|(i, _)| i == id));
        cars.iter().find_map(|&(id, car)| Some((id, car, self.job(id, car, own == Some(id), now)?)))
    }

    fn job(&mut self, id: u64, car: Car, own: bool, now: u64) -> Option<Job> {
        let told = self.told.get(&id);
        if told.is_none() && !own {
            return None;
        }
        let w = self.worn.entry(id).or_default();
        if w.car != car {
            *w = Worn { car, done: told.is_none(), dirty: told.is_none(), ..Worn::default() };
        }
        if !own {
            w.known = None;
        }
        if now < w.next_ms || w.done && !own {
            return None;
        }
        if let (false, Some(look)) = (w.dirty, told) {
            w.dirty = true;
            return Some(Job::Dirt(look.dirt));
        }
        if w.todo.is_empty() {
            return Some(Job::Read);
        }
        let parts = w.todo.drain(..w.todo.len().min(AT_ONCE)).collect();
        if w.todo.is_empty() {
            w.next_ms = now + SHOWS_MS;
        }
        Some(Job::Fit(parts))
    }

    /// How the vehicle looks here now, if that could be read. Returns what the others have to hear.
    pub fn seen(&mut self, id: u64, look: Option<Look>, own: bool, now: u64) -> Option<Look> {
        let w = self.worn.get_mut(&id)?;
        let told = self.told.get(&id);
        w.next_ms = now + if w.done { READ_MS } else { SHOWS_MS };
        let mut look = look?;
        if let (false, Some(told)) = (w.done, told) {
            let mut again = |part: &u32, on: bool| {
                let tries = w.tries.entry((*part, on)).or_default();
                *tries += 1;
                (*tries <= TRIES).then_some((*part, on))
            };
            // A part takes the place of the one in its slot. What is left over then has to go.
            let missing = told.parts.iter().filter(|p| !look.parts.contains(p));
            w.todo = missing.filter_map(|p| again(p, true)).collect();
            if w.todo.is_empty() {
                let extra = look.parts.iter().filter(|p| !told.parts.contains(p));
                w.todo = extra.filter_map(|p| again(p, false)).collect();
            }
            w.done = w.todo.is_empty();
            if !w.done {
                w.next_ms = now;
            }
            return None;
        }
        if !own {
            return None;
        }
        // The plate is there a moment later than the vehicle.
        if let Some(known) = w.known.as_ref().filter(|_| look.plate.is_empty()) {
            look.plate.clone_from(&known.plate);
        }
        // Read for the first time, a vehicle others had before is as they told it, less what the game refused.
        let news = match &w.known {
            Some(known) => !known.is_like(&look),
            None => told.is_none(),
        };
        if news || w.known.is_none() {
            w.known = Some(look.clone());
        }
        if news {
            w.told_ms = now;
            self.told.insert(id, look.clone());
            return Some(look);
        }
        // Only what this game told, as it does not show every part of somebody else's.
        let again = w.told_ms != 0 && now.saturating_sub(w.told_ms) >= AGAIN_MS;
        if again {
            w.told_ms = now;
        }
        w.known.clone().filter(|_| again)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: Car = [100, 0];

    fn look(parts: &[u32]) -> Look {
        Look { id: 40, parts: parts.to_vec(), plate: "SMSM".into(), dirt: 0.25 }
    }

    fn told(parts: &[u32]) -> Looks {
        let mut l = Looks::default();
        l.news(vec![look(parts)], false);
        l
    }

    /// A vehicle of the game: ten numbers to a slot, one part to each, shown a while after it was fitted.
    #[derive(Default)]
    struct Game {
        parts: Vec<u32>,
        refuses: Vec<u32>,
        dirt: f32,
        later: Vec<(u64, u32, bool)>,
        fitted: Vec<(u32, bool)>,
        reads: usize,
    }

    impl Game {
        fn with(parts: &[u32]) -> Self {
            Game { parts: parts.to_vec(), ..Game::default() }
        }

        /// `frames` of 16 ms from `from` on. Returns what was told.
        fn run(&mut self, l: &mut Looks, own: bool, from: u64, frames: u64) -> Vec<Look> {
            let mut out = Vec::new();
            for now in (0..frames).map(|f| from + f * 16) {
                for (_, part, on) in self.later.extract_if(.., |(at, ..)| *at <= now).collect::<Vec<_>>() {
                    self.parts.retain(|p| if on { p / 10 != part / 10 } else { *p != part });
                    if on {
                        self.parts.push(part);
                    }
                }
                match l.next_job(&[(40, CAR)], own.then_some(40), now) {
                    Some((_, _, Job::Dirt(d))) => self.dirt = d,
                    Some((_, _, Job::Fit(parts))) => {
                        assert!(parts.len() <= AT_ONCE);
                        self.fitted.extend(&parts);
                        let taken = parts.into_iter().filter(|(p, _)| !self.refuses.contains(p));
                        self.later.extend(taken.map(|(p, on)| (now + 100, p, on)));
                    }
                    Some((id, _, Job::Read)) => {
                        self.reads += 1;
                        let look = Look { id, parts: self.parts.clone(), plate: "SMSM".into(), dirt: self.dirt };
                        out.extend(l.seen(id, Some(look), own, now));
                    }
                    None => {}
                }
            }
            self.parts.sort_unstable();
            out
        }
    }

    #[test]
    fn a_replica_gets_all_parts_of_the_vehicle_it_stands_for() {
        let mut l = told(&[11, 22, 33]);
        let mut g = Game::with(&[11, 25, 91]);
        assert_eq!(g.run(&mut l, false, 1_000, 300), []);
        assert_eq!((g.parts.as_slice(), g.dirt), (&[11, 22, 33][..], 0.25));
        assert_eq!(g.fitted, [(22, true), (33, true), (91, false)]);
        let reads = g.reads;
        g.run(&mut l, false, 9_000, 1_000);
        assert_eq!(g.reads, reads, "and is left alone from then on");
    }

    #[test]
    fn many_parts_take_a_few_frames_and_not_more() {
        let parts: Vec<u32> = (1..=60).map(|slot| slot * 10).collect();
        let mut l = told(&parts);
        let mut g = Game::with(&(1..=60).map(|slot| slot * 10 + 1).collect::<Vec<_>>());
        g.run(&mut l, false, 1_000, 60);
        assert_eq!((g.parts, g.fitted.len()), (parts, 60));
    }

    #[test]
    fn a_part_the_game_does_not_take_is_not_tried_for_ever() {
        let mut l = told(&[11, 22]);
        let mut g = Game { refuses: vec![22, 91], ..Game::with(&[11, 91]) };
        g.run(&mut l, false, 1_000, 2_000);
        assert_eq!(g.fitted, [(22, true), (22, true), (91, false), (91, false)]);
    }

    #[test]
    fn a_new_look_and_a_new_vehicle_are_fitted_again() {
        let mut l = told(&[11]);
        let mut g = Game::with(&[12]);
        g.run(&mut l, false, 1_000, 200);
        l.news(vec![look(&[11])], false);
        let before = g.reads;
        g.run(&mut l, false, 9_000, 200);
        assert_eq!(g.reads, before, "the same one again is no news");
        l.news(vec![look(&[13])], false);
        g.run(&mut l, false, 19_000, 200);
        assert_eq!(g.parts, [13]);
        l.news(vec![look(&[14])], true);
        g.run(&mut l, false, 29_000, 200);
        assert_eq!(g.parts, [14]);
        // The game cleaned it up, and another one stands for it now.
        assert_eq!(l.next_job(&[(40, [101, 0])], None, 40_000).unwrap().2, Job::Dirt(0.25));
        l.news(vec![], true);
        assert_eq!(l.next_job(&[(40, [102, 0])], None, 41_000), None, "nobody has told how it looks");
    }

    #[test]
    fn mine_is_told_once_and_when_it_changes() {
        let mut l = Looks::default();
        let mut g = Game { dirt: 0.25, ..Game::with(&[11, 22]) };
        assert_eq!(g.run(&mut l, true, 1_000, 10), [look(&[11, 22])], "at once");
        assert_eq!(g.run(&mut l, true, 2_000, 1_000), []);
        assert!(g.reads < 12, "{}", g.reads);
        assert_eq!(g.fitted, []);
        g.parts = vec![22, 15];
        assert_eq!(g.run(&mut l, true, 20_000, 300), [look(&[22, 15])]);
        g.parts = vec![15, 22];
        assert_eq!(g.run(&mut l, true, 30_000, 300), [], "in another order");
        // The own word comes back when all are told again.
        l.news(vec![look(&[22, 15])], true);
        assert_eq!(g.run(&mut l, true, 40_000, 300), []);
        l.end_session();
        assert_eq!(g.run(&mut l, true, 50_000, 300).len(), 1, "the next server has not heard it");
    }

    #[test]
    fn somebody_elses_vehicle_keeps_its_look_when_i_take_it() {
        let mut l = told(&[11, 22]);
        let mut g = Game { refuses: vec![22], ..Game::with(&[12]) };
        // Still the look this game gave it, and one part it will never show.
        assert_eq!(g.run(&mut l, true, 1_000, 1_000), []);
        assert_eq!(g.parts, [11]);
        g.parts = vec![13];
        assert_eq!(g.run(&mut l, true, 20_000, 300), [look(&[13])], "resprayed");
        // Back with its owner, who changes it as well, and once more with me.
        g.run(&mut l, false, 30_000, 10);
        l.news(vec![look(&[14])], false);
        assert_eq!(g.run(&mut l, true, 31_000, 300), []);
        assert_eq!(g.parts, [14]);
        // Damage to the paint while it was his is not mine to tell.
        g.run(&mut l, false, 40_000, 10);
        g.parts = vec![15];
        assert_eq!(g.run(&mut l, true, 41_000, 300), []);
    }

    #[test]
    fn one_i_told_of_looks_the_same_when_another_one_stands_for_it() {
        let mut l = told(&[11, 22]);
        l.is_it(40, CAR);
        let mut g = Game { dirt: 0.25, ..Game::with(&[11, 22]) };
        assert_eq!((g.run(&mut l, false, 1_000, 300), g.reads), (vec![], 0), "it is the one");
        assert_eq!(g.run(&mut l, true, 9_000, 300), [], "as everybody knows, also with me at the wheel");
        // I was away, and the game has cleared it up.
        assert_eq!(l.next_job(&[], None, 20_000), None);
        assert_eq!(l.plate(40), Some("SMSM"));
        let mut g = Game::with(&[13]);
        assert_eq!(g.run(&mut l, false, 21_000, 300), []);
        assert_eq!((g.parts.as_slice(), g.dirt), (&[11, 22][..], 0.25));
        assert_eq!(g.run(&mut l, true, 30_000, 300), []);
    }

    #[test]
    fn dirt_is_told_in_steps() {
        let mut l = Looks::default();
        let mut g = Game::with(&[11]);
        let mut told = Vec::new();
        for i in 0..=100u64 {
            g.dirt = i as f32 / 100.0;
            told.extend(g.run(&mut l, true, 1_000 + i * 2_100, 10).iter().map(|l| l.dirt));
        }
        told.dedup();
        assert!((6..=8).contains(&told.len()), "{told:?}");
    }

    #[test]
    fn mine_is_told_again_in_case_the_server_did_not_keep_it() {
        let mut l = Looks::default();
        let mut g = Game { dirt: 0.25, ..Game::with(&[11]) };
        let frames = 2 * AGAIN_MS / 16 + 300;
        assert_eq!(g.run(&mut l, true, 1_000, frames), [look(&[11]), look(&[11]), look(&[11])]);
        // Not what somebody else told, of which this game may lack a part.
        let mut l = told(&[11, 22]);
        let mut g = Game { refuses: vec![22], ..Game::with(&[11]) };
        assert_eq!(g.run(&mut l, true, 1_000, frames), []);
    }

    #[test]
    fn a_plate_that_cannot_be_read_for_a_moment_is_still_there() {
        let mut l = Looks::default();
        let mut read = |plate: &str, now| {
            assert_eq!(l.next_job(&[(40, CAR)], Some(40), now).unwrap().2, Job::Read);
            l.seen(40, Some(Look { plate: plate.into(), ..look(&[11]) }), true, now).map(|l| l.plate)
        };
        assert_eq!(read("", 1_000), Some(String::new()));
        assert_eq!(read("SMSM", 4_000), Some("SMSM".into()));
        assert_eq!(read("", 7_000), None);
        assert_eq!(read("SMSM", 10_000), None);
        assert_eq!(l.plate(40), Some("SMSM"));
        assert_eq!(l.plate(41), None);
    }

    #[test]
    fn a_vehicle_that_cannot_be_read_yet_waits() {
        let mut l = told(&[11]);
        l.next_job(&[(40, CAR)], None, 1_000);
        assert_eq!(l.next_job(&[(40, CAR)], None, 1_016).unwrap().2, Job::Read);
        l.seen(40, None, false, 1_016);
        assert_eq!(l.next_job(&[(40, CAR)], None, 1_100), None);
        assert_eq!(l.next_job(&[(40, CAR)], None, 1_016 + SHOWS_MS).unwrap().2, Job::Read);
    }
}
