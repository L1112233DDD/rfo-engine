//! Pure validation / anti-abuse rules for untrusted client input (no I/O, unit tested).

use rfo_shared::{PeerExtState, Vec3, VOICE_NEAR_M};
use std::net::{IpAddr, Ipv6Addr};

/// Sustained speed allowed for a non-admin player without teleport grace (m/s).
pub const MOVE_SPEED: f32 = 185.0;
/// Distance that may be spent at once (network jitter / short stalls), metres.
pub const MOVE_BURST: f32 = 250.0;
/// TCP snapshots stay on until a UDP State/Input from this client is newer than this.
/// The bridge only sends State over UDP while it is receiving server datagrams.
pub const UDP_CONFIRM_MS: u64 = 1500;
/// A player of whom nothing new came for longer stands still. The bridge does the same for a game that hangs.
const SILENT_MS: u64 = 250;
/// A player whose UDP was silent this long does not get voices.
const VOICE_REACH_MS: u64 = 10_000;

pub fn is_valid_vec3(v: Vec3) -> bool {
    v.x.is_finite()
        && v.y.is_finite()
        && v.z.is_finite()
        && v.x.abs() <= 50_000.0
        && v.y.abs() <= 50_000.0
        && v.z.abs() <= 15_000.0
}

pub fn is_valid_scalar(v: f32, max_abs: f32) -> bool {
    v.is_finite() && v.abs() <= max_abs
}

pub fn is_valid_velocity(v: Vec3) -> bool {
    is_valid_scalar(v.x, 1_000.0) && is_valid_scalar(v.y, 1_000.0) && is_valid_scalar(v.z, 1_000.0)
}

/// Zeroes every bad float: a single NaN/inf would serialize as JSON `null` and
/// break snapshot decoding for every other client.
pub fn sanitize_ext(ext: &mut PeerExtState) {
    if !is_valid_vec3(ext.aim_target) {
        ext.aim_target = Vec3::default();
    }
    if !is_valid_vec3(ext.veh_pos) {
        ext.veh_pos = Vec3::default();
    }
    if !is_valid_velocity(ext.vel) {
        ext.vel = Vec3::default();
    }
    let r = ext.veh_rot;
    if !(is_valid_scalar(r.x, 36_000.0) && is_valid_scalar(r.y, 36_000.0) && is_valid_scalar(r.z, 36_000.0)) {
        ext.veh_rot = Vec3::default();
    }
    if !is_valid_scalar(ext.veh_speed, 2_000.0) {
        ext.veh_speed = 0.0;
    }
}

/// The last word of a lost connection is repeated in every snapshot: with its speed, the car would drive on.
pub fn hold_if_silent(ext: &mut PeerExtState, state_ms: u64, now: u64) {
    if now.saturating_sub(state_ms) > SILENT_MS {
        ext.vel = Vec3::default();
        ext.veh_speed = 0.0;
    }
}

/// Serial-number comparison (wrap-safe). `last == 0` means nothing received yet.
pub fn seq_is_newer(seq: u32, last: u32) -> bool {
    last == 0 || (seq != last && seq.wrapping_sub(last) < 0x8000_0000)
}

pub fn same_ip(a: IpAddr, b: IpAddr) -> bool {
    a.to_canonical() == b.to_canonical()
}

/// The address limits are kept for. An IPv6 line has countless addresses, so its first half stands for all of them.
pub fn household(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64)),
        v4 => v4,
    }
}

/// Whether a voice goes to a listener: one the server can reach, and close by when it is meant for those.
pub fn hears(near: bool, speaker: Vec3, listener: Vec3, listener_udp_ms: u64, now: u64) -> bool {
    now.saturating_sub(listener_udp_ms) < VOICE_REACH_MS
        && (!near || speaker.dist2(listener) <= VOICE_NEAR_M * VOICE_NEAR_M)
}

pub fn tcp_snapshot_needed(last_udp_state_ms: u64, now: u64) -> bool {
    last_udp_state_ms == 0 || now.saturating_sub(last_udp_state_ms) > UDP_CONFIRM_MS
}

/// Speed budget over time: distance accrues at `MOVE_SPEED` and is spent by movement,
/// so many small jumps cannot add up to a teleport.
#[derive(Debug, Default, Clone)]
pub struct MoveBudget {
    anchor: Option<(Vec3, u64)>,
    budget: f32,
}

impl MoveBudget {
    /// Accept `pos` unconditionally (first fix, admin, or server-granted teleport).
    pub fn trust(&mut self, pos: Vec3, now: u64) {
        self.anchor = Some((pos, now));
        self.budget = MOVE_BURST;
    }

