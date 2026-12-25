//! Vehicles as all players share them: one number for each, one owner, and the server's memory of those left behind.

use crate::{PeerExtState, Vec3};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashMap;
use uuid::Uuid;

/// The event a `News` travels in, both ways. Versions that do not number vehicles offer it to their scripts, and
/// none of those listens for it.
pub const EVENT: &str = "rfo:cars";

/// Seats as the game and the wire number them; from 0 on they are the passengers'.
pub const AT_THE_WHEEL: i8 = -1;
pub const OUTSIDE: i8 = -128;

/// Nobody spoke for a vehicle this long: it was left behind.
const QUIET_MS: u64 = 500;
/// Of two who took one at the same time, the one who yields stops speaking for it.
const GIVEN_BACK_MS: u64 = 200;
/// One that nobody came near for `ALONE_MS` is forgotten.
const NEAR_M: f32 = 250.0;
const ALONE_MS: u64 = 60_000;
/// The same for one that a game has put on the street. There are many of them.
const STREET_NEAR_M: f32 = 150.0;
const STREET_ALONE_MS: u64 = 15_000;
const MAX_STREET: usize = 200;
/// Half the length and width of a car, and its height. Nobody tells the size of theirs.
const HALF_CAR_M: (f32, f32) = (2.3, 0.95);
const CAR_HIGH_M: f32 = 2.0;
/// Further apart than this, two of them are not in each other however they stand.
const CARS_APART_M: f32 = 5.0;
/// Two that overlap by this much do so whatever they are, a motorcycle beside a car does not.
const SMALL: f32 = 0.6;
/// What a player needs around a car.
const ELBOW_M: f32 = 1.0;
/// Players only tell of what they see.
const TOLD_FROM_M: f32 = 100.0;
/// As far away as a game still shows a vehicle that somebody left.
const WRECK_TOLD_FROM_M: f32 = 270.0;
/// Nobody gets into another vehicle sooner than this.
const NEXT_CAR_MS: u64 = 500;
/// Players up to 0.2.9 do not number their vehicles. This near, one of the same model is the one they got into.
const SAME_CAR_M: f32 = 6.0;
/// Whoever is gone while driving faster than this took the vehicle along.
const MOVING_MPS: f32 = 3.0;
const MAX_LEFT: usize = 64;
const GONE_MS: u64 = 5_000;
/// More than a vehicle of the game has.
const MAX_PARTS: usize = 256;
const MAX_PLATE: usize = 8;
const MAX_LOOKS: usize = 512;
/// All of them go to a player who joins, in one message.
const MAX_PARTS_IN_ALL: usize = 24_000;
/// A look may be here before the first word on its vehicle.
const LOOK_KEPT_MS: u64 = 30_000;

/// What a player tells about the vehicle they drive, ride in, or drove last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    /// Nil for what the server remembers of a vehicle nobody speaks for.
    pub who: Uuid,
    pub id: u64,
    /// Grows each time somebody else takes the wheel. 0 from somebody who rides in another player's vehicle.
    pub claim: u32,
    pub seat: i8,
    pub model: u64,
    pub pos: Vec3,
    pub rot: Vec3,
    pub vel: Vec3,
    /// A game has put it there, and no player has driven it yet.
    pub street: bool,
}

/// The newest claim counts, then the wheel, then any seat; two who got there at once are told apart by their ids.
pub type Rank = (u32, u8, bool, Reverse<Uuid>);

pub fn rank(who: Uuid, claim: u32, seat: i8) -> Rank {
    let place = match seat {
        AT_THE_WHEEL => 2,
        OUTSIDE => 0,
        _ => 1,
    };
    (claim, place, !who.is_nil(), Reverse(who))
}

impl Report {
    pub fn new(who: Uuid, ext: &PeerExtState, id: u64, claim: u32) -> Self {
        Self {
            who,
            id,
            claim,
            seat: ext.veh_seat,
            model: ext.veh_model,
            pos: ext.veh_pos,
            rot: ext.veh_rot,
            vel: ext.vel,
            street: false,
        }
    }

    pub fn rank(&self) -> Rank {
        rank(self.who, self.claim, self.seat)
    }

    pub fn is_model(&self, other: &Report) -> bool {
        self.model as u32 == other.model as u32
    }

    pub fn is_near(&self, pos: Vec3, m: f32) -> bool {
        self.pos.dist2(pos) <= m * m
    }

    /// Two cars at these places would stand in each other.
    pub fn in_the_way(&self, other: &Report) -> bool {
        self.overlaps(other, 1.0)
    }

    /// The same, and not only because one of them is smaller than a car.
    pub fn is_inside(&self, other: &Report) -> bool {
        self.overlaps(other, SMALL)
    }

    fn overlaps(&self, other: &Report, size: f32) -> bool {
        let off = (other.pos.x - self.pos.x, other.pos.y - self.pos.y);
        if off.0.hypot(off.1) > CARS_APART_M || (other.pos.z - self.pos.z).abs() >= CAR_HIGH_M {
            return false;
        }
        let (a, b) = (ahead(self.rot), ahead(other.rot));
        let reach = |car, axis| size * (HALF_CAR_M.0 * along(car, axis) + HALF_CAR_M.1 * along(left_of(car), axis));
        [a, left_of(a), b, left_of(b)].iter().all(|&axis| along(off, axis) < reach(a, axis) + reach(b, axis))
    }

    /// Somebody at `pos` would be inside it.
    pub fn covers(&self, pos: Vec3) -> bool {
        let (off, a) = ((pos.x - self.pos.x, pos.y - self.pos.y), ahead(self.rot));
        (pos.z - self.pos.z).abs() < CAR_HIGH_M + ELBOW_M
            && along(off, a) < HALF_CAR_M.0 + ELBOW_M
            && along(off, left_of(a)) < HALF_CAR_M.1 + ELBOW_M
    }
}

fn ahead(rot: Vec3) -> (f32, f32) {
    (-rot.z.sin(), rot.z.cos())
}

fn left_of(v: (f32, f32)) -> (f32, f32) {
    (-v.1, v.0)
}

fn along(v: (f32, f32), axis: (f32, f32)) -> f32 {
    (v.0 * axis.0 + v.1 * axis.1).abs()
}

/// Whose vehicle `id` is, as far as these tell.
pub fn owner(reports: &[Report], id: u64) -> Option<&Report> {
    reports.iter().filter(|r| r.id == id && r.claim > 0).max_by_key(|r| r.rank())
}

