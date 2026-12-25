//! The same parked cars for everybody: each game offers those it has put on the street, the server takes the first one
//! for each place, and the other games put that one there instead of their own.
//!
//! No game calls here, see `sync_street` in lib.rs.

use crate::cars::{new_id, Car};
use rfo_shared::cars::{Left, Report};
use rfo_shared::Vec3;
use std::collections::{HashMap, VecDeque};

/// Offered from this near: most are exchanged before the player can tell one from another.
pub const AROUND_M: f32 = 90.0;
/// Nobody further away sees them soon.
const COMPANY_M: f32 = 250.0;
/// Faster than this the street is behind the player before another game has put anything there.
const SLOW_MPS: f32 = 12.0;
const SCAN_MS: u64 = 2_000;
const AT_ONCE: usize = 8;
/// As many as a game shows, the nearest ones.
const MOST: usize = 40;
/// One that is here stays, unless another one is nearer by more than this.
const STAYS_M: f32 = 10.0;
/// Not taken by then: offered again, if nothing else stands there.
const ANSWER_MS: u64 = 20_000;
const STILL_M: f32 = 0.2;
/// Scans a car has to stand through. The game of the nearest player goes first, as nobody else would see it replaced.
const STOOD: u32 = 1;
const STOOD_FURTHER_AWAY: u32 = 3;

/// One of the game's own vehicles that stands empty.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub car: Car,
    pub model: u64,
    pub pos: Vec3,
    pub rot: Vec3,
}

/// What a game does with the cars everybody has on the street.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sharing {
    /// None are here.
    Off,
    /// Those that are here stay, and no more come.
    Keep,
    On,
}

impl Sharing {
    /// A mission of the story may need the place, and one that comes while the player drives by comes too late.
    pub fn when(asked: bool, mission: bool, speed_mps: f32) -> Self {
        match asked {
            false => Self::Off,
            true if mission || speed_mps >= SLOW_MPS => Self::Keep,
            true => Self::On,
        }
    }
}

#[derive(Default)]
pub struct Street {
    next_ms: u64,
    /// Where they stood the last time, and for how many scans.
    stood: HashMap<Car, (Vec3, u32)>,
    offered: HashMap<u64, (Found, u64)>,
    /// Offers the server has not heard of. One goes out a frame, as the game takes a while to say what a car looks like.
    to_tell: VecDeque<(Car, Left)>,
}

impl Street {
    /// The offers of a look around, to be told one after the other.
    pub fn tell(&mut self, offers: Vec<(Car, Left)>) {
        self.to_tell.extend(offers);
    }

    /// The next one, if it still stands where it did. `at` is where a car is now, `None` for one that is gone or taken.
    pub fn next_to_tell(&mut self, at: impl Fn(Car) -> Option<Vec3>) -> Option<(Car, Left)> {
        while let Some((car, left)) = self.to_tell.pop_front() {
            if at(car).is_some_and(|p| p.dist2(left.pos) <= STILL_M * STILL_M) {
                return Some((car, left));
            }
            self.offered.remove(&left.id);
        }
        None
    }

    /// Time to look for some to offer. `others` is where the other players are.
    pub fn due(&mut self, me: Vec3, others: &[Vec3], now: u64) -> bool {
        if now < self.next_ms || !others.iter().any(|p| p.dist2(me) <= COMPANY_M * COMPANY_M) {
            return false;
        }
        self.next_ms = now + SCAN_MS;
        true
    }

