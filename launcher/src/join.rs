//! Joining a server, one stage after the other. The game and the network sit behind `Rig`.

use crate::servers::Live;
use rfo_shared::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Server,
    Files,
    Game,
    Connect,
    InGame,
}

/// `code` picks the explanation in the page; `detail` is shown as it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    pub code: &'static str,
    pub detail: String,
}

impl Failure {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeStatus {
    pub connected: bool,
    /// The player's character is in the world.
    pub active: bool,
    /// Absent before 0.2.7.
    pub rejected: String,
    /// `connecting`, `scripts`, `world`, `playing`, `lost` or `kicked`. Empty before 0.3.0.
    pub phase: String,
    /// The server the player picked inside the game, to be joined once it has closed. Empty: none.
    pub next: String,
}

impl BridgeStatus {
    /// In the world with the server's scripts. The character may have been there before the server was.
    fn is_in(&self) -> bool {
        self.connected && self.active && self.phase != "scripts"
    }

    /// The server's no is final: the bridge does not try again by itself. Before 0.3.0 it never said so.
    fn turned_away(&self) -> bool {
        self.phase == "kicked" || self.phase.is_empty() && !self.rejected.is_empty()
    }
}

pub trait Rig {
    fn query(&self) -> Live;
    fn game_running(&self) -> bool;
    fn install(&mut self) -> Result<(), Failure>;
    fn start(&mut self) -> Result<(), Failure>;
    /// VODKA's window, where the player presses Play. False when there is none to wait for.
    fn starter_open(&self) -> bool;
    fn bridge(&self) -> Option<BridgeStatus>;
    /// The player pressed Cancel.
    fn cancelled(&self) -> bool;
    /// Waits about a second. False when the player cancelled.
    fn wait(&self) -> bool;
    /// `slow` means the stage takes longer than it normally does.
    fn report(&self, stage: Stage, slow: bool);
}

#[derive(Debug, Clone, PartialEq)]
pub enum End {
    /// The player was in the server and closed the game.
    Left,
    Cancelled,
    Failed(Failure),
}

/// Starting VODKA takes a moment before its window counts as open.
const STARTER_GRACE: u32 = 15;
/// Shaders may be prepared before mods load, so this is a hint and not an error.
const SLOW_CONNECT: u32 = 180;

pub fn run(rig: &mut dyn Rig) -> End {
    match steps(rig) {
        Ok(end) => end,
        Err(failure) => End::Failed(failure),
    }
}

fn steps(rig: &mut dyn Rig) -> Result<End, Failure> {
    rig.report(Stage::Server, false);
    let live = rig.query();
    if rig.cancelled() {
        return Ok(End::Cancelled);
    }
    if !live.online {
        return Err(Failure::new("E01", ""));
    }
    if let Some(info) = &live.info {
        if info.protocol != PROTOCOL_VERSION {
            return Err(Failure::new("E02", format!("server {} / launcher {PROTOCOL_VERSION}", info.protocol)));
        }
        if info.max_players > 0 && info.players.len() >= info.max_players {
            return Err(Failure::new("E07", format!("{}/{}", info.players.len(), info.max_players)));
        }
    }

    rig.report(Stage::Files, false);
    if rig.game_running() {
        return Err(Failure::new("E08", ""));
    }
    rig.install()?;
    // The last moment to stop: from here on the game opens and joins.
    if rig.cancelled() {
        return Ok(End::Cancelled);
    }

    rig.report(Stage::Game, false);
    rig.start()?;
    'game: loop {
        let mut waited = 0u32;
        while !rig.game_running() {
            if waited > STARTER_GRACE && !rig.starter_open() {
                return Err(Failure::new("E09", ""));
            }
            if !rig.wait() {
                return Ok(End::Cancelled);
            }
            waited += 1;
        }

        rig.report(Stage::Connect, false);
        let mut answered = false;
        waited = 0;
        loop {
            match rig.bridge() {
                Some(b) if b.is_in() => break 'game,
                Some(b) if b.turned_away() => return Err(Failure::new("E10", b.rejected)),
                answer => answered |= answer.is_some(),
            }
            if !rig.game_running() {
                if !answered && rig.starter_open() {
                    // VODKA prepares shaders with the same program before the game itself.
                    rig.report(Stage::Game, false);
                    continue 'game;
                }
                return Err(Failure::new("E11", ""));
            }
            if !rig.wait() {
                return Ok(End::Cancelled);
            }
            waited += 1;
            if waited == SLOW_CONNECT {
                rig.report(Stage::Connect, true);
            }
        }
    }