/// A vehicle that stands where somebody left it. From a player: one their game has put on the street, or one they
/// pushed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Left {
    pub id: u64,
    pub claim: u32,
    pub model: u64,
    pub pos: Vec3,
    pub rot: Vec3,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub street: bool,
}

impl From<Left> for Report {
    fn from(l: Left) -> Self {
        Self {
            who: Uuid::nil(),
            id: l.id,
            claim: l.claim,
            seat: OUTSIDE,
            model: l.model,
            pos: l.pos,
            rot: l.rot,
            vel: Vec3::default(),
            street: l.street,
        }
    }
}

/// How a vehicle looks. Paint, rims, liveries and whatever else is fitted are all parts, each with a number of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub id: u64,
    pub parts: Vec<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plate: String,
    /// From 0 to 1.
    #[serde(default)]
    pub dirt: f32,
}

/// Every road makes a vehicle a little dirtier.
const DIRTIER: f32 = 0.15;

impl Look {
    /// Nobody could tell one from the other.
    pub fn is_like(&self, other: &Look) -> bool {
        self.parts.len() == other.parts.len()
            && self.parts.iter().all(|p| other.parts.contains(p))
            && self.plate == other.plate
            && (self.dirt - other.dirt).abs() < DIRTIER
    }

    fn is_sound(&self) -> bool {
        self.id != 0
            && self.parts.len() <= MAX_PARTS
            && self.plate.len() <= MAX_PLATE
            && (0.0..=1.0).contains(&self.dirt)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct News {
    /// Whose word it is. They know already.
    #[serde(default, skip_serializing_if = "Uuid::is_nil")]
    pub by: Uuid,
    /// `left` is everything there is: what was known before does not count any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
    /// From the server: a player speaks for these again, or they are gone. From a player: this one is gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forget: Vec<u64>,
    /// Gone as well, but not without a bang.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wrecks: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub looks: Vec<Look>,
}

impl News {
    pub fn is_empty(&self) -> bool {
        !self.whole
            && self.left.is_empty()
            && self.forget.is_empty()
            && self.wrecks.is_empty()
            && self.looks.is_empty()
    }

    /// Adds what came after it.
    pub fn add(&mut self, later: News) {
        if later.whole {
            *self = later;
            return;
        }
        let over = |id| later.forget.contains(&id) || later.wrecks.contains(&id);
        self.left.retain(|l| !over(l.id) && !later.left.iter().any(|n| n.id == l.id));
        self.left.extend(later.left);
        self.wrecks.extend(later.wrecks);
        let new: Vec<u64> = later.forget.into_iter().filter(|id| !self.forget.contains(id)).collect();
        self.forget.extend(new);
        self.looks.retain(|l| !later.looks.iter().any(|n| n.id == l.id));
        self.looks.extend(later.looks);
    }
}

/// Why nobody has a vehicle any more.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Gone {
    /// Its owner's game lost it.
    Lost,
    /// Somebody took it who does not say so.
    Taken,
    Wrecked,
}

#[derive(Debug)]
struct Known {
    last: Report,
    owner: Uuid,
    told_ms: u64,
    left: bool,
    /// A player was at the wheel. One that somebody only rode in drives on without them.
    driven: bool,
    near_ms: u64,
    /// Kept a moment for words that were still on their way.
    gone: Option<Gone>,
}

impl Known {
    /// Somebody has it after all: they took it before they heard, or from one who does not say so.
    fn is_back(&self, word: &Report) -> bool {
        let newer = word.claim > self.last.claim;
        match self.gone {
            Some(Gone::Lost) => newer,
            // Its owner may have got in at the same time.
            Some(Gone::Taken) => newer || word.claim == self.last.claim && word.seat == AT_THE_WHEEL,
            Some(Gone::Wrecked) | None => false,
        }
    }

    fn as_left(&self) -> Left {
        let r = &self.last;
        Left { id: r.id, claim: r.claim, model: r.model, pos: r.pos, rot: r.rot, street: r.street }
    }
}

/// What a player said last.
#[derive(Debug)]
struct Speaker {
    /// Its number is 0 from one who does not number theirs, and its model from one who has none.
    word: Report,
    /// This number.
    since_ms: u64,
    heard_ms: u64,
}

/// The server's side: every vehicle the players speak for, and those they left behind.
#[derive(Debug, Default)]
pub struct Cars {
    known: HashMap<u64, Known>,
    looks: HashMap<u64, (Look, u64)>,
    speakers: HashMap<Uuid, Speaker>,
    /// Taken by somebody who does not say so.
    taken: Vec<u64>,
}

impl Cars {
    /// A player's latest word on their vehicle. It is taken out of `ext` when the others are not to hear of it.
    pub fn tell(&mut self, who: Uuid, ext: &mut PeerExtState, now: u64) {
        let before = self.speakers.get_mut(&who);
        if ext.veh_model == 0 {
            if let Some(b) = before {
                (b.word.model, b.word.seat) = (0, OUTSIDE);
            }
            return;
        }
        let word = Report::new(who, ext, ext.veh_id, ext.veh_claim);
        let before = before.map(|b| (b.word, b.since_ms));
        let since_ms = before.filter(|(b, _)| b.id == word.id).map(|(_, since)| since);
        // Each new number makes every game look for a place and a model. Nobody honest has a new one all the time.
        let lately = before.is_some_and(|(b, since)| b.id != 0 && now.saturating_sub(since) < NEXT_CAR_MS);
        if since_ms.is_none() && word.id != 0 && lately {
            ext.veh_model = 0;
            return;
        }
        self.speakers.insert(who, Speaker { word, since_ms: since_ms.unwrap_or(now), heard_ms: now });
        if word.id == 0 && word.seat == AT_THE_WHEEL {
            let theirs = before.map(|(b, _)| b).filter(|b| b.id == 0 && b.is_model(&word));
            if theirs.is_none_or(|b| b.seat != AT_THE_WHEEL) {
                self.take_unsaid(&word, theirs.filter(|b| b.seat == OUTSIDE), now);
            }
        }
        if word.id == 0 || word.claim == 0 {
            return;
        }
        let known = self.known.entry(word.id).or_insert(Known {
            last: word,
            owner: who,
            told_ms: now,
            left: false,
            driven: false,
            near_ms: now,
            gone: None,
        });
        known.gone = known.gone.filter(|_| !known.is_back(&word));
        if known.gone.is_some() {
            // They have not heard of it: their game stands still, or their line is broken.
            known.told_ms = now;
            ext.veh_model = 0;
            return;
        }
        // Whoever ranks lower has not heard yet that somebody else has it, or that one has given it back.
        let given_back = word.claim == known.last.claim && now.saturating_sub(known.told_ms) >= GIVEN_BACK_MS;
        if known.last.who != who && word.rank() < known.last.rank() && !given_back {
            return;
        }
        known.last = word;
        known.owner = who;
        known.told_ms = now;
        // Somebody who only rode in it does not go on speaking for it once they are out.
        known.driven |= word.seat < 0;
    }