    /// Which of those found the others should have too. `known` are the vehicles everybody has.
    pub fn offers(
        &mut self,
        mut found: Vec<Found>,
        known: &[Report],
        me: Vec3,
        others: &[Vec3],
        now: u64,
    ) -> Vec<(Car, Left)> {
        self.offered.retain(|_, (_, until)| now < *until);
        let before = std::mem::take(&mut self.stood);
        let still = |f: &Found| before.get(&f.car).filter(|(p, _)| p.dist2(f.pos) <= STILL_M * STILL_M);
        self.stood = found.iter().map(|f| (f.car, (f.pos, still(f).map_or(0, |(_, n)| n + 1)))).collect();
        found.retain(|f| {
            let nearest = others.iter().all(|o| o.dist2(f.pos) >= me.dist2(f.pos));
            f.pos.dist2(me) <= AROUND_M * AROUND_M
                && self.stood[&f.car].1 >= if nearest { STOOD } else { STOOD_FURTHER_AWAY }
                && self.offered.values().all(|(o, _)| o.car != f.car)
        });
        found.sort_by(|a, b| a.pos.dist2(me).total_cmp(&b.pos.dist2(me)));

        let mut taken: Vec<Report> = known.iter().filter(|r| r.is_near(me, 2.0 * AROUND_M)).copied().collect();
        taken.extend(self.offered.iter().map(|(id, (f, _))| Report::from(as_left(*id, f))));
        let mut out = Vec::new();
        for f in found {
            let left = as_left(new_id(), &f);
            // One that would not be shown is not worth telling of.
            let nearer = taken.iter().filter(|r| r.street && r.pos.dist2(me) < f.pos.dist2(me)).count();
            if out.len() < AT_ONCE && nearer < MOST && !taken.iter().any(|r| r.in_the_way(&left.into())) {
                taken.push(left.into());
                self.offered.insert(left.id, (f, now + ANSWER_MS));
                out.push((f.car, left));
            }
        }
        out
    }

    /// The server's news: those of the offered ones that stand there for everybody now.
    pub fn accepted(&mut self, left: &[Left]) -> Vec<(u64, Found)> {
        left.iter().filter_map(|l| Some((l.id, self.offered.remove(&l.id)?.0))).collect()
    }
}

fn as_left(id: u64, f: &Found) -> Left {
    Left { id, claim: 1, model: f.model, pos: f.pos, rot: f.rot, street: true }
}

