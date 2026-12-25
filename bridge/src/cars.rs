//! One vehicle for everybody: each has a number that all players know it by, and it belongs to whoever drove it last.
//!
//! No game calls here, see `sync_cars` in lib.rs.

use rfo_shared::cars::{owner, rank, Left, News, Report, AT_THE_WHEEL, OUTSIDE};
use rfo_shared::{PeerExtState, Vec3};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use uuid::Uuid;

pub type Car = [u64; 2];

/// A vehicle nobody speaks for any more stays this long, for the next one who does.
const UNCLAIMED_MS: u64 = 3_000;
/// Shorter than that, but long enough for the word of whoever just took it: a rider speaks for a vehicle nobody drives.
const DRIVERLESS_MS: u64 = 1_500;
/// Whoever lost the wheel gets this long to be out of the seat before it counts as taking it again.
const MAKE_ROOM_MS: u64 = 2_000;
/// This far from where its new owner left it, a vehicle was driven away while the old driver's game stood still.
const DRIVEN_AWAY_M: f32 = 30.0;
/// Players up to 0.2.9 do not number their vehicles. This near, one of the same model is the same one.
const SAME_CAR_M: f32 = 6.0;
const SAME_RIDE_M: f32 = 12.0;
/// Both places are a little old, and not equally so.
const STILL_SAME_RIDE_M: f32 = 30.0;
const SEEN_M: f32 = 360.0;
const STANDING_SEEN_M: f32 = 200.0;
const STANDING_KEPT_M: f32 = 260.0;
const STREET_SEEN_M: f32 = 110.0;
const STREET_KEPT_M: f32 = 150.0;
/// The game clears its streets behind the player's back. What it took away comes back when they are this near.
const TIDIED_SEEN_M: f32 = 40.0;
/// Pushed less than this, a vehicle has not moved for the others.
const PUSHED_M: f32 = 0.7;
/// Further than this they hear of it before it stands still.
const FAR_PUSHED_M: f32 = 4.0;
/// This far from where it should be, a vehicle is put back.
const OFF_M: f32 = 2.0;
/// How long after a push a vehicle may still roll.
const ROLLS_MS: u64 = 15_000;
/// How long the server takes to answer, at most.
const ANSWER_MS: u64 = 3_000;
/// What another player's vehicle has pushed is left alone until their word on it is here.
const THEIR_PUSH_MS: u64 = 4_000;
/// One that does not stay where it is put has something in its place there. It is left alone for a while.
const PUT_BACK: u8 = 3;
const PUT_BACK_MS: u64 = 60_000;
/// What was on its way when a vehicle blew up is here by then. Whoever still tells of it had it in one piece.
const WRECKED_MS: u64 = 5_000;

/// As many vehicles of the scripts may stand around. ViceHook spawns no more once there are 98, the other players' ones
/// included. [ViceHook.dll 0x18008d96a]
const KEPT_FOR_SCRIPTS: usize = 20;

/// Which of the vehicles the scripts have spawned go back to the game, which clears them away behind the player's back.
/// `living` has the oldest first. A script may still want one that is not further away than a vehicle of the other
/// players stays.
pub fn to_hand_back(
    living: &[Car],
    me: Vec3,
    at: impl Fn(Car) -> Option<Vec3>,
    needed: impl Fn(Car) -> bool,
) -> Vec<Car> {
    let far = |c: Car| at(c).is_some_and(|p| p.dist2(me) > STANDING_KEPT_M * STANDING_KEPT_M);
    let too_many = living.len().saturating_sub(KEPT_FOR_SCRIPTS);
    living.iter().copied().filter(|c| far(*c) && !needed(*c)).take(too_many).collect()
}

/// The vehicle this player tells the others about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Own {
    pub id: u64,
    pub claim: u32,
    pub car: Car,
    pub model: u64,
    made: bool,
    /// False while the player only rides along with somebody the game put at the wheel.
    driven: bool,
    seat: i8,
    /// Where it was last.
    pub pos: Vec3,
}

/// Another player's vehicle in this game.
#[derive(Debug, Clone, Default)]
pub struct Body {
    pub car: Car,
    pub model: u64,
    /// The bridge made it and has to take it away again. One of the game's own is only let go.
    pub made: bool,
    /// It was a script's already when it came: this one's, which could not hand it to the game.
    pub held: bool,
    pub tried_ms: u64,
    pub engine_on: bool,
    claim: u32,
    claimed_ms: u64,
    /// Nobody tells of it any more. Whoever takes it goes on with the next claim, or it would look like an old word.
    unclaimed: bool,
    /// Where it was by the last word on it.
    pos: Vec3,
    /// When a standing one is looked at again.
    pub check_ms: u64,
    /// The game took it away while the player was somewhere else.
    pub tidied: bool,
    /// The first time it was looked for in vain.
    pub missing_ms: u64,
    /// Some player was at the wheel, or left it here.
    driven: bool,
    /// A game has put it there, and no player has driven it yet.
    street: bool,
    /// Nobody sat in it by the last word on it.
    empty: bool,
    /// Where it stands by the last word on it, and with which claim.
    stands: Option<(u32, Vec3)>,
    pushed_ms: Option<u64>,
    /// The others were told where it was pushed to, this many times and last at this time.
    told: (u8, u64),
    /// And this was told.
    said: Option<(u32, Vec3)>,
    left_alone_until: u64,
    /// This many times since then.
    put_back: (u8, u64),
}

/// What to do about a vehicle nobody sits in.
#[derive(Debug, PartialEq)]
pub enum Standing {
    Fine,
    Place,
    /// This player pushed it: for the server.
    Tell(Left),
}

/// How a standing vehicle is in this game.
#[derive(Debug, Clone, Copy, Default)]
pub struct Here {
    pub pos: Vec3,
    pub rot: Vec3,
    /// By this player or the vehicle they drive.
    pub touched: bool,
    pub still: bool,
    /// Another player drives by.
    pub others_near: bool,
    /// This player stands where it goes.
    pub blocked: bool,
}

impl Body {
    /// The others know it too.
    fn is_shared(&self) -> bool {
        self.claim > 0 && !self.unclaimed
    }

    pub fn standing(&mut self, r: &Report, here: Here, now: u64) -> Standing {
        let off = here.pos.dist2(r.pos).sqrt();
        let is_it = |word: Option<(u32, Vec3)>| {
            word.is_some_and(|(claim, pos)| claim == r.claim && r.is_near(pos, PUSHED_M / 2.0))
        };
        if !is_it(self.stands) {
            (self.stands, self.told) = (Some((r.claim, r.pos)), (0, 0));
            // This player's own word on it comes back while they may still push it.
            if !is_it(self.said.take()) {
                (self.pushed_ms, self.left_alone_until, self.put_back) = (None, 0, (0, now));
                return if off > PUSHED_M { self.place(here, now) } else { Standing::Fine };
            }
        }
        if here.touched {
            self.pushed_ms = Some(now);
        }
        let Some(pushed_ms) = self.pushed_ms else {
            if off <= OFF_M {
                self.left_alone_until = 0;
                return Standing::Fine;
            }
            if here.others_near && self.left_alone_until == 0 {
                self.left_alone_until = now + THEIR_PUSH_MS;
            }
            return if now < self.left_alone_until { Standing::Fine } else { self.place(here, now) };
        };
        let ago = now.saturating_sub(pushed_ms);
        if off <= PUSHED_M {
            if ago > ANSWER_MS {
                self.pushed_ms = None;
            }
            return Standing::Fine;
        }
        let (times, told_ms) = self.told;
        let rolls = !here.still && ago < ROLLS_MS && off < FAR_PUSHED_M;
        if rolls || times > 0 && now.saturating_sub(told_ms) < ANSWER_MS {
            return Standing::Fine;
        }
        if times == 2 {
            // The server knows better.
            (self.pushed_ms, self.told, self.said) = (None, (0, 0), None);
            return self.place(here, now);
        }
        let claim = r.claim.saturating_add(1);
        (self.told, self.said) = ((times + 1, now), Some((claim, here.pos)));
        Standing::Tell(Left { id: r.id, claim, model: r.model, pos: here.pos, rot: here.rot, street: r.street })
    }

    fn place(&mut self, here: Here, now: u64) -> Standing {
        self.left_alone_until = 0;
        if here.blocked {
            self.wait(now);
            return Standing::Fine;
        }
        let (times, since) = self.put_back;
        if now.saturating_sub(since) >= PUT_BACK_MS {
            self.put_back = (1, now);
        } else if times < PUT_BACK {
            self.put_back.0 += 1;
        } else {
            return Standing::Fine;
        }
        Standing::Place
    }

    /// Something has to stay where it goes. Then this is tried again, as if the word on it had only just come.
    pub fn wait(&mut self, until: u64) {
        (self.stands, self.check_ms) = (None, self.check_ms.max(until));
    }

    /// What is left of it once nobody tells of it.
    fn last_word(&self, id: u64) -> Report {
        let Body { claim, model, pos, street, .. } = *self;
        Left { id, claim, model, pos, rot: Vec3::default(), street }.into()
    }
}

/// The vehicle of a player who does not number theirs.
struct Unnumbered {
    model: u64,
    id: u64,
    claim: u32,
    at_wheel: bool,
    pos: Vec3,
}

#[derive(Default)]
pub struct Fleet {
    me: Uuid,
    own: Option<Own>,
    others: HashMap<u64, Body>,
    /// Out of sight for as long as there are no vehicles for this player.
    hidden: HashMap<u64, Body>,
    /// What the server remembers of vehicles nobody speaks for.
    left: HashMap<u64, Left>,
    unnumbered: HashMap<Uuid, Unnumbered>,
    /// Blown up, and until when no word on them counts.
    wrecks: HashMap<u64, u64>,
    /// Somebody else was at the wheel of it first, and until when this player may still be in their way.
    lost: Option<(Car, u64)>,
}

impl Fleet {
    pub fn news(&mut self, news: News) {
        if news.whole {
            self.left.clear();
        }
        for id in news.forget.iter().chain(&news.wrecks) {
            self.left.remove(id);
        }
        self.left.extend(news.left.into_iter().map(|l| (l.id, l)));
    }