    /// Every game finds out by itself which one a player without numbers got into, but none can say so to the others.
    /// `theirs` is the one of this model that they had before.
    fn take_unsaid(&mut self, word: &Report, theirs: Option<Report>, now: u64) {
        let far = |r: &Report| r.pos.dist2(word.pos);
        let this = |k: &&mut Known| {
            let r = &k.last;
            k.gone.is_none()
                && r.seat != AT_THE_WHEEL
                && r.is_model(word)
                && r.is_near(word.pos, SAME_CAR_M)
                && theirs.is_none_or(|t| far(r) < far(&t))
        };
        let nearest = |a: &&mut Known, b: &&mut Known| {
            far(&a.last).total_cmp(&far(&b.last)).then(a.last.id.cmp(&b.last.id))
        };
        let near = self.known.values_mut().filter(this).min_by(nearest);
        if let Some(k) = near {
            (k.gone, k.left, k.told_ms) = (Some(Gone::Taken), false, now);
            self.taken.push(k.last.id);
        }
    }

    /// What changed since the last time, for everybody. `players` is where they are.
    pub fn tick(&mut self, players: &[Vec3], now: u64) -> News {
        let mut news = News { forget: std::mem::take(&mut self.taken), ..News::default() };
        self.speakers.retain(|_, s| now.saturating_sub(s.heard_ms) < GONE_MS);
        self.known.retain(|&id, k| {
            let quiet = now.saturating_sub(k.told_ms);
            if k.gone.is_some() {
                return quiet < GONE_MS;
            }
            if quiet < QUIET_MS {
                if std::mem::take(&mut k.left) {
                    news.forget.push(id);
                }
                k.near_ms = now;
                return true;
            }
            if !k.left {
                let moving = k.last.seat == AT_THE_WHEEL && k.last.vel.dist2(Vec3::default()) > MOVING_MPS * MOVING_MPS;
                if moving || !k.driven {
                    return false;
                }
                let left = k.as_left();
                (k.left, k.last) = (true, left.into());
                news.left.push(left);
            }
            let (near_m, alone_ms) =
                if k.last.street { (STREET_NEAR_M, STREET_ALONE_MS) } else { (NEAR_M, ALONE_MS) };
            if players.iter().any(|p| k.last.is_near(*p, near_m)) {
                k.near_ms = now;
            }
            let forgotten = now.saturating_sub(k.near_ms) >= alone_ms;
            if forgotten {
                news.forget.push(id);
            }
            !forgotten
        });
        // Whoever parked there did not see it.
        let parked = |k: &&Known| k.gone.is_none() && !k.last.street && k.last.seat == OUTSIDE;
        let players: Vec<Report> = self.known.values().filter(parked).map(|k| k.last).collect();
        self.known.retain(|&id, k| {
            let crowded = k.left && k.last.street && players.iter().any(|p| p.is_inside(&k.last));
            if crowded {
                news.forget.push(id);
            }
            !crowded
        });
        let players_own = |k: &Known| k.left && !k.last.street;
        while self.known.values().filter(|k| players_own(k)).count() > MAX_LEFT {
            let left = self.known.iter().filter(|(_, k)| players_own(k));
            let Some(id) = left.min_by_key(|(_, k)| k.told_ms).map(|(id, _)| *id) else { break };
            self.known.remove(&id);
            news.forget.push(id);
        }
        self.looks.retain(|id, (_, at)| self.known.contains_key(id) || now.saturating_sub(*at) < LOOK_KEPT_MS);
        news
    }

    /// How a player's vehicle looks. True when that is news.
    pub fn dress(&mut self, who: Uuid, look: &Look, now: u64) -> bool {
        let theirs = self.known.get(&look.id).is_none_or(|k| k.owner == who && k.gone.is_none());
        let before = self.looks.get(&look.id);
        let news = before.map_or(self.looks.len() < MAX_LOOKS, |(l, _)| !l.is_like(look));
        let others = self.looks.values().filter(|(l, _)| l.id != look.id);
        let parts: usize = others.map(|(l, _)| l.parts.len()).sum();
        if !theirs || !news || !look.is_sound() || parts + look.parts.len() > MAX_PARTS_IN_ALL {
            return false;
        }
        self.looks.insert(look.id, (look.clone(), now));
        true
    }

    /// A player at `from` tells where a vehicle stands that nobody is in. True when it does so for everybody now.
    pub fn stand(&mut self, who: Uuid, from: Vec3, l: &Left, now: u64) -> bool {
        let sound = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        let told = Report::from(*l);
        if l.id == 0 || l.claim == 0 || l.model == 0 || !sound(l.pos) || !sound(l.rot) || !told.is_near(from, TOLD_FROM_M) {
            return false;
        }
        let told_ms = now.saturating_sub(QUIET_MS);
        if let Some(k) = self.known.get_mut(&l.id) {
            // Pushed. Not from under its driver, and not by somebody who has not heard what became of it.
            if k.gone.is_some() || !k.left && k.last.seat != OUTSIDE || l.claim <= k.last.claim {
                return false;
            }
            k.last = Report { model: k.last.model, street: k.last.street, ..told };
            (k.owner, k.left, k.told_ms) = (who, true, told_ms);
            return true;
        }
        let taken = self.known.values().any(|k| k.gone.is_none() && k.last.in_the_way(&told));
        if !l.street || taken || self.known.values().filter(|k| k.last.street).count() >= MAX_STREET {
            return false;
        }
        let known = Known { last: told, owner: who, told_ms, left: true, driven: true, near_ms: now, gone: None };
        self.known.insert(l.id, known);
        true
    }

    /// The game of whoever has it lost it. True when everybody has to hear that.
    pub fn gone(&mut self, who: Uuid, id: u64, now: u64) -> bool {
        self.forget(id, |k| k.owner == who, Gone::Lost, now)
    }

    fn forget(&mut self, id: u64, may: impl Fn(&Known) -> bool, why: Gone, now: u64) -> bool {
        let Some(k) = self.known.get_mut(&id).filter(|k| k.gone.is_none() && may(k)) else { return false };
        (k.gone, k.left, k.told_ms) = (Some(why), false, now);
        true
    }