/// The vehicles to show, the nearest first: of those on the street only so many. `here` tells which ones are already.
pub fn to_show(mut wanted: Vec<Report>, me: Vec3, sharing: Sharing, here: impl Fn(u64) -> bool) -> Vec<Report> {
    wanted.retain(|r| !r.street || sharing == Sharing::On || sharing == Sharing::Keep && here(r.id));
    let far = |r: &Report| r.pos.dist2(me).sqrt() - if here(r.id) { STAYS_M } else { 0.0 };
    let mut near: Vec<(f32, u64)> = wanted.iter().filter(|r| r.street).map(|r| (far(r), r.id)).collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let left_out = near.split_off(near.len().min(MOST));
    wanted.retain(|r| !left_out.iter().any(|(_, id)| *id == r.id));
    wanted.sort_by(|a, b| a.pos.dist2(me).total_cmp(&b.pos.dist2(me)));
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cars::{Fleet, Here, Standing};
    use rfo_shared::cars::{Cars, News, OUTSIDE};
    use std::collections::VecDeque;
    use uuid::Uuid;

    fn at(x: f32) -> Vec3 {
        Vec3 { x, y: 0.0, z: 0.0 }
    }

    fn car(n: u64, x: f32) -> Found {
        Found { car: [n, 0], model: 7, pos: at(x), rot: Vec3::default() }
    }

    fn cars_of(offers: &[(Car, Left)]) -> Vec<u64> {
        offers.iter().map(|(c, _)| c[0]).collect()
    }

    /// Twice, as they have to stand still.
    fn offered(s: &mut Street, found: &[Found], known: &[Report]) -> Vec<(Car, Left)> {
        s.offers(found.to_vec(), known, at(0.0), &[], 1_000);
        s.offers(found.to_vec(), known, at(0.0), &[], 3_000)
    }

    #[test]
    fn a_street_is_only_shared_in_company() {
        let mut s = Street::default();
        assert!(!s.due(at(0.0), &[], 1_000), "alone");
        assert!(!s.due(at(0.0), &[at(300.0)], 1_000), "too far away");
        assert!(s.due(at(0.0), &[at(300.0), at(200.0)], 1_000));
        assert!(!s.due(at(0.0), &[at(200.0)], 2_000));
        assert!(s.due(at(0.0), &[at(200.0)], 3_000));
    }

    #[test]
    fn nothing_comes_to_a_mission_or_at_speed() {
        assert_eq!(Sharing::when(true, false, 3.0), Sharing::On);
        assert_eq!(Sharing::when(true, true, 0.0), Sharing::Keep);
        assert_eq!(Sharing::when(true, false, 20.0), Sharing::Keep);
        assert_eq!(Sharing::when(false, true, 20.0), Sharing::Off);
    }

    #[test]
    fn cars_that_stand_still_are_offered_the_nearest_first() {
        let mut s = Street::default();
        let mut scan = |found: &[Found], now| s.offers(found.to_vec(), &[], at(0.0), &[], now);
        assert_eq!(scan(&[car(1, 30.0), car(2, 10.0), car(3, 95.0)], 1_000), []);
        let offers = scan(&[car(1, 30.0), car(2, 10.5), car(3, 95.0)], 3_000);
        assert_eq!(cars_of(&offers), [1], "the other one still moved, and the last one is far away");
        let left = offers[0].1;
        assert!(left.id != 0 && left.claim == 1 && left.street && left.pos == at(30.0));
        assert_eq!(cars_of(&scan(&[car(1, 30.0), car(2, 10.5)], 5_000)), [2], "each once");
        let offers = scan(&[car(4, 50.0), car(5, 20.0)], 7_000);
        assert_eq!(offers, []);
        assert_eq!(cars_of(&scan(&[car(4, 50.0), car(5, 20.0)], 9_000)), [5, 4]);
    }

    #[test]
    fn one_is_told_at_a_time_and_only_where_it_still_stands() {
        let mut s = Street::default();
        let found = [car(1, 10.0), car(2, 20.0), car(3, 30.0)];
        let offers = offered(&mut s, &found, &[]);
        s.tell(offers);
        let at = |c: Car| (c[0] != 1).then_some(if c[0] == 2 { at(24.0) } else { at(30.0) });
        assert_eq!(s.next_to_tell(at).map(|o| o.0), Some([3, 0]), "the first was taken, the second one drove off");
        assert_eq!(s.next_to_tell(at), None);
        let again = s.offers(vec![car(2, 24.0), car(3, 30.0)], &[], super::tests::at(0.0), &[], 5_000);
        assert!(again.is_empty(), "it has to stand first");
        let again = s.offers(vec![car(2, 24.0), car(3, 30.0)], &[], super::tests::at(0.0), &[], 7_000);
        assert_eq!(cars_of(&again), [2]);
    }

    #[test]
    fn the_game_of_the_nearest_player_goes_first() {
        let mut s = Street::default();
        let mut scan = |now| cars_of(&s.offers(vec![car(1, 10.0), car(2, 60.0)], &[], at(0.0), &[at(80.0)], now));
        assert!(scan(1_000).is_empty());
        assert_eq!(scan(3_000), [1]);
        assert!(scan(5_000).is_empty());
        assert_eq!(scan(7_000), [2], "nobody else had one there");
    }

    #[test]
    fn nothing_is_offered_where_something_stands_already() {
        let known = Report::from(Left { street: false, ..as_left(40, &car(9, 10.0)) });
        let offers = offered(&mut Street::default(), &[car(1, 11.0), car(2, 14.0), car(3, 15.0)], &[known]);
        assert_eq!(cars_of(&offers), [2], "the first is in the way of a player's, the third in that of the second");
    }

    #[test]
    fn no_more_are_offered_than_are_shown() {
        let row: Vec<Found> = (0..60).map(|i| car(i, i as f32 * 2.5 - 58.0)).collect();
        let mut s = Street::default();
        let mut known = Vec::new();
        let mut walk_to = |x: f32, scans: std::ops::Range<u64>| {
            for scan in scans {
                let offers = s.offers(row.clone(), &known, at(x), &[], 1_000 + scan * SCAN_MS);
                assert!(offers.len() <= AT_ONCE);
                let left: Vec<Left> = offers.iter().map(|(_, l)| *l).collect();
                assert_eq!(s.accepted(&left).len(), left.len());
                known.extend(left.into_iter().map(Report::from));
            }
            known.len()
        };
        assert_eq!(walk_to(0.0, 0..20), MOST);
        assert_eq!(walk_to(20.0, 20..40), MOST + 8, "those the player comes to are the others' too");
    }

    #[test]
    fn one_the_server_did_not_take_is_offered_again_later() {
        let mut s = Street::default();
        let first = offered(&mut s, &[car(1, 10.0)], &[]);
        assert_eq!(first.len(), 1);
        assert_eq!(s.offers(vec![car(1, 10.0)], &[], at(0.0), &[], 4_000), []);
        assert_eq!(s.offers(vec![car(1, 10.0)], &[], at(0.0), &[], 3_000 + ANSWER_MS).len(), 1);
        assert_eq!(s.accepted(&[first[0].1]), [], "an answer that late does not count");
    }

    /// Two games with different cars in the same places.
    #[test]
    fn two_games_end_up_with_one_street() {
        let (a, b, mut server) = (Uuid::from_u128(1), Uuid::from_u128(2), Cars::default());
        let mut games = [
            (a, Street::default(), vec![car(1, 10.0), car(2, 20.0), car(3, 30.0)]),
            (b, Street::default(), vec![car(11, 10.4), car(12, 28.5), car(13, 40.0)]),
        ];
        let mut known: Vec<Report> = Vec::new();
        for scan in 0..4 {
            let now = 1_000 + scan * SCAN_MS;
            // Both before either has heard of the other's.
            let offers: Vec<Vec<Left>> = games
                .iter_mut()
                .map(|(_, s, found)| {
                    s.offers(found.clone(), &known, at(0.0), &[], now).into_iter().map(|(_, l)| l).collect()
                })
                .collect();
            for (i, offers) in offers.into_iter().enumerate() {
                let who = games[i].0;
                let taken: Vec<Left> = offers.into_iter().filter(|l| server.stand(who, at(0.0), l, now)).collect();
                assert_eq!(games[i].1.accepted(&taken).len(), taken.len());
                assert_eq!(games[1 - i].1.accepted(&taken), []);
                known.extend(taken.into_iter().map(Report::from));
            }
        }
        let mut places: Vec<f32> = known.iter().map(|r| r.pos.x).collect();
        places.sort_by(f32::total_cmp);
        assert_eq!(places, [10.0, 20.0, 30.0, 40.0]);
    }

    #[test]
    fn only_the_nearest_ones_on_the_street_are_shown() {
        let street = |id: u64, x: f32| Report::from(as_left(id, &car(id, x)));
        let own = Report { street: false, ..street(500, 150.0) };
        let mut all: Vec<Report> = (1..=MOST as u64 + 16).rev().map(|i| street(i, i as f32)).collect();
        all.push(own);
        let ids = |shown: Vec<Report>| shown.iter().map(|r| r.id).collect::<Vec<_>>();
        let nearest: Vec<u64> = (1..=MOST as u64).chain([500]).collect();
        assert_eq!(ids(to_show(all.clone(), at(0.0), Sharing::On, |_| false)), nearest);
        assert_eq!(ids(to_show(all.clone(), at(0.0), Sharing::Off, |_| true)), [500], "a player's own is always shown");
        assert_eq!(ids(to_show(all.clone(), at(0.0), Sharing::Keep, |id| id == 3)), [3, 500]);
        // They do not come and go as the player walks about.
        let mut still = ids(to_show(all, at(5.0), Sharing::On, |id| id <= MOST as u64));
        still.sort_unstable();
        assert_eq!(still, nearest);
    }

    /// One player's game: the cars it puts on the street by itself, and those the server tells of.
    struct Town {
        who: Uuid,
        me: Vec3,
        fleet: Fleet,
        street: Street,
        world: HashMap<Car, (u64, Vec3)>,
        next: u64,
        news: VecDeque<(usize, News)>,
        says: News,
    }

    impl Town {
        fn new(n: u64, x: f32) -> Self {
            Town {
                who: Uuid::from_u128(n as u128),
                me: at(x),
                fleet: Fleet::default(),
                street: Street::default(),
                world: HashMap::new(),
                next: n << 32,
                news: VecDeque::new(),
                says: News::default(),
            }
        }

        fn add(&mut self, model: u64, pos: Vec3) -> Car {
            self.next += 1;
            self.world.insert([self.next, 0], (model, pos));
            [self.next, 0]
        }

        /// Those that would stand in a car at `pos`, and whether everybody knows them.
        fn at(&self, pos: Vec3) -> Vec<(Car, u64, bool)> {
            let spot = Report::from(as_left(0, &Found { pos, ..car(0, 0.0) }));
            let there = |p: Vec3| spot.in_the_way(&Report { pos: p, ..spot });
            self.world.iter().filter(|(_, (_, p))| there(*p)).map(|(c, (m, _))| (*c, *m, self.fleet.has(*c))).collect()
        }

        /// The same steps as `sync_cars` and `sync_street`.
        fn frame(&mut self, frame: usize, others: &[Vec3]) {
            let now = frame as u64 * FRAME_MS;
            while self.news.front().is_some_and(|(due, _)| *due <= frame) {
                let news = self.news.pop_front().unwrap().1;
                for (id, f) in self.street.accepted(&news.left) {
                    if !self.fleet.adopt(id, f.car, f.model, now) {
                        self.says.forget.push(id);
                    }
                }
                self.fleet.news(news);
            }
            let reports = self.fleet.hear(self.who, [].into_iter());
            for r in to_show(self.fleet.wanted(&reports), self.me, Sharing::On, |id| self.fleet.car(id).is_some()) {
                let here = self.fleet.car(r.id).filter(|c| self.world.contains_key(c));
                if self.fleet.car(r.id).is_some() && here.is_none() {
                    let near = r.is_near(self.me, 30.0);
                    let body = self.fleet.body(&r, now);
                    (body.car, body.tried_ms, body.tidied) = ([0, 0], now, !near);
                    if near {
                        self.says.forget.push(r.id);
                    }
                }
                if !self.fleet.shows(&r, self.me, here.is_some(), now) {
                    if here.is_some_and(|_| self.fleet.body(&r, now).made) {
                        self.world.remove(&self.fleet.let_go(r.id).unwrap().car);
                    }
                    continue;
                }
                if let Some(c) = here {
                    let here = Here { pos: self.world[&c].1, still: true, ..Here::default() };
                    if self.fleet.body(&r, now).standing(&r, here, now) == Standing::Place {
                        self.world.get_mut(&c).unwrap().1 = r.pos;
                    }
                    continue;
                }
                if now.saturating_sub(self.fleet.body(&r, now).tried_ms) < 2_200 {
                    continue;
                }
                self.fleet.body(&r, now).tried_ms = now;
                let there = self.at(r.pos);
                let same = there.iter().find(|(_, model, known)| !known && *model == r.model).map(|(c, ..)| *c);
                if same.is_none() && there.iter().any(|(.., known)| *known) {
                    continue;
                }
                let car = same.unwrap_or_else(|| {
                    there.iter().for_each(|(c, ..)| _ = self.world.remove(c));
                    self.add(r.model, r.pos)
                });
                self.fleet.adopt(r.id, car, r.model, now);
                self.fleet.body(&r, now).made = same.is_none();
            }
            for b in self.fleet.unclaimed(now, |c| !self.world.contains_key(&c)) {
                self.world.remove(&b.car);
            }
            if self.street.due(self.me, others, now) {
                let free = self.world.iter().filter(|(c, _)| !self.fleet.has(**c));
                let found = free.map(|(c, (model, pos))| Found { car: *c, model: *model, pos: *pos, ..car(0, 0.0) });
                let offers = self.street.offers(found.collect(), &reports, self.me, others, now);
                self.says.left.extend(offers.into_iter().map(|(_, l)| l));
            }
        }
    }

    const FRAME_MS: u64 = 100;

    /// Three players walk along a street that each game fills with other cars, takes some away behind them, and fills
    /// again. Where they stop, all of them see the same ones: near each of them, as what a game took away further off
    /// stays away.
    #[test]
    fn wherever_they_walk_they_see_the_same_cars() {
        for seed in 1..=10u64 {
            let mut dice = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = |n: u64| {
                dice ^= dice << 13;
                dice ^= dice >> 7;
                dice ^= dice << 17;
                dice % n
            };
            let way = 1 + roll(4) as usize;
            let mut towns: Vec<Town> = (1..=3).map(|n| Town::new(n, roll(400) as f32)).collect();
            let (mut server, mut mail) = (Cars::default(), VecDeque::<(usize, usize, News)>::new());
            let places: Vec<Vec3> = (0..100).map(|i| Vec3 { x: (i / 2 * 9) as f32, y: (i % 2 * 9) as f32, z: 0.0 }).collect();
            for frame in 1..=2_000usize {
                let (now, walks) = (frame as u64 * FRAME_MS, frame < 1_200);
                let mut news = server.tick(&towns.iter().map(|t| t.me).collect::<Vec<_>>(), now);
                while mail.front().is_some_and(|(due, ..)| *due <= frame) {
                    let (_, i, mut said) = mail.pop_front().unwrap();
                    let (who, me) = (towns[i].who, towns[i].me);
                    said.left.retain(|l| server.stand(who, me, l, now));
                    said.forget.retain(|id| server.gone(who, *id, now));
                    news.add(said);
                }
                let all: Vec<Vec3> = towns.iter().map(|t| t.me).collect();
                for (i, t) in towns.iter_mut().enumerate() {
                    if walks {
                        t.me.x += (180.0 + 10.0 * i as f32 - t.me.x).clamp(-0.4, 0.4) + (roll(5) as f32 - 2.0) * 0.1;
                    }
                    if !news.is_empty() {
                        t.news.push_back((frame + way, news.clone()));
                    }
                    let others: Vec<Vec3> = all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| *p).collect();
                    let spot = places[roll(places.len() as u64) as usize];
                    let far = spot.dist2(t.me).sqrt();
                    if walks && roll(2) == 0 && (20.0..160.0).contains(&far) && t.at(spot).is_empty() {
                        t.add(1 + roll(9), spot);
                    }
                    if walks {
                        t.world.retain(|_, (_, p)| p.dist2(t.me) < 200.0 * 200.0);
                    }
                    if walks && roll(100) == 0 {
                        let gone = t.world.iter().filter(|(_, (_, p))| p.dist2(t.me) > 900.0).map(|(c, _)| *c).min();
                        gone.map(|c| t.world.remove(&c));
                    }
                    t.frame(frame, &others);
                    let says = std::mem::take(&mut t.says);
                    if !says.is_empty() {
                        mail.push_back((frame + way, i, says));
                    }
                }
            }
            let near = |t: &Town| {
                let mut all: Vec<(u64, i32, i32)> =
                    t.world.values().filter(|(_, p)| (p.x - 190.0).abs() < 28.0).map(|(m, p)| (*m, p.x as i32, p.y as i32)).collect();
                all.sort_unstable();
                all
            };
            assert!(near(&towns[0]).len() > 5, "seed {seed}");
            assert_eq!(near(&towns[0]), near(&towns[1]), "seed {seed}");
            assert_eq!(near(&towns[0]), near(&towns[2]), "seed {seed}");
            let known: Vec<Report> = server.left().into_iter().map(Report::from).collect();
            assert!(known.iter().all(|r| r.seat == OUTSIDE && known.iter().all(|o| o.id == r.id || !o.in_the_way(r))));
        }
    }
}