    rig.report(Stage::InGame, false);
    let mut connected = true;
    while rig.game_running() {
        // A busy game may miss one question; only an answer changes the state.
        if let Some(b) = rig.bridge() {
            if b.connected != connected {
                connected = b.connected;
                rig.report(Stage::InGame, !connected);
            }
        }
        if !rig.wait() {
            return Ok(End::Cancelled);
        }
    }
    Ok(End::Left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::ServerDetails;
    use std::cell::{Cell, RefCell};

    /// Time is the number of `wait` calls.
    struct Fake {
        live: Live,
        now: Cell<u32>,
        already_running: bool,
        starts_at: u32,
        ends_at: u32,
        starter_until: u32,
        cancel_at: u32,
        bridge: fn(u32) -> Option<BridgeStatus>,
        seen: RefCell<Vec<(Stage, bool)>>,
        calls: Vec<&'static str>,
    }

    impl Default for Fake {
        fn default() -> Self {
            let info = ServerDetails { protocol: PROTOCOL_VERSION, max_players: 32, ..Default::default() };
            Self {
                live: Live { known: true, online: true, ping_ms: 20, info: Some(info) },
                now: Cell::new(0),
                already_running: false,
                starts_at: 30,
                ends_at: 100,
                starter_until: u32::MAX,
                cancel_at: u32::MAX,
                bridge: |t| (t >= 40).then(|| BridgeStatus { connected: true, active: t >= 45, ..Default::default() }),
                seen: Default::default(),
                calls: vec![],
            }
        }
    }

    impl Rig for Fake {
        fn query(&self) -> Live {
            self.live.clone()
        }
        fn game_running(&self) -> bool {
            self.already_running || (self.calls.contains(&"start") && (self.starts_at..self.ends_at).contains(&self.now.get()))
        }
        fn install(&mut self) -> Result<(), Failure> {
            self.calls.push("install");
            Ok(())
        }
        fn start(&mut self) -> Result<(), Failure> {
            self.calls.push("start");
            Ok(())
        }
        fn starter_open(&self) -> bool {
            self.now.get() < self.starter_until
        }
        fn bridge(&self) -> Option<BridgeStatus> {
            (self.bridge)(self.now.get())
        }
        fn cancelled(&self) -> bool {
            self.now.get() >= self.cancel_at
        }
        fn wait(&self) -> bool {
            self.now.set(self.now.get() + 1);
            assert!(self.now.get() < 10_000, "never ends");
            !self.cancelled()
        }
        fn report(&self, stage: Stage, slow: bool) {
            self.seen.borrow_mut().push((stage, slow));
        }
    }

    fn code(rig: &mut Fake) -> &'static str {
        match run(rig) {
            End::Failed(f) => f.code,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_normal_join_goes_through_every_stage() {
        let mut rig = Fake::default();
        assert_eq!(run(&mut rig), End::Left);
        assert_eq!(rig.calls, ["install", "start"]);
        let stages: Vec<_> = rig.seen.borrow().iter().map(|s| s.0).collect();
        assert_eq!(stages, [Stage::Server, Stage::Files, Stage::Game, Stage::Connect, Stage::InGame]);
    }

    #[test]
    fn a_connected_game_that_still_loads_is_not_in_the_world() {
        let loading: fn(u32) -> Option<BridgeStatus> = |_| Some(BridgeStatus { connected: true, ..Default::default() });
        let mut rig = Fake { bridge: loading, cancel_at: 60, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Cancelled);
        assert_eq!(rig.seen.borrow().last(), Some(&(Stage::Connect, false)));
    }

    #[test]
    fn a_join_cancelled_before_the_game_starts_does_not_start_it() {
        for online in [true, false] {
            let live = Live { online, ..Fake::default().live };
            let mut rig = Fake { live, cancel_at: 0, ..Fake::default() };
            assert_eq!(run(&mut rig), End::Cancelled);
            assert!(rig.calls.is_empty());
        }
    }

    #[test]
    fn a_character_without_the_servers_scripts_is_not_in_yet() {
        // The server came up after the game had loaded, and the connection broke once while the scripts were sent.
        let late: fn(u32) -> Option<BridgeStatus> = |t| {
            let (phase, connected) = match t {
                0..40 => ("connecting", false),
                40..50 => ("scripts", true),
                50..55 => ("lost", false),
                55..60 => ("scripts", true),
                _ => ("playing", true),
            };
            Some(BridgeStatus { connected, active: true, phase: phase.into(), ..Default::default() })
        };
        let mut rig = Fake { bridge: late, cancel_at: 60, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Cancelled);
        assert_eq!(rig.seen.borrow().last(), Some(&(Stage::Connect, false)));
        let mut rig = Fake { bridge: late, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Left);
        assert_eq!(rig.seen.borrow()[4..], [(Stage::InGame, false)]);
    }

    #[test]
    fn a_refusal_the_bridge_tries_again_after_does_not_end_the_join() {
        let database_late: fn(u32) -> Option<BridgeStatus> = |t| {
            Some(match t {
                0..60 => BridgeStatus { phase: "connecting".into(), rejected: "not ready".into(), ..Default::default() },
                _ => BridgeStatus { phase: "playing".into(), connected: true, active: true, ..Default::default() },
            })
        };
        assert_eq!(run(&mut Fake { bridge: database_late, ..Fake::default() }), End::Left);
        assert_eq!(code(&mut Fake { bridge: database_late, ends_at: 55, ..Fake::default() }), "E11");
    }

    #[test]
    fn a_server_that_cannot_be_joined_touches_no_files() {
        let info = |protocol, players| {
            Some(ServerDetails { protocol, players: vec![String::new(); players], max_players: 2, ..Default::default() })
        };
        for (online, info, want) in [
            (false, None, "E01"),
            (true, info(PROTOCOL_VERSION + 1, 0), "E02"),
            (true, info(PROTOCOL_VERSION, 2), "E07"),
        ] {
            let mut rig = Fake { live: Live { known: true, online, ping_ms: 1, info }, ..Fake::default() };
            assert_eq!(code(&mut rig), want);
            assert!(rig.calls.is_empty());
        }
        let mut rig = Fake { already_running: true, ..Fake::default() };
        assert_eq!(code(&mut rig), "E08");
        assert!(rig.calls.is_empty());
    }

    #[test]
    fn a_server_without_the_info_answer_can_still_be_joined() {
        let mut rig = Fake { live: Live { known: true, online: true, ping_ms: 1, info: None }, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Left);
    }

    #[test]
    fn what_goes_wrong_after_the_start_is_told_apart() {
        assert_eq!(code(&mut Fake { starts_at: 9_000, starter_until: 5, ..Fake::default() }), "E09");
        let answers: fn(u32) -> Option<BridgeStatus> = |_| Some(BridgeStatus::default());
        assert_eq!(code(&mut Fake { ends_at: 35, bridge: answers, ..Fake::default() }), "E11");
        assert_eq!(code(&mut Fake { ends_at: 35, starter_until: 33, ..Fake::default() }), "E11");
        let refused: fn(u32) -> Option<BridgeStatus> =
            |_| Some(BridgeStatus { rejected: "Banned: x".into(), ..Default::default() });
        assert_eq!(run(&mut Fake { bridge: refused, ..Fake::default() }), End::Failed(Failure::new("E10", "Banned: x")));
        // It does not try again, so waiting on would never end.
        let kicked: fn(u32) -> Option<BridgeStatus> = |_| Some(BridgeStatus { phase: "kicked".into(), ..Default::default() });
        assert_eq!(code(&mut Fake { bridge: kicked, ends_at: u32::MAX, ..Fake::default() }), "E10");
        assert_eq!(run(&mut Fake { starts_at: 9_000, cancel_at: 50, ..Fake::default() }), End::Cancelled);
    }

    #[test]
    fn preparing_shaders_is_not_taken_for_a_closed_game() {
        // The program ends once without the bridge ever answering, and VODKA stays open.
        let mut rig = Fake { ends_at: 35, cancel_at: 60, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Cancelled);
        let stages: Vec<_> = rig.seen.borrow().iter().map(|s| s.0).collect();
        assert_eq!(stages[2..], [Stage::Game, Stage::Connect, Stage::Game]);
    }

    #[test]
    fn a_silent_bridge_and_a_lost_connection_are_shown() {
        let mut rig = Fake { bridge: |_| None, ends_at: 400, starter_until: 50, ..Fake::default() };
        assert_eq!(code(&mut rig), "E11");
        assert!(rig.seen.borrow().contains(&(Stage::Connect, true)));

        let flaky: fn(u32) -> Option<BridgeStatus> =
            |t| Some(BridgeStatus { connected: !(50..60).contains(&t), active: true, ..Default::default() });
        let mut rig = Fake { bridge: flaky, ..Fake::default() };
        assert_eq!(run(&mut rig), End::Left);
        let tail = rig.seen.borrow()[4..].to_vec();
        assert_eq!(tail, [(Stage::InGame, false), (Stage::InGame, true), (Stage::InGame, false)]);
    }
}
