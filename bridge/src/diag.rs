//! Low-rate sync diagnostics. Pure bookkeeping; `lib.rs` feeds it and writes the lines.

use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Running average and maximum.
#[derive(Default, Clone, Copy)]
pub struct Stat {
    sum: f64,
    max: f32,
    n: u32,
}

impl Stat {
    pub fn add(&mut self, v: f32) {
        if v.is_finite() {
            self.sum += f64::from(v);
            self.max = if self.n == 0 { v } else { self.max.max(v) };
            self.n += 1;
        }
    }

    fn show(&self, decimals: usize) -> String {
        if self.n == 0 {
            return "-/-".into();
        }
        let avg = self.sum / f64::from(self.n);
        format!("{avg:.decimals$}/{:.decimals$}", self.max)
    }
}

#[derive(Default)]
pub struct Peer {
    /// Survives the window reset so a gap across two windows is still seen.
    last_rx_ms: Option<u64>,
    rx_udp: u32,
    rx_tcp: u32,
    gap_max_ms: u64,
    pub age_ms: Stat,
    pub samples: u32,
    pub extrapolated: u32,
    pub ped_err_m: Stat,
    pub veh_err_m: Stat,
    pub ped_snaps: u32,
    pub veh_snaps: u32,
    pub tasks: u32,
    /// Frames a replica on foot was left to its legs, pushed, and moved.
    pub follow: [u32; 3],
    /// How much of a push the body really moved: 1.0 is all of it.
    pub push_gain: Stat,
    spawns: BTreeMap<&'static str, u32>,
}

impl Peer {
    pub fn received(&mut self, now_ms: u64, udp: bool) {
        if let Some(last) = self.last_rx_ms {
            self.gap_max_ms = self.gap_max_ms.max(now_ms.saturating_sub(last));
        }
        self.last_rx_ms = Some(now_ms);
        if udp {
            self.rx_udp += 1;
        } else {
            self.rx_tcp += 1;
        }
    }

    /// `what` is `<ped|veh>:<reason>`.
    pub fn spawn(&mut self, what: &'static str) {
        *self.spawns.entry(what).or_insert(0) += 1;
    }
}

pub struct Link {
    pub clock_offset_ms: i64,
    pub rtt_ms: u32,
    pub tx_udp: bool,
}

/// A frame section longer than this is logged.
pub const SLOW_SECTION_MS: f32 = 40.0;
const SLOW_REPEAT_MS: u64 = 5000;

#[derive(Default)]
struct SlowEntry {
    next_ms: u64,
    hidden: u32,
    hidden_max_ms: f32,
}

/// One line per slow section per `SLOW_REPEAT_MS`; the ones in between are counted.
pub struct SlowLog {
    sections: BTreeMap<&'static str, SlowEntry>,
}

impl SlowLog {
    pub const fn new() -> Self {
        Self { sections: BTreeMap::new() }
    }

    /// `frames` is how many game frames passed inside the section: above 0 it yielded.
    pub fn note(
        &mut self,
        section: &'static str,
        now_ms: u64,
        wall_ms: f32,
        cpu_ms: Option<f32>,
        frames: Option<u32>,
    ) -> Option<String> {
        if !(wall_ms > SLOW_SECTION_MS) {
            return None;
        }
        let e = self.sections.entry(section).or_default();
        if now_ms < e.next_ms {
            e.hidden += 1;
            e.hidden_max_ms = e.hidden_max_ms.max(wall_ms);
            return None;
        }
        let cpu = cpu_ms.map_or("?".to_string(), |v| format!("{v:.0}"));
        let frames = frames.map_or("?".to_string(), |v| v.to_string());
        let mut line = format!("diag slow section={section} ms={wall_ms:.0} cpu_ms={cpu} game_frames={frames}");
        if e.hidden > 0 {
            line.push_str(&format!(" unlogged={} unlogged_max_ms={:.0}", e.hidden, e.hidden_max_ms));
        }
        *e = SlowEntry { next_ms: now_ms + SLOW_REPEAT_MS, ..SlowEntry::default() };
        Some(line)
    }
}

#[derive(Default)]
pub struct Diag {
    peers: Option<HashMap<Uuid, Peer>>,
    frames: u32,
    frame_ms: Stat,
    window_start_ms: u64,
}

impl Diag {
    pub const fn new() -> Self {
        Self { peers: None, frames: 0, frame_ms: Stat { sum: 0.0, max: 0.0, n: 0 }, window_start_ms: 0 }
    }

    pub fn peer(&mut self, id: Uuid) -> &mut Peer {
        self.peers.get_or_insert_with(HashMap::new).entry(id).or_default()
    }

