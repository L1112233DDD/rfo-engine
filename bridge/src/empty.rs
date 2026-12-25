//! PvP in an empty world: whoever and whatever the story has around the player is deleted, and what one of its scripts
//! holds on to is only put out of the way. At the end everything is as the story would have it.
//!
//! No game calls here: `World` answers for the game, see vicehook/empty_world.rs.

pub type Entity = [u64; 2];

/// Deleting costs the game the most; the rest are out of the way until it is their turn.
const DELETES_AT_ONCE: usize = 5;

pub trait World {
    fn exists(&mut self, it: Entity) -> bool;
    /// A script of the story holds on to it, or somebody sits in it.
    fn has_to_stay(&mut self, it: Entity) -> bool;
    /// False when it is still there afterwards.
    fn delete(&mut self, it: Entity) -> bool;
    /// Back to the game, which removes it when it likes.
    fn release(&mut self, it: Entity);
    /// How it can still be noticed, one bit each: seen, heard, run into.
    fn noticed(&mut self, it: Entity) -> u8;
    fn set(&mut self, it: Entity, ways: u8, on: bool);
}

pub trait People: World {
    /// Whether police and everyone else leave this character alone.
    fn set_untouchable(&mut self, me: Entity, on: bool);
    fn fights(&mut self, it: Entity, me: Entity) -> bool;
    fn end_fight(&mut self, it: Entity);
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    pub deleted: usize,
    pub hidden: usize,
}

/// Keeps one kind of them away: the people and animals, or the vehicles.
#[derive(Default)]
pub struct Cleaner {
    seen: Vec<Entity>,
    /// With the ways it could be noticed before. Only those come back: a script may have hidden it itself.
    hidden: Vec<(Entity, u8)>,
    /// The game would not delete them; no script asked for them either, so they go back to the game at the end.
    stuck: Vec<Entity>,
}

impl Cleaner {
    /// `all` is everything there is of the kind, and `ours` tells what of it belongs to the players.
    pub fn clear(&mut self, all: &[Entity], ours: &dyn Fn(Entity) -> bool, world: &mut dyn World) -> Cleared {
        self.hidden.retain(|&(it, before)| {
            // Another player's body is there before it is known to be theirs, and the player can become anyone.
            let is_ours = ours(it);
            if is_ours && world.exists(it) {
                world.set(it, before, true);
            }
            !is_ours && world.exists(it)
        });
        let (mut tried, mut deleted) = (0, 0);
        // The game takes a vehicle away a moment after it was told to: gone by now is deleted, and no longer kept track of.
        let before = self.stuck.len();
        self.stuck.retain(|&it| world.exists(it));
        deleted += before - self.stuck.len();
        // Those that did not go at the first try come last: they are not to use up what can be deleted at one look.
        let waiting = |it: &Entity| self.stuck.contains(it);
        let (late, first): (Vec<Entity>, Vec<Entity>) = all.iter().copied().filter(|&it| !ours(it)).partition(waiting);
        for it in first.into_iter().chain(late) {
            if !world.exists(it) {
                continue;
            }
            // What was not there a moment ago is only put out of the way: the game may still be putting it together.
            if self.seen.contains(&it) && tried < DELETES_AT_ONCE && !world.has_to_stay(it) {
                tried += 1;
                if world.delete(it) {
                    deleted += 1;
                    self.hidden.retain(|h| h.0 != it);
                    continue;
                }
                if !self.stuck.contains(&it) {
                    self.stuck.push(it);
                }
            }
            // At every look: its script may show it again, and does not mean to have it hidden then.
            let ways = world.noticed(it);
            if ways != 0 {
                world.set(it, ways, false);
            }
            match self.hidden.iter_mut().find(|h| h.0 == it) {
                Some(h) => h.1 |= ways,
                None => self.hidden.push((it, ways)),
            }
        }
        self.seen = all.to_vec();
        Cleared { deleted, hidden: self.hidden.len() }
    }

    /// How many the game has not deleted yet.
    pub fn stuck(&self) -> usize {
        self.stuck.len()
    }