    /// What the other players tell about vehicles, and the server about those left behind.
    pub fn hear<'a>(&mut self, me: Uuid, peers: impl Iterator<Item = (Uuid, &'a PeerExtState)> + Clone) -> Vec<Report> {
        self.me = me;
        let told = peers.filter(|(_, e)| e.veh_model != 0);
        self.unnumbered.retain(|who, _| told.clone().any(|(w, e)| w == *who && e.veh_id == 0));
        let mut reports: Vec<Report> = told
            .clone()
            .filter(|(_, e)| e.veh_id != 0)
            .map(|(who, e)| Report::new(who, e, e.veh_id, e.veh_claim))
            .collect();
        // Not where somebody took it since. That can also have been this player, with nobody hearing of it: once it is
        // let go of here, it stands where the others see it.
        let stands = |l: &&Left| self.newest(l.id) <= l.claim && !reports.iter().any(|r| r.id == l.id && r.claim > l.claim);
        let left: Vec<Report> = self.left.values().filter(stands).map(|l| Report::from(*l)).collect();
        reports.extend(left);
        // Riders last: they sit in what the others tell of.
        for riders in [false, true] {
            for (who, e) in told.clone().filter(|(_, e)| e.veh_id == 0 && (e.veh_seat >= 0) == riders) {
                let (id, claim) = self.number_for(who, e, &reports);
                let at_wheel = e.veh_seat == AT_THE_WHEEL;
                let theirs = Unnumbered { model: e.veh_model, id, claim, at_wheel, pos: e.veh_pos };
                self.unnumbered.insert(who, theirs);
                reports.push(Report::new(who, e, id, claim));
            }
        }
        reports
    }

    /// Number and claim for a player who sends none. Every game has to come to the same answer.
    fn number_for(&self, who: Uuid, e: &PeerExtState, reports: &[Report]) -> (u64, u32) {
        let at_wheel = e.veh_seat == AT_THE_WHEEL;
        let before = self.unnumbered.get(&who).filter(|u| u.model == e.veh_model);
        // On foot they go on telling of the one they brought themselves, however far away it stands.
        let before = before.filter(|u| at_wheel || !u.at_wheel || u.pos.dist2(e.veh_pos) <= STILL_SAME_RIDE_M.powi(2));
        let cars: Vec<Report> = reports
            .iter()
            .copied()
            .chain(self.own_report())
            .filter(|r| r.claim > 0 && r.model as u32 == e.veh_model as u32)
            .collect();
        let far = |pos: Vec3| pos.dist2(e.veh_pos);
        let nearest = |a: &&Report, b: &&Report| far(a.pos).total_cmp(&far(b.pos)).then(a.id.cmp(&b.id));

        if e.veh_seat >= 0 {
            let still = before.and_then(|u| cars.iter().find(|r| r.id == u.id && r.is_near(e.veh_pos, STILL_SAME_RIDE_M)));
            let host = still.or_else(|| {
                let near = cars.iter().filter(|r| r.is_near(e.veh_pos, SAME_RIDE_M));
                near.min_by(|a, b| {
                    (a.seat != AT_THE_WHEEL).cmp(&(b.seat != AT_THE_WHEEL)).then_with(|| nearest(a, b))
                })
            });
            if let Some(host) = host {
                return (host.id, 0);
            }
        }
        if at_wheel && !before.is_some_and(|u| u.at_wheel) {
            // The server may have let go of it already, and for this player's sake. Or they had just got out of it.
            let untold = self.others.iter().filter(|(id, b)| b.is_shared() && cars.iter().all(|r| r.id != **id));
            let stood: Vec<Report> = untold.map(|(id, b)| b.last_word(*id)).collect();
            let own = before.filter(|u| u.claim > 0).map_or(f32::INFINITY, |u| far(u.pos));
            let free = cars.iter().chain(stood.iter().filter(|r| r.model as u32 == e.veh_model as u32));
            let free = free.filter(|r| r.seat != AT_THE_WHEEL && r.is_near(e.veh_pos, SAME_CAR_M) && far(r.pos) < own);
            if let Some(r) = free.min_by(nearest) {
                return (r.id, r.claim.saturating_add(1));
            }
        }
        // Somebody took it since, or got in at the same time as they did. Their game cannot know: what they go on
        // driving is another one.
        let has_it = |r: &Report, claim| r.claim > claim || r.seat == AT_THE_WHEEL && r.claim.saturating_add(1) >= claim;
        let taken = |id: u64, claim: u32| at_wheel && cars.iter().any(|r| r.id == id && has_it(r, claim));
        before
            .filter(|u| u.claim > 0 && !taken(u.id, u.claim))
            .map(|u| (u.id, u.claim))
            .or_else(|| (0..=u32::MAX).map(|n| made_up_id(who, e.veh_model, n)).find(|&id| !taken(id, 1)).map(|id| (id, 1)))
            .unwrap_or_default()
    }

    /// This player sits in `car`. True when somebody else was at the wheel first and has to get it back.
    pub fn sit(&mut self, car: Car, model: u64, seat: i8, pos: Vec3, reports: &[Report], now: u64) -> bool {
        let at_wheel = seat == AT_THE_WHEEL;
        if !at_wheel || self.lost.is_some_and(|(c, _)| c != car) {
            self.lost = None;
        }
        if self.own.is_none_or(|o| o.car != car) {
            // From here on the player speaks for the vehicle they sit in, and somebody else may for this one.
            self.parked(reports, now, false);
            let known = self.others.iter().find(|(_, b)| b.car == car).map(|(id, b)| (*id, b.claimed_ms));
            let theirs = known.and_then(|(id, _)| owner(reports, id).filter(|r| r.claim >= self.newest(id)));
            let lately = known.is_some_and(|(_, at)| now.saturating_sub(at) < DRIVERLESS_MS);
            if !at_wheel && (theirs.is_some() || lately) {
                return false;
            }
            if let (Some(r), Some((_, until))) = (theirs, self.lost) {
                if r.seat == AT_THE_WHEEL || now < until {
                    return true;
                }
            }
            self.give_up(now);
            let body = known.and_then(|(id, _)| self.others.remove(&id));
            self.own = Some(Own {
                id: known.map_or_else(new_id, |(id, _)| id),
                claim: body.as_ref().map_or(0, |b| b.claim).max(theirs.map_or(0, |r| r.claim)).saturating_add(1),
                car,
                model,
                made: body.as_ref().is_some_and(|b| b.made),
                driven: at_wheel || body.is_some_and(|b| b.driven),
                seat,
                pos,
            });
        }
        self.lost = None;
        let Some(own) = &mut self.own else { return false };
        (own.seat, own.pos) = (seat, pos);
        own.driven |= at_wheel;
        let Some(r) = owner(reports, own.id).filter(|r| r.rank() > rank(self.me, own.claim, seat)) else {
            return false;
        };
        // A rider only speaks for it when their game has not heard of a driver.
        if at_wheel && r.seat != AT_THE_WHEEL && (r.seat != OUTSIDE || r.is_near(pos, DRIVEN_AWAY_M)) {
            own.claim = r.claim.saturating_add(1);
            return false;
        }
        self.give_up(now);
        if at_wheel {
            self.lost = Some((car, now + MAKE_ROOM_MS));
        }
        at_wheel
    }

    /// This player sits in nothing; `pos` is where their vehicle stands. Without one this game has lost it, and its
    /// number is returned.
    pub fn on_foot(&mut self, pos: Option<Vec3>, reports: &[Report], now: u64) -> Option<u64> {
        self.lost = None;
        let Some(pos) = pos else { return self.own.take().map(|o| o.id) };
        if let Some(own) = &mut self.own {
            own.pos = pos;
        }
        self.parked(reports, now, true);
        None
    }

    /// Nobody sits in this player's vehicle here. Somebody else may have it by now, or the server when the player does
    /// not `speak` for it any more.
    fn parked(&mut self, reports: &[Report], now: u64, speak: bool) {
        let Some(own) = &mut self.own else { return };
        own.seat = OUTSIDE;
        let mine = rank(self.me, own.claim, OUTSIDE);
        let theirs = owner(reports, own.id).is_some_and(|r| !speak || r.rank() > mine);
        let nobody_heard = !speak && self.left.contains_key(&own.id);
        if theirs || nobody_heard || !own.driven {
            self.give_up(now);
        }
    }

    /// It stays where it is, as anybody's.
    fn give_up(&mut self, now: u64) {
        if let Some(o) = self.own.take() {
            let Own { car, model, made, claim, driven, pos, .. } = o;
            let body = Body { car, model, made, claim, driven, pos, claimed_ms: now, ..Body::default() };
            self.others.insert(o.id, body);
        }
    }

    /// The connection is over. Returns the replicas, without the one this player sits in: with the next connection it
    /// goes on being that vehicle, like the game's own ones.
    pub fn end_session(&mut self, inside: Option<Car>) -> Vec<Body> {
        self.left.clear();
        self.unnumbered.clear();
        let (gone, keep): (HashMap<_, _>, _) = self.others.drain().partition(|(_, b)| b.made && Some(b.car) != inside);
        self.others = keep;
        gone.into_values().collect()
    }

    /// There are no vehicles for this player for now. Returns the replicas, for the caller to take away. What is told
    /// about vehicles goes on being heard, and the server remembers this player's own. One that `stays` keeps its number
    /// out of sight: somebody else may drive it away meanwhile, and then it is not to stand in its old place as well.
    pub fn leave_all(&mut self, stays: impl Fn(Car) -> bool) -> Vec<Body> {
        self.lost = None;
        self.give_up(0);
        let (made, others): (Vec<_>, Vec<_>) = self.others.drain().partition(|(_, b)| b.made);
        self.hidden.extend(others.into_iter().filter(|(_, b)| stays(b.car)));
        made.into_iter().map(|(_, b)| b).collect()
    }

    /// There are vehicles again, and those are `here` still.
    pub fn back_again(&mut self, here: impl Fn(Car) -> bool) {
        for (id, b) in std::mem::take(&mut self.hidden) {
            if here(b.car) && self.car(id).is_none() && self.number_of(b.car).0 == 0 {
                self.others.insert(id, Body { unclaimed: true, ..b });
            }
        }
    }

    /// Whether `who` gets the seat at the wheel. Of two who took it, only one does.
    pub fn drives(&self, who: Uuid, id: u64, reports: &[Report]) -> bool {
        self.own.is_none_or(|o| o.id != id) && owner(reports, id).is_some_and(|r| r.who == who)
    }

    pub fn own(&self) -> Option<&Own> {
        self.own.as_ref()
    }

    /// This player's vehicle, like the others tell of theirs.
    pub fn own_report(&self) -> Option<Report> {
        self.own.map(|o| Report {
            who: self.me,
            id: o.id,
            claim: o.claim,
            seat: o.seat,
            model: o.model,
            pos: o.pos,
            rot: Vec3::default(),
            vel: Vec3::default(),
            street: false,
        })
    }

    /// The vehicle everybody knows as `id`, if this game has it.
    pub fn car(&self, id: u64) -> Option<Car> {
        let mine = self.own.filter(|o| o.id == id).map(|o| o.car);
        mine.or_else(|| self.others.get(&id).map(|b| b.car)).filter(|c| *c != [0, 0])
    }

    /// Every numbered vehicle this game has.
    pub fn all(&self) -> impl Iterator<Item = (u64, Car)> + '_ {
        let others = self.others.iter().map(|(id, b)| (*id, b.car)).filter(|(_, c)| *c != [0, 0]);
        self.own.map(|o| (o.id, o.car)).into_iter().chain(others)
    }

    /// Whether the others know this vehicle too. One they stopped telling of is just one of the game's again.
    pub fn has(&self, car: Car) -> bool {
        self.own.is_some_and(|o| o.car == car) || self.others.values().any(|b| b.car == car && b.is_shared())
    }

    /// Number and claim to tell the others while the player is in `car`, or has it parked.
    pub fn number_of(&self, car: Car) -> (u64, u32) {
        if let Some(o) = self.own.filter(|o| o.car == car) {
            return (o.id, o.claim);
        }
        self.others.iter().find(|(_, b)| b.car == car).map_or((0, 0), |(id, _)| (*id, 0))
    }

    /// The newest claim this game knows of. Claims only grow, so an older one is from somebody who has not heard yet.
    fn newest(&self, id: u64) -> u32 {
        let mine = self.own.filter(|o| o.id == id).map_or(0, |o| o.claim);
        mine.max(self.others.get(&id).filter(|b| b.is_shared()).map_or(0, |b| b.claim))
    }

    /// The other players' vehicles, each once and as its owner tells it.
    pub fn wanted(&self, reports: &[Report]) -> Vec<Report> {
        let mut out: Vec<Report> = Vec::new();
        let theirs = |r: &&Report| {
            r.claim > 0
                && r.claim >= self.newest(r.id)
                && self.own.is_none_or(|o| o.id != r.id)
                && !self.wrecks.contains_key(&r.id)
        };
        for r in reports.iter().filter(theirs) {
            match out.iter_mut().find(|o| o.id == r.id) {
                Some(best) if r.rank() > best.rank() => *best = *r,
                Some(_) => {}
                None => out.push(*r),
            }
        }
        out
    }

    /// For one of the `wanted` ones: what stands for it in this game, or an empty body to fill.
    pub fn body(&mut self, report: &Report, now: u64) -> &mut Body {
        let body = self.others.entry(report.id).or_default();
        (body.claim, body.unclaimed, body.pos) = (report.claim, false, report.pos);
        body.claimed_ms = now;
        body.driven |= report.seat < 0;
        body.street = report.street;
        let was_empty = std::mem::replace(&mut body.empty, report.seat == OUTSIDE);
        if !body.empty {
            body.stands = None;
            if was_empty {
                // Whatever kept it from standing here, its driver is not to be seen without it.
                body.tried_ms = 0;
            }
        }
        body
    }

    /// One that a game has put on the street, for everybody.
    pub fn is_street(&self, car: Car) -> bool {
        self.others.values().any(|b| b.car == car && b.is_shared() && b.street)
    }

    pub fn let_go(&mut self, id: u64) -> Option<Body> {
        self.others.remove(&id)
    }

    /// Vehicle `id` blew up. What is left of it here is nobody's.
    /// Returns whether the bridge had made it.
    pub fn wreck(&mut self, id: u64, now: u64) -> Option<(Car, bool)> {
        self.wrecks.insert(id, now + WRECKED_MS);
        // One that is out of sight is not blown up in there; it is one of the game's own again when it comes back.
        self.hidden.remove(&id);
        let car = self.car(id)?;
        let mine = self.own.take_if(|o| o.id == id).map(|o| o.made);
        let theirs = self.others.remove(&id).map(|b| b.made);
        Some((car, mine.or(theirs).unwrap_or_default()))
    }

    /// One of the game's own vehicles is the one everybody knows as `id`. Not when it has another number already.
    pub fn adopt(&mut self, id: u64, car: Car, model: u64, now: u64) -> bool {
        if self.has(car) || self.car(id).is_some() {
            return false;
        }
        self.others.retain(|_, b| b.car != car);
        self.others.insert(id, Body { car, model, claimed_ms: now, ..Body::default() });
        true
    }

    pub fn shows(&mut self, r: &Report, me: Vec3, here_already: bool, now: u64) -> bool {
        let near = shown(r, me, here_already);
        let tidied = self.others.get_mut(&r.id).filter(|b| b.tidied && r.seat == OUTSIDE);
        match tidied.filter(|_| near && !here_already && !r.is_near(me, TIDIED_SEEN_M)) {
            Some(body) => {
                // For as long as the player is around: the game would take it away again.
                body.claimed_ms = now;
                false
            }
            None => near,
        }
    }

    /// The replicas nobody spoke for lately, for the caller to take away. One of the game's own stays the same vehicle
    /// for as long as the game has it: the others may tell of it again.
    pub fn unclaimed(&mut self, now: u64, gone: impl Fn(Car) -> bool) -> Vec<Body> {
        let mut out = Vec::new();
        self.wrecks.retain(|_, until| now < *until);
        self.others.retain(|_, b| {
            if now.saturating_sub(b.claimed_ms) < UNCLAIMED_MS {
                return true;
            }
            b.unclaimed = true;
            if b.made {
                out.push(b.clone());
            }
            !b.made && b.car != [0, 0] && !gone(b.car)
        });
        out
    }
}