    /// Returns the accepted position and, when clamped, `(requested_m, allowed_m)`.
    pub fn apply(&mut self, to: Vec3, now: u64) -> (Vec3, Option<(f32, f32)>) {
        let Some((from, then)) = self.anchor else {
            self.trust(to, now);
            return (to, None);
        };
        let dt_s = now.saturating_sub(then) as f32 / 1000.0;
        let mut allowed = self.budget + MOVE_SPEED * dt_s;
        // After a long gap (loading screen) the whole elapsed time counts.
        if dt_s <= 1.0 {
            allowed = allowed.min(MOVE_BURST);
        }
        let dist = from.dist2(to).sqrt();
        if dist <= allowed {
            self.anchor = Some((to, now));
            self.budget = (allowed - dist).min(MOVE_BURST);
            return (to, None);
        }
        let pos = from.lerp(to, allowed / dist);
        self.anchor = Some((pos, now));
        self.budget = 0.0;
        (pos, Some((dist, allowed)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_reach_who_they_should() {
        let at = |x: f32| Vec3 { x, y: 0.0, z: 0.0 };
        assert!(hears(false, at(0.0), at(9000.0), 50_000, 50_500));
        assert!(!hears(false, at(0.0), at(1.0), 0, 50_500), "no UDP to this player");
        assert!(hears(true, at(0.0), at(VOICE_NEAR_M - 1.0), 50_000, 50_500));
        assert!(!hears(true, at(0.0), at(VOICE_NEAR_M + 1.0), 50_000, 50_500));
    }

    fn at(x: f32) -> Vec3 {
        Vec3 { x, y: 10.0, z: 0.0 }
    }

    #[test]
    fn small_jumps_cannot_exceed_speed_budget() {
        let mut b = MoveBudget::default();
        b.trust(at(0.0), 1_000);
        let mut pos = at(0.0);
        // 90 m every 16 ms for ~1 s (the old per-packet 95 m floor allowed all of it).
        for i in 1..=60u64 {
            pos = b.apply(at(pos.x + 90.0), 1_000 + i * 16).0;
        }
        assert!(pos.x <= MOVE_BURST + MOVE_SPEED * 0.96 + 1.0, "moved {}", pos.x);
    }

    #[test]
    fn normal_driving_is_untouched_and_grace_resets() {
        let mut b = MoveBudget::default();
        b.trust(at(0.0), 0);
        for i in 1..=600u64 {
            let want = at(i as f32 * 1.5); // ~94 m/s
            assert!(b.apply(want, i * 16).1.is_none());
        }
        b.trust(at(9_000.0), 10_000);
        assert!(b.apply(at(9_001.0), 10_016).1.is_none());
        assert!(b.apply(at(20_000.0), 10_032).1.is_some());
    }

    #[test]
    fn long_gap_grants_elapsed_time_only() {
        let mut b = MoveBudget::default();
        b.trust(at(0.0), 0);
        let (p, clamped) = b.apply(at(10_000.0), 10_000);
        assert!(clamped.is_some());
        assert!((p.x - (MOVE_BURST + MOVE_SPEED * 10.0)).abs() < 1.0);
    }

    #[test]
    fn floats_and_sequences() {
        assert!(!is_valid_vec3(Vec3 { x: f32::NAN, y: 0.0, z: 0.0 }));
        assert!(!is_valid_scalar(f32::INFINITY, 10.0));
        let mut ext = PeerExtState {
            aim_target: Vec3 { x: f32::NAN, y: 0.0, z: 0.0 },
            veh_rot: Vec3 { x: 0.0, y: f32::INFINITY, z: 0.0 },
            veh_speed: 1e30,
            ..Default::default()
        };
        sanitize_ext(&mut ext);
        assert_eq!(ext.aim_target, Vec3::default());
        assert_eq!(ext.veh_rot, Vec3::default());
        assert_eq!(ext.veh_speed, 0.0);

        assert!(seq_is_newer(1, 0));
        assert!(seq_is_newer(6, 5));
        assert!(!seq_is_newer(5, 5));
        assert!(!seq_is_newer(4, 5));
        assert!(seq_is_newer(2, u32::MAX));
    }

    #[test]
    fn a_player_nothing_is_heard_of_stands_still() {
        let moving = PeerExtState { vel: at(30.0), veh_speed: 30.0, veh_pos: at(500.0), ..Default::default() };
        let mut ext = moving.clone();
        hold_if_silent(&mut ext, 1_000, 1_250);
        assert_eq!((ext.vel, ext.veh_speed), (moving.vel, 30.0));
        hold_if_silent(&mut ext, 1_000, 1_251);
        assert_eq!((ext.vel, ext.veh_speed, ext.veh_pos), (Vec3::default(), 0.0, moving.veh_pos));
    }

    #[test]
    fn udp_rules() {
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        assert!(same_ip(a, mapped));
        assert!(!same_ip(a, "10.0.0.2".parse().unwrap()));
        let house = |ip: &str| household(ip.parse().unwrap());
        assert_eq!(household(mapped), a);
        assert_eq!(house("2001:db8:1:2:aaaa::1"), house("2001:db8:1:2:bbbb::9"));
        assert_ne!(house("2001:db8:1:2::1"), house("2001:db8:1:3::1"));
        assert!(tcp_snapshot_needed(0, 5_000));
        assert!(!tcp_snapshot_needed(4_000, 5_000));
        assert!(tcp_snapshot_needed(1_000, 5_000));
    }
}