    pub fn hidden(&self) -> impl Iterator<Item = Entity> + '_ {
        self.hidden.iter().map(|h| h.0)
    }

    /// Everything back to how the story had it.
    pub fn bring_back(&mut self, world: &mut dyn World) {
        for (it, before) in std::mem::take(&mut self.hidden) {
            if world.exists(it) {
                world.set(it, before, true);
            }
        }
        for it in std::mem::take(&mut self.stuck) {
            if world.exists(it) {
                world.release(it);
            }
        }
        self.seen.clear();
    }
}

/// Nobody of the story goes for the player: being out of sight does not stop anyone from shooting.
#[derive(Default)]
pub struct Truce {
    /// Characters of the player nobody may go for.
    untouchable: Vec<Entity>,
    fighting: Vec<Entity>,
}

impl Truce {
    /// Returns those of the hidden ones who have just been found fighting the player.
    pub fn keep(&mut self, hidden: impl Iterator<Item = Entity>, me: Entity, game: &mut dyn People) -> Vec<Entity> {
        // At every look: a script of the story can take it back at any time.
        game.set_untouchable(me, true);
        if !self.untouchable.contains(&me) {
            self.untouchable.push(me);
        }
        let before = std::mem::take(&mut self.fighting);
        self.fighting = hidden.filter(|&it| game.fights(it, me)).collect();
        for &it in &self.fighting {
            game.end_fight(it);
        }
        self.fighting.iter().copied().filter(|it| !before.contains(it)).collect()
    }

    pub fn end(&mut self, game: &mut dyn People) {
        for me in std::mem::take(&mut self.untouchable) {
            if game.exists(me) {
                game.set_untouchable(me, false);
            }
        }
        self.fighting.clear();
    }
}

/// One of the game's switches that stays off while the world is empty.
#[derive(Clone, Copy, Default)]
pub struct Switch {
    /// Whether it has to be on at the end; `None` while nobody has touched it.
    on_again: Option<bool>,
}

impl Switch {
    /// `on` is how it is now, if that can be told. True when it has to be switched off.
    pub fn keep_off(&mut self, on: Option<bool>) -> bool {
        let is_on = on.unwrap_or(true);
        // Found on later, somebody else has switched it on since.
        self.on_again = Some(self.on_again.unwrap_or(false) || is_on);
        is_on
    }

    /// True when it has to be switched on.
    pub fn give_back(&mut self) -> bool {
        self.on_again.take().unwrap_or(false)
    }
}

/// One of the game's amounts, from none to all of it, that stays at none while the world is empty.
#[derive(Clone, Copy, Default)]
pub struct Amount {
    /// How much the story wanted last; `None` while it was none by itself.
    again: Option<f32>,
}

impl Amount {
    /// `now` is how much it is, if that can be told. True when it has to be put to none.
    pub fn keep_at_none(&mut self, now: Option<f32>) -> bool {
        let now = now.filter(|n| (0.0..=1.0).contains(n)).unwrap_or(1.0);
        if now > 0.0 {
            self.again = Some(now);
        }
        now > 0.0
    }