/// Whether a vehicle is near enough to be here as well.
fn shown(r: &Report, from: Vec3, here_already: bool) -> bool {
    let far = match (r.seat, r.street, here_already) {
        (OUTSIDE, true, false) => STREET_SEEN_M,
        (OUTSIDE, true, true) => STREET_KEPT_M,
        (OUTSIDE, false, false) => STANDING_SEEN_M,
        (OUTSIDE, false, true) => STANDING_KEPT_M,
        _ => SEEN_M,
    };
    r.is_near(from, far)
}

/// 0 means that a vehicle has no number.
pub fn new_id() -> u64 {
    (Uuid::new_v4().as_u128() as u64).max(1)
}

fn made_up_id(who: Uuid, model: u64, n: u32) -> u64 {
    let mut h = DefaultHasher::new();
    (who.as_u128(), model, n).hash(&mut h);
    h.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::cars::Cars;
    use std::collections::{HashSet, VecDeque};

    const FRIEND: Uuid = Uuid::from_u128(3);
    const ME: Uuid = Uuid::from_u128(5);
    const OTHER: Uuid = Uuid::from_u128(7);
    const BOGAN: u64 = 0xFF88_4488;
    const MANCHEZ: u64 = 0xCEAD_EC47;
    const MY_CAR: Car = [100, 0];
    const REPLICA: Car = [200, 0];

    fn at(x: f32) -> Vec3 {
        Vec3 { x, y: 50.0, z: 5.0 }
    }

    fn report(who: Uuid, id: u64, claim: u32, seat: i8, x: f32) -> Report {
        let (rot, vel) = (Vec3::default(), Vec3::default());
        Report { who, id, claim, seat, model: BOGAN, pos: at(x), rot, vel, street: false }
    }

    fn fleet() -> Fleet {
        Fleet { me: ME, ..Fleet::default() }
    }

    /// A friend's vehicle stands in this game as `REPLICA`.
    fn with_replica(r: &Report) -> Fleet {
        let mut f = fleet();
        let body = f.body(r, 0);
        (body.car, body.model, body.made) = (REPLICA, BOGAN, true);
        f
    }

    fn drive(f: &mut Fleet, car: Car, x: f32, reports: &[Report]) -> bool {
        f.sit(car, BOGAN, AT_THE_WHEEL, at(x), reports, 1_000)
    }

    #[test]
    fn a_vehicle_gets_a_number_once_and_keeps_it() {
        let mut f = fleet();
        assert!(!drive(&mut f, MY_CAR, 0.0, &[]));
        let (id, claim) = f.number_of(MY_CAR);
        assert!(id != 0 && claim == 1);
        assert!(!drive(&mut f, MY_CAR, 9.0, &[]));
        f.on_foot(Some(at(9.0)), &[], 1_100);
        drive(&mut f, MY_CAR, 9.0, &[]);
        assert_eq!(f.number_of(MY_CAR), (id, 1), "getting out and in again changes no hands");
        assert_ne!(fleet_id_of_a_new_car(), id);
    }

    fn fleet_id_of_a_new_car() -> u64 {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        f.number_of(MY_CAR).0
    }

    #[test]
    fn a_friend_who_gets_into_my_vehicle_gets_mine_and_not_a_second_one() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let (id, _) = f.number_of(MY_CAR);
        f.on_foot(Some(at(0.0)), &[], 1_100);

        let his = report(FRIEND, id, 2, AT_THE_WHEEL, 1.0);
        f.on_foot(Some(at(0.0)), &[his], 1_200);
        assert!(f.own().is_none(), "it is his now");
        assert_eq!(f.wanted(&[his]), [his]);
        assert_eq!(f.body(&his, 1_200).car, MY_CAR, "the one that stands here already");
        assert_eq!(f.car(id), Some(MY_CAR));
    }

    #[test]
    fn one_that_could_not_stand_there_is_looked_for_at_once_when_a_friend_drives_it() {
        let (mut f, now) = (fleet(), 100_000);
        let stands = report(OTHER, 40, 4, OUTSIDE, 0.0);
        for pause_until in [now + 60_000, now] {
            f.body(&stands, now).tried_ms = pause_until;
            assert_eq!(f.body(&stands, now + 100).tried_ms, pause_until, "nobody misses it yet");
            let drives = report(FRIEND, 40, 5, AT_THE_WHEEL, 1.0);
            assert!(now + 200 - f.body(&drives, now + 200).tried_ms.min(now + 200) >= 2_200);
            f.body(&drives, now + 200).tried_ms = now + 200;
            assert_eq!(f.body(&drives, now + 300).tried_ms, now + 200, "after that there is a pause between tries");
        }
    }

    #[test]
    fn the_scripts_vehicles_go_back_to_the_game_when_they_get_too_many() {
        let cars: Vec<Car> = (1..=21).map(|n| [n, 0]).collect();
        let (far, near) = (Some(at(STANDING_KEPT_M + 1.0)), Some(at(STANDING_KEPT_M - 1.0)));
        let hand_back = |cars: &[Car], needed: u64, near_up_to: u64| {
            to_hand_back(cars, at(0.0), |c| if c[0] <= near_up_to { near } else { far }, |c| c[0] == needed)
        };
        assert_eq!(hand_back(&cars[..20], 0, 0), [] as [Car; 0]);
        assert_eq!(hand_back(&cars, 0, 0), [[1, 0]]);
        assert_eq!(hand_back(&cars, 1, 0), [[2, 0]], "somebody sits in the oldest one");
        assert_eq!(hand_back(&cars, 0, 4), [[5, 0]], "a script may still want what is around the player");
        assert_eq!(hand_back(&cars, 0, 21), [] as [Car; 0]);
        let many: Vec<Car> = (1..=24).map(|n| [n, 0]).collect();
        assert_eq!(hand_back(&many, 3, 0), [[1, 0], [2, 0], [4, 0], [5, 0]]);
        assert_eq!(to_hand_back(&cars, at(0.0), |_| None, |_| false), [] as [Car; 0], "nobody knows where they are");
    }

    #[test]
    fn a_replica_nobody_speaks_for_is_taken_away() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        f.body(&his, 5_000);
        assert!(f.unclaimed(5_000 + UNCLAIMED_MS - 1, |_| false).is_empty(), "the next one may be about to speak up");
        let gone: Vec<Car> = f.unclaimed(5_000 + UNCLAIMED_MS, |_| false).into_iter().map(|b| b.car).collect();
        assert_eq!(gone, [REPLICA]);
        assert!(f.unclaimed(99_000, |_| false).is_empty());
    }

    #[test]
    fn my_games_own_vehicle_stays_and_goes_on_being_the_same() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let id = f.number_of(MY_CAR).0;
        f.on_foot(Some(at(0.0)), &[report(FRIEND, id, 2, AT_THE_WHEEL, 1.0)], 1_200);
        assert!(f.unclaimed(9_000, |_| false).is_empty());
        // The others know it by an older claim than this game heard last.
        let stands = report(Uuid::nil(), id, 1, OUTSIDE, 40.0);
        assert_eq!(f.wanted(&[stands]), [stands]);
        assert_eq!(f.body(&stands, 9_100).car, MY_CAR);
        assert!(f.end_session(None).is_empty());
        assert_eq!(f.car(id), Some(MY_CAR));
        assert!(f.unclaimed(19_000, |car| car == MY_CAR).is_empty());
        assert_eq!(f.car(id), None, "the game took it away itself");
    }

    #[test]
    fn taking_a_friends_vehicle_keeps_its_number() {
        let parked = report(FRIEND, 40, 4, OUTSIDE, 0.0);
        let mut f = with_replica(&parked);
        assert!(!drive(&mut f, REPLICA, 0.0, &[parked]));
        assert_eq!(f.number_of(REPLICA), (40, 5));
        assert_eq!(f.wanted(&[parked]), [], "his late word brings no second one");
        assert!(f.unclaimed(99_000, |_| false).is_empty(), "and mine is not taken away");
        // Out again at once, while he still tells of it as his.
        f.on_foot(Some(at(3.0)), &[parked], 1_100);
        assert_eq!(f.number_of(REPLICA), (40, 5));
        assert_eq!(f.wanted(&[parked]), []);
    }

    #[test]
    fn others_see_one_vehicle_while_the_word_gets_around() {
        let f = fleet();
        let (old, new) = (report(FRIEND, 40, 4, OUTSIDE, 0.0), report(OTHER, 40, 5, AT_THE_WHEEL, 2.0));
        assert_eq!(f.wanted(&[old, new]), [new]);
        assert_eq!(f.wanted(&[new, old]), [new]);
        // He drove off and left it again: his newest word still counts more.
        let left = report(OTHER, 40, 5, OUTSIDE, 80.0);
        assert_eq!(f.wanted(&[old, left]), [left]);
        // Whoever only rides in it does not say where it is.
        let rider = Report { seat: 0, claim: 0, ..report(FRIEND, 40, 0, 0, 7.0) };
        assert_eq!(f.wanted(&[rider, new]), [new]);
        assert_eq!(f.wanted(&[rider]), []);
        // OTHER is on another one already, and the word of the one before still comes in.
        let mut f = f;
        f.body(&new, 0);
        assert_eq!(f.wanted(&[old]), []);
    }

    #[test]
    fn of_two_at_the_wheel_at_once_one_makes_room() {
        let (parked, his) = (report(OTHER, 40, 4, OUTSIDE, 0.0), report(FRIEND, 40, 5, AT_THE_WHEEL, 0.0));
        let mut f = with_replica(&parked);
        drive(&mut f, REPLICA, 0.0, &[parked]);
        assert_eq!(f.number_of(REPLICA), (40, 5));
        assert!(drive(&mut f, REPLICA, 0.0, &[parked, his]), "FRIEND comes first in every game");
        assert_eq!(f.number_of(REPLICA), (40, 0));
        assert!(drive(&mut f, REPLICA, 0.0, &[his]), "still in his seat: that takes nothing back");
        assert!(!f.sit(REPLICA, BOGAN, 0, at(0.0), &[his], 1_500), "beside him it is fine");
        assert_eq!(f.number_of(REPLICA), (40, 0));

        // The same in his game, where he is `ME` and the other one has the later id.
        let mut f = with_replica(&parked);
        drive(&mut f, REPLICA, 0.0, &[parked]);
        assert!(!drive(&mut f, REPLICA, 0.0, &[report(OTHER, 40, 5, AT_THE_WHEEL, 0.0)]));
        assert_eq!(f.number_of(REPLICA), (40, 5));
    }

    #[test]
    fn a_loser_who_cannot_leave_the_seat_gets_the_vehicle_when_it_is_free() {
        let (parked, his) = (report(OTHER, 40, 4, OUTSIDE, 0.0), report(FRIEND, 40, 5, AT_THE_WHEEL, 0.0));
        let mut f = with_replica(&parked);
        drive(&mut f, REPLICA, 0.0, &[parked]);
        assert!(drive(&mut f, REPLICA, 0.0, &[his]));
        let left = report(FRIEND, 40, 5, OUTSIDE, 0.0);
        assert!(f.sit(REPLICA, BOGAN, AT_THE_WHEEL, at(0.0), &[left], 1_000 + MAKE_ROOM_MS - 1));
        assert!(!f.sit(REPLICA, BOGAN, AT_THE_WHEEL, at(0.0), &[left], 1_000 + MAKE_ROOM_MS));
        assert_eq!(f.number_of(REPLICA), (40, 6));
    }

    #[test]
    fn whoever_takes_the_wheel_from_a_driver_has_it() {
        let his = report(FRIEND, 40, 5, AT_THE_WHEEL, 0.0);
        let mut f = with_replica(&his);
        assert!(!drive(&mut f, REPLICA, 0.0, &[his]));
        assert_eq!(f.number_of(REPLICA), (40, 6));
        assert!(!drive(&mut f, REPLICA, 1.0, &[his]), "his game has not heard yet");

        // In his game.
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let id = f.number_of(MY_CAR).0;
        assert!(drive(&mut f, MY_CAR, 0.0, &[report(OTHER, id, 2, AT_THE_WHEEL, 0.0)]));
    }

    #[test]
    fn a_driver_whose_game_stood_still_learns_what_became_of_the_vehicle() {
        let sat = || {
            let mut f = fleet();
            drive(&mut f, MY_CAR, 0.0, &[]);
            let id = f.number_of(MY_CAR).0;
            (f, id)
        };
        let (mut f, id) = sat();
        assert!(drive(&mut f, MY_CAR, 0.0, &[report(FRIEND, id, 2, OUTSIDE, 300.0)]), "driven away and left there");
        assert!(f.own().is_none());

        let (mut f, id) = sat();
        assert!(!drive(&mut f, MY_CAR, 0.0, &[report(FRIEND, id, 2, OUTSIDE, 2.0)]), "it stands where it was");
        assert_eq!(f.number_of(MY_CAR), (id, 3));

        let (mut f, id) = sat();
        assert!(!drive(&mut f, MY_CAR, 0.0, &[report(FRIEND, id, 2, 0, 2.0)]), "he keeps it from the seat beside");
        assert_eq!(f.number_of(MY_CAR), (id, 3));
    }

    #[test]
    fn a_rider_who_lost_the_connection_does_not_get_the_vehicle() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 500.0, &[]);
        let id = f.number_of(MY_CAR).0;
        // His game heard nothing for a while, so he sits where I was then, in what he took for nobody's.
        assert!(!drive(&mut f, MY_CAR, 500.0, &[report(FRIEND, id, 2, 0, 0.0)]));
        assert_eq!(f.number_of(MY_CAR), (id, 3));
    }

    #[test]
    fn a_new_connection_finds_the_players_own_vehicle_and_the_one_they_sit_in() {
        let (his, stands) = (report(FRIEND, 40, 2, AT_THE_WHEEL, 0.0), report(FRIEND, 41, 1, OUTSIDE, 9.0));
        let sat = |inside: Option<Car>| {
            let mut f = with_replica(&his);
            let body = f.body(&stands, 0);
            (body.car, body.made) = ([201, 0], true);
            f.news(News { left: vec![left(42, 1, 5.0)], ..News::default() });
            let gone: Vec<Car> = f.end_session(inside).into_iter().map(|b| b.car).collect();
            assert_eq!(f.hear(ME, std::iter::empty()), [], "what the last server knew is over");
            (f, gone)
        };
        let (_, gone) = sat(None);
        assert_eq!(gone.len(), 2);
        let (mut f, gone) = sat(Some(REPLICA));
        assert_eq!(gone, [[201, 0]]);
        assert_eq!(f.wanted(&[his]), [his]);
        assert_eq!(f.body(&his, 9_000).car, REPLICA, "no second one around me");

        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let number = f.number_of(MY_CAR);
        assert!(f.end_session(Some(MY_CAR)).is_empty() && f.end_session(None).is_empty());
        assert_eq!(f.number_of(MY_CAR), number, "the server may remember it as left behind");
    }

    #[test]
    fn a_player_without_vehicles_for_a_while_leaves_them_all_and_finds_them_again() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 9.0, &[his]);
        let id = f.number_of(MY_CAR).0;
        let gone: Vec<Car> = f.leave_all(|_| false).into_iter().map(|b| b.car).collect();
        assert_eq!(gone, [REPLICA], "mine is one of the game's own");
        assert!(f.own_report().is_none() && f.all().next().is_none());
        assert!(f.leave_all(|_| false).is_empty());
        let news = News { left: vec![left(id, 1, 9.0)], ..News::default() };
        let heard = told(&mut f, news, &[(FRIEND, ext(40, 1, BOGAN, OUTSIDE, 0.0))]);
        let mut back: Vec<u64> = f.wanted(&heard).iter().map(|r| r.id).collect();
        back.sort();
        let mut both = [40, id];
        both.sort();
        assert_eq!(back, both);
    }

    #[test]
    fn one_that_was_only_out_of_sight_is_the_same_one_afterwards() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 9.0, &[his]);
        let id = f.number_of(MY_CAR).0;
        let gone: Vec<Car> = f.leave_all(|car| car == MY_CAR).into_iter().map(|b| b.car).collect();
        assert_eq!(gone, [REPLICA], "the game's own is not taken away");
        assert!(f.all().next().is_none() && f.number_of(MY_CAR).0 == 0, "nothing is spoken for meanwhile");
        f.back_again(|car| car == MY_CAR);
        assert_eq!(f.number_of(MY_CAR).0, id);
        let news = News { left: vec![left(id, 1, 9.0)], ..News::default() };
        let heard = told(&mut f, news, &[]);
        let told_of = f.wanted(&heard).into_iter().find(|r| r.id == id).expect("the server remembers it");
        assert_eq!(f.body(&told_of, 2_000).car, MY_CAR, "it stands for itself, and no second one is made");
    }

    #[test]
    fn one_that_a_friend_wrecked_while_it_was_out_of_sight_does_not_keep_its_number() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 9.0, &[his]);
        let id = f.number_of(MY_CAR).0;
        f.leave_all(|car| car == MY_CAR);
        assert!(f.wreck(id, 1000).is_none(), "nothing blows up where nobody sees it");
        f.back_again(|_| true);
        assert_eq!(f.number_of(MY_CAR).0, 0);
    }

    #[test]
    fn one_that_went_while_it_was_out_of_sight_is_forgotten() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 9.0, &[his]);
        f.leave_all(|car| car == MY_CAR);
        f.back_again(|_| false);
        assert_eq!(f.number_of(MY_CAR).0, 0);
        f.leave_all(|_| true);
        f.back_again(|_| true);
        assert!(f.all().next().is_none(), "and stays so");
    }

    #[test]
    fn a_vehicle_in_use_is_seen_from_further_away() {
        let (driven, ridden) = (report(FRIEND, 40, 1, AT_THE_WHEEL, 0.0), report(FRIEND, 40, 1, 0, 0.0));
        let stands = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        assert!(shown(&driven, at(350.0), false) && shown(&ridden, at(350.0), false));
        assert!(!shown(&driven, at(370.0), true));
        assert!(shown(&stands, at(190.0), false) && !shown(&stands, at(210.0), false));
        assert!(shown(&stands, at(210.0), true), "it does not come and go at the edge");
        assert!(!shown(&stands, at(270.0), true));
    }

    #[test]
    fn only_one_player_is_put_at_the_wheel() {
        let (a, b) = (report(FRIEND, 40, 5, AT_THE_WHEEL, 0.0), report(OTHER, 40, 5, AT_THE_WHEEL, 0.0));
        let mut f = with_replica(&a);
        assert!(f.drives(FRIEND, 40, &[a, b]) && !f.drives(OTHER, 40, &[a, b]));
        assert!(!f.drives(FRIEND, 41, &[a, b]));
        drive(&mut f, REPLICA, 0.0, &[a]);
        assert!(!f.drives(FRIEND, 40, &[a]), "I have it");
    }

    #[test]
    fn riding_along_takes_nothing() {
        let his = report(FRIEND, 40, 5, AT_THE_WHEEL, 0.0);
        let mut f = with_replica(&his);
        assert!(!f.sit(REPLICA, BOGAN, 0, at(0.0), &[his], 0));
        assert_eq!(f.number_of(REPLICA), (40, 0));
        // He gets out: the vehicle is still his.
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[report(FRIEND, 40, 5, OUTSIDE, 0.0)], 10);
        assert_eq!(f.number_of(REPLICA), (40, 0));
        // He is gone, or only somebody speaks who has not heard of him: the others have to be told where I sit,
        // unless the next driver is about to.
        let mut g = with_replica(&his);
        let old = report(OTHER, 40, 4, OUTSIDE, 90.0);
        g.sit(REPLICA, BOGAN, 0, at(0.0), &[old], DRIVERLESS_MS);
        assert_eq!(g.number_of(REPLICA), (40, 6));
        f.body(&his, 20);
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[], 20 + DRIVERLESS_MS - 1);
        assert_eq!(f.number_of(REPLICA), (40, 0));
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[], 20 + DRIVERLESS_MS);
        assert_eq!(f.number_of(REPLICA), (40, 6));
    }

    #[test]
    fn a_ride_nobody_drives_is_told_until_the_end_of_it() {
        const TAXI: Car = [300, 0];
        let mut f = fleet();
        f.sit(TAXI, BOGAN, 2, at(0.0), &[], 0);
        let (id, claim) = f.number_of(TAXI);
        assert!(id != 0 && claim == 1);
        f.on_foot(Some(at(0.0)), &[], 10);
        assert!(f.own().is_none(), "it drives on without me");
        assert!(f.unclaimed(99_000, |_| false).iter().all(|b| !b.made));
    }

    #[test]
    fn the_vehicle_before_stays_until_somebody_else_speaks_for_it() {
        const NEXT: Car = [101, 0];
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let first = f.number_of(MY_CAR).0;
        drive(&mut f, NEXT, 0.0, &[]);
        assert_ne!(f.number_of(NEXT).0, first);
        assert_eq!(f.car(first), Some(MY_CAR));
        let his = report(FRIEND, first, 2, AT_THE_WHEEL, 0.0);
        assert_eq!(f.wanted(&[his]), [his]);
        assert_eq!(f.body(&his, 2_000).car, MY_CAR);
    }

    #[test]
    fn a_vanished_vehicle_is_nobodys() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let id = f.number_of(MY_CAR).0;
        assert_eq!(f.on_foot(None, &[], 10), Some(id));
        assert!(f.own().is_none());
        assert_eq!(f.number_of(MY_CAR), (0, 0));
        assert_eq!(f.on_foot(None, &[], 20), None);
    }

    fn left(id: u64, claim: u32, x: f32) -> Left {
        Left { id, claim, model: BOGAN, pos: at(x), rot: Vec3::default(), street: false }
    }

    fn told(f: &mut Fleet, news: News, words: &[(Uuid, PeerExtState)]) -> Vec<Report> {
        f.news(news);
        f.hear(ME, words.iter().map(|(who, e)| (*who, e)))
    }

    #[test]
    fn what_the_server_remembers_does_not_count_more_than_its_owner() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        let id = f.number_of(MY_CAR).0;
        let heard = told(&mut f, News { left: vec![left(id, 1, 0.0)], ..News::default() }, &[]);
        f.on_foot(Some(at(0.0)), &heard, 10);
        assert_eq!(f.number_of(MY_CAR), (id, 1));
        assert_eq!(f.wanted(&heard), []);
        // Somebody had it since.
        let heard = told(&mut f, News { left: vec![left(id, 2, 200.0)], ..News::default() }, &[]);
        f.on_foot(Some(at(0.0)), &heard, 20);
        assert!(f.own().is_none());
        assert_eq!(f.wanted(&heard)[0].pos, at(200.0));
    }

    #[test]
    fn mine_stands_where_the_server_says_while_i_ride_with_another() {
        let his = report(FRIEND, 40, 1, AT_THE_WHEEL, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 0.0, &[his]);
        let id = f.number_of(MY_CAR).0;
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[his], 1_100);
        assert!(f.own().is_some(), "nobody else speaks for it yet");
        // Nobody heard of the last metres I drove.
        let stands = Report::from(left(id, 1, -23.0));
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[his, stands], 1_700);
        assert_eq!(f.wanted(&[his, stands]), [his, stands]);
        assert_eq!(f.body(&stands, 1_700).car, MY_CAR);
    }

    #[test]
    fn a_vehicle_left_behind_stands_until_the_server_forgets_it() {
        let mut f = fleet();
        let heard = told(&mut f, News { left: vec![left(40, 3, 7.0)], ..News::default() }, &[]);
        assert_eq!(f.wanted(&heard), [Report::from(left(40, 3, 7.0))]);
        assert_eq!(told(&mut f, News::default(), &[]), heard);
        // The word of the one who left it is still on its way, and then somebody else takes it.
        let last = ext(40, 3, BOGAN, OUTSIDE, 7.0);
        let heard = told(&mut f, News::default(), &[(FRIEND, last.clone())]);
        assert_eq!(f.wanted(&heard)[0].who, FRIEND);
        let heard = told(&mut f, News::default(), &[(FRIEND, last), (OTHER, ext(40, 4, BOGAN, AT_THE_WHEEL, 7.0))]);
        let his = f.wanted(&heard)[0];
        assert_eq!(his.who, OTHER);
        f.body(&his, 0);
        assert_eq!(told(&mut f, News::default(), &[]), [], "it does not go back to where it stood before");
        told(&mut f, News { left: vec![left(41, 1, 9.0)], forget: vec![40], ..News::default() }, &[]);
        assert_eq!(told(&mut f, News { forget: vec![41], ..News::default() }, &[]), []);
        told(&mut f, News { left: vec![left(42, 1, 9.0), left(43, 1, 9.0)], ..News::default() }, &[]);
        let heard = told(&mut f, News { whole: true, left: vec![left(43, 1, 9.0)], ..News::default() }, &[]);
        assert_eq!(heard.iter().map(|r| r.id).collect::<Vec<_>>(), [43]);
    }

    #[test]
    fn a_ride_nobody_heard_of_did_not_happen() {
        let mut f = fleet();
        let stands = News { left: vec![left(40, 3, 7.0)], ..News::default() };
        let heard = told(&mut f, stands, &[]);
        let body = f.body(&heard[0], 0);
        (body.car, body.made) = (REPLICA, true);
        drive(&mut f, REPLICA, 7.0, &heard);
        drive(&mut f, MY_CAR, 60.0, &[]);
        assert_eq!(told(&mut f, News::default(), &[]), []);
        assert_eq!(f.unclaimed(1_000 + UNCLAIMED_MS, |_| false).len(), 1);
        assert_eq!(told(&mut f, News::default(), &[]), heard, "the others still see it there");
    }

    #[test]
    fn nor_did_the_one_before_i_ride_with_another() {
        let his = report(FRIEND, 41, 1, AT_THE_WHEEL, 60.0);
        let mut f = with_replica(&his);
        let stands = News { left: vec![left(40, 3, 7.0)], ..News::default() };
        let heard = told(&mut f, stands, &[]);
        f.body(&heard[0], 0).car = MY_CAR;
        drive(&mut f, MY_CAR, 7.0, &heard);
        f.sit(REPLICA, BOGAN, 0, at(60.0), &[his], 1_100);
        assert!(f.own().is_none());
        f.unclaimed(1_100 + UNCLAIMED_MS, |_| false);
        assert_eq!(told(&mut f, News::default(), &[]), heard);
    }

    #[test]
    fn a_vehicle_left_behind_is_anybodys() {
        let mut f = fleet();
        let heard = told(&mut f, News { left: vec![left(40, 3, 7.0)], ..News::default() }, &[]);
        let body = f.body(&heard[0], 0);
        (body.car, body.made) = (REPLICA, true);
        assert!(!f.sit(REPLICA, BOGAN, 0, at(7.0), &heard, 10));
        assert_eq!(f.number_of(REPLICA), (40, 0), "sitting in it moves nothing");
        assert!(!drive(&mut f, REPLICA, 7.0, &heard));
        assert_eq!(f.number_of(REPLICA), (40, 4));
        assert_eq!(told(&mut f, News::default(), &[]), []);
    }

    #[test]
    fn somebody_can_take_mine_while_i_ride_with_another() {
        let his = report(FRIEND, 40, 1, AT_THE_WHEEL, 0.0);
        let mut f = with_replica(&his);
        drive(&mut f, MY_CAR, 0.0, &[his]);
        let id = f.number_of(MY_CAR).0;
        let taken = report(OTHER, id, 2, AT_THE_WHEEL, 30.0);
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[his, taken], 1_100);
        assert!(f.own().is_none());
        assert_eq!(f.wanted(&[his, taken]), [his, taken]);
        assert_eq!(f.body(&taken, 1_100).car, MY_CAR);
    }

    fn ext(id: u64, claim: u32, model: u64, seat: i8, x: f32) -> PeerExtState {
        PeerExtState { veh_id: id, veh_claim: claim, veh_model: model, veh_seat: seat, veh_pos: at(x), ..Default::default() }
    }

    #[test]
    fn numbered_vehicles_are_taken_at_their_word() {
        let mut f = fleet();
        let (a, b) = (ext(40, 3, BOGAN, AT_THE_WHEEL, 1.0), ext(0, 0, 0, OUTSIDE, 0.0));
        let heard = f.hear(ME, [(FRIEND, &a), (OTHER, &b)].into_iter());
        assert_eq!(heard, [report(FRIEND, 40, 3, AT_THE_WHEEL, 1.0)]);
    }

    #[test]
    fn a_player_without_numbers_has_one_vehicle_as_long_as_the_model_stays() {
        let mut f = fleet();
        let id_of = |f: &mut Fleet, model, seat, x| {
            let e = ext(0, 0, model, seat, x);
            let r = f.hear(ME, [(FRIEND, &e)].into_iter());
            assert!(r.len() == 1 && r[0].id != 0 && r[0].claim > 0);
            r[0].id
        };
        let first = id_of(&mut f, BOGAN, AT_THE_WHEEL, 0.0);
        assert_eq!(id_of(&mut f, BOGAN, AT_THE_WHEEL, 50.0), first);
        assert_eq!(id_of(&mut f, BOGAN, OUTSIDE, 50.0), first);
        assert_ne!(id_of(&mut f, MANCHEZ, AT_THE_WHEEL, 50.0), first);
    }

    #[test]
    fn a_player_without_numbers_who_gets_into_my_vehicle_gets_mine() {
        let mut f = fleet();
        drive(&mut f, MY_CAR, 0.0, &[]);
        f.on_foot(Some(at(0.0)), &[], 10);
        let id = f.number_of(MY_CAR).0;
        let far = ext(0, 0, BOGAN, AT_THE_WHEEL, 40.0);
        assert_ne!(f.hear(ME, [(OTHER, &far)].into_iter())[0].id, id);

        let near = ext(0, 0, BOGAN, AT_THE_WHEEL, 2.0);
        let heard = f.hear(ME, [(FRIEND, &near)].into_iter());
        assert_eq!((heard[0].id, heard[0].claim), (id, 2));
        f.on_foot(Some(at(0.0)), &heard, 20);
        assert_eq!(f.body(&heard[0], 20).car, MY_CAR);
        // It stays the same one while he drives it around.
        let on = ext(0, 0, BOGAN, AT_THE_WHEEL, 90.0);
        assert_eq!(f.hear(ME, [(FRIEND, &on)].into_iter())[0].id, id);
    }

    #[test]
    fn a_player_without_numbers_gets_the_one_the_server_has_just_let_go_of() {
        let mut f = fleet();
        f.news(News { left: vec![left(40, 3, 0.0)], ..News::default() });
        let heard = f.hear(ME, std::iter::empty());
        (f.body(&heard[0], 1_000).car, f.body(&heard[0], 1_000).model) = (REPLICA, BOGAN);
        f.news(News { forget: vec![40], ..News::default() });
        assert_eq!(f.hear(ME, std::iter::empty()), []);
        let driving = ext(0, 0, BOGAN, AT_THE_WHEEL, 1.0);
        let heard = f.hear(ME, [(FRIEND, &driving)].into_iter());
        assert_eq!((heard[0].id, heard[0].claim), (40, 4));
        assert_eq!(f.body(&f.wanted(&heard)[0].clone(), 1_100).car, REPLICA, "no second one drives out of it");
        // Out of it and in again, before it is taken away.
        assert_eq!(f.hear(ME, std::iter::empty()), []);
        let heard = f.hear(ME, [(FRIEND, &ext(0, 0, BOGAN, AT_THE_WHEEL, 1.5))].into_iter());
        assert_eq!((heard[0].id, heard[0].claim), (40, 5));
        // Where it was before that is nobody's place any more.
        f.body(&heard[0], 1_200);
        f.hear(ME, std::iter::empty());
        f.others.get_mut(&40).unwrap().unclaimed = true;
        assert_ne!(f.hear(ME, [(FRIEND, &driving)].into_iter())[0].id, 40);
    }

    #[test]
    fn a_player_without_numbers_gets_back_into_their_own() {
        let mut f = fleet();
        let (mine, his) = (ext(40, 1, BOGAN, OUTSIDE, 3.0), |seat, x| ext(0, 0, BOGAN, seat, x));
        let id_of = |f: &mut Fleet, his: &PeerExtState| {
            let heard = f.hear(ME, [(OTHER, &mine), (FRIEND, his)].into_iter());
            heard.iter().find(|r| r.who == FRIEND).unwrap().id
        };
        let id = id_of(&mut f, &his(OUTSIDE, 0.0));
        assert_eq!(id_of(&mut f, &his(AT_THE_WHEEL, 0.1)), id, "one like it stands beside it");
        id_of(&mut f, &his(OUTSIDE, 0.0));
        assert_eq!(id_of(&mut f, &his(AT_THE_WHEEL, 2.8)), 40, "and now it is that one");
    }

    #[test]
    fn a_vehicle_taken_from_a_player_without_numbers_is_not_shown_twice() {
        let mut f = fleet();
        let parked = ext(0, 0, BOGAN, OUTSIDE, 0.0);
        let heard = f.hear(ME, [(FRIEND, &parked)].into_iter());
        (f.body(&heard[0], 0).car, f.body(&heard[0], 0).made) = (REPLICA, true);
        drive(&mut f, REPLICA, 0.0, &heard);
        assert_eq!(f.number_of(REPLICA), (heard[0].id, 2));
        let heard = f.hear(ME, [(FRIEND, &parked)].into_iter());
        assert_eq!(f.wanted(&heard), [], "his game never learns that it is gone");
        // In his game it still stands there, and he drives off in it: two vehicles after all.
        let driving = ext(0, 0, BOGAN, AT_THE_WHEEL, 0.0);
        let heard = f.hear(ME, [(FRIEND, &driving)].into_iter());
        assert_ne!(heard[0].id, f.own().unwrap().id);
        assert_eq!(f.wanted(&heard).len(), 1);
        assert_eq!(f.hear(ME, [(FRIEND, &driving)].into_iter())[0].id, heard[0].id);
    }

    #[test]
    fn a_rider_without_numbers_sits_in_the_nearest_vehicle_of_the_model() {
        let mut f = fleet();
        let rider = ext(0, 0, BOGAN, 0, 100.0);
        let (parked, driven) = (ext(41, 1, BOGAN, OUTSIDE, 101.0), ext(42, 1, BOGAN, AT_THE_WHEEL, 108.0));
        let (a, b) = (Uuid::from_u128(11), Uuid::from_u128(12));
        let host = |f: &mut Fleet, driven: &PeerExtState| {
            f.hear(ME, [(FRIEND, &rider), (a, &parked), (b, driven)].into_iter()).into_iter().find(|r| r.who == FRIEND).unwrap()
        };
        assert_eq!((host(&mut f, &driven).id, host(&mut f, &driven).claim), (42, 0), "one that is driven comes first");
        assert_eq!(host(&mut f, &ext(42, 1, BOGAN, AT_THE_WHEEL, 125.0)).id, 42, "both places are a little old");
        assert_eq!(host(&mut f, &ext(42, 1, BOGAN, AT_THE_WHEEL, 180.0)).id, 41);

        // In mine.
        let mut f = fleet();
        drive(&mut f, MY_CAR, 104.0, &[]);
        let heard = f.hear(ME, [(FRIEND, &rider)].into_iter());
        assert_eq!((heard[0].id, heard[0].claim), (f.own().unwrap().id, 0));

        // In one that nobody tells of: his own word has to do.
        let heard = fleet().hear(ME, [(FRIEND, &rider)].into_iter());
        assert!(heard[0].id != 0 && heard[0].claim == 1);
    }

    fn stands(claim: u32, x: f32) -> Report {
        report(Uuid::nil(), 40, claim, OUTSIDE, x)
    }

    fn here(x: f32) -> Here {
        Here { pos: at(x), still: true, ..Here::default() }
    }

    fn pushed(x: f32) -> Here {
        Here { touched: true, still: false, ..here(x) }
    }

    fn tell(claim: u32, x: f32) -> Standing {
        Standing::Tell(Left { id: 40, claim, model: BOGAN, pos: at(x), rot: Vec3::default(), street: false })
    }

    #[test]
    fn a_vehicle_stands_where_the_others_see_it() {
        let mut b = Body::default();
        assert_eq!(b.standing(&stands(1, 0.0), here(5.0), 1_000), Standing::Place);
        assert_eq!(b.standing(&stands(1, 0.0), here(0.1), 1_100), Standing::Fine);
        assert_eq!(b.standing(&stands(1, 0.0), here(1.5), 2_000), Standing::Fine, "not worth a jump");
        assert_eq!(b.standing(&stands(1, 0.0), here(2.5), 3_000), Standing::Place);
        assert_eq!(b.standing(&stands(2, 9.0), here(0.0), 4_000), Standing::Place, "somebody left it elsewhere");
    }

    #[test]
    fn a_push_is_told_once_the_vehicle_is_still_again() {
        let mut b = Body::default();
        b.standing(&stands(3, 0.0), here(0.0), 1_000);
        assert_eq!(b.standing(&stands(3, 0.0), pushed(0.3), 1_100), Standing::Fine);
        assert_eq!(b.standing(&stands(3, 0.0), pushed(1.5), 1_500), Standing::Fine);
        assert_eq!(b.standing(&stands(3, 0.0), Here { still: false, ..here(2.0) }, 1_800), Standing::Fine);
        assert_eq!(b.standing(&stands(3, 0.0), here(2.5), 2_000), tell(4, 2.5));
        assert_eq!(b.standing(&stands(3, 0.0), here(2.5), 2_100), Standing::Fine, "the answer is on its way");
        assert_eq!(b.standing(&stands(4, 2.5), here(2.5), 2_600), Standing::Fine);
        assert_eq!(b.standing(&stands(4, 2.5), here(2.5), 9_000), Standing::Fine);
    }

    #[test]
    fn one_that_is_pushed_far_is_told_on_the_way() {
        let mut b = Body::default();
        b.standing(&stands(1, 0.0), here(0.0), 1_000);
        assert_eq!(b.standing(&stands(1, 0.0), pushed(3.0), 1_500), Standing::Fine);
        assert_eq!(b.standing(&stands(1, 0.0), pushed(5.0), 2_000), tell(2, 5.0));
        // The answer comes, and the player still pushes it.
        assert_eq!(b.standing(&stands(2, 5.0), pushed(7.0), 2_500), Standing::Fine);
        assert_eq!(b.standing(&stands(2, 5.0), pushed(9.5), 3_000), tell(3, 9.5));
        assert_eq!(b.standing(&stands(3, 9.5), pushed(11.0), 3_500), Standing::Fine);
        assert_eq!(b.standing(&stands(3, 9.5), here(11.5), 3_600), tell(4, 11.5), "it came to rest");
        assert_eq!(b.standing(&stands(4, 11.5), here(11.5), 4_100), Standing::Fine);
        // Somebody else's word on it is another matter.
        assert_eq!(b.standing(&stands(5, 2.0), here(11.5), 4_200), Standing::Place);
    }

    #[test]
    fn it_is_not_put_where_the_player_stands() {
        let mut b = Body::default();
        let blocked = |x| Here { blocked: true, ..here(x) };
        assert_eq!(b.standing(&stands(1, 0.0), blocked(5.0), 1_000), Standing::Fine);
        assert!((0..50).all(|i| b.standing(&stands(1, 0.0), blocked(5.0), 1_100 + i * 100) == Standing::Fine));
        assert_eq!(b.standing(&stands(1, 0.0), here(5.0), 9_000), Standing::Place, "they walked on");
        // Leaning on it while it still has to go somewhere is no push.
        assert_eq!(b.standing(&stands(2, 1.5), Here { touched: true, ..blocked(0.0) }, 10_000), Standing::Fine);
        assert_eq!(b.standing(&stands(2, 1.5), Here { touched: true, ..blocked(0.0) }, 10_100), Standing::Fine);
        assert_eq!(b.standing(&stands(2, 1.5), here(0.0), 10_200), Standing::Place);
        // The same for what else is in its way.
        b.wait(11_200);
        assert_eq!((b.check_ms, b.standing(&stands(2, 1.5), here(0.0), 11_200)), (11_200, Standing::Place));
    }

    #[test]
    fn a_push_the_server_does_not_take_is_undone() {
        let mut b = Body::default();
        b.standing(&stands(1, 0.0), here(0.0), 1_000);
        b.standing(&stands(1, 0.0), pushed(3.0), 1_500);
        assert_eq!(b.standing(&stands(1, 0.0), here(3.0), 2_000), tell(2, 3.0));
        assert_eq!(b.standing(&stands(1, 0.0), here(3.0), 4_900), Standing::Fine);
        assert_eq!(b.standing(&stands(1, 0.0), here(3.0), 5_000), tell(2, 3.0));
        assert_eq!(b.standing(&stands(1, 0.0), here(3.0), 8_000), Standing::Place);
        assert_eq!(b.standing(&stands(1, 0.0), here(0.0), 8_100), Standing::Fine);
    }

    #[test]
    fn what_another_player_pushes_waits_for_their_word() {
        let theirs = |x| Here { others_near: true, still: false, ..here(x) };
        let mut b = Body::default();
        b.standing(&stands(1, 0.0), here(0.0), 1_000);
        assert_eq!(b.standing(&stands(1, 0.0), theirs(3.0), 2_000), Standing::Fine);
        assert_eq!(b.standing(&stands(1, 0.0), here(3.5), 5_900), Standing::Fine);
        assert_eq!(b.clone().standing(&stands(2, 3.4), here(3.5), 5_950), Standing::Fine);
        assert_eq!(b.standing(&stands(1, 0.0), here(3.5), 6_000), Standing::Place);
    }

    #[test]
    fn one_that_does_not_stay_is_left_alone_for_a_while() {
        let mut b = Body::default();
        let places = |b: &mut Body, from: u64| {
            (0..100).filter(|i| b.standing(&stands(1, 0.0), here(5.0), from + i * 100) == Standing::Place).count()
        };
        assert_eq!(places(&mut b, 1_000), 3);
        assert_eq!(places(&mut b, 30_000), 0);
        assert_eq!(places(&mut b, 70_000), 3);
    }

    #[test]
    fn a_wreck_does_not_come_back_with_what_was_on_its_way() {
        let his = report(FRIEND, 40, 1, OUTSIDE, 0.0);
        let mut f = with_replica(&his);
        assert_eq!(f.wreck(40, 1_000), Some((REPLICA, true)));
        assert_eq!(f.wreck(41, 1_000), None, "not in this game");
        let other = report(FRIEND, 41, 1, OUTSIDE, 9.0);
        // Words are up to a second old when a line is slow.
        for now in [1_016, 2_000, 1_000 + WRECKED_MS - 1] {
            f.unclaimed(now, |_| false);
            assert_eq!(f.wanted(&[his, other]), []);
        }
        f.unclaimed(1_000 + WRECKED_MS, |_| false);
        assert_eq!(f.wanted(&[his, other]).len(), 2, "whoever goes on speaking of it still has it");
    }

    #[test]
    fn what_the_game_tidied_up_stays_away_while_the_player_is_around() {
        let mut f = fleet();
        let r = Report { street: true, ..stands(1, 0.0) };
        f.body(&r, 0).tidied = true;
        for now in (0..60_000).step_by(100) {
            assert!(!f.shows(&r, at(60.0), false, now));
            f.unclaimed(now, |_| false);
        }
        assert!(f.shows(&r, at(TIDIED_SEEN_M - 1.0), false, 60_000), "right before them it has to be there");
        // Like any other one once they were somewhere else.
        assert!(!f.shows(&r, at(STREET_SEEN_M + 1.0), false, 60_100));
        f.unclaimed(60_000 + UNCLAIMED_MS, |_| false);
        assert!(f.shows(&r, at(60.0), false, 64_000));
    }

    #[test]
    fn a_rider_goes_on_speaking_for_what_a_player_drove() {
        let his = report(FRIEND, 40, 1, AT_THE_WHEEL, 0.0);
        let mut f = with_replica(&his);
        assert!(!f.sit(REPLICA, BOGAN, 0, at(0.0), &[his], 1_000));
        // His line broke, and nobody is at the wheel.
        f.sit(REPLICA, BOGAN, 0, at(0.0), &[], 5_000);
        assert_eq!(f.number_of(REPLICA), (40, 2));
        f.on_foot(Some(at(0.0)), &[], 6_000);
        assert_eq!(f.number_of(REPLICA), (40, 2), "it stays where they got out");
        // The game's own driver takes his along.
        let mut f = fleet();
        f.sit(MY_CAR, BOGAN, 0, at(0.0), &[], 1_000);
        f.on_foot(Some(at(0.0)), &[], 2_000);
        assert_eq!(f.number_of(MY_CAR).1, 0);
    }

    /// One player's game: its own vehicles, and everybody else's words as late as the network brings them.
    struct Game {
        fleet: Fleet,
        me: Uuid,
        sits: Option<(Car, i8)>,
        world: HashMap<Car, Vec3>,
        next: u64,
        told: VecDeque<PeerExtState>,
        news: VecDeque<(usize, News)>,
        heard: Vec<(Uuid, PeerExtState)>,
        /// The player pushes this one for so many frames.
        pushes: Option<(Car, usize)>,
        /// This one blows up in the next frame, and these did so for others.
        burnt: Option<Car>,
        doomed: Vec<Car>,
        /// What the server has to know, and where the player is.
        says: Vec<(Vec3, News)>,
        /// Nothing gets through for this many frames, and then the player is a new one to the server or not.
        cut: usize,
        anew: bool,
    }

    impl Game {
        fn new(me: Uuid) -> Self {
            Self {
                fleet: Fleet::default(),
                me,
                sits: None,
                world: HashMap::new(),
                next: 1,
                told: VecDeque::new(),
                news: VecDeque::new(),
                heard: Vec::new(),
                pushes: None,
                burnt: None,
                doomed: Vec::new(),
                says: Vec::new(),
                cut: 0,
                anew: false,
            }
        }

        fn lose_line(&mut self, frames: usize, anew: bool) {
            (self.cut, self.anew) = (frames, anew);
            if anew {
                let sits = self.sits.map(|(car, _)| car);
                for gone in self.fleet.end_session(sits) {
                    self.world.remove(&gone.car);
                }
                self.heard.clear();
                self.news.clear();
            }
        }

        fn add(&mut self, pos: Vec3) -> Car {
            self.next += 1;
            let car = [self.next, 0];
            self.world.insert(car, pos);
            car
        }

        fn hears(&mut self, news: News, now: u64) {
            if let Some(mine) = self.fleet.own().filter(|o| news.wrecks.contains(&o.id)) {
                self.says.push((mine.pos, News { wrecks: vec![mine.id], ..News::default() }));
            }
            self.doomed.extend(news.wrecks.iter().filter_map(|id| self.fleet.wreck(*id, now)).map(|(car, _)| car));
            self.fleet.news(news);
        }

        fn blew_up(&mut self, id: u64, now: u64) {
            if let Some((car, _)) = self.fleet.wreck(id, now) {
                self.sits.take_if(|(c, _)| *c == car);
                let pos = self.world.remove(&car).unwrap();
                self.says.push((pos, News { wrecks: vec![id], ..News::default() }));
            }
        }

        /// The vehicles that everybody knows, as this game has them.
        fn shared(&self) -> usize {
            self.fleet.all().filter(|(_, car)| self.fleet.has(*car) && self.world.contains_key(car)).count()
        }

        fn frame(&mut self, heard: &[(Uuid, PeerExtState)], now: u64, back_m: f32) -> PeerExtState {
            for car in std::mem::take(&mut self.doomed) {
                // Whoever sits in it gets out first.
                match self.sits.take_if(|(c, _)| *c == car) {
                    Some(_) => self.doomed.push(car),
                    None => _ = self.world.remove(&car),
                }
            }
            let burnt = self.burnt.take().filter(|car| self.world.contains_key(car));
            if let Some(id) = self.fleet.own().filter(|o| Some(o.car) == burnt).map(|o| o.id) {
                self.blew_up(id, now);
            }
            let reports = self.fleet.hear(self.me, heard.iter().map(|(u, e)| (*u, e)));
            let pushing = self.pushes.filter(|(car, _)| self.world.contains_key(car) && self.sits.is_none());
            if let Some((car, _)) = pushing {
                self.world.get_mut(&car).unwrap().x += 0.4;
            }
            self.pushes = pushing.filter(|(_, frames)| *frames > 1).map(|(car, frames)| (car, frames - 1));
            match self.sits {
                Some((car, seat)) => {
                    if seat == AT_THE_WHEEL && self.fleet.own().is_some_and(|o| o.car == car) {
                        self.world.get_mut(&car).unwrap().x += 1.0;
                    }
                    if self.fleet.sit(car, BOGAN, seat, self.world[&car], &reports, now) {
                        self.sits = Some((car, 0));
                    }
                }
                None => {
                    let pos = self.fleet.own().and_then(|o| self.world.get(&o.car).copied());
                    self.fleet.on_foot(pos, &reports, now);
                }
            }
            let mut wanted = self.fleet.wanted(&reports);
            wanted.sort_unstable_by(|a, b| a.pos.x.total_cmp(&b.pos.x));
            for r in wanted {
                if !self.world.contains_key(&self.fleet.body(&r, now).car) {
                    let car = self.add(r.pos);
                    let body = self.fleet.body(&r, now);
                    (body.car, body.model, body.made) = (car, r.model, true);
                }
                let car = self.fleet.body(&r, now).car;
                if Some(car) == burnt {
                    if r.seat == OUTSIDE {
                        self.blew_up(r.id, now);
                    } else {
                        // In its driver's game it did not.
                        self.fleet.let_go(r.id);
                        self.world.remove(&car);
                    }
                    continue;
                }
                if r.seat == OUTSIDE {
                    let touched = pushing.is_some_and(|(c, _)| c == car);
                    let here = Here { pos: self.world[&car], touched, still: !touched, ..Here::default() };
                    match self.fleet.body(&r, now).standing(&r, here, now) {
                        Standing::Fine => {}
                        Standing::Place => _ = self.world.insert(car, r.pos),
                        Standing::Tell(left) => self.says.push((left.pos, News { left: vec![left], ..News::default() })),
                    }
                    continue;
                }
                let was = self.world.insert(car, r.pos).unwrap();
                assert!(was.x - r.pos.x <= back_m, "back from {} to {}", was.x, r.pos.x);
            }
            for gone in self.fleet.unclaimed(now, |car| !self.world.contains_key(&car)) {
                assert!(self.sits.is_none_or(|(car, _)| car != gone.car), "taken away under the player");
                self.world.remove(&gone.car);
            }
            let (car, seat) = match (self.sits, self.fleet.own()) {
                (Some(s), _) => s,
                (None, Some(o)) => (o.car, OUTSIDE),
                (None, None) => return PeerExtState::default(),
            };
            let (veh_id, veh_claim) = self.fleet.number_of(car);
            PeerExtState { veh_id, veh_claim, veh_model: BOGAN, veh_seat: seat, veh_pos: self.world[&car], ..Default::default() }
        }
    }

    /// A player whose version does not number vehicles. All that counts here is what it tells: the vehicle they are at
    /// the wheel of, and their own one while they are on foot.
    struct Old {
        who: Uuid,
        word: PeerExtState,
        told: VecDeque<PeerExtState>,
        own: Option<Vec3>,
        in_own: bool,
        /// At the wheel, but not on the way.
        stands: bool,
        changed: usize,
    }

    struct Match {
        games: Vec<Game>,
        old: Option<Old>,
        server: Cars,
        /// What the server passed on, frame by frame.
        sent: VecDeque<(usize, Vec<(Uuid, PeerExtState)>)>,
        /// Frames from a player to the server, and as many back. What moves is shown later than that by `smooth`.
        way: usize,
        smooth: usize,
        frame: usize,
        /// What the players say of vehicles they pushed or that blew up, on its way to the server.
        mail: VecDeque<(usize, Uuid, Vec3, News)>,
        pushed: usize,
        wrecked: Vec<u64>,
        /// The vehicles that everybody has heard somebody drove.
        driven: HashSet<u64>,
        /// Vehicles may be shown where they were before.
        jumps: bool,
        arrivals: u128,
        /// When somebody got in or out last, and until when nobody else does.
        changed: usize,
        busy_until: usize,
    }

    impl Match {
        const FRAME_MS: u64 = 50;

        /// Two vehicles, both brought by the first player.
        fn start(way: usize, smooth: usize, jumps: bool) -> Self {
            let mut m = Match {
                games: [FRIEND, ME, OTHER].into_iter().map(Game::new).collect(),
                old: None,
                server: Cars::default(),
                sent: VecDeque::new(),
                way,
                smooth,
                frame: 0,
                mail: VecDeque::new(),
                pushed: 0,
                wrecked: Vec::new(),
                driven: HashSet::new(),
                jumps,
                arrivals: 0,
                changed: 0,
                busy_until: 0,
            };
            for x in [0.0, 40.0] {
                m.bring(0, x);
                m.run(60);
            }
            m
        }

        /// Somebody gets into a vehicle of their own game.
        fn bring(&mut self, i: usize, x: f32) {
            let car = self.games[i].add(at(x));
            self.games[i].sits = Some((car, AT_THE_WHEEL));
        }

        /// One of the vehicles blows up in somebody's game.
        fn blow_up(&mut self, roll: &mut impl FnMut(u64) -> usize) {
            let g = &mut self.games[roll(3)];
            let mine = g.fleet.own().map(|o| o.car);
            let mut cars: Vec<Car> = g.world.keys().copied().collect();
            cars.retain(|car| Some(*car) == mine || g.sits.is_none_or(|(c, _)| c != *car));
            cars.sort_unstable();
            if !cars.is_empty() {
                g.burnt = Some(cars[roll(cars.len() as u64)]);
            }
        }

        /// The player with the old version gets out, or into one of the vehicles nobody drives, or their own. Not in the
        /// moment when somebody else gets in or out: a game knows of its own player before the others do, and each of
        /// them numbers by what it knows. Nor right after they got out: only the games remember what they left there.
        fn change_old(&mut self, roll: &mut impl FnMut(u64) -> usize) {
            let moment = 2 * (2 * self.way + self.smooth);
            let rested = self.old.as_ref().unwrap().changed + (UNCLAIMED_MS / Self::FRAME_MS) as usize;
            if self.frame < (self.changed + moment).max(rested) {
                return;
            }
            (self.busy_until, self.old.as_mut().unwrap().changed) = (self.frame + moment, self.frame);
            let word = |seat, pos: Vec3| PeerExtState { veh_pos: pos, ..ext(0, 0, BOGAN, seat, 0.0) };
            let mut there: Vec<Vec3> = self.server.left().iter().map(|l| l.pos).collect();
            let seen = self.heard().into_iter().filter(|(_, e)| e.veh_claim > 0 && e.veh_seat != AT_THE_WHEEL);
            there.extend(seen.map(|(_, e)| e.veh_pos));
            there.sort_unstable_by(|a, b| a.x.total_cmp(&b.x));
            let old = self.old.as_mut().unwrap();
            if old.word.veh_model != 0 && old.word.veh_seat == AT_THE_WHEEL {
                old.own = if old.in_own { Some(old.word.veh_pos) } else { old.own };
                old.word = old.own.map_or_else(PeerExtState::default, |pos| word(OUTSIDE, pos));
                return;
            }
            let i = roll(there.len() as u64 + 1);
            let Some(pos) = there.get(i).copied().or(old.own) else { return };
            (old.in_own, old.word) = (i == there.len(), word(AT_THE_WHEEL, pos));
        }

        /// What the games hear of each other in this frame.
        fn heard(&self) -> Vec<(Uuid, PeerExtState)> {
            let late = self.way + self.smooth;
            self.sent.len().checked_sub(late + 1).map(|i| self.sent[i].1.clone()).unwrap_or_default()
        }

        /// Somebody gets into one of the vehicles, or out.
        fn change(&mut self, roll: &mut impl FnMut(u64) -> usize) {
            if self.frame < self.busy_until {
                return;
            }
            self.changed = self.frame;
            let straight = self.old.is_none();
            let g = &mut self.games[roll(3)];
            let mut cars: Vec<Car> = g.world.keys().copied().collect();
            cars.sort_unstable();
            if cars.is_empty() {
                return;
            }
            let car = cars[roll(cars.len() as u64)];
            let next = [None, Some((car, 0)), Some((car, AT_THE_WHEEL)), Some((car, AT_THE_WHEEL))][roll(4)];
            // Only a script puts somebody from one vehicle straight into another. Nobody hears that what an old version
            // brought was ever driven, when its last rider goes on like that.
            g.sits = next.filter(|(car, _)| straight || g.sits.is_none_or(|(c, _)| c == *car));
        }

        /// Somebody walks up to one of the vehicles and pushes it.
        fn push(&mut self, roll: &mut impl FnMut(u64) -> usize) {
            let g = &mut self.games[roll(3)];
            let mut cars: Vec<Car> = g.world.keys().copied().collect();
            cars.sort_unstable();
            if !cars.is_empty() {
                (g.sits, g.pushes) = (None, Some((cars[roll(cars.len() as u64)], 1 + roll(30))));
            }
        }

        /// A game takes one of its own vehicles away, as they do far from the player.
        fn clean_up(&mut self, roll: &mut impl FnMut(u64) -> usize) {
            let g = &mut self.games[roll(3)];
            let mine = g.fleet.own().map(|o| (o.car, o.made));
            let theirs = g.fleet.others.values().map(|b| (b.car, b.made));
            let mut cars: Vec<Car> = mine.into_iter().chain(theirs).filter(|(_, made)| !made).map(|(car, _)| car).collect();
            cars.retain(|car| g.sits.is_none_or(|(c, _)| c != *car));
            cars.sort_unstable();
            if !cars.is_empty() {
                g.world.remove(&cars[roll(cars.len() as u64)]);
            }
        }

        /// After a while of nothing happening: the same ones in every game, in the same places. Returns how many.
        fn settle(&mut self, seed: u64) -> usize {
            self.games.iter_mut().for_each(|g| g.pushes = None);
            self.run(300);
            let all = self.vehicles();
            let old = self.old.as_ref().filter(|o| o.word.veh_model != 0);
            for (i, g) in self.games.iter().enumerate() {
                let near = |id: u64, pos: Vec3| {
                    let car = g.fleet.car(id).unwrap_or_else(|| panic!("seed {seed}: missing in game {i}"));
                    let off = g.world[&car].dist2(pos).sqrt();
                    assert!(off <= (self.way * 2 + self.smooth) as f32 + 1.0, "seed {seed}: {off} m apart in game {i}");
                };
                all.iter().for_each(|(id, pos)| near(*id, *pos));
                // What they parked themselves may be somebody else's by now. Their game cannot know.
                let theirs = old.map(|o| (o, g.fleet.unnumbered[&o.who].id));
                let taken = theirs.is_some_and(|(_, id)| all.contains_key(&id));
                if let Some((o, id)) = theirs.filter(|_| !taken) {
                    near(id, o.word.veh_pos);
                }
                assert!(!taken || theirs.is_some_and(|(o, _)| o.word.veh_seat == OUTSIDE), "seed {seed}: two drivers in game {i}");
                // One they drove without anybody hearing of it is told of once they are on foot.
                let unheard = g.fleet.own().is_some_and(|o| !self.driven.contains(&o.id) && !all.contains_key(&o.id));
                let more = usize::from(old.is_some() && !taken) + usize::from(unheard);
                assert_eq!(g.shared(), all.len() + more, "seed {seed}: in game {i}");
            }
            all.len()
        }

        fn now(&self) -> u64 {
            1_000 + self.frame as u64 * Self::FRAME_MS
        }

        fn run(&mut self, frames: usize) {
            for _ in 0..frames {
                self.frame += 1;
                let now = self.now();
                if let Some(old) = &mut self.old {
                    if old.word.veh_model != 0 && old.word.veh_seat == AT_THE_WHEEL && !old.stands {
                        old.word.veh_pos.x += 1.0;
                    }
                    old.told.push_back(old.word.clone());
                }
                let word = |told: &VecDeque<PeerExtState>| {
                    told.len().checked_sub(self.way).and_then(|i| told.get(i)).cloned().unwrap_or_default()
                };
                let mut words: Vec<_> = self.games.iter().map(|g| (g.me, word(&g.told))).collect();
                words.extend(self.old.iter().map(|o| (o.who, word(&o.told))));
                for (who, e) in &mut words {
                    self.server.tell(*who, e, now);
                }
                let driven = words.iter().filter(|(_, e)| e.veh_model != 0 && e.veh_claim > 0 && e.veh_seat < 0);
                self.driven.extend(driven.map(|(_, e)| e.veh_id));
                self.sent.push_back((self.frame, words));
                if self.sent.len() > 60 {
                    self.sent.pop_front();
                }
                let mut news = self.server.tick(&[], now);
                while self.mail.front().is_some_and(|(due, ..)| *due <= self.frame) {
                    let (_, by, from, mut said) = self.mail.pop_front().unwrap();
                    said.left.retain(|l| self.server.stand(by, from, l, now));
                    said.wrecks.retain(|id| self.server.wreck(by, from, *id, now));
                    self.pushed += said.left.len();
                    self.wrecked.extend(&said.wrecks);
                    news.add(News { by, ..said });
                }
                let (late, due) = (self.way * 2 + self.smooth, self.frame + self.way);
                let words = self.heard();
                for g in &mut self.games {
                    g.news.push_back((due, news.clone()));
                    if g.cut == 0 {
                        while g.news.front().is_some_and(|(due, _)| *due <= self.frame) {
                            let (_, news) = g.news.pop_front().unwrap();
                            g.hears(news, now);
                        }
                        g.heard = words.iter().filter(|(who, _)| *who != g.me).cloned().collect();
                    }
                    // Whoever takes the wheel starts from where they see it, and the others hear of that as late
                    // again; twice that when several take it before hearing of each other.
                    let back_m = if self.jumps { f32::INFINITY } else { late as f32 * 4.0 + 2.0 };
                    let heard = std::mem::take(&mut g.heard);
                    let mut e = g.frame(&heard, now, back_m);
                    g.heard = heard;
                    let says = std::mem::take(&mut g.says).into_iter().filter(|_| g.cut == 0);
                    self.mail.extend(says.map(|(from, news)| (due, g.me, from, news)));
                    if g.cut > 0 {
                        g.cut -= 1;
                        // The server goes on with a player's last word until their session is over.
                        e = g.told.back().filter(|_| !g.anew).cloned().unwrap_or_default();
                        if g.cut == 0 && g.anew {
                            self.arrivals += 1;
                            g.me = Uuid::from_u128(20 + self.arrivals);
                            g.news = VecDeque::from([(due, self.server.whole())]);
                        }
                    }
                    g.told.push_back(e);
                    if g.told.len() > 60 {
                        g.told.pop_front();
                    }
                }
            }
        }

        /// Every vehicle there is, and where.
        fn vehicles(&self) -> HashMap<u64, Vec3> {
            let mut all: HashMap<u64, Vec3> = self.server.left().iter().map(|l| (l.id, l.pos)).collect();
            all.extend(self.games.iter().filter_map(|g| g.told.back()).filter(|e| e.veh_claim > 0).map(|e| (e.veh_id, e.veh_pos)));
            all
        }
    }

    fn dice(seed: u64) -> impl FnMut(u64) -> usize {
        let mut dice = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        move |n| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice % n) as usize
        }
    }

    /// Three players fight over two vehicles at random, through the server and with everything arriving late.
    #[test]
    fn however_they_change_hands_there_is_one_of_each() {
        let mut pushed = 0;
        for seed in 1..=300u64 {
            let mut roll = dice(seed);
            let mut m = Match::start(1 + roll(8), roll(6), false);
            for _ in 0..400 {
                if roll(12) == 0 {
                    m.change(&mut roll);
                }
                if roll(80) == 0 {
                    m.clean_up(&mut roll);
                }
                if roll(25) == 0 {
                    m.push(&mut roll);
                }
                m.run(1);
                for g in &m.games {
                    assert!(g.world.len() <= 2, "seed {seed}: {} vehicles in one game", g.world.len());
                }
            }
            assert_eq!(m.settle(seed), 2, "seed {seed}");
            pushed += m.pushed;
        }
        assert!(pushed > 300, "{pushed}");
    }

    /// One after the other blows up in somebody's game, while lines break, and somebody brings another one.
    #[test]
    fn what_blew_up_stays_away() {
        let mut wrecked = 0;
        for seed in 1..=300u64 {
            let mut roll = dice(seed);
            let mut m = Match::start(1 + roll(8), roll(6), true);
            // Whoever comes anew after a while has not heard what became of theirs, and brings it back.
            let anew = roll(2) == 0;
            let broken = if anew { 200 } else { WRECKED_MS * 9 / 10 / Match::FRAME_MS };
            for _ in 0..800 {
                if roll(15) == 0 {
                    m.change(&mut roll);
                }
                if roll(60) == 0 {
                    m.blow_up(&mut roll);
                }
                if roll(120) == 0 && m.vehicles().len() < 2 {
                    m.bring(roll(3), roll(80) as f32);
                }
                if roll(150) == 0 {
                    let who = roll(3);
                    if m.games[who].cut == 0 {
                        m.games[who].lose_line(1 + roll(broken), anew && roll(2) == 0);
                    }
                }
                m.run(1);
            }
            m.run(200);
            m.settle(seed);
            let back = m.vehicles().into_keys().filter(|id| m.wrecked.contains(id)).count();
            assert!(back == 0 || anew, "seed {seed}");
            wrecked += m.wrecked.len();
        }
        assert!(wrecked > 600, "{wrecked}");
    }

    /// One of the players still has a version that does not number vehicles.
    #[test]
    fn there_is_one_of_each_with_an_old_version_among_them() {
        for seed in 1..=300u64 {
            let mut roll = dice(seed);
            let mut m = Match::start(1 + roll(8), roll(6), true);
            let own = (roll(2) == 0).then(|| at(80.0));
            let word = own.map_or_else(PeerExtState::default, |pos| PeerExtState { veh_pos: pos, ..ext(0, 0, BOGAN, OUTSIDE, 0.0) });
            m.old = Some(Old { who: Uuid::from_u128(9), word, told: VecDeque::new(), own, in_own: false, stands: false, changed: 0 });
            for _ in 0..600 {
                if roll(20) == 0 {
                    m.change(&mut roll);
                }
                if roll(40) == 0 {
                    m.change_old(&mut roll);
                }
                if roll(120) == 0 && m.vehicles().len() < 2 {
                    m.bring(roll(3), roll(80) as f32);
                }
                m.run(1);
            }
            m.old.as_mut().unwrap().stands = true;
            m.settle(seed);
        }
    }

    /// The same with lines that break for up to ten seconds, and sessions that end and start anew.
    #[test]
    fn when_the_lines_are_back_there_is_one_of_each_again() {
        for seed in 1..=300u64 {
            let mut roll = dice(seed);
            let mut m = Match::start(1 + roll(8), roll(6), true);
            for _ in 0..600 {
                if roll(15) == 0 {
                    m.change(&mut roll);
                }
                if roll(100) == 0 {
                    m.clean_up(&mut roll);
                }
                if roll(40) == 0 {
                    m.push(&mut roll);
                }
                if roll(150) == 0 {
                    let who = roll(3);
                    if m.games[who].cut == 0 {
                        m.games[who].lose_line(1 + roll(200), roll(2) == 0);
                    }
                }
                m.run(1);
            }
            m.run(200);
            assert_eq!(m.settle(seed), 2, "seed {seed}");
        }
    }
}
