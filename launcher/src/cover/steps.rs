//! The steps on the loading screen, each taken from what the join and the bridge have proved.

use crate::join::{BridgeStatus, Stage};
use std::time::{Duration, Instant};

/// Longer than a step normally takes: from here on the screen says how long it has been.
const SLOW: Duration = Duration::from_secs(15);

/// The step that is running; those before it are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Open,
    Connect,
    Scripts,
    World,
    Done,
}

/// `None` when there is no news. The game's window proves nothing here: shaders are prepared
/// in one of the same program, so the game counts as open once the bridge inside it answers.
pub fn proved(stage: Stage, bridge: Option<&BridgeStatus>) -> Option<Step> {
    match stage {
        Stage::Connect => {}
        Stage::InGame => return Some(Step::Done),
        _ => return Some(Step::Open),
    }
    let b = bridge?;
    match b.phase.as_str() {
        "connecting" | "lost" => Some(Step::Connect),
        "scripts" => Some(Step::Scripts),
        "world" => Some(Step::World),
        "playing" => Some(Step::Done),
        // Before 0.3.0 the scripts and the world cannot be told apart.
        "" if !b.connected => Some(Step::Connect),
        "" if !b.active => Some(Step::Scripts),
        "" => Some(Step::Done),
        _ => None,
    }
}

pub struct Progress {
    pub step: Step,
    since: Instant,
}

impl Progress {
    pub fn new(now: Instant) -> Self {
        Self { step: Step::Open, since: now }
    }

    /// True when another step runs now. A busy game misses a question now and then, so no news
    /// changes nothing.
    pub fn see(&mut self, step: Option<Step>, now: Instant) -> bool {
        let Some(step) = step.filter(|s| *s != self.step) else { return false };
        (self.step, self.since) = (step, now);
        true
    }

    /// The seconds the step has been running, once it is slow.
    pub fn slow_for(&self, now: Instant) -> Option<u64> {
        let run = now.saturating_duration_since(self.since);
        (self.step != Step::Done && run >= SLOW).then_some(run.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(phase: &str, connected: bool, active: bool) -> BridgeStatus {
        BridgeStatus { phase: phase.into(), connected, active, ..Default::default() }
    }

    #[test]
    fn every_phase_of_the_bridge_is_a_step() {
        let at = |b: &BridgeStatus| proved(Stage::Connect, Some(b));
        for (phase, want) in [
            ("connecting", Some(Step::Connect)),
            ("scripts", Some(Step::Scripts)),
            ("world", Some(Step::World)),
            ("playing", Some(Step::Done)),
            ("lost", Some(Step::Connect)),
            ("kicked", None),
            ("something newer", None),
        ] {
            assert_eq!(at(&bridge(phase, false, false)), want, "{phase}");
        }
        // 0.2.9 says only whether it is connected and in the world.
        assert_eq!(at(&bridge("", false, false)), Some(Step::Connect));
        assert_eq!(at(&bridge("", true, false)), Some(Step::Scripts));
        assert_eq!(at(&bridge("", true, true)), Some(Step::Done));
        // The character of the start screen, before any server.
        assert_eq!(at(&bridge("", false, true)), Some(Step::Connect));
    }

    #[test]
    fn the_game_is_open_only_when_the_bridge_answers_from_inside() {
        let left_over = bridge("playing", true, true);
        assert_eq!(proved(Stage::Game, Some(&left_over)), Some(Step::Open));
        assert_eq!(proved(Stage::Connect, None), None);
        assert_eq!(proved(Stage::InGame, None), Some(Step::Done));
    }

    #[test]
    fn a_missed_answer_changes_nothing_and_a_real_step_back_is_shown() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut p = Progress::new(start);
        assert!(!p.see(None, at(1)) && p.step == Step::Open);
        assert!(p.see(Some(Step::Scripts), at(20)));
        assert!(!p.see(None, at(22)) && p.step == Step::Scripts);
        // The connection was lost while the scripts loaded.
        assert!(p.see(Some(Step::Connect), at(30)));
        assert_eq!(p.step, Step::Connect);
    }

    #[test]
    fn only_a_slow_step_says_how_long_it_has_been() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut p = Progress::new(start);
        assert_eq!(p.slow_for(at(14)), None);
        assert_eq!(p.slow_for(at(15)), Some(15));
        // Preparing shaders ends the program once; the game is still being opened.
        p.see(Some(Step::Open), at(40));
        assert_eq!(p.slow_for(at(70)), Some(70));
        p.see(Some(Step::Connect), at(80));
        assert_eq!(p.slow_for(at(90)), None);
        p.see(Some(Step::Done), at(91));
        assert_eq!(p.slow_for(at(200)), None);
    }
}