    /// The same for one that blew up before a player at `from`. While somebody is in it, their game knows best.
    pub fn wreck(&mut self, who: Uuid, from: Vec3, id: u64, now: u64) -> bool {
        // Riders say nothing about a vehicle but that they sit in it.
        let rides = |s: &Speaker| s.word.id == id && s.word.seat >= 0 && now.saturating_sub(s.heard_ms) < QUIET_MS;
        let riders: Vec<Uuid> = self.speakers.iter().filter(|(_, s)| rides(s)).map(|(w, _)| *w).collect();
        let knows = |k: &Known| match riders.is_empty() {
            true => k.last.is_near(from, WRECK_TOLD_FROM_M),
            false => riders.contains(&who),
        };
        self.forget(id, |k| k.owner == who || k.last.seat == OUTSIDE && knows(k), Gone::Wrecked, now)
    }

    /// Everything that stands around.
    pub fn left(&self) -> Vec<Left> {
        self.known.values().filter(|k| k.left).map(Known::as_left).collect()
    }

    /// For somebody who just came, or missed some of the news. They may still sit in what blew up meanwhile.
    pub fn whole(&self) -> News {
        let looks = self.looks.values().map(|(l, _)| l.clone()).collect();
        let wrecks = self.known.iter().filter(|(_, k)| k.gone == Some(Gone::Wrecked)).map(|(id, _)| *id).collect();
        News { whole: true, left: self.left(), wrecks, looks, ..News::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Uuid = Uuid::from_u128(3);
    const B: Uuid = Uuid::from_u128(5);

    fn at(x: f32) -> Vec3 {
        Vec3 { x, y: 0.0, z: 0.0 }
    }

    fn ext(id: u64, claim: u32, seat: i8, x: f32) -> PeerExtState {
        PeerExtState { veh_id: id, veh_claim: claim, veh_model: 7, veh_seat: seat, veh_pos: at(x), ..Default::default() }
    }

    fn stands(id: u64, claim: u32, x: f32) -> Left {
        Left { id, claim, model: 7, pos: at(x), rot: Vec3::default(), street: false }
    }

    fn street(id: u64, x: f32) -> Left {
        Left { street: true, ..stands(id, 1, x) }
    }

    impl Cars {
        /// Whether the others hear of the vehicle.
        fn hears(&mut self, who: Uuid, mut ext: PeerExtState, now: u64) -> bool {
            self.tell(who, &mut ext, now);
            ext.veh_model != 0
        }
    }

    /// `who` drove vehicle `id` and is on another one now.
    fn leave(cars: &mut Cars, who: Uuid, id: u64, x: f32, now: u64) -> News {
        assert!(cars.hears(who, ext(id, 1, AT_THE_WHEEL, x), now));
        cars.hears(who, ext(id, 1, OUTSIDE, x), now);
        cars.tick(&[at(x)], now + QUIET_MS)
    }

    #[test]
    fn a_vehicle_stays_for_everybody_when_its_driver_takes_another() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_000);
        assert!(cars.tick(&[at(0.0)], 1_100).is_empty(), "he speaks for it");
        assert_eq!(cars.left(), []);
        cars.hears(A, ext(40, 1, OUTSIDE, 6.0), 1_200);
        assert!(cars.tick(&[at(0.0)], 1_200 + QUIET_MS - 1).is_empty());
        let news = cars.tick(&[at(0.0)], 1_200 + QUIET_MS);
        assert_eq!(news.left, [stands(40, 1, 6.0)]);
        assert!(cars.tick(&[at(0.0)], 9_000).is_empty(), "told once");
        assert_eq!(cars.left(), news.left, "and to whoever joins later");
    }

    #[test]
    fn news_that_waited_adds_up() {
        let left = |id, x| stands(id, 1, x);
        let news = |whole, left, forget| News { whole, left, forget, ..News::default() };
        let mut n = news(false, vec![left(1, 0.0), left(2, 0.0)], vec![3]);
        n.add(news(false, vec![left(2, 9.0), left(3, 9.0)], vec![1, 3]));
        assert_eq!((&n.left, &n.forget), (&vec![left(2, 9.0), left(3, 9.0)], &vec![3, 1]));
        let mut whole = news(true, vec![left(5, 0.0)], vec![]);
        n.add(whole.clone());
        assert_eq!(n, whole);
        whole.add(news(false, vec![left(6, 0.0)], vec![5]));
        assert_eq!(whole, news(true, vec![left(6, 0.0)], vec![5]));
        let mut n = News { looks: vec![look(1, &[5]), look(2, &[5])], ..News::default() };
        n.add(News { looks: vec![look(1, &[6])], ..News::default() });
        assert_eq!(n.looks, [look(2, &[5]), look(1, &[6])]);
    }

    #[test]
    fn a_vehicle_on_the_street_is_there_once_for_everybody() {
        let mut cars = Cars::default();
        assert!(cars.stand(A, at(0.0), &street(40, 20.0), 1_000));
        assert!(!cars.stand(A, at(0.0), &street(40, 20.0), 1_000), "told already");
        assert!(!cars.stand(B, at(0.0), &street(41, 21.0), 1_000), "another one in its place");
        assert!(cars.stand(B, at(0.0), &street(42, 23.0), 1_000));
        assert!(!cars.stand(B, at(0.0), &stands(43, 1, 40.0), 1_000), "one that a player had is not made up");
        assert!(!cars.stand(B, at(0.0), &street(44, 101.0), 1_000), "too far away to know");
        assert!(!cars.stand(B, at(0.0), &Left { model: 0, ..street(45, 40.0) }, 1_000));
        assert!(!cars.stand(B, at(0.0), &Left { rot: at(f32::NAN), ..street(46, 40.0) }, 1_000));
        assert!(cars.tick(&[at(0.0)], 1_010).is_empty(), "whoever takes the word passes it on");
        assert_eq!(cars.whole().left.len(), 2);
        // A player's from the first ride on.
        cars.hears(B, ext(40, 2, AT_THE_WHEEL, 20.0), 1_100);
        assert_eq!(cars.tick(&[at(0.0)], 1_100).forget, [40]);
        assert_eq!(cars.tick(&[at(0.0)], 1_100 + QUIET_MS).left, [stands(40, 2, 20.0)]);
        // The game that has put it there may take it away as well.
        assert!(!cars.gone(A, 42, 2_000));
        assert!(cars.gone(B, 42, 2_000));
    }

