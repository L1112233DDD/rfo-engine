//! How often one source may guess tokens or take new names. Doing the same again counts once: an old client with a
//! stale token repeats itself every few seconds and must not use up the tries of whoever types the right password.
//! And how many connections one address may keep open before they have done anything.

use crate::guard::household;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Sources remembered at once; one more replaces the oldest.
const MAX_SOURCES: usize = 4096;

pub struct Limit<K> {
    max: usize,
    window: Duration,
    /// Only hashes: what was tried can be a token that is right for another name.
    tried: HashMap<K, (Vec<u64>, Instant)>,
    hasher: RandomState,
}

impl<K: Hash + Eq + Clone> Limit<K> {
    pub fn new(max: usize, window: Duration) -> Self {
        Self { max, window, tried: HashMap::new(), hasher: RandomState::new() }
    }

    /// Whether `who` may try `what`. It counts from now on, so tries at the same moment cannot pass together.
    pub fn allow(&mut self, who: &K, what: &str, now: Instant) -> bool {
        let window = self.window;
        self.tried.retain(|_, (_, since)| now.duration_since(*since) < window);
        let what = self.hasher.hash_one(what);
        if let Some((tried, _)) = self.tried.get_mut(who) {
            if tried.contains(&what) {
                return true;
            }
            if tried.len() >= self.max {
                return false;
            }
            tried.push(what);
            return true;
        }
        if self.tried.len() >= MAX_SOURCES {
            let oldest = self.tried.iter().min_by_key(|(_, (_, since))| *since).map(|(who, _)| who.clone());
            oldest.and_then(|who| self.tried.remove(&who));
        }
        self.tried.insert(who.clone(), (vec![what], now));
        true
    }

    /// Takes back one try that turned out not to count.
    pub fn forget(&mut self, who: &K, what: &str) {
        let what = self.hasher.hash_one(what);
        if let Some((tried, _)) = self.tried.get_mut(who) {
            tried.retain(|t| *t != what);
            if tried.is_empty() {
                self.tried.remove(who);
            }
        }
    }
}

/// Counts the connections of each address that are neither let in nor answered yet.
#[derive(Clone)]
pub struct Doorway {
    max: usize,
    waiting: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

/// One connection in the doorway, until this is dropped.
pub struct Place {
    doorway: Doorway,
    /// None for this computer: a tunnel or a proxy brings everybody from there.
    from: Option<IpAddr>,
}

impl Doorway {
    pub fn new(max: usize) -> Self {
        Self { max, waiting: Default::default() }
    }

    /// `None` when too many from this address are waiting already.
    pub fn enter(&self, ip: IpAddr) -> Option<Place> {
        let from = (!ip.to_canonical().is_loopback()).then(|| household(ip));
        if let Some(from) = from {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            let count = waiting.entry(from).or_default();
            if *count >= self.max {
                return None;
            }
            *count += 1;
        }
        Some(Place { doorway: self.clone(), from })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let Some(from) = self.from else { return };
        let mut waiting = self.doorway.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = waiting.get_mut(&from) {
            *count -= 1;
            if *count == 0 {
                waiting.remove(&from);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_fill_the_doorway() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let doorway = Doorway::new(3);
        let mut places: Vec<Place> = (0..64).filter_map(|_| doorway.enter(ip("203.0.113.9"))).collect();
        assert_eq!(places.len(), 3);
        assert!(doorway.enter(ip("::ffff:203.0.113.9")).is_none(), "the same address");
        assert!(doorway.enter(ip("203.0.113.10")).is_some());
        places.pop();
        places.extend(doorway.enter(ip("203.0.113.9")));
        assert_eq!(places.len(), 3, "a place that was given back is free again");

        let line: Vec<Place> = (0..64).filter_map(|i| doorway.enter(ip(&format!("2001:db8:1:2::{i:x}")))).collect();
        assert_eq!(line.len(), 3);
        for here in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            let all: Vec<Place> = (0..64).filter_map(|_| doorway.enter(ip(here))).collect();
            assert_eq!(all.len(), 64, "{here} can be a proxy with everybody behind it");
        }
        drop((places, line));
        assert!(doorway.waiting.lock().unwrap().is_empty());
    }

    const WINDOW: Duration = Duration::from_secs(300);

    #[test]
    fn only_different_tries_count_and_only_for_their_source() {
        let (mut limit, now) = (Limit::new(3, WINDOW), Instant::now());
        for _ in 0..100 {
            assert!(limit.allow(&"ali", "stale", now));
        }
        assert!(limit.allow(&"ali", "b", now));
        assert!(limit.allow(&"ali", "c", now));
        assert!(!limit.allow(&"ali", "d", now));
        assert!(limit.allow(&"ali", "stale", now), "it was already tried");
        assert!(limit.allow(&"sam", "d", now));

        limit.forget(&"ali", "b");
        assert!(limit.allow(&"ali", "d", now));
        assert!(!limit.allow(&"ali", "e", now + WINDOW - Duration::from_secs(1)));
        assert!(limit.allow(&"ali", "e", now + WINDOW));
    }

    #[test]
    fn it_forgets_the_oldest_source_and_never_grows_past_its_size() {
        let (mut limit, start) = (Limit::new(1, WINDOW), Instant::now());
        for i in 0..MAX_SOURCES + 10 {
            assert!(limit.allow(&i, "x", start + Duration::from_millis(i as u64)));
        }
        assert_eq!(limit.tried.len(), MAX_SOURCES);
        let now = start + Duration::from_secs(10);
        assert!(!limit.allow(&(MAX_SOURCES + 9), "y", now), "the newest is still known");
        assert!(limit.allow(&0, "y", now));
        limit.forget(&0, "y");
        assert_eq!(limit.tried.len(), MAX_SOURCES - 1);
    }
}