    pub fn frame(&mut self, bridge_ms: f32) {
        self.frames += 1;
        self.frame_ms.add(bridge_ms);
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Lines for the window that just ended, then starts the next one. `live` peers stay tracked;
    /// the others are reported one last time.
    pub fn report(&mut self, now_ms: u64, live: &[Uuid], link: &Link) -> Vec<String> {
        let mut out = Vec::new();
        let span_ms = now_ms.saturating_sub(self.window_start_ms);
        if self.window_start_ms != 0 && span_ms > 0 {
            out.push(format!(
                "diag frame fps={:.1} bridge_ms={}",
                f64::from(self.frames) * 1000.0 / span_ms as f64,
                self.frame_ms.show(2),
            ));
        }
        let peers = self.peers.get_or_insert_with(HashMap::new);
        for (id, p) in peers.iter_mut() {
            let extrap = if p.samples == 0 { 0 } else { p.extrapolated * 100 / p.samples };
            let spawns: Vec<String> = p.spawns.iter().map(|(k, v)| format!("{k}:{v}")).collect();
            // The vehicles that stand somewhere are nobody's.
            if id.is_nil() {
                if p.veh_err_m.n > 0 || !spawns.is_empty() {
                    let (err, n) = (p.veh_err_m.show(2), p.veh_err_m.n);
                    out.push(format!("diag cars err_m={err}(n={n}) placed={} {}", p.veh_snaps, spawns.join(",")));
                }
                *p = Peer::default();
                continue;
            }
            out.push(format!(
                "diag peer={:.8} rx={} udp={} tcp={} gap_max={} age_ms={} extrap={extrap}% off_ms={} rtt_ms={} tx={} ped_err_m={}(n={}) veh_err_m={}(n={}) snaps=ped:{},veh:{} tasks={} spawns={} follow=legs:{},push:{},glide:{} gain={}",
                id.simple().to_string(),
                p.rx_udp + p.rx_tcp,
                p.rx_udp,
                p.rx_tcp,
                p.gap_max_ms,
                p.age_ms.show(0),
                link.clock_offset_ms,
                link.rtt_ms,
                if link.tx_udp { "udp" } else { "tcp" },
                p.ped_err_m.show(2),
                p.ped_err_m.n,
                p.veh_err_m.show(2),
                p.veh_err_m.n,
                p.ped_snaps,
                p.veh_snaps,
                p.tasks,
                if spawns.is_empty() { "-".to_string() } else { spawns.join(",") },
                p.follow[0],
                p.follow[1],
                p.follow[2],
                p.push_gain.show(2),
            ));
            *p = Peer { last_rx_ms: p.last_rx_ms, ..Peer::default() };
        }
        peers.retain(|id, _| live.contains(id));
        self.frames = 0;
        self.frame_ms = Stat::default();
        self.window_start_ms = now_ms;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_sections_are_rate_limited_per_name() {
        let mut s = SlowLog::new();
        assert_eq!(s.note("a", 1_000, 40.0, None, None), None);
        assert_eq!(
            s.note("a", 1_000, 362.0, Some(0.0), Some(0)).unwrap(),
            "diag slow section=a ms=362 cpu_ms=0 game_frames=0"
        );
        assert_eq!(s.note("a", 2_000, 370.0, Some(0.0), Some(0)), None);
        assert!(s.note("b", 2_000, 50.0, None, None).unwrap().ends_with("cpu_ms=? game_frames=?"));
        assert!(s.note("a", 6_000, 50.0, None, None).unwrap().ends_with("unlogged=1 unlogged_max_ms=370"));
    }

    #[test]
    fn report_covers_the_window_and_resets() {
        let id = Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        let link = Link { clock_offset_ms: -12, rtt_ms: 34, tx_udp: true };
        let mut d = Diag::new();
        assert!(d.report(1_000, &[id], &link).is_empty());
        for t in [1_010, 1_027, 1_087] {
            d.peer(id).received(t, true);
        }
        d.peer(id).ped_err_m.add(0.25);
        d.peer(id).ped_err_m.add(0.75);
        d.peer(id).spawn("ped:new");
        d.peer(id).follow = [5, 3, 1];
        d.peer(id).push_gain.add(0.5);
        d.frame(1.0);
        let lines = d.report(6_000, &[id], &link);
        assert_eq!(lines[0], "diag frame fps=0.2 bridge_ms=1.00/1.00");
        assert_eq!(
            lines[1],
            "diag peer=12345678 rx=3 udp=3 tcp=0 gap_max=60 age_ms=-/- extrap=0% off_ms=-12 rtt_ms=34 tx=udp ped_err_m=0.50/0.75(n=2) veh_err_m=-/-(n=0) snaps=ped:0,veh:0 tasks=0 spawns=ped:new:1 follow=legs:5,push:3,glide:1 gain=0.50/0.50"
        );
        let next = d.report(11_000, &[], &link);
        assert!(next[1].contains("rx=0 ") && next[1].ends_with("spawns=- follow=legs:0,push:0,glide:0 gain=-/-"), "{}", next[1]);
        assert_eq!(d.report(16_000, &[], &link).len(), 1);
    }
}