    #[test]
    fn a_pushed_vehicle_stands_where_it_came_to_rest() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        assert!(cars.stand(B, at(0.0), &stands(40, 2, 9.0), 2_000));
        assert!(!cars.stand(A, at(0.0), &stands(40, 2, 12.0), 2_000), "of two at once the first counts");
        assert_eq!(cars.left(), [stands(40, 2, 9.0)]);
        // Also when its last driver is still around and tells of it. They learn it from the news.
        cars.hears(A, ext(41, 1, OUTSIDE, 30.0), 3_000);
        assert!(cars.stand(B, at(0.0), &stands(41, 2, 34.0), 3_010));
        cars.hears(A, ext(41, 1, OUTSIDE, 30.0), 3_020);
        assert!(cars.tick(&[at(0.0)], 3_030).is_empty());
        assert!(cars.left().contains(&stands(41, 2, 34.0)));
        // Not from under its driver, and it stays one of the street.
        cars.hears(A, ext(42, 1, AT_THE_WHEEL, 50.0), 4_000);
        assert!(!cars.stand(B, at(0.0), &stands(42, 2, 60.0), 4_010));
        assert!(cars.stand(A, at(0.0), &street(43, 70.0), 5_000));
        assert!(cars.stand(B, at(0.0), &stands(43, 2, 75.0), 5_000));
        assert!(cars.left().contains(&Left { claim: 2, ..street(43, 75.0) }));
    }

    #[test]
    fn cars_side_by_side_are_not_in_the_way() {
        let car = |x: f32, y: f32, turn: f32| Report {
            pos: Vec3 { x, y, z: 0.0 },
            rot: Vec3 { z: turn, ..Vec3::default() },
            ..stands(40, 1, 0.0).into()
        };
        let (here, quarter) = (car(0.0, 0.0, 0.0), std::f32::consts::FRAC_PI_2);
        assert!(here.in_the_way(&car(1.5, 0.0, 0.0)) && !here.in_the_way(&car(2.4, 0.0, 0.0)), "in a car park");
        assert!(here.in_the_way(&car(0.0, 4.0, 0.0)) && !here.in_the_way(&car(0.0, 5.2, 0.0)), "along the road");
        assert!(here.in_the_way(&car(3.0, 0.0, quarter)) && !here.in_the_way(&car(3.4, 0.0, quarter)));
        assert!(!here.in_the_way(&Report { pos: Vec3 { z: 3.0, ..Vec3::default() }, ..here }), "a floor higher");
        assert!(here.in_the_way(&car(1.0, 1.0, 0.7)) && car(1.0, 1.0, 0.7).in_the_way(&here));
        assert!(!here.is_inside(&car(1.25, 0.0, 0.0)), "a motorcycle beside it");
        assert!(here.is_inside(&car(1.0, 1.0, 0.0)) && here.is_inside(&car(0.0, 1.5, quarter)));
    }

    #[test]
    fn a_player_beside_a_car_is_not_in_it() {
        let car = Report { rot: Vec3 { z: std::f32::consts::FRAC_PI_2, ..Vec3::default() }, ..stands(40, 1, 5.0).into() };
        let player = |x: f32, y: f32, z: f32| car.covers(Vec3 { x, y, z });
        assert!(player(5.0, 0.0, 1.0) && player(8.0, 0.0, 1.0) && player(2.0, 1.5, 0.5), "it stands across");
        assert!(!player(8.5, 0.0, 1.0) && !player(5.0, 2.1, 1.0) && !player(5.0, 0.0, 4.0));
    }