    /// How much it has to be again, if anybody has touched it.
    pub fn give_back(&mut self) -> Option<f32> {
        self.again.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Entity = [1, 0];
    const GUARD: Entity = [50, 0];
    const SEEN: u8 = 1;
    const HEARD: u8 = 2;
    const SOLID: u8 = 4;
    const ALL: u8 = SEEN | HEARD | SOLID;

    #[derive(Clone)]
    struct Someone {
        it: Entity,
        /// Held by a script of the story.
        held: bool,
        /// The game does not delete them.
        stays: bool,
        /// The game deletes them a moment after it was told to.
        goes_later: bool,
        told_to_go: bool,
        /// Fights whoever may be fought; `stubborn` goes on even when told to stop.
        hostile: bool,
        stubborn: bool,
        fighting: bool,
        ways: u8,
        released: bool,
    }

    fn passer_by(n: u64) -> Someone {
        Someone {
            it: [n, 0],
            held: false,
            stays: false,
            goes_later: false,
            told_to_go: false,
            hostile: false,
            stubborn: false,
            fighting: false,
            ways: ALL,
            released: false,
        }
    }

    fn guard() -> Someone {
        Someone { it: GUARD, held: true, hostile: true, fighting: true, ..passer_by(0) }
    }

    #[derive(Default)]
    struct Town {
        people: Vec<Someone>,
        /// How often each character was made untouchable, and how often that was taken back.
        untouchable: Vec<(Entity, u32, u32)>,
        ended: u32,
        calls: u32,
    }

    #[derive(Default)]
    struct Game {
        cleaner: Cleaner,
        truce: Truce,
    }

    impl Town {
        fn with(people: Vec<Someone>) -> Self {
            Self { people, ..Self::default() }
        }
        fn get(&mut self, it: Entity) -> Option<&mut Someone> {
            self.people.iter_mut().find(|p| p.it == it)
        }
        fn is_untouchable(&self, me: Entity) -> bool {
            self.untouchable.iter().any(|&(it, on, off)| it == me && on > 0 && off == 0)
        }
        /// What the game does between two looks.
        fn live(&mut self, me: Entity) {
            let safe = self.is_untouchable(me);
            self.people.retain(|p| !p.told_to_go);
            for p in &mut self.people {
                p.fighting = p.hostile && (!safe || p.fighting && p.stubborn);
            }
        }
        fn attackers(&self) -> usize {
            self.people.iter().filter(|p| p.fighting).count()
        }
        /// Those the player still notices in any way.
        fn around(&self) -> usize {
            self.people.iter().filter(|p| p.it != ME && p.ways != 0).count()
        }
        fn look(&mut self, game: &mut Game, me: Entity) -> (Cleared, Vec<Entity>) {
            let all: Vec<Entity> = self.people.iter().map(|p| p.it).collect();
            let cleared = game.cleaner.clear(&all, &|it| it == me, self);
            let fighters = game.truce.keep(game.cleaner.hidden(), me, self);
            self.live(me);
            (cleared, fighters)
        }
        fn end(&mut self, game: &mut Game) {
            game.cleaner.bring_back(self);
            game.truce.end(self);
        }
    }

    impl World for Town {
        fn exists(&mut self, it: Entity) -> bool {
            it == ME || self.get(it).is_some()
        }
        fn has_to_stay(&mut self, it: Entity) -> bool {
            self.get(it).is_some_and(|p| p.held)
        }
        fn delete(&mut self, it: Entity) -> bool {
            // As the bridge does it: whoever is deleted is claimed first.
            let stays = self.get(it).is_some_and(|p| {
                p.held = true;
                p.told_to_go = p.goes_later;
                p.stays || p.goes_later
            });
            if !stays {
                self.people.retain(|p| p.it != it);
            }
            !stays
        }
        fn release(&mut self, it: Entity) {
            if let Some(p) = self.get(it) {
                (p.held, p.released) = (false, true);
            }
        }
        fn noticed(&mut self, it: Entity) -> u8 {
            self.get(it).map_or(0, |p| p.ways)
        }
        fn set(&mut self, it: Entity, ways: u8, on: bool) {
            self.calls += 1;
            if let Some(p) = self.get(it) {
                p.ways = if on { p.ways | ways } else { p.ways & !ways };
            }
        }
    }

    impl People for Town {
        fn set_untouchable(&mut self, me: Entity, on: bool) {
            let at = self.untouchable.iter().position(|u| u.0 == me).unwrap_or_else(|| {
                self.untouchable.push((me, 0, 0));
                self.untouchable.len() - 1
            });
            let (_, ons, offs) = &mut self.untouchable[at];
            if on { *ons += 1 } else { *offs += 1 }
        }
        fn fights(&mut self, it: Entity, _me: Entity) -> bool {
            self.get(it).is_some_and(|p| p.fighting)
        }
        fn end_fight(&mut self, it: Entity) {
            self.ended += 1;
            if let Some(p) = self.get(it) {
                p.fighting = false;
            }
        }
    }

    #[test]
    fn a_hidden_guard_of_the_story_does_not_go_on_shooting() {
        let (mut game, mut town) = (Game::default(), Town::with(vec![guard()]));
        town.look(&mut game, ME);
        town.look(&mut game, ME);
        assert_eq!((town.around(), town.attackers()), (0, 0));
        // Back in the story they are who they were, and the player is fair game again.
        town.end(&mut game);
        town.live(ME);
        assert_eq!((town.around(), town.attackers()), (1, 1));
        for _ in 0..5 {
            town.end(&mut game);
        }
        assert_eq!(town.untouchable[0].2, 1, "taken back once: the story may want it later");
    }

    #[test]
    fn someone_who_will_not_let_go_has_their_fight_ended_at_the_first_look() {
        let (mut game, mut town) = (Game::default(), Town::with(vec![Someone { stubborn: true, ..guard() }]));
        let told: Vec<Vec<Entity>> = (0..5).map(|_| town.look(&mut game, ME).1).collect();
        assert_eq!((town.attackers(), town.ended), (0, 1));
        assert_eq!(told.concat(), [GUARD], "reported once");
    }

    #[test]
    fn nobody_is_around_after_the_first_look_even_in_a_crowd() {
        const CROWD: usize = 35;
        let crowd = |n: usize| (0..n as u64).map(|i| passer_by(100 + i)).collect::<Vec<_>>();
        let (mut game, mut town) = (Game::default(), Town::with(crowd(CROWD)));
        let first = town.look(&mut game, ME).0;
        assert_eq!((first, town.around()), (Cleared { deleted: 0, hidden: CROWD }, 0), "still being put together");
        let second = town.look(&mut game, ME).0;
        assert_eq!((second.deleted, town.people.len()), (DELETES_AT_ONCE, CROWD - DELETES_AT_ONCE));
        for _ in 0..CROWD / DELETES_AT_ONCE {
            town.look(&mut game, ME);
            assert_eq!(town.around(), 0);
        }
        assert!(town.people.is_empty());
        // Someone who turns up later is gone as fast.
        town.people = crowd(1);
        assert_eq!((town.look(&mut game, ME).0, town.around()), (Cleared { deleted: 0, hidden: 1 }, 0));
        assert_eq!(town.look(&mut game, ME).0, Cleared { deleted: 1, hidden: 0 });
    }

    /// Seen on the game, 25 Dec 2026: every vehicle of the traffic is still there right after DELETE_VEHICLE.
    #[test]
    fn what_the_game_deletes_a_moment_later_counts_as_deleted_and_is_not_kept_track_of() {
        let (mut game, mut town) = (Game::default(), Town::default());
        let mut deleted = 0;
        for n in 0..200 {
            town.people.push(Someone { goes_later: true, ..passer_by(100 + n) });
            deleted += town.look(&mut game, ME).0.deleted;
            assert_eq!(town.around(), 0);
            assert!(game.cleaner.stuck() <= 2, "{} kept track of after {n}", game.cleaner.stuck());
        }
        deleted += town.look(&mut game, ME).0.deleted;
        deleted += town.look(&mut game, ME).0.deleted;
        assert_eq!((deleted, game.cleaner.stuck(), town.people.len()), (200, 0, 0));
    }

    #[test]
    fn those_the_game_will_not_delete_do_not_keep_the_others_from_going() {
        let mut people: Vec<Someone> = (0..DELETES_AT_ONCE as u64 + 1).map(|n| Someone { stays: true, ..passer_by(50 + n) }).collect();
        people.push(passer_by(99));
        let (mut game, mut town) = (Game::default(), Town::with(people));
        for _ in 0..4 {
            town.look(&mut game, ME);
        }
        assert!(town.get([99, 0]).is_none(), "the one that can go is gone");
        assert_eq!((town.people.len(), town.around()), (DELETES_AT_ONCE + 1, 0));
    }

    #[test]
    fn someone_the_game_will_not_delete_is_hidden_at_once_and_given_back_at_the_end() {
        let stays = Someone { stays: true, ..passer_by(7) };
        let (mut game, mut town) = (Game::default(), Town::with(vec![stays, guard()]));
        town.look(&mut game, ME);
        assert_eq!(town.look(&mut game, ME).0, Cleared { deleted: 0, hidden: 2 });
        assert_eq!(town.around(), 0);
        town.end(&mut game);
        assert_eq!(town.people.iter().map(|p| (p.ways, p.held, p.released)).collect::<Vec<_>>(), [
            (ALL, false, true),
            (ALL, true, false),
        ]);
    }

    #[test]
    fn what_the_story_had_hidden_itself_stays_hidden_afterwards() {
        let (mut game, mut town) = (Game::default(), Town::with(vec![Someone { ways: SOLID, ..guard() }]));
        for _ in 0..3 {
            town.look(&mut game, ME);
        }
        assert_eq!((town.around(), town.calls), (0, 1), "told once, not at every look");
        town.end(&mut game);
        assert_eq!(town.people[0].ways, SOLID);

        // Its script shows it in the meantime: out of the way again, and seen at the end.
        for _ in 0..2 {
            town.look(&mut game, ME);
        }
        town.people[0].ways |= SEEN;
        town.look(&mut game, ME);
        assert_eq!(town.around(), 0);
        town.end(&mut game);
        assert_eq!(town.people[0].ways, SEEN | SOLID);
    }

    #[test]
    fn whoever_turns_out_to_be_a_player_is_there_again() {
        let (mut game, mut town) = (Game::default(), Town::with(vec![guard(), Someone { it: ME, ..passer_by(1) }]));
        town.look(&mut game, ME);
        town.look(&mut game, ME);
        assert_eq!(town.people[1].ways, ALL);
        // The player becomes the guard.
        town.look(&mut game, GUARD);
        assert!(town.people[0].ways == ALL && town.is_untouchable(GUARD));
        // A friend's new body was in the street a moment before it was theirs.
        let friend = [9, 0];
        town.people.push(Someone { it: friend, held: true, ..passer_by(9) });
        town.look(&mut game, ME);
        town.look(&mut game, ME);
        assert_eq!(town.people.last().unwrap().ways, 0);
        let all: Vec<Entity> = town.people.iter().map(|p| p.it).collect();
        game.cleaner.clear(&all, &|it| it == ME || it == friend, &mut town);
        assert_eq!(town.people.last().unwrap().ways, ALL);
        town.end(&mut game);
        assert!(town.untouchable.iter().all(|&(_, _, off)| off == 1) && town.untouchable.len() == 2);
    }

    #[test]
    fn a_car_with_somebody_in_it_is_out_of_the_way_until_it_is_empty() {
        let car = Someone { held: true, ..passer_by(3) };
        let (mut game, mut town) = (Game::default(), Town::with(vec![car]));
        town.look(&mut game, ME);
        assert_eq!(town.look(&mut game, ME).0, Cleared { deleted: 0, hidden: 1 });
        town.people[0].held = false;
        assert_eq!(town.look(&mut game, ME).0, Cleared { deleted: 1, hidden: 0 });
        assert!(town.people.is_empty());
    }

    #[test]
    fn a_switch_is_left_the_way_the_story_wants_it() {
        // On, and it can be told.
        let mut s = Switch::default();
        assert!(s.keep_off(Some(true)) && !s.keep_off(Some(false)) && s.give_back());
        assert!(!s.give_back(), "once");
        // The story had it off already.
        assert!(!s.keep_off(Some(false)) && !s.keep_off(Some(false)) && !s.give_back());
        // It was off, and the story switched it on in the meantime.
        assert!(!s.keep_off(Some(false)) && s.keep_off(Some(true)) && !s.keep_off(Some(false)) && s.give_back());
        // Nothing can be told about it: off again and again, and on at the end as the game has it by itself.
        assert!(s.keep_off(None) && s.keep_off(None) && s.give_back());
    }

    #[test]
    fn an_amount_comes_back_as_the_story_wanted_it_last() {
        let mut a = Amount::default();
        assert!(a.keep_at_none(Some(0.9)) && !a.keep_at_none(Some(0.0)));
        assert_eq!((a.give_back(), a.give_back()), (Some(0.9), None));
        // The story wanted none itself.
        assert!(!a.keep_at_none(Some(0.0)));
        assert_eq!(a.give_back(), None);
        // It changed its mind twice in the meantime.
        assert!(a.keep_at_none(Some(1.0)) && a.keep_at_none(Some(0.3)) && a.keep_at_none(Some(0.5)));
        assert_eq!(a.give_back(), Some(0.5));
        // Nothing can be told about it, or what is there makes no sense: all of it, as the game has it by itself.
        assert!(a.keep_at_none(None) && a.keep_at_none(None));
        assert_eq!(a.give_back(), Some(1.0));
        assert!(a.keep_at_none(Some(f32::NAN)) && a.keep_at_none(Some(-3.0)) && a.keep_at_none(Some(1e9)));
        assert_eq!(a.give_back(), Some(1.0));
    }
}
