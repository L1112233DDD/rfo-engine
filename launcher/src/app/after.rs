//! What follows once the game has closed: the server list, another server, or why it ended.

use crate::join::{BridgeStatus, End, Failure};
use crate::servers::{parse_target, Book};

const MAX_REASON: usize = 300;

/// What the bridge said that still matters when it can no longer be asked.
#[derive(Debug, Default)]
pub struct Heard {
    /// The server the player picked inside the game.
    next: Option<String>,
    /// Why the server refused or removed the player, who has not been let in again since.
    refused: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum After {
    List,
    Join(String),
    Show(Failure),
}

impl Heard {
    pub fn hear(&mut self, b: &BridgeStatus) {
        // The bridge stops saying it after it was read once, which takes nothing back.
        if !b.next.is_empty() {
            self.next = Some(b.next.clone());
        }
        // Before 0.3.0 there is only the reason; it is emptied when the server lets the player in.
        let refused = b.phase == "kicked" || !b.rejected.is_empty();
        self.refused = refused.then(|| b.rejected.chars().filter(|c| !c.is_control()).take(MAX_REASON).collect());
    }

    /// The picked server, once. Only a saved one: a server's scripts run in the game that names it.
    pub fn next(&mut self, saved: &Book) -> Option<String> {
        parse_target(&self.next.take()?).filter(|addr| saved.get(addr).is_some())
    }

    /// `running`: a join can end while its game is still open. The picked server waits until it has closed.
    pub fn after(&mut self, end: End, running: bool, saved: &Book) -> After {
        if end == End::Cancelled {
            *self = Self::default();
            return After::List;
        }
        if let Some(addr) = if running { None } else { self.next(saved) } {
            return After::Join(addr);
        }
        match (end, self.refused.take()) {
            (End::Left, Some(why)) => After::Show(Failure::new("E13", why)),
            // The game closed before the join itself heard of it.
            (End::Failed(f), Some(why)) if f.code == "E11" => After::Show(Failure::new("E10", why)),
            (End::Failed(f), _) => After::Show(f),
            (End::Left | End::Cancelled, _) => After::List,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved() -> Book {
        let mut book = Book::default();
        book.save("one.example:30120", "One", true);
        book.joined("two.example:30120", 5);
        book
    }

    fn heard(answers: &[&str]) -> Heard {
        let mut h = Heard::default();
        for a in answers {
            h.hear(&serde_json::from_str(a).unwrap());
        }
        h
    }

    const PLAYING: &str = r#"{"connected":true,"role":"player","active":true,"rejected":"","phase":"playing","next":""}"#;
    const PICKED: &str = r#"{"connected":true,"active":true,"phase":"playing","next":"two.example:30120"}"#;

    #[test]
    fn a_server_picked_in_the_game_is_joined_once_after_it_closed() {
        let two = || After::Join("two.example:30120".into());
        assert_eq!(heard(&[PLAYING, PICKED]).after(End::Left, false, &saved()), two());
        assert_eq!(heard(&[PICKED, PLAYING]).after(End::Left, false, &saved()), two(), "read once is enough");

        // Picked before the character was in the world, so the join itself failed.
        let mut h = heard(&[r#"{"phase":"world","connected":true,"next":"two.example:30120"}"#]);
        assert_eq!(h.after(End::Failed(Failure::new("E11", "")), false, &saved()), two());
        // The server it leads to does not answer: that is shown, and nothing is tried again.
        let dead = Failure::new("E01", "");
        assert_eq!(h.after(End::Failed(dead.clone()), false, &saved()), After::Show(dead));
        assert_eq!(h.next(&saved()), None);
    }

    #[test]
    fn a_pick_waits_for_the_game_to_close() {
        let mut h = heard(&[r#"{"phase":"kicked","rejected":"Banned: x","next":"one.example:30120"}"#]);
        let refused = Failure::new("E10", "Banned: x");
        assert_eq!(h.after(End::Failed(refused.clone()), true, &saved()), After::Show(refused));
        assert_eq!(h.next(&saved()).as_deref(), Some("one.example:30120"));
    }

    #[test]
    fn only_a_saved_server_is_followed() {
        for stranger in ["evil.example:30120", "two.example:1", "two.example:30120 & calc", "x"] {
            let mut h = Heard::default();
            h.hear(&BridgeStatus { connected: true, active: true, next: stranger.into(), ..Default::default() });
            assert_eq!(h.after(End::Left, false, &saved()), After::List, "{stranger}");
        }
    }

    #[test]
    fn a_normal_exit_a_crash_and_a_cancelled_join_lead_to_the_list() {
        assert_eq!(heard(&[]).after(End::Left, false, &saved()), After::List);
        assert_eq!(heard(&[PLAYING]).after(End::Left, false, &saved()), After::List);
        let mut h = heard(&[PICKED]);
        assert_eq!(h.after(End::Cancelled, false, &saved()), After::List);
        assert_eq!(h.next(&saved()), None);
    }

    #[test]
    fn a_removed_player_sees_the_reason() {
        let removed = || After::Show(Failure::new("E13", "Kicked by admin"));
        let new = r#"{"connected":false,"active":true,"phase":"kicked","rejected":"Kicked by admin","next":""}"#;
        let old = r#"{"connected":false,"role":"player","active":true,"rejected":"Kicked by admin"}"#;
        for kicked in [new, old] {
            assert_eq!(heard(&[PLAYING, kicked]).after(End::Left, false, &saved()), removed());
            assert_eq!(heard(&[kicked, PLAYING]).after(End::Left, false, &saved()), After::List, "let in again");
        }
        let silent = heard(&[r#"{"phase":"kicked"}"#]).after(End::Left, false, &saved());
        assert_eq!(silent, After::Show(Failure::new("E13", "")));
        let early = heard(&[old]).after(End::Failed(Failure::new("E11", "")), false, &saved());
        assert_eq!(early, After::Show(Failure::new("E10", "Kicked by admin")));

        let long = BridgeStatus { rejected: format!("a\n{}", "x".repeat(5000)), ..Default::default() };
        let mut h = Heard::default();
        h.hear(&long);
        assert!(matches!(h.after(End::Left, false, &saved()), After::Show(f) if f.detail.len() == MAX_REASON && f.detail.starts_with("ax")));
    }
}