    #[test]
    fn a_vehicle_that_blew_up_is_gone_for_everybody() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        assert!(!cars.wreck(B, at(300.0), 40, 2_000), "too far away to know");
        leave(&mut cars, A, 42, 5.0, 2_000);
        assert!(cars.wreck(B, at(250.0), 42, 3_000), "as far away as their game shows it");
        assert!(cars.wreck(B, at(0.0), 40, 2_000));
        assert!(!cars.wreck(A, at(0.0), 40, 2_000), "once is enough");
        assert_eq!(cars.left(), []);
        // Not from under its driver, whatever it looks like elsewhere.
        cars.hears(A, ext(41, 1, AT_THE_WHEEL, 5.0), 3_000);
        assert!(!cars.wreck(B, at(0.0), 41, 3_010));
        assert!(cars.wreck(A, at(0.0), 41, 3_020));
        assert!(!cars.wreck(A, at(0.0), 77, 3_020), "never heard of it");
    }

    #[test]
    fn nobody_elses_game_blows_up_a_vehicle_with_a_rider_in_it() {
        const C: Uuid = Uuid::from_u128(7);
        let mut cars = Cars::default();
        // The driver gets out, the other one stays in it.
        let left_in = |cars: &mut Cars, id, now| {
            cars.hears(A, ext(id, 1, AT_THE_WHEEL, 5.0), now - 20);
            cars.hears(B, ext(id, 0, 0, 5.0), now - 10);
            cars.hears(A, ext(id, 1, OUTSIDE, 5.0), now);
        };
        left_in(&mut cars, 40, 1_000);
        assert!(!cars.wreck(C, at(0.0), 40, 1_010));
        assert!(cars.wreck(B, at(0.0), 40, 1_010), "in the rider's own game");
        left_in(&mut cars, 41, 2_000);
        assert!(cars.wreck(A, at(0.0), 41, 2_010), "or in that of whoever drove");
        left_in(&mut cars, 42, 3_000);
        cars.hears(B, PeerExtState::default(), 3_010);
        assert!(cars.wreck(C, at(0.0), 42, 3_020), "the rider got out");
        left_in(&mut cars, 43, 4_000);
        assert!(cars.wreck(C, at(0.0), 43, 4_000 + QUIET_MS), "or is gone");
    }

    #[test]
    fn a_wreck_stays_away_while_somebody_has_not_heard_of_it() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        cars.hears(A, ext(40, 1, OUTSIDE, 5.0), 2_000);
        assert!(cars.wreck(B, at(0.0), 40, 2_010));
        // Also when they had taken the wheel of it, or got in again.
        for (now, seat) in (2_020..60_000).step_by(20).zip([OUTSIDE, AT_THE_WHEEL, 0].into_iter().cycle()) {
            let heard = cars.hears(A, ext(40, 1, seat, 5.0), now) || cars.hears(B, ext(40, 2, AT_THE_WHEEL, 5.0), now);
            assert!(!heard, "the others see it again after {} ms", now - 2_010);
            assert!(cars.tick(&[at(0.0)], now).is_empty() && cars.left().is_empty());
        }
        assert_eq!(cars.whole().wrecks, [40], "they are told when their line is back");
        assert!(cars.hears(A, ext(41, 1, OUTSIDE, 5.0), 60_600));
        cars.tick(&[at(0.0)], 60_000 + GONE_MS);
        assert!(!cars.known.contains_key(&40) && cars.whole().wrecks.is_empty());
    }

    #[test]
    fn street_vehicles_do_not_push_out_the_players_own() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 1, 5.0, 1_000);
        let spot = |i: usize| Left { pos: Vec3 { x: 0.0, y: i as f32 / 2.0, z: i as f32 * 3.0 % 90.0 }, ..street(100 + i as u64, 0.0) };
        let told = (0..200).filter(|i| cars.stand(A, spot(*i).pos, &spot(*i), 2_000)).count();
        assert_eq!(told, MAX_STREET);
        assert!(cars.tick(&[at(5.0)], 2_010).is_empty());
        // They are forgotten sooner.
        let forgotten = cars.tick(&[at(200.0)], 2_010 + STREET_ALONE_MS);
        assert_eq!(forgotten.forget.len(), MAX_STREET);
        assert_eq!(cars.left().len(), 1);
    }

    #[test]
    fn all_looks_fit_in_one_message() {
        let mut cars = Cars::default();
        for id in 1..=MAX_LOOKS as u64 {
            cars.dress(A, &look(id, &[u32::MAX; 200]), 1_000);
        }
        let whole = serde_json::to_string(&cars.whole()).unwrap();
        assert!((200_000..350_000).contains(&whole.len()), "{}", whole.len());
    }

    #[test]
    fn of_all_news_that_wait_the_last_word_counts() {
        let mut news = News { left: vec![stands(40, 1, 5.0), stands(41, 1, 50.0)], ..News::default() };
        news.add(News { wrecks: vec![40], ..News::default() });
        assert_eq!((news.left.as_slice(), news.wrecks.as_slice()), ([stands(41, 1, 50.0)].as_slice(), [40].as_slice()));
        assert!(!News { wrecks: vec![40], ..News::default() }.is_empty());
    }

    fn look(id: u64, parts: &[u32]) -> Look {
        Look { id, parts: parts.to_vec(), plate: "AH3  76Y".into(), dirt: 0.3 }
    }

    #[test]
    fn whoever_has_a_vehicle_says_how_it_looks() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_000);
        assert!(!cars.dress(B, &look(40, &[9]), 1_000));
        assert!(cars.dress(A, &look(40, &[7]), 1_000));
        assert!(!cars.dress(A, &look(40, &[7]), 1_000), "told already");
        assert!(cars.dress(A, &look(40, &[7, 8]), 1_000));
        cars.hears(B, ext(40, 2, AT_THE_WHEEL, 5.0), 1_100);
        assert!(!cars.dress(A, &look(40, &[7]), 1_100));
        assert!(cars.dress(B, &look(40, &[9]), 1_100));
        assert_eq!(cars.whole().looks, [look(40, &[9])]);
        // It keeps its look where it is left, and until it is forgotten.
        cars.tick(&[at(0.0)], 90_000);
        assert_eq!(cars.whole().looks.len(), 1);
        cars.tick(&[], 90_000 + ALONE_MS);
        assert_eq!(cars.whole().looks, []);
    }

    #[test]
    fn a_look_waits_for_its_vehicle() {
        let mut cars = Cars::default();
        assert!(cars.dress(A, &look(40, &[7]), 1_000));
        cars.tick(&[], 1_000 + LOOK_KEPT_MS - 1);
        assert_eq!(cars.whole().looks.len(), 1);
        cars.tick(&[], 1_000 + LOOK_KEPT_MS);
        assert_eq!(cars.whole().looks, []);
    }

    #[test]
    fn a_look_no_vehicle_can_have_is_not_passed_on() {
        let mut cars = Cars::default();
        let bad = [
            look(0, &[7]),
            look(40, &[7; MAX_PARTS + 1]),
            Look { plate: "ABCDEFGHI".into(), ..look(40, &[7]) },
            Look { dirt: 1.5, ..look(40, &[7]) },
            Look { dirt: f32::NAN, ..look(40, &[7]) },
        ];
        assert!(bad.iter().all(|l| !cars.dress(A, l, 1_000)));
        for id in 1..=MAX_LOOKS as u64 {
            assert!(cars.dress(A, &look(id, &[7]), 1_000));
        }
        assert!(!cars.dress(A, &look(9_999, &[7]), 1_000), "somebody makes them up");
        assert!(cars.dress(A, &look(1, &[8]), 1_000));
    }

    #[test]
    fn a_new_look_takes_the_place_of_the_old_one() {
        let mut cars = Cars::default();
        let most = MAX_PARTS_IN_ALL / MAX_PARTS;
        for id in 1..=most as u64 {
            assert!(cars.dress(A, &look(id, &[7; MAX_PARTS]), 1_000));
        }
        assert!(!cars.dress(A, &look(999, &[7; MAX_PARTS]), 1_000), "no more fit in one message");
        assert!(cars.dress(A, &look(1, &[8; MAX_PARTS]), 1_000));
        assert!(!cars.dress(A, &Look { dirt: 0.35, ..look(1, &[8; MAX_PARTS]) }, 1_000), "told again on the way");
        assert!(cars.dress(A, &Look { dirt: 0.5, ..look(1, &[8; MAX_PARTS]) }, 1_000));
    }

    #[test]
    fn a_vehicle_somebody_drives_again_is_no_longer_left() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        cars.hears(B, ext(40, 2, AT_THE_WHEEL, 5.0), 3_000);
        assert_eq!(cars.tick(&[at(0.0)], 3_010), News { forget: vec![40], ..News::default() });
        assert_eq!(cars.left(), []);
        assert!(cars.tick(&[at(0.0)], 3_020).is_empty());
        // Its last driver comes back to it without anybody having had it.
        leave(&mut cars, A, 41, 5.0, 4_000);
        cars.hears(A, ext(41, 1, OUTSIDE, 5.0), 9_000);
        assert_eq!(cars.tick(&[at(0.0)], 9_010).forget, [41]);
    }

    #[test]
    fn a_late_word_moves_nothing() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_000);
        cars.hears(B, ext(40, 2, AT_THE_WHEEL, 80.0), 1_100);
        cars.hears(A, ext(40, 1, OUTSIDE, 5.0), 1_110);
        cars.hears(B, ext(40, 2, OUTSIDE, 90.0), 1_200);
        let left = cars.tick(&[at(0.0)], 2_000).left;
        assert_eq!((left[0].claim, left[0].pos), (2, at(90.0)));
        cars.hears(A, ext(40, 1, OUTSIDE, 5.0), 2_100);
        assert!(cars.tick(&[at(0.0)], 2_110).is_empty());
        assert_eq!(cars.left()[0].pos, at(90.0));
    }

    #[test]
    fn of_two_who_took_it_at_once_the_one_who_goes_on_speaking_has_it() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 2, OUTSIDE, 72.0), 1_000);
        cars.hears(B, ext(40, 2, AT_THE_WHEEL, 60.0), 1_010);
        cars.hears(A, ext(40, 2, OUTSIDE, 72.0), 1_020);
        assert_eq!(cars.known[&40].owner, B);
        // B has yielded, and says no more.
        cars.hears(A, ext(40, 2, OUTSIDE, 72.0), 1_010 + GIVEN_BACK_MS);
        assert_eq!(cars.known[&40].owner, A);
        assert_eq!(cars.tick(&[at(0.0)], 3_000).left[0].pos, at(72.0));
    }

    #[test]
    fn a_vehicle_heard_of_only_once_it_is_parked_stays_too() {
        let mut cars = Cars::default();
        // The server started again, or a rider had it after its driver was gone.
        cars.hears(A, ext(40, 3, 0, 5.0), 1_000);
        cars.hears(A, ext(40, 3, OUTSIDE, 5.0), 2_000);
        assert_eq!(cars.tick(&[at(0.0)], 2_000 + QUIET_MS).left, [stands(40, 3, 5.0)]);
    }

    #[test]
    fn one_on_the_street_goes_where_a_player_parked_in_it() {
        let mut cars = Cars::default();
        for (id, x) in [(1, 10.0), (2, 14.0), (3, 30.0)] {
            assert!(cars.stand(A, at(10.0), &street(id, x), 1_000));
        }
        cars.hears(B, ext(40, 1, AT_THE_WHEEL, 10.5), 1_100);
        assert!(cars.tick(&[at(10.0)], 1_100).is_empty(), "they may only drive by");
        cars.hears(B, ext(40, 1, OUTSIDE, 10.5), 1_200);
        assert_eq!(cars.tick(&[at(10.0)], 1_200).forget, [1]);
        // As close as nobody would want it, but beside it.
        cars.hears(A, ext(41, 1, OUTSIDE, 31.3), 1_200);
        assert!(cars.tick(&[at(10.0)], 1_210).is_empty());
        assert_eq!(cars.left().len(), 2);
    }

    #[test]
    fn nobody_has_a_new_vehicle_all_the_time() {
        let mut cars = Cars::default();
        assert!(cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_000));
        let heard = (1..100).filter(|i| cars.hears(A, ext(40 + i, 1, AT_THE_WHEEL, 5.0), 1_000 + i * 20)).count();
        assert_eq!(heard, 3, "in two seconds");
        assert!(cars.hears(A, ext(500, 1, AT_THE_WHEEL, 5.0), 3_500), "and is heard again");
        assert!(cars.hears(A, ext(500, 1, OUTSIDE, 5.0), 3_510) && cars.hears(B, ext(501, 1, AT_THE_WHEEL, 5.0), 3_510));
        // The one that was not heard of is not the server's either.
        assert!(cars.known.len() <= 6);
    }

    #[test]
    fn a_player_without_numbers_takes_the_one_they_get_into() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        leave(&mut cars, A, 41, 9.0, 2_000);
        let old = |seat, x| PeerExtState { veh_id: 0, veh_claim: 0, ..ext(1, 1, seat, x) };
        // Driving by in one like it.
        assert!(cars.hears(B, old(AT_THE_WHEEL, 80.0), 3_000) && cars.hears(B, old(AT_THE_WHEEL, 8.0), 3_100));
        assert!(cars.tick(&[at(0.0)], 3_100).is_empty());
        cars.hears(B, old(OUTSIDE, 8.0), 3_200);
        cars.hears(B, PeerExtState { veh_model: 9, ..old(AT_THE_WHEEL, 8.0) }, 3_300);
        assert!(cars.tick(&[at(0.0)], 3_300).is_empty(), "another model");
        cars.hears(B, PeerExtState::default(), 3_400);
        cars.hears(B, old(AT_THE_WHEEL, 8.0), 3_500);
        assert_eq!(cars.tick(&[at(0.0)], 3_500).forget, [41]);
        assert_eq!(cars.left(), [stands(40, 1, 5.0)]);
        // Also one whose owner stands beside it, or has not heard of it.
        cars.hears(A, ext(42, 1, OUTSIDE, 50.0), 4_000);
        cars.hears(B, PeerExtState::default(), 4_010);
        assert!(cars.hears(B, old(AT_THE_WHEEL, 51.0), 4_020));
        assert!(!cars.hears(A, ext(42, 1, OUTSIDE, 50.0), 4_030), "two of it");
        assert_eq!(cars.tick(&[at(0.0)], 4_040).forget, [42]);
        assert!(cars.tick(&[at(0.0)], 4_040 + QUIET_MS).left.is_empty() && cars.left().len() == 1, "for whoever joins");
        // Not the one somebody drives past: that is another one like it.
        cars.hears(A, ext(43, 1, AT_THE_WHEEL, 90.0), 9_000);
        cars.hears(B, PeerExtState::default(), 9_010);
        assert!(cars.hears(B, old(AT_THE_WHEEL, 91.0), 9_020));
        assert!(cars.hears(A, ext(43, 1, AT_THE_WHEEL, 92.0), 9_030), "its driver goes on in it");
        assert!(cars.tick(&[at(90.0)], 9_040).forget.is_empty());
    }

    #[test]
    fn a_player_without_numbers_gets_back_into_their_own() {
        let mut cars = Cars::default();
        let old = |seat, x| PeerExtState { veh_id: 0, veh_claim: 0, ..ext(1, 1, seat, x) };
        cars.hears(A, ext(40, 1, OUTSIDE, 5.0), 1_000);
        cars.hears(B, old(OUTSIDE, 8.0), 1_000);
        cars.hears(B, old(AT_THE_WHEEL, 8.1), 1_100);
        assert!(cars.tick(&[at(0.0)], 1_110).is_empty() && cars.known[&40].gone.is_none());
        // Not when that is the other one's.
        cars.hears(B, old(OUTSIDE, 8.0), 1_200);
        cars.hears(B, old(AT_THE_WHEEL, 5.5), 1_300);
        assert_eq!(cars.tick(&[at(0.0)], 1_310).forget, [40]);
    }

    #[test]
    fn a_vehicle_somebody_takes_back_is_known_at_once() {
        let mut cars = Cars::default();
        let old = |seat, x| PeerExtState { veh_id: 0, veh_claim: 0, ..ext(1, 1, seat, x) };
        // Out of the hands of one without numbers, who is on foot again.
        cars.hears(A, ext(40, 1, OUTSIDE, 5.0), 1_000);
        cars.hears(B, old(AT_THE_WHEEL, 5.0), 1_010);
        assert_eq!(cars.tick(&[at(0.0)], 1_020).forget, [40]);
        cars.hears(A, ext(40, 3, AT_THE_WHEEL, 9.0), 1_500);
        assert_eq!(cars.tick(&[at(0.0)], 1_500 + QUIET_MS).left, [stands(40, 3, 9.0)]);
        // Its owner got in before they heard of the other one.
        cars.hears(A, ext(41, 1, OUTSIDE, 50.0), 4_000);
        cars.hears(B, PeerExtState::default(), 4_000);
        cars.hears(B, old(AT_THE_WHEEL, 50.0), 4_010);
        cars.hears(A, ext(41, 1, AT_THE_WHEEL, 50.0), 4_020);
        assert!(cars.hears(A, ext(41, 1, OUTSIDE, 52.0), 4_030));
        assert_eq!(cars.tick(&[at(0.0)], 4_030 + QUIET_MS).left, [stands(41, 1, 52.0)]);
        // What the owner's game lost only comes back when somebody took it. Not by a late word.
        cars.hears(A, ext(42, 1, AT_THE_WHEEL, 90.0), 6_000);
        assert!(cars.gone(A, 42, 6_010));
        cars.hears(A, ext(42, 1, AT_THE_WHEEL, 90.0), 6_020);
        assert!(cars.tick(&[at(0.0)], 6_020 + QUIET_MS).left.is_empty());
        cars.hears(B, ext(42, 2, AT_THE_WHEEL, 91.0), 6_600);
        assert_eq!(cars.tick(&[at(0.0)], 6_600 + QUIET_MS).left, [stands(42, 2, 91.0)]);
        // A wreck never does.
        assert!(cars.wreck(B, at(90.0), 42, 7_200));
        cars.hears(A, ext(42, 3, AT_THE_WHEEL, 91.0), 7_210);
        assert!(cars.tick(&[at(0.0)], 7_210 + QUIET_MS).left.is_empty());
    }

    #[test]
    fn whoever_only_rides_along_says_nothing_about_it() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 0, 0, 5.0), 1_000);
        cars.hears(A, ext(0, 1, AT_THE_WHEEL, 5.0), 1_000);
        assert!(cars.tick(&[at(0.0)], 9_000).is_empty());
        // Nobody at the wheel but the game: it drives on without them.
        cars.hears(A, ext(41, 1, 0, 5.0), 10_000);
        assert!(cars.tick(&[at(0.0)], 20_000).is_empty());
        assert_eq!(cars.left(), []);
    }

    #[test]
    fn a_vehicle_goes_with_a_driver_who_is_gone_in_the_middle_of_a_ride() {
        let mut cars = Cars::default();
        let flying = PeerExtState { vel: Vec3 { x: 0.0, y: 40.0, z: 0.0 }, ..ext(40, 1, AT_THE_WHEEL, 5.0) };
        cars.hears(A, flying, 1_000);
        cars.hears(B, ext(41, 1, AT_THE_WHEEL, 5.0), 1_000);
        let left: Vec<u64> = cars.tick(&[at(0.0)], 2_000).left.iter().map(|l| l.id).collect();
        assert_eq!(left, [41], "one that stood still stays");
        assert!(cars.tick(&[at(0.0)], 3_000).is_empty());
    }

    #[test]
    fn a_vehicle_nobody_is_near_is_forgotten() {
        let mut cars = Cars::default();
        leave(&mut cars, A, 40, 5.0, 1_000);
        let (near, far) = (at(5.0 + NEAR_M - 1.0), at(5.0 + NEAR_M + 1.0));
        assert!(cars.tick(&[far, near], 100_000).is_empty());
        assert!(cars.tick(&[far], 100_000 + ALONE_MS - 1).is_empty());
        assert_eq!(cars.tick(&[far], 100_000 + ALONE_MS).forget, [40]);
        assert_eq!(cars.left(), []);
        // Nobody left at all.
        leave(&mut cars, A, 41, 5.0, 200_000);
        assert_eq!(cars.tick(&[], 200_000 + QUIET_MS + ALONE_MS).forget, [41]);
    }

    #[test]
    fn the_one_left_longest_makes_room() {
        let mut cars = Cars::default();
        for i in 0..MAX_LEFT as u64 {
            assert!(leave(&mut cars, A, 100 + i, 5.0, 1_000 + i * 1_000).forget.is_empty());
        }
        let news = leave(&mut cars, A, 500, 5.0, 900_000);
        assert_eq!((news.left[0].id, news.forget), (500, vec![100]));
        assert_eq!(cars.left().len(), MAX_LEFT);
    }

    #[test]
    fn only_its_owner_can_say_that_a_vehicle_is_gone() {
        let mut cars = Cars::default();
        cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_000);
        assert!(!cars.gone(B, 40, 1_100));
        assert!(cars.gone(A, 40, 1_100));
        assert!(!cars.gone(A, 40, 1_100));
        cars.hears(A, ext(40, 1, AT_THE_WHEEL, 5.0), 1_110);
        assert!(cars.tick(&[at(0.0)], 1_120).is_empty(), "sent before, and slower on its way");
        assert!(cars.tick(&[at(0.0)], 9_000).is_empty());
        assert!(cars.known.is_empty());
        // Also when they had stopped speaking for it, but not when somebody else had it since.
        leave(&mut cars, A, 41, 5.0, 10_000);
        assert!(!cars.gone(B, 41, 11_000));
        assert!(cars.gone(A, 41, 11_000));
        assert_eq!(cars.left(), []);
        leave(&mut cars, A, 42, 5.0, 20_000);
        cars.hears(B, ext(42, 2, OUTSIDE, 5.0), 21_000);
        assert!(!cars.gone(A, 42, 21_000));
    }

    #[test]
    fn news_is_short_when_there_is_little() {
        let news = News { forget: vec![u64::MAX], ..News::default() };
        let text = serde_json::to_string(&news).unwrap();
        assert_eq!(text, r#"{"forget":[18446744073709551615]}"#);
        assert_eq!(serde_json::from_str::<News>(&text).unwrap(), news);
    }
}
