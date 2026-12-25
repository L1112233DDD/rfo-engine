//! Pure client-side rules: no game calls, no sockets, unit-testable.

use rfo_shared::cars::Report;
use rfo_shared::{EntityState, NetPlayer, PeerExtState, Snapshot, Vec3, WorldEnvState, INTERP_DELAY_MS};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use uuid::Uuid;

/// Server-clock estimate. `offset = server_time + rtt/2 - local`; the lowest-RTT sample of the window wins.
#[derive(Default)]
pub struct ClockSync {
    samples: VecDeque<(u64, i64)>,
}

impl ClockSync {
    pub fn add(&mut self, rtt_ms: u64, server_time_ms: u64, local_ms: u64) {
        let offset = server_time_ms as i64 + (rtt_ms / 2) as i64 - local_ms as i64;
        self.samples.push_back((rtt_ms, offset));
        while self.samples.len() > 16 {
            self.samples.pop_front();
        }
    }

    pub fn offset_ms(&self) -> i64 {
        self.samples.iter().min_by_key(|s| s.0).map_or(0, |s| s.1)
    }

    /// Interpolation target in the server's time domain, `delay_ms` behind the newest expected state.
    pub fn render_time(&self, local_ms: u64, rtt_ms: u64, delay_ms: u64) -> u64 {
        (local_ms as i64 + self.offset_ms() - (delay_ms + rtt_ms / 2) as i64).max(0) as u64
    }
}

const DELAY_MAX_MS: f32 = 160.0;

/// Interpolation delay that follows the measured arrival jitter of snapshots: it rises quickly,
/// falls slowly, and the applied value moves at most 1 ms per frame so replicas do not jump in time.
pub struct AdaptiveDelay {
    last: Option<(u64, u64)>,
    jitter: f32,
    applied: f32,
}

impl Default for AdaptiveDelay {
    fn default() -> Self {
        Self { last: None, jitter: 0.0, applied: INTERP_DELAY_MS as f32 }
    }
}

impl AdaptiveDelay {
    pub fn observe(&mut self, local_ms: u64, server_ms: u64) {
        if let Some((l, s)) = self.last {
            if server_ms <= s {
                return;
            }
            let arrived = local_ms.saturating_sub(l);
            let sent = server_ms - s;
            // A pause of a second is a stall or a reload, not jitter.
            if arrived < 1000 && sent < 1000 {
                let dev = (arrived as f32 - sent as f32).abs();
                let gain = if dev > self.jitter { 0.2 } else { 0.01 };
                self.jitter += (dev - self.jitter) * gain;
            }
        }
        self.last = Some((local_ms, server_ms));
    }

    /// Call once per frame.
    pub fn step(&mut self) -> u64 {
        let target = (INTERP_DELAY_MS as f32 + 2.5 * self.jitter).min(DELAY_MAX_MS);
        self.applied += (target - self.applied).clamp(-0.25, 1.0);
        self.applied as u64
    }
}

const WARP_FAR_M: f32 = 7.0;
const WARP_NEAR_M: f32 = 2.8;
const WARP_HEIGHT_M: f32 = 3.5;
const WARP_STUCK_MS: u64 = 1500;

/// A replica is moved only when it is far off, or has stayed behind long enough to be stuck.
#[derive(Default)]
pub struct WarpGate {
    behind_since: Option<u64>,
}

impl WarpGate {
    pub fn should_warp(&mut self, now: u64, flat_m: f32, height_m: f32) -> bool {
        if flat_m > WARP_FAR_M || height_m > WARP_HEIGHT_M {
            self.behind_since = None;
            return true;
        }
        if flat_m <= WARP_NEAR_M {
            self.behind_since = None;
            return false;
        }
        let since = *self.behind_since.get_or_insert(now);
        let stuck = now.saturating_sub(since) >= WARP_STUCK_MS;
        if stuck {
            self.behind_since = None;
        }
        stuck
    }
}

/// How far ahead of the peer the walk destination is placed, by move mode (0 = standing still).
pub fn goto_lead_m(move_mode: u8) -> f32 {
    match move_mode {
        0 => 0.0,
        1 => 3.0,
        2 => 6.0,
        _ => 9.0,
    }
}

/// How far that destination must move before the walk task is issued again. Every issue plans a new
/// path and restarts the stride, so a straight walk needs few of them.
pub fn goto_reissue_m(move_mode: u8) -> f32 {
    (goto_lead_m(move_mode) * 0.4).max(TASK_MOVE_M)
}

/// The game's headings are radians, the wire and the Lua API use degrees in 0..360.
/// [shared.cs:104485 `GET_ENTITY_HEADING(..) * 57.29578f` | build 1794606036 | not verified live]
pub fn heading_from_game(rad: f32) -> f32 {
    if rad.is_finite() { rad.to_degrees().rem_euclid(360.0) } else { 0.0 }
}

/// Back to the game, in -pi..=pi like the literals in its scripts.
pub fn heading_to_game(deg: f32) -> f32 {
    if deg.is_finite() { heading_gap_deg(0.0, deg).to_radians() } else { 0.0 }
}

/// Which way a dodge goes, as (east, north) of length one: along the movement in m/s, or ahead for who stands.
/// `heading` as the game has it, in radians.
pub fn dodge_way(vel: (f32, f32), heading: f32) -> (f32, f32) {
    const STANDS: f32 = 0.4;
    let speed = vel.0.hypot(vel.1);
    if speed.is_finite() && speed > STANDS {
        (vel.0 / speed, vel.1 / speed)
    } else {
        (-heading.sin(), heading.cos())
    }
}

/// Shortest signed turn from `a` to `b`, in degrees.
pub fn heading_gap_deg(a: f32, b: f32) -> f32 {
    (b - a + 180.0).rem_euclid(360.0) - 180.0
}

/// Unit direction a peer moves in: its velocity, or where it faces when that is too slow to tell.
pub fn travel_dir(vel: Vec3, heading_deg: f32) -> (f32, f32) {
    let speed = (vel.x * vel.x + vel.y * vel.y).sqrt();
    if speed.is_finite() && speed > 0.6 {
        (vel.x / speed, vel.y / speed)
    } else {
        let r = heading_deg.to_radians();
        (-r.sin(), r.cos())
    }
}

/// Stride that lets a replica close a gap by itself. `behind_m` is negative when it is ahead.
pub fn catch_up_blend(base: f32, behind_m: f32) -> f32 {
    (base + (behind_m * 0.4).clamp(-0.4, 0.8)).clamp(0.3, 3.0)
}

/// Animation speed on top of the stride. 1.15 is the value the game's own scripts use.
/// [0x05DFEEA1.cs:16134 | build 1794606036 | not verified live]
pub fn catch_up_rate(behind_m: f32) -> f32 {
    1.0 + (behind_m * 0.1).clamp(0.0, 0.15)
}

/// Below this a walking replica closes the gap with its legs; above it a push helps.
pub const PUSH_M: f32 = 1.2;

/// The group a replica is put in for PvP, the body's own group and what it is now: `None` when nothing is to change.
/// Outside PvP the body gets back the group it came with.
pub fn side_for(pvp: bool, foe_group: u32, home: Option<u32>, now: Option<u32>) -> Option<u32> {
    let to = if pvp { Some(foe_group) } else { home };
    to.filter(|g| Some(*g) != now)
}

/// Closer than this the legs alone keep a replica in place.
pub const FOLLOW_CLOSE_M: f32 = 0.35;
/// A push that holds never lets the gap grow this far: from here the body itself is moved, until it is close again.
pub const FOLLOW_GLIDE_M: f32 = 1.0;
/// How much of the gap is closed per second.
const FOLLOW_GAIN: f32 = 6.0;
/// The most a correction adds, in m/s.
const FOLLOW_MAX_MPS: f32 = 12.0;
const FOLLOW_FRAME_S: f32 = 1.0 / 30.0;
const FOLLOW_FRAME_MAX_S: f32 = 0.1;

/// What a frame does about a replica that is not where its owner is. Lengths in metres, east and north.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FollowStep {
    /// Near enough: the walk task does it.
    Legs,
    /// A velocity for this frame, the owner's own plus a pull towards them.
    Push { vx: f32, vy: f32 },
    /// The body is moved by this much, and by `part` of the gap in height.
    Glide { dx: f32, dy: f32, part: f32 },
}

/// Keeps a replica on foot at its owner's place in every frame, whatever its tasks make of it.
/// Level 1 pushes only; level 2 also moves the body when the push did not close the gap.
#[derive(Default)]
pub struct Follow {
    gliding: bool,
    last_ms: Option<u64>,
    /// Where the body was when it was last pushed, with what, and when.
    pushed: Option<((f32, f32), (f32, f32), u64)>,
}

impl Follow {
    /// `gap` is from the replica to its owner, `vel` the owner's velocity in m/s.
    pub fn step(&mut self, now: u64, gap: (f32, f32), vel: (f32, f32), level: u8) -> FollowStep {
        let dt = match self.last_ms.replace(now) {
            Some(last) if now > last && now - last <= 250 => ((now - last) as f32 / 1000.0).min(FOLLOW_FRAME_MAX_S),
            _ => FOLLOW_FRAME_S,
        };
        let d = gap.0.hypot(gap.1);
        if !d.is_finite() || !vel.0.is_finite() || !vel.1.is_finite() || d <= FOLLOW_CLOSE_M {
            self.gliding = false;
            return FollowStep::Legs;
        }
        self.gliding = level >= 2 && (self.gliding || d > FOLLOW_GLIDE_M);
        let pull = (d * FOLLOW_GAIN).min(FOLLOW_MAX_MPS);
        if self.gliding {
            let step = (pull * dt).min(d);
            return FollowStep::Glide { dx: gap.0 / d * step, dy: gap.1 / d * step, part: step / d };
        }
        FollowStep::Push { vx: vel.0 + gap.0 / d * pull, vy: vel.1 + gap.1 / d * pull }
    }

    /// Note a push, to see in the next frame what it did.
    pub fn pushed(&mut self, now: u64, at: (f32, f32), v: (f32, f32)) {
        self.pushed = Some((at, v, now));
    }

    /// How much of the last push the body really moved along it: 1.0 is all of it, 0.0 nothing.
    pub fn push_gain(&mut self, now: u64, at: (f32, f32)) -> Option<f32> {
        let (from, v, when) = self.pushed.take()?;
        let dt = now.saturating_sub(when) as f32 / 1000.0;
        let speed = v.0.hypot(v.1);
        if !(0.005..=0.25).contains(&dt) || speed < 0.5 {
            return None;
        }
        let along = ((at.0 - from.0) * v.0 + (at.1 - from.1) * v.1) / speed;
        let gain = along / (speed * dt);
        gain.is_finite().then_some(gain.clamp(-2.0, 4.0))
    }

    /// The body was put somewhere, or something else moves it now.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// An owned NPC with nothing happening to it goes back to the game after this long.
pub const NPC_CALM_MS: u64 = 15_000;

pub fn npc_lease_over(now: u64, last_active_ms: u64) -> bool {
    now.saturating_sub(last_active_ms) >= NPC_CALM_MS
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SpawnKey {
    PeerPed(Uuid),
    /// By the number all players know it by.
    Vehicle(u64),
    Npc(u64),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spawned {
    /// What was asked for, and what came out of it after a fallback.
    pub wanted: u64,
    pub model: u64,
    /// `[0, 0]` when nothing could be spawned.
    pub ent: [u64; 2],
}

/// Spawns handed to the second script fiber, so the frame loop never waits for a model.
#[derive(Default)]
pub struct SpawnDesk {
    in_flight: HashMap<SpawnKey, u64>,
    ready: HashMap<SpawnKey, (Spawned, u64)>,
}

/// How often the right model is asked for again while another one stands in for it.
const REAL_MODEL_MS: u64 = 10_000;

/// Whether a player shown as somebody else is due for another try with the right model. Only the low halves are
/// compared: some hashes arrive as 32 bit.
pub fn wants_real_model(real: u64, desired: u64, last_try_ms: u64, now: u64) -> bool {
    real as u32 != desired as u32 && now.saturating_sub(last_try_ms) >= REAL_MODEL_MS
}

const SPAWN_LOST_MS: u64 = 30_000;
const SPAWN_UNCLAIMED_MS: u64 = 3_000;

impl SpawnDesk {
    /// True when the caller should queue the job.
    pub fn request(&mut self, key: SpawnKey, now: u64) -> bool {
        if self.busy(key, now) || self.ready.contains_key(&key) {
            return false;
        }
        self.in_flight.insert(key, now);
        true
    }

    pub fn busy(&self, key: SpawnKey, now: u64) -> bool {
        self.in_flight.get(&key).is_some_and(|&at| now.saturating_sub(at) < SPAWN_LOST_MS)
    }

    /// Returns an entity nobody is waiting for, for the caller to delete.
    #[must_use]
    pub fn finish(&mut self, key: SpawnKey, got: Spawned, now: u64) -> Option<(SpawnKey, Spawned)> {
        self.in_flight.remove(&key);
        self.ready.insert(key, (got, now)).map(|(old, _)| (key, old))
    }

    pub fn take(&mut self, key: SpawnKey) -> Option<Spawned> {
        self.ready.remove(&key).map(|(s, _)| s)
    }

    pub fn holds(&self, ent: [u64; 2]) -> bool {
        self.ready.values().any(|(s, _)| s.ent == ent)
    }

    /// Another player's body that is about to be theirs.
    pub fn holds_player(&self, ent: [u64; 2]) -> bool {
        self.ready.iter().any(|(k, (s, _))| matches!(k, SpawnKey::PeerPed(_)) && s.ent == ent)
    }

    /// Nobody works on this one any more.
    pub fn cancel(&mut self, key: SpawnKey) {
        self.in_flight.remove(&key);
    }

    /// What was spawned for a peer or NPC that is gone by now.
    pub fn unclaimed(&mut self, now: u64) -> Vec<(SpawnKey, Spawned)> {
        let old: Vec<SpawnKey> = self
            .ready
            .iter()
            .filter(|(_, (_, at))| now.saturating_sub(*at) >= SPAWN_UNCLAIMED_MS)
            .map(|(k, _)| *k)
            .collect();
        old.into_iter().filter_map(|k| self.take(k).map(|s| (k, s))).collect()
    }
}

/// One entity for the second script fiber.
pub struct SpawnJob {
    pub key: SpawnKey,
    pub model: u64,
    /// Tried when `model` cannot be spawned; 0 for none.
    pub fallback: u64,
    pub pos: Vec3,
    pub heading_deg: f32,
    /// Behind everything that moves with a player.
    pub can_wait: bool,
    /// For a vehicle nobody sits in: where it goes, and what stands there.
    pub spot: Option<(Report, Vec<[u64; 2]>)>,
}

/// A vehicle's model gets this long, and that of a driven one twice as long. [ViceHook.dll 0x180087df4, for its own
/// spawns]
const MODEL_FRAMES: usize = 300;

/// What the second script fiber has to spawn. A vehicle stays in here until its model is loaded: meanwhile somebody may
/// drive off with it, or another one be wanted more.
#[derive(Default)]
pub struct SpawnQueue {
    /// Each with the frames its model has taken so far.
    jobs: VecDeque<(SpawnJob, usize)>,
    rest_until: u64,
}

impl SpawnQueue {
    pub const fn new() -> Self {
        Self { jobs: VecDeque::new(), rest_until: 0 }
    }

    /// Asked for again, one that can wait keeps its turn.
    pub fn add(&mut self, job: SpawnJob) {
        let before = self.jobs.iter().position(|(j, _)| j.key == job.key);
        match before {
            Some(i) if job.can_wait => self.jobs[i].0 = job,
            _ => {
                before.and_then(|i| self.jobs.remove(i));
                if job.can_wait { self.jobs.push_back((job, 0)) } else { self.jobs.push_front((job, 0)) }
            }
        }
    }

    /// Somebody drives this vehicle, and has it here by now. One that was to stand somewhere cannot wait any more.
    pub fn hurry(&mut self, key: SpawnKey, pos: Vec3, heading_deg: f32) {
        let Some(i) = self.jobs.iter().position(|(j, _)| j.key == key) else { return };
        let job = &mut self.jobs[i].0;
        (job.pos, job.heading_deg, job.spot) = (pos, heading_deg, None);
        if std::mem::take(&mut job.can_wait) {
            if let Some(first) = self.jobs.remove(i) {
                self.jobs.push_front(first);
            }
        }
    }

    /// The one to spawn in this frame, and whether its model is there. `has_model` also asks for the model: all that
    /// cannot wait load theirs at the same time, and hold up the others for no longer than `MODEL_FRAMES`.
    pub fn next(&mut self, now: u64, has_model: impl Fn(u64) -> bool) -> Option<(SpawnJob, bool)> {
        let hurried = self.jobs.iter().any(|(j, waited)| !j.can_wait && *waited < MODEL_FRAMES);
        let all = !hurried && now >= self.rest_until;
        let mut next = None;
        for (i, (job, waited)) in self.jobs.iter_mut().enumerate().filter(|(_, (j, _))| all || !j.can_wait) {
            if matches!(job.key, SpawnKey::Vehicle(_)) {
                let here = has_model(job.model);
                if here || *waited >= if job.can_wait { MODEL_FRAMES } else { 2 * MODEL_FRAMES } {
                    next = Some((i, here));
                    break;
                }
                *waited += 1;
            } else if next.is_none() {
                // ViceHook loads this one's model while it spawns it, and the vehicles' go on loading meanwhile.
                next = Some((i, true));
            }
            if job.can_wait {
                break;
            }
        }
        let (i, here) = next?;
        self.jobs.remove(i).map(|(job, _)| (job, here))
    }

    /// Nothing that can wait before `until`.
    pub fn rest(&mut self, until: u64) {
        self.rest_until = until;
    }

    /// The vehicles that are not `wanted` any more, which come out of the queue.
    pub fn give_up(&mut self, wanted: impl Fn(u64) -> bool) -> Vec<SpawnJob> {
        let gone = |job: &SpawnJob| matches!(job.key, SpawnKey::Vehicle(id) if !wanted(id));
        let (gone, jobs) = self.jobs.drain(..).partition(|(job, _)| gone(job));
        self.jobs = jobs;
        VecDeque::into_iter(gone).map(|(job, _)| job).collect()
    }

    pub fn clear(&mut self) -> Vec<SpawnJob> {
        self.jobs.drain(..).map(|(job, _)| job).collect()
    }
}

const UDP_GRACE_MS: u64 = 2200;
const UDP_FIRST_PING_MS: u64 = 5000;
const UDP_ALIVE_MS: u64 = 4500;
const UDP_PROBE_WINDOW_MS: u64 = 1500;
const UDP_BACKOFF_MIN_MS: u64 = 30_000;
const UDP_BACKOFF_MAX_MS: u64 = 300_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpPlan {
    pub send_state: bool,
    pub send_ping: bool,
}

/// Decides whether the client may talk UDP. The server switches to UDP snapshots on any datagram
/// from us, so a link that returns nothing must fall completely silent for TCP to resume.
pub struct UdpLink {
    connect_ms: u64,
    probe_at: u64,
    backoff: u64,
}

impl UdpLink {
    pub fn new(connect_ms: u64) -> Self {
        Self { connect_ms, probe_at: 0, backoff: UDP_BACKOFF_MIN_MS }
    }

    /// `last_rx_ms` is 0 while nothing was ever received over UDP.
    pub fn plan(&mut self, now: u64, last_rx_ms: u64) -> UdpPlan {
        let both = UdpPlan { send_state: true, send_ping: true };
        let ping_only = UdpPlan { send_state: false, send_ping: true };
        let silent = UdpPlan { send_state: false, send_ping: false };
        let age = now.saturating_sub(self.connect_ms);
        if last_rx_ms > 0 && now.saturating_sub(last_rx_ms) <= UDP_ALIVE_MS {
            self.probe_at = 0;
            self.backoff = UDP_BACKOFF_MIN_MS;
            return both;
        }
        if last_rx_ms == 0 {
            // Never heard anything: one-way or blocked. Try briefly, then stay on TCP for this session.
            return if age <= UDP_GRACE_MS {
                both
            } else if age <= UDP_FIRST_PING_MS {
                ping_only
            } else {
                silent
            };
        }
        // Was alive, went quiet: silent, with probes at a doubling interval.
        if self.probe_at == 0 {
            self.probe_at = now + self.backoff;
        }
        if now < self.probe_at {
            silent
        } else if now < self.probe_at + UDP_PROBE_WINDOW_MS {
            ping_only
        } else {
            self.backoff = (self.backoff * 2).min(UDP_BACKOFF_MAX_MS);
            self.probe_at = now + self.backoff;
            silent
        }
    }
}

struct Partial {
    snap: Snapshot,
    got: Vec<bool>,
}

/// Orders snapshots by tick. Returns `(snapshot, complete)`; an incomplete one is only safe to upsert.
#[derive(Default)]
pub struct SnapshotAssembler {
    applied: Option<u32>,
    partial: Option<Partial>,
}

impl SnapshotAssembler {
    fn stale(&self, tick: u32) -> bool {
        self.applied.is_some_and(|a| tick <= a) || self.partial.as_ref().is_some_and(|p| tick < p.snap.tick)
    }

    /// Releases an unfinished snapshot that a newer tick has overtaken.
    fn flush_older(&mut self, tick: u32, out: &mut Vec<(Snapshot, bool)>) {
        if self.partial.as_ref().is_some_and(|p| p.snap.tick < tick) {
            if let Some(p) = self.partial.take() {
                self.applied = Some(p.snap.tick);
                out.push((p.snap, false));
            }
        }
    }

    pub fn push_full(&mut self, snap: Snapshot) -> Vec<(Snapshot, bool)> {
        let mut out = Vec::new();
        if self.applied.is_some_and(|a| snap.tick <= a) {
            return out;
        }
        self.flush_older(snap.tick, &mut out);
        if self.partial.as_ref().is_some_and(|p| p.snap.tick <= snap.tick) {
            self.partial = None;
        }
        // A full (TCP) snapshot older than a pending partial still applies; the partial stays.
        self.applied = Some(snap.tick);
        out.push((snap, true));
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_chunk(
        &mut self,
        tick: u32,
        server_time_ms: u64,
        chunk_idx: u8,
        total_chunks: u8,
        world_env: WorldEnvState,
        players: Vec<NetPlayer>,
        entities: Vec<EntityState>,
    ) -> Vec<(Snapshot, bool)> {
        let mut out = Vec::new();
        if self.stale(tick) || chunk_idx >= total_chunks.max(1) {
            return out;
        }
        self.flush_older(tick, &mut out);
        let total = total_chunks.max(1) as usize;
        let p = self.partial.get_or_insert_with(|| Partial {
            snap: Snapshot {
                tick,
                server_time_ms,
                players: Vec::new(),
                entities: Vec::new(),
                your_last_input_seq: 0,
                world_env,
            },
            got: vec![false; total],
        });
        if p.got.len() == total && !p.got[chunk_idx as usize] {
            p.got[chunk_idx as usize] = true;
            p.snap.players.extend(players);
            p.snap.entities.extend(entities);
        }
        if p.got.iter().all(|&g| g) {
            if let Some(done) = self.partial.take() {
                self.applied = Some(done.snap.tick);
                out.push((done.snap, true));
            }
        }
        out
    }
}

const SPAWN_PROTECT_MS: u64 = 1500;
const TOMBSTONE_MS: u64 = 3000;

/// Replicated entities as seen by the client. TCP spawn/bind/despawn and tick snapshots race each other.
#[derive(Default)]
pub struct EntityStore {
    map: HashMap<u64, EntityState>,
    protected: HashMap<u64, u64>,
    dead: HashMap<u64, u64>,
}

impl EntityStore {
    pub fn apply(&mut self, entities: &[EntityState], complete: bool, now: u64) {
        self.protected.retain(|_, until| *until > now);
        self.dead.retain(|_, until| *until > now);
        if complete {
            let protected = &self.protected;
            self.map.retain(|id, _| protected.contains_key(id) || entities.iter().any(|e| e.net_id == *id));
        }
        for e in entities {
            if !self.dead.contains_key(&e.net_id) {
                self.map.insert(e.net_id, e.clone());
            }
        }
    }

    pub fn spawn(&mut self, e: EntityState, now: u64) {
        self.dead.remove(&e.net_id);
        self.protect(e.net_id, now);
        self.map.insert(e.net_id, e);
    }

    pub fn protect(&mut self, net_id: u64, now: u64) {
        self.protected.insert(net_id, now + SPAWN_PROTECT_MS);
    }

    pub fn is_protected(&self, net_id: u64, now: u64) -> bool {
        self.protected.get(&net_id).is_some_and(|until| *until > now)
    }

    pub fn despawn(&mut self, net_id: u64, now: u64) {
        self.map.remove(&net_id);
        self.protected.remove(&net_id);
        self.dead.insert(net_id, now + TOMBSTONE_MS);
    }

    pub fn get_mut(&mut self, net_id: u64) -> Option<&mut EntityState> {
        self.map.get_mut(&net_id)
    }

    pub fn snapshot_map(&self) -> HashMap<u64, EntityState> {
        self.map.clone()
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.protected.clear();
        self.dead.clear();
    }
}

const SHOT_HOLD_MS: u64 = 100;

/// Holds a one-frame "is shooting" edge long enough for several state packets to carry it.
/// Shorter than the 120 ms remote fire interval, so one shot replays as one bullet.
#[derive(Default)]
pub struct ShotLatch {
    until: u64,
}

impl ShotLatch {
    pub fn update(&mut self, now: u64, shooting_now: bool) -> bool {
        if shooting_now {
            self.until = now + SHOT_HOLD_MS;
        }
        now < self.until
    }
}

/// Frames in a row a spawned ped must report health above 0 before anything writes to its health.
pub const READY_FRAMES: u8 = 5;

/// Latched per ped handle: the async spawn path returns before the health component exists.
#[derive(Default)]
pub struct ReadyGate {
    ped: [u64; 2],
    frames: u8,
}

impl ReadyGate {
    /// A ped that already lived in the world needs no warm-up.
    pub fn ready(ped: [u64; 2]) -> Self {
        Self { ped, frames: READY_FRAMES }
    }

    pub fn is_ready(&self, ped: [u64; 2]) -> bool {
        self.ped == ped && self.frames >= READY_FRAMES
    }

    /// Call once per frame with the health just read. A different handle starts over.
    pub fn observe(&mut self, ped: [u64; 2], health: i32) -> bool {
        if self.ped != ped {
            *self = Self { ped, frames: 0 };
        }
        if self.frames < READY_FRAMES {
            self.frames = if health > 0 { self.frames + 1 } else { 0 };
        }
        self.frames >= READY_FRAMES
    }
}

/// Fires at most once per period; the first call always fires.
#[derive(Default)]
pub struct Cadence {
    last: Option<u64>,
}

impl Cadence {
    pub fn due(&mut self, now: u64, period_ms: u64) -> bool {
        let due = self.last.map_or(true, |l| now.saturating_sub(l) >= period_ms);
        if due {
            self.last = Some(now);
        }
        due
    }

    pub fn force(&mut self) {
        self.last = None;
    }
}

/// How far a destination or aim point must move before the task is issued again.
pub const TASK_MOVE_M: f32 = 0.75;
/// An unchanged task is reissued this often, in case the game dropped it.
pub const TASK_REFRESH_MS: u64 = 1000;

#[derive(Clone, Copy)]
pub struct TaskGoal {
    pub aiming: bool,
    pub speed: f32,
    pub dest: Vec3,
    pub aim: Vec3,
}

/// Reissue a movement/aim task only when its goal changed, else on the slow refresh.
#[derive(Default)]
pub struct TaskThrottle {
    last: Option<(TaskGoal, u64)>,
}

impl TaskThrottle {
    /// `min_gap_ms` bounds the rate when the goal changes every frame.
    pub fn should_issue(&mut self, now: u64, min_gap_ms: u64, goal: TaskGoal) -> bool {
        self.should_issue_moved(now, min_gap_ms, TASK_MOVE_M, goal)
    }

    /// Same, with an own distance the destination has to move.
    pub fn should_issue_moved(&mut self, now: u64, min_gap_ms: u64, move_m: f32, goal: TaskGoal) -> bool {
        let issue = match self.last {
            None => true,
            Some((prev, at)) => {
                let age = now.saturating_sub(at);
                let changed = prev.aiming != goal.aiming
                    || prev.speed != goal.speed
                    || prev.dest.dist2(goal.dest) > move_m * move_m
                    || (goal.aiming && prev.aim.dist2(goal.aim) > TASK_MOVE_M * TASK_MOVE_M);
                age >= TASK_REFRESH_MS || (changed && age >= min_gap_ms)
            }
        };
        if issue {
            self.last = Some((goal, now));
        }
        issue
    }

    /// Something else took over or cleared the ped's tasks.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

const VEL_WINDOW_US: u64 = 30_000;
const VEL_MAX_GAP_US: u64 = 500_000;
const VEL_MAX_STEP_M: f32 = 25.0;

/// Velocity from per-frame positions, differenced over at least 30 ms so frame-time jitter averages out.
#[derive(Default)]
pub struct VelocityEstimator {
    history: VecDeque<(u64, Vec3)>,
}

impl VelocityEstimator {
    pub fn update(&mut self, now_us: u64, pos: Vec3) -> Vec3 {
        if let Some(&(t, p)) = self.history.back() {
            let jump = p.dist2(pos) > VEL_MAX_STEP_M * VEL_MAX_STEP_M;
            if now_us < t || now_us - t > VEL_MAX_GAP_US || jump {
                self.history.clear();
            }
        }
        self.history.push_back((now_us, pos));
        // Keep the youngest sample that is already a full window old as the base.
        while self.history.len() > 2 && self.history[1].0 + VEL_WINDOW_US <= now_us {
            self.history.pop_front();
        }
        let (t0, p0) = self.history[0];
        if now_us <= t0 {
            return Vec3::default();
        }
        let dt = ((now_us - t0) as f32 / 1_000_000.0).max(0.008);
        Vec3 {
            x: ((pos.x - p0.x) / dt).clamp(-95.0, 95.0),
            y: ((pos.y - p0.y) / dt).clamp(-95.0, 95.0),
            z: ((pos.z - p0.z) / dt).clamp(-65.0, 65.0),
        }
    }
}

/// Velocity for a remote car replica: the sender's velocity plus a spring towards the target.
/// `snapped` means the car was just moved onto the target, so `cur` is no longer where it is.
pub fn vehicle_drive_velocity(cur: Vec3, target: Vec3, vel: Vec3, snapped: bool) -> Vec3 {
    let cur = if snapped { target } else { cur };
    // Gains and a cap on the correction: a hard spring makes the replica twitch with every late packet.
    let push = |err: f32, gain: f32| (err * gain).clamp(-8.0, 8.0);
    Vec3 {
        x: vel.x + push(target.x - cur.x, 2.5),
        y: vel.y + push(target.y - cur.y, 2.5),
        z: vel.z + push(target.z - cur.z, 2.0),
    }
}

/// Gap at which a driven replica car is moved outright; grows with speed because latency does.
pub fn vehicle_snap_m(vel: Vec3) -> f32 {
    let speed = (vel.x * vel.x + vel.y * vel.y + vel.z * vel.z).sqrt();
    (5.0 + speed * 0.15).min(14.0)
}

/// The vehicle rotation travels as the game gives it, in radians.
fn lerp_angle_rad(a: f32, b: f32, t: f32) -> f32 {
    lerp_angle_deg(a.to_degrees(), b.to_degrees(), t).to_radians()
}

fn lerp_angle_deg(a: f32, b: f32, t: f32) -> f32 {
    let mut diff = (b - a) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    a + diff * t.clamp(0.0, 1.0)
}

#[derive(Clone)]
pub struct SnapshotSample {
    pub server_time_ms: u64,
    pub tick: u32,
    pub pos: Vec3,
    pub heading: f32,
    pub health: f32,
    pub in_vehicle: bool,
    pub ext: PeerExtState,
}

const REPEAT_MAX_MS: u64 = 100;
const REPEAT_MIN_SPEED: f32 = 1.0;

fn repeats(prev: &SnapshotSample, next: &SnapshotSample) -> bool {
    let v = next.ext.vel;
    v.x * v.x + v.y * v.y + v.z * v.z > REPEAT_MIN_SPEED * REPEAT_MIN_SPEED
        && next.server_time_ms.saturating_sub(prev.server_time_ms) <= REPEAT_MAX_MS
        && next.in_vehicle == prev.in_vehicle
        && next.pos == prev.pos
        && next.ext.veh_pos == prev.ext.veh_pos
}

pub struct InterpBuffer {
    samples: VecDeque<SnapshotSample>,
}

impl InterpBuffer {
    pub fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(128),
        }
    }
    pub fn push(&mut self, mut s: SnapshotSample) {
        if let Some(back) = self.samples.back_mut() {
            if back.tick >= s.tick {
                return;
            }
            // The server ticks faster than a sender's game produces positions, so a moving player
            // is often repeated. Keep the time the position was first seen: stamping the repeat as
            // new would replay it as a stop followed by a jump.
            if repeats(back, &s) {
                s.server_time_ms = back.server_time_ms;
                *back = s;
                return;
            }
        }
        self.samples.push_back(s);
        while self.samples.len() > 64 {
            self.samples.pop_front();
        }
    }
    pub fn sample(&self, render_time_ms: u64) -> Option<SnapshotSample> {
        if self.samples.len() < 2 {
            return self.samples.back().cloned();
        }
        for i in 0..self.samples.len() - 1 {
            let a = &self.samples[i];
            let b = &self.samples[i + 1];
            if a.server_time_ms <= render_time_ms && render_time_ms <= b.server_time_ms {
                let span = (b.server_time_ms - a.server_time_ms).max(1) as f32;
                let t = ((render_time_ms - a.server_time_ms) as f32 / span).clamp(0.0, 1.0);
                let mut ext = b.ext.clone();
                ext.vel = a.ext.vel.lerp(b.ext.vel, t);
                if a.ext.veh_model != 0 && (a.ext.veh_model, a.ext.veh_id) == (b.ext.veh_model, b.ext.veh_id) {
                    ext.veh_pos = a.ext.veh_pos.lerp(b.ext.veh_pos, t);
                    ext.veh_rot = Vec3 {
                        x: lerp_angle_rad(a.ext.veh_rot.x, b.ext.veh_rot.x, t),
                        y: lerp_angle_rad(a.ext.veh_rot.y, b.ext.veh_rot.y, t),
                        z: lerp_angle_rad(a.ext.veh_rot.z, b.ext.veh_rot.z, t),
                    };
                }
                return Some(SnapshotSample {
                    server_time_ms: render_time_ms,
                    tick: b.tick,
                    pos: a.pos.lerp(b.pos, t),
                    heading: lerp_angle_deg(a.heading, b.heading, t),
                    health: b.health,
                    in_vehicle: b.in_vehicle,
                    ext,
                });
            }
        }
        if let Some(last) = self.samples.back() {
            if render_time_ms > last.server_time_ms {
                // Dead-reckoning extrapolation up to 110ms for zero-lag movement during network jitter!
                let dt = ((render_time_ms - last.server_time_ms).min(110) as f32) / 1000.0;
                let mut out = last.clone();
                if out.in_vehicle && out.ext.veh_model != 0 {
                    out.ext.veh_pos = Vec3 {
                        x: out.ext.veh_pos.x + out.ext.vel.x * dt,
                        y: out.ext.veh_pos.y + out.ext.vel.y * dt,
                        z: out.ext.veh_pos.z + out.ext.vel.z * dt,
                    };
                }
                out.pos = Vec3 {
                    x: out.pos.x + out.ext.vel.x * dt,
                    y: out.pos.y + out.ext.vel.y * dt,
                    z: out.pos.z + out.ext.vel.z * dt,
                };
                return Some(out);
            }
        }
        self.samples.front().cloned()
    }
}

/// The mission graph only moves when the on-screen objective does; the gap stops a flickering
/// objective from rescanning back to back.
pub fn flow_rescan_due(seen_objective: &str, objective: &str, since_scan_ms: u64) -> bool {
    seen_objective != objective && since_scan_ms >= 10_000
}

pub use rfo_shared::UNARMED;
const WEAPON_MIN_GAP_MS: u64 = 150;
const WEAPON_RETRY_MIN_MS: u64 = 1000;
const WEAPON_RETRY_MAX_MS: u64 = 30_000;

/// The weapon a replica is known to hold. Only a give that worked counts; a failed one is retried
/// with a growing gap, because the call can block the script thread for frames.
#[derive(Default)]
pub struct WeaponSync {
    held: u32,
    /// Handed over by an earlier user: what it holds has to be set once.
    unknown: bool,
    last_try: Option<(u32, u64)>,
    fails: u32,
}

impl WeaponSync {
    pub fn holding(weapon: u32) -> Self {
        Self { held: Self::norm(weapon), ..Self::default() }
    }

    pub fn unknown() -> Self {
        Self { unknown: true, ..Self::default() }
    }

    fn norm(weapon: u32) -> u32 {
        if rfo_shared::is_unarmed(weapon) { 0 } else { weapon }
    }

    pub fn due(&self, now: u64, wanted: u32) -> bool {
        let wanted = Self::norm(wanted);
        if !self.unknown && self.held == wanted {
            return false;
        }
        let Some((tried, at)) = self.last_try else { return true };
        let gap = if tried == wanted && self.fails > 0 {
            (WEAPON_RETRY_MIN_MS << (self.fails - 1).min(5)).min(WEAPON_RETRY_MAX_MS)
        } else {
            WEAPON_MIN_GAP_MS
        };
        now.saturating_sub(at) >= gap
    }

    pub fn record(&mut self, now: u64, wanted: u32, ok: bool) {
        let wanted = Self::norm(wanted);
        let same = self.last_try.is_some_and(|(w, _)| w == wanted);
        self.last_try = Some((wanted, now));
        if ok {
            self.held = wanted;
            self.unknown = false;
            self.fails = 0;
        } else {
            // The old weapon may be gone from the hand by now.
            self.unknown = true;
            self.fails = if same { self.fails.saturating_add(1) } else { 1 };
        }
    }
}

/// One evasive move. The game's own leaves the body lying for seconds, so it is cut once it has rolled. How long the
/// body winds up for differs from one move to the next, so the clock runs from the moment it is down.
/// [measured in the running game 2026-12-25, 30 times: down after 0.9 to 1.9 s, as the game picks | build 1794606036]
#[derive(Default, Clone, Copy)]
pub struct Dodge {
    from: Option<u64>,
    down: Option<u64>,
}

impl Dodge {
    /// The head stands about 0.6 m above the middle of the body.
    const DOWN_M: f32 = 0.0;
    const ROLL_MS: u64 = 450;
    const AT_MOST_MS: u64 = 2500;

    pub const fn none() -> Self {
        Self { from: None, down: None }
    }

    pub fn start(&mut self, now: u64) {
        *self = Self { from: Some(now), down: None };
    }

    pub fn runs(&self) -> bool {
        self.from.is_some()
    }

    /// True once, when the body has to be stood up.
    pub fn is_over(&mut self, now: u64, head_m: Option<f32>) -> bool {
        let Some(from) = self.from else { return false };
        if self.down.is_none() && head_m.is_some_and(|m| m < Self::DOWN_M) {
            self.down = Some(now);
        }
        let over = now.saturating_sub(from) >= Self::AT_MOST_MS
            || self.down.is_some_and(|at| now.saturating_sub(at) >= Self::ROLL_MS);
        if over {
            self.forget();
        }
        over
    }

    pub fn forget(&mut self) {
        *self = Self::none();
    }
}

/// What has been applied to one replica ped. Replaced as a whole when the ped is.
pub struct ReplicaPed {
    pub seated_car: [u64; 2],
    pub in_veh_seat: i8,
    pub weapon: WeaponSync,
    pub last_task_ms: u64,
    pub last_bullet_ms: u64,
    pub last_move_mode: u8,
    pub was_jumping: bool,
    pub was_dodging: bool,
    pub dodge: Dodge,
    pub was_downed: bool,
    pub was_in_scenario: bool,
    pub was_melee: bool,
    pub pvp_applied: Option<bool>,
    pub health: ReadyGate,
    pub move_task: TaskThrottle,
    pub warp: WarpGate,
    pub follow: Follow,
    /// The body whose side was last set, and whether it was made a foe.
    pub foe: Option<([u64; 2], bool)>,
    /// The body and the relationship group it came with, to give it back after PvP.
    pub home_group: Option<([u64; 2], u32)>,
}

impl Default for ReplicaPed {
    fn default() -> Self {
        Self {
            seated_car: [0, 0],
            in_veh_seat: -128,
            weapon: WeaponSync::default(),
            last_task_ms: 0,
            last_bullet_ms: 0,
            last_move_mode: 0,
            was_jumping: false,
            was_dodging: false,
            dodge: Dodge::default(),
            was_downed: false,
            was_in_scenario: false,
            was_melee: false,
            pvp_applied: None,
            health: ReadyGate::default(),
            move_task: TaskThrottle::default(),
            warp: WarpGate::default(),
            follow: Follow::default(),
            foe: None,
            home_group: None,
        }
    }
}

const HIT_REPORT_MS: u64 = 100;
/// Least damage one report carries: melee hits often cost the local copy no health.
const HIT_MIN_DAMAGE: f32 = 24.0;
const HIT_KILL_MIN: f32 = 40.0;

/// The local player's hits on someone else's NPC, summed between reports.
#[derive(Default)]
pub struct HitAccumulator {
    /// Damage and the weapon of the latest hit.
    pending: Option<(f32, u32)>,
    last_report: Option<u64>,
}

impl HitAccumulator {
    /// `lost_hp` is what the ped lost since its health was last written. `killed` carries the
    /// server-side health when the hit killed the local copy: the whole of it, earlier hits included.
    pub fn add(&mut self, lost_hp: i32, killed: Option<f32>, weapon: u32) {
        let before = self.pending.map_or(0.0, |p| p.0);
        let sum = before + lost_hp.max(0) as f32;
        let damage = killed.map_or(sum, |hp| hp.max(HIT_KILL_MIN));
        self.pending = Some((damage, weapon));
    }

    fn unreported(&self) -> Option<(f32, u32)> {
        self.pending.map(|(d, w)| (d.max(HIT_MIN_DAMAGE), w))
    }

    /// Server health less the hits it does not know about; 0 only when those are lethal.
    pub fn predicted_hp(&self, server_hp: f32) -> i32 {
        match self.unreported() {
            Some((d, _)) => (server_hp - d).max(0.0).round() as i32,
            None => (server_hp.round() as i32).max(1),
        }
    }

    /// Call every frame: the summed damage once a report is allowed.
    pub fn flush(&mut self, now: u64) -> Option<(f32, u32)> {
        if self.last_report.is_some_and(|t| now.saturating_sub(t) < HIT_REPORT_MS) {
            return None;
        }
        let out = self.unreported()?;
        self.pending = None;
        self.last_report = Some(now);
        Some(out)
    }

    pub fn clear(&mut self) {
        self.pending = None;
    }
}

const STALE_STATE_MS: u64 = 250;

/// The network thread keeps sending while the script thread is stalled or the game is paused:
/// an old sample keeps its position but no longer claims to be moving.
pub fn hold_if_stale(ext: &mut PeerExtState, age_ms: Option<u64>) {
    if age_ms.map_or(true, |a| a > STALE_STATE_MS) {
        ext.vel = Vec3::default();
        ext.veh_speed = 0.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviveCleanup {
    pub clear_downed: bool,
    pub clear_invincible: bool,
}

/// What the downed state switched on and a revive has to switch off. God mode keeps its invincibility.
pub fn revive_cleanup(was_downed: bool, god_mode: bool) -> ReviveCleanup {
    ReviveCleanup { clear_downed: was_downed, clear_invincible: was_downed && !god_mode }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCar {
    OnFoot,
    In([u64; 2]),
    /// No ped right now, or the game did not answer.
    Unknown,
}

pub fn may_remove_car(car: [u64; 2], local: LocalCar) -> bool {
    match local {
        LocalCar::OnFoot => true,
        LocalCar::In(c) => c != car,
        LocalCar::Unknown => false,
    }
}

/// The part of the map a player may not leave, seen from above; it has no floor and no ceiling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fence {
    west: f32,
    south: f32,
    east: f32,
    north: f32,
}

impl Fence {
    /// Someone put back stands this far inside the line.
    const INSIDE_M: f32 = 0.25;
    /// Further out than this they did not walk or drive there: only the server knows a safe spot to send them to.
    const REACH_M: f32 = 25.0;
    const SMALLEST_M: f32 = 20.0;

    pub fn new(west: f32, south: f32, east: f32, north: f32) -> Option<Self> {
        let sound = [west, south, east, north].iter().all(|v| v.is_finite());
        (sound && east - west >= Self::SMALLEST_M && north - south >= Self::SMALLEST_M)
            .then_some(Self { west, south, east, north })
    }

    /// For someone who stepped over the line: where they go, and the speed they keep, which never points outwards.
    pub fn hold(&self, pos: Vec3, vel: Vec3) -> Option<(Vec3, Vec3)> {
        let axis = |p: f32, v: f32, low: f32, high: f32| {
            if p < low {
                (low + Self::INSIDE_M, v.max(0.0), low - p)
            } else if p > high {
                (high - Self::INSIDE_M, v.min(0.0), p - high)
            } else {
                (p, v, 0.0)
            }
        };
        let (x, vx, out_x) = axis(pos.x, vel.x, self.west, self.east);
        let (y, vy, out_y) = axis(pos.y, vel.y, self.south, self.north);
        let out = out_x.max(out_y);
        (out > 0.0 && out <= Self::REACH_M).then_some((Vec3 { x, y, z: pos.z }, Vec3 { x: vx, y: vy, z: vel.z }))
    }
}

/// What the camera sees: turns places in the world into places on a 16:9 screen, 0 to 1.
#[derive(Debug, Clone, Copy)]
pub struct CameraView {
    pub pos: Vec3,
    /// Radians.
    pub pitch: f32,
    pub yaw: f32,
    pub fov: f32,
}

impl CameraView {
    /// `None` behind the camera; a place beside the screen gives numbers outside 0 to 1.
    pub fn project(&self, world: Vec3) -> Option<(f32, f32)> {
        let ((sin_p, cos_p), (sin_y, cos_y)) = (self.pitch.sin_cos(), self.yaw.sin_cos());
        let (dx, dy, dz) = (world.x - self.pos.x, world.y - self.pos.y, world.z - self.pos.z);
        let depth = -dx * sin_y * cos_p + dy * cos_y * cos_p + dz * sin_p;
        if depth <= 0.25 {
            return None;
        }
        let right = dx * cos_y + dy * sin_y;
        let up = dx * sin_y * sin_p - dy * cos_y * sin_p + dz * cos_p;
        let tan_v = (self.fov * 0.5).tan();
        let tan_h = tan_v * (16.0 / 9.0);
        Some((0.5 + 0.5 * right / (depth * tan_h), 0.5 - 0.5 * up / (depth * tan_v)))
    }
}

/// Released cars, with their model, that wait for the local player to get out.
#[derive(Default)]
pub struct HeldCars {
    cars: Vec<(u64, [u64; 2])>,
}

impl HeldCars {
    pub fn hold(&mut self, model: u64, car: [u64; 2]) {
        if !self.cars.iter().any(|(_, c)| *c == car) {
            self.cars.push((model, car));
        }
    }

    pub fn has(&self, car: [u64; 2]) -> bool {
        self.cars.iter().any(|(_, c)| *c == car)
    }

    /// Removes and returns every car that may be deleted now.
    pub fn take_free(&mut self, local: LocalCar) -> Vec<(u64, [u64; 2])> {
        let (free, held) = self.cars.drain(..).partition(|(_, c)| may_remove_car(*c, local));
        self.cars = held;
        free
    }

    pub fn len(&self) -> usize {
        self.cars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cars.is_empty()
    }
}

/// Addresses to try for `server_addr`, IPv4 first. Never substitutes another host.
pub fn server_addr_candidates(
    raw: &str,
    resolve: impl FnOnce(&str) -> std::io::Result<Vec<SocketAddr>>,
) -> Result<Vec<SocketAddr>, String> {
    let raw = raw.trim();
    if let Ok(a) = raw.parse() {
        return Ok(vec![a]);
    }
    let mut found =
        resolve(raw).map_err(|e| format!("server_addr '{raw}' could not be resolved (expected host:port): {e}"))?;
    if found.is_empty() {
        return Err(format!("server_addr '{raw}' resolved to no address"));
    }
    found.sort_by_key(|a| a.is_ipv6());
    found.dedup();
    Ok(found)
}

/// What stands above another player. The marks keep names and numbers in their own direction between Arabic words, as
/// `T.bidi` of 00_ui_kit does.
pub fn name_tag(name: &str, doing: &str, metres: f32, ping_ms: u32) -> String {
    let ltr = |s: &str| format!("\u{200f}\u{202a}{s}\u{202c}\u{200f}");
    let arabic = name.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c));
    let name = if arabic { name.to_owned() } else { ltr(name) };
    let ping = if ping_ms > 0 { ltr(&format!("{ping_ms} ms")) } else { String::new() };
    let facts = [doing.to_owned(), ltr(&format!("{metres:.0}")) + " م", ping];
    let facts: Vec<String> = facts.into_iter().filter(|f| !f.is_empty()).collect();
    format!("\u{202b}{name} [{}]\u{202c}", facts.join(" • "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::EntityKind;

    fn ent(id: u64) -> EntityState {
        EntityState {
            net_id: id,
            kind: EntityKind::Npc,
            owner: None,
            pos: Vec3::default(),
            heading: 0.0,
            health: 100.0,
            max_health: 100.0,
            model_hash: 0,
            vel: Vec3::default(),
            weapon_hash: 0,
            action_flags: 0,
            target_peer: None,
        }
    }

    fn chunk(a: &mut SnapshotAssembler, tick: u32, idx: u8, total: u8, id: u64) -> Vec<(Snapshot, bool)> {
        a.push_chunk(tick, tick as u64, idx, total, WorldEnvState::default(), Vec::new(), vec![ent(id)])
    }

    #[test]
    fn a_name_tag_reads_from_the_right() {
        let plain = |t: String| t.replace(['\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}'], "");
        assert_eq!(plain(name_tag("Player", "", 1.2, 396)), "Player [1 م • 396 ms]");
        assert_eq!(plain(name_tag("عادل", "مركبة", 40.0, 0)), "عادل [مركبة • 40 م]");
        let tag = name_tag("Player", "", 1.2, 396);
        assert!(tag.starts_with("\u{202b}\u{200f}\u{202a}Player\u{202c}\u{200f} ["), "{tag:?}");
        assert!(tag.contains("\u{202a}396 ms\u{202c}"), "the unit stays with its number: {tag:?}");
    }

    #[test]
    fn clock_offset_uses_lowest_rtt_and_server_domain() {
        let mut c = ClockSync::default();
        c.add(400, 1_000_000, 5_000);
        c.add(40, 1_000_100, 5_100);
        assert_eq!(c.offset_ms(), 995_020);
        assert_eq!(c.render_time(6_000, 40, INTERP_DELAY_MS), 6_000 + 995_020 - INTERP_DELAY_MS - 20);
        let mut behind = ClockSync::default();
        behind.add(0, 1_000, 9_000);
        assert_eq!(behind.offset_ms(), -8_000);
    }

    #[test]
    fn udp_never_answered_goes_silent_for_the_session() {
        let mut l = UdpLink::new(1_000);
        assert_eq!(l.plan(1_100, 0), UdpPlan { send_state: true, send_ping: true });
        assert_eq!(l.plan(4_000, 0), UdpPlan { send_state: false, send_ping: true });
        assert_eq!(l.plan(7_000, 0), UdpPlan { send_state: false, send_ping: false });
        assert_eq!(l.plan(900_000, 0), UdpPlan { send_state: false, send_ping: false });
    }

    #[test]
    fn udp_lost_link_probes_with_backoff_and_recovers() {
        let mut l = UdpLink::new(0);
        assert!(l.plan(1_000, 900).send_state);
        assert_eq!(l.plan(10_000, 900), UdpPlan { send_state: false, send_ping: false });
        assert_eq!(l.plan(40_000, 900), UdpPlan { send_state: false, send_ping: true });
        assert!(!l.plan(42_000, 900).send_ping);
        assert!(!l.plan(72_000, 900).send_ping);
        assert!(l.plan(102_000, 900).send_ping);
        assert!(l.plan(102_100, 102_050).send_state);
    }

    #[test]
    fn late_chunks_never_replace_newer_ones() {
        let mut a = SnapshotAssembler::default();
        assert!(chunk(&mut a, 10, 0, 2, 1).is_empty());
        assert!(chunk(&mut a, 9, 0, 2, 2).is_empty());
        let out = chunk(&mut a, 10, 1, 2, 3);
        assert_eq!(out.len(), 1);
        assert!(out[0].1);
        assert_eq!(out[0].0.entities.len(), 2);
        assert!(chunk(&mut a, 10, 0, 2, 1).is_empty());
    }

    #[test]
    fn lost_chunk_is_released_as_incomplete() {
        let mut a = SnapshotAssembler::default();
        assert!(chunk(&mut a, 5, 0, 2, 1).is_empty());
        let out = chunk(&mut a, 6, 0, 2, 2);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0.tick, out[0].1), (5, false));
    }

    #[test]
    fn incomplete_snapshot_and_fresh_spawn_cause_no_despawn() {
        let mut s = EntityStore::default();
        s.apply(&[ent(1), ent(2)], true, 0);
        s.apply(&[ent(1)], false, 10);
        assert_eq!(s.snapshot_map().len(), 2);
        s.spawn(ent(3), 20);
        s.apply(&[ent(1)], true, 30);
        assert!(s.snapshot_map().contains_key(&3));
        assert!(!s.snapshot_map().contains_key(&2));
        s.apply(&[ent(1)], true, 5_000);
        assert!(!s.snapshot_map().contains_key(&3));
        s.despawn(1, 6_000);
        s.apply(&[ent(1)], true, 6_100);
        assert!(s.snapshot_map().is_empty());
    }

    #[test]
    fn single_shot_is_held_briefly() {
        let mut l = ShotLatch::default();
        assert!(!l.update(0, false));
        assert!(l.update(16, true));
        assert!(l.update(110, false));
        assert!(!l.update(116, false));
    }

    fn at(x: f32) -> Vec3 {
        Vec3 { x, y: 0.0, z: 0.0 }
    }

    #[test]
    fn health_gate_needs_consecutive_frames_and_restarts_per_ped() {
        let mut g = ReadyGate::default();
        let ped = [1, 2];
        for _ in 0..READY_FRAMES - 1 {
            assert!(!g.observe(ped, 200));
        }
        assert!(!g.observe(ped, 0));
        for _ in 0..READY_FRAMES - 1 {
            assert!(!g.observe(ped, 200));
        }
        assert!(g.observe(ped, 200));
        assert!(g.observe(ped, 0), "latched: a later death does not close the gate");
        assert!(!g.observe([3, 4], 200));
        assert!(!g.is_ready(ped));
        assert!(ReadyGate::ready(ped).is_ready(ped));
    }

    #[test]
    fn cadence_fires_first_then_per_period() {
        let mut c = Cadence::default();
        assert!(c.due(0, 200));
        assert!(!c.due(199, 200));
        assert!(c.due(200, 200));
        c.force();
        assert!(c.due(201, 200));
    }

    #[test]
    fn task_is_reissued_only_on_change_or_refresh() {
        let mut t = TaskThrottle::default();
        let g = TaskGoal { aiming: false, speed: 1.0, dest: at(0.0), aim: at(0.0) };
        assert!(t.should_issue(0, 140, g));
        assert!(!t.should_issue(500, 140, TaskGoal { dest: at(0.5), aim: at(50.0), ..g }));
        assert!(t.should_issue(600, 140, TaskGoal { dest: at(1.0), ..g }));
        assert!(!t.should_issue(700, 140, TaskGoal { speed: 2.0, ..g }), "rate bound");
        assert!(t.should_issue(740, 140, TaskGoal { speed: 2.0, ..g }));
        assert!(t.should_issue(1740, 140, TaskGoal { speed: 2.0, ..g }));
        t.reset();
        assert!(t.should_issue(1741, 140, g));
    }

    #[test]
    fn velocity_from_frame_samples_is_steady_and_drops_teleports() {
        let mut v = VelocityEstimator::default();
        let mut out = v.update(0, at(0.0));
        assert_eq!(out, Vec3::default());
        for i in 1..10u64 {
            let t = i * 16_667;
            out = v.update(t, at(t as f32 * 10.0 / 1_000_000.0));
        }
        assert!((out.x - 10.0).abs() < 0.01, "{}", out.x);
        assert_eq!(v.update(200_000, at(500.0)), Vec3::default());
    }

    #[test]
    fn interpolation_follows_the_frame_time() {
        let mut b = InterpBuffer::new();
        for (tick, ms, x) in [(1, 1000, 0.0), (2, 1016, 1.6)] {
            let ext = PeerExtState { vel: at(100.0), ..Default::default() };
            b.push(SnapshotSample {
                server_time_ms: ms,
                tick,
                pos: at(x),
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                ext,
            });
        }
        let x = |t| b.sample(t).map(|s| s.pos.x).unwrap_or(f32::NAN);
        assert!((x(1004) - 0.4).abs() < 0.001);
        assert!((x(1012) - 1.2).abs() < 0.001);
        assert!((x(1026) - 2.6).abs() < 0.001);
        assert!((x(5000) - 12.6).abs() < 0.001, "extrapolation stops at 110 ms");
    }

    #[test]
    fn nothing_slides_from_one_vehicle_to_the_next_one_of_the_model() {
        let between = |ids: [u64; 2]| {
            let mut b = InterpBuffer::new();
            for (tick, veh_id, x) in [(1, ids[0], 0.0), (2, ids[1], 10.0)] {
                let ext = PeerExtState { veh_model: 7, veh_id, veh_pos: at(x), ..Default::default() };
                let server_time_ms = 1000 + u64::from(tick) * 16;
                b.push(SnapshotSample {
                    server_time_ms,
                    tick,
                    pos: at(x),
                    heading: 0.0,
                    health: 100.0,
                    in_vehicle: true,
                    ext,
                });
            }
            b.sample(1024).unwrap().ext.veh_pos.x
        };
        assert_eq!(between([40, 40]), 5.0);
        assert_eq!(between([40, 41]), 10.0);
    }

    /// 60 Hz send and server tick with jitter; returns the RMS (m) of the on-screen error around its
    /// mean lag, for a target moving at 20 m/s whose game produces a new position every `game_ms`.
    fn simulated_error(game_ms: f64) -> f32 {
        const V: f64 = 20.0;
        let mut rng = 12345u64;
        let mut jitter = |amp: f64| {
            rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((rng >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 2.0 * amp
        };
        // (arrival at server, x)
        let mut uplink = Vec::new();
        let mut t = 0.0;
        while t < 6000.0 {
            let x = V * (t / game_ms).floor() * game_ms / 1000.0;
            uplink.push((t + 20.0 + jitter(3.0), x));
            t += 17.0 + jitter(2.0);
        }
        // (arrival at client, tick, server time, x)
        let mut downlink = Vec::new();
        for tick in 1..340u32 {
            let st = 40.0 + f64::from(tick) * 1000.0 / 60.0;
            if let Some(&(_, x)) = uplink.iter().rev().find(|u| u.0 <= st) {
                downlink.push((st + 20.0 + jitter(3.0), tick, st.floor() as u64, x));
            }
        }
        let mut buf = InterpBuffer::new();
        let mut next = 0;
        let mut errors = Vec::new();
        let mut now = 500.0;
        while now < 5000.0 {
            while next < downlink.len() && downlink[next].0 <= now {
                let (_, tick, server_time_ms, x) = downlink[next];
                next += 1;
                let ext = PeerExtState { vel: at(V as f32), ..Default::default() };
                buf.push(SnapshotSample {
                    server_time_ms,
                    tick,
                    pos: at(x as f32),
                    heading: 0.0,
                    health: 100.0,
                    in_vehicle: false,
                    ext,
                });
            }
            let render = (now - 20.0 - INTERP_DELAY_MS as f64) as u64;
            let x = buf.sample(render).map_or(0.0, |s| s.pos.x);
            errors.push((V * render as f64 / 1000.0) as f32 - x);
            now += 1000.0 / 60.0;
        }
        let mean = errors.iter().sum::<f32>() / errors.len() as f32;
        (errors.iter().map(|e| (e - mean).powi(2)).sum::<f32>() / errors.len() as f32).sqrt()
    }

    #[test]
    fn snapped_car_gets_no_correction_for_the_gap_it_no_longer_has() {
        let vel = Vec3 { x: 30.0, y: 0.0, z: 0.0 };
        assert_eq!(vehicle_drive_velocity(at(0.0), at(3.0), vel, true), vel);
        assert_eq!(vehicle_drive_velocity(at(2.0), at(3.0), vel, false).x, 32.5);
        assert_eq!(vehicle_drive_velocity(at(0.0), at(100.0), vel, false).x, 38.0, "capped");
        assert_eq!(vehicle_snap_m(Vec3::default()), 5.0);
        assert_eq!(vehicle_snap_m(at(30.0)), 9.5);
        assert_eq!(vehicle_snap_m(at(500.0)), 14.0);
    }

    #[test]
    fn delay_follows_jitter_and_recovers() {
        let mut d = AdaptiveDelay::default();
        for i in 0..200u64 {
            d.observe(i * 16, i * 16);
            assert_eq!(d.step(), INTERP_DELAY_MS, "steady arrivals keep the base delay");
        }
        let mut last = INTERP_DELAY_MS;
        for i in 200..600u64 {
            d.observe(i * 16 + if i % 2 == 0 { 30 } else { 0 }, i * 16);
            let now = d.step();
            assert!(now <= last + 2, "moves gradually");
            last = now;
        }
        assert!(last > INTERP_DELAY_MS + 30 && last <= 160, "{last}");
        for i in 600..3000u64 {
            d.observe(i * 16, i * 16);
            last = d.step();
        }
        assert!(last <= INTERP_DELAY_MS + 2, "{last}");
    }

    #[test]
    fn warp_only_when_far_or_stuck() {
        let mut w = WarpGate::default();
        assert!(!w.should_warp(0, 1.0, 0.0));
        assert!(!w.should_warp(100, 4.0, 0.0));
        assert!(!w.should_warp(1_500, 4.0, 0.0));
        assert!(w.should_warp(1_600, 4.0, 0.0));
        assert!(!w.should_warp(1_700, 4.0, 0.0), "starts over");
        assert!(!w.should_warp(1_800, 1.0, 0.0));
        assert!(!w.should_warp(3_300, 4.0, 0.0), "catching up clears the timer");
        assert!(w.should_warp(3_301, 8.0, 0.0));
        assert!(w.should_warp(3_302, 0.0, 4.0));
        assert_eq!(goto_lead_m(0), 0.0);
        assert!((1..=3).all(|m| goto_lead_m(m) > goto_reissue_m(m)) && goto_lead_m(3) > goto_lead_m(2));
    }

    /// An owner who runs at 6 m/s and turns round every two seconds, and a replica whose legs do 80% of that.
    /// `push_holds`: whether the game lets a velocity move the body. Returns the largest gap after the first second.
    fn chase(level: u8, push_holds: bool) -> f32 {
        let (mut owner, mut body, mut worst) = (0.0f32, 0.0f32, 0.0f32);
        let mut f = Follow::default();
        for frame in 0..600u64 {
            let now = frame * 33;
            let v = if (now / 2000) % 2 == 0 { 6.0 } else { -6.0 };
            owner += v * 0.033;
            let gap = owner - body;
            let legs = gap.signum() * 4.8 * 0.033;
            body += match if level == 0 { FollowStep::Legs } else { f.step(now, (gap, 0.0), (v, 0.0), level) } {
                FollowStep::Push { vx, .. } if push_holds => vx * 0.033,
                FollowStep::Glide { dx, .. } => legs.clamp(-gap.abs(), gap.abs()) + dx,
                _ => legs.clamp(-gap.abs(), gap.abs()),
            };
            if now > 1000 {
                worst = worst.max((owner - body).abs());
            }
        }
        worst
    }

    #[test]
    fn a_replica_stays_with_its_owner_whichever_way_the_game_lets_it_be_moved() {
        assert!(chase(0, false) > 2.0, "legs alone fall behind: {}", chase(0, false));
        assert!(chase(1, true) < 0.6, "a push that holds: {}", chase(1, true));
        assert!(chase(2, true) < 0.6, "{}", chase(2, true));
        assert!(chase(2, false) < 1.1, "a push the game ignores: {}", chase(2, false));
        assert!(chase(1, false) > 2.0, "level 1 has nothing else");
    }

    #[test]
    fn follow_pushes_first_and_moves_the_body_only_when_that_did_not_help() {
        let mut f = Follow::default();
        assert_eq!(f.step(0, (0.2, 0.1), (3.0, 0.0), 2), FollowStep::Legs);
        let FollowStep::Push { vx, vy } = f.step(33, (0.5, 0.0), (3.0, 0.0), 2) else { panic!() };
        assert!((vx - 6.0).abs() < 1e-3 && vy == 0.0, "the owner's speed and six times the gap: {vx}");
        assert!(matches!(f.step(66, (0.9, 0.0), (0.0, 0.0), 2), FollowStep::Push { .. }), "not yet");
        let FollowStep::Glide { dx, dy, part } = f.step(100, (1.5, 0.0), (0.0, 0.0), 2) else { panic!() };
        assert!(dx > 0.0 && dx <= 1.5 && dy == 0.0 && (part - dx / 1.5).abs() < 1e-4);
        assert!(matches!(f.step(433, (0.6, 0.0), (0.0, 0.0), 2), FollowStep::Glide { .. }), "until it is there");
        assert_eq!(f.step(466, (0.3, 0.0), (0.0, 0.0), 2), FollowStep::Legs);
        assert!(matches!(f.step(500, (0.6, 0.0), (0.0, 0.0), 2), FollowStep::Push { .. }), "and from the start again");
        let FollowStep::Glide { dx, .. } = f.step(533, (6.0, 0.0), (0.0, 0.0), 2) else { panic!() };
        assert!(dx <= 12.0 * 0.034, "never faster than the limit: {dx}");
        let mut one = Follow::default();
        assert!(matches!(one.step(0, (5.0, 0.0), (0.0, 0.0), 1), FollowStep::Push { .. }), "level 1 only pushes");
        assert_eq!(one.step(33, (f32::NAN, 0.0), (0.0, 0.0), 2), FollowStep::Legs);
        let FollowStep::Glide { dx, .. } = Follow::default().step(9, (3.0, 0.0), (0.0, 0.0), 2) else { panic!() };
        assert!((dx - 12.0 / 30.0).abs() < 1e-3, "a first frame counts as one of thirty a second: {dx}");
    }

    #[test]
    fn a_replica_is_a_foe_in_pvp_and_gets_its_own_side_back() {
        assert_eq!(side_for(true, 7, Some(3), Some(3)), Some(7));
        assert_eq!(side_for(true, 7, Some(3), Some(7)), None, "already one");
        assert_eq!(side_for(false, 7, Some(3), Some(7)), Some(3));
        assert_eq!(side_for(false, 7, Some(3), Some(3)), None);
        assert_eq!(side_for(false, 7, None, Some(7)), None, "nothing known to give back");
        assert_eq!(side_for(true, 7, None, None), Some(7), "a group that cannot be read is still set");
    }

    #[test]
    fn a_push_is_measured_by_what_the_body_did() {
        let mut f = Follow::default();
        assert_eq!(f.push_gain(0, (0.0, 0.0)), None);
        f.pushed(1000, (10.0, 10.0), (6.0, 0.0));
        let gain = f.push_gain(1033, (10.198, 10.0)).unwrap();
        assert!((gain - 1.0).abs() < 0.01, "{gain}");
        assert_eq!(f.push_gain(1066, (10.4, 10.0)), None, "one push, one measure");
        f.pushed(2000, (0.0, 0.0), (0.0, 6.0));
        assert!(f.push_gain(2033, (0.3, 0.0)).unwrap().abs() < 0.01, "sideways is not along");
        f.pushed(3000, (0.0, 0.0), (6.0, 0.0));
        assert_eq!(f.push_gain(3900, (5.0, 0.0)), None, "too long ago to say");
        f.pushed(4000, (0.0, 0.0), (0.2, 0.0));
        assert_eq!(f.push_gain(4033, (0.0, 0.0)), None, "too weak to say");
    }

    #[test]
    fn repeated_states_do_not_become_stop_and_go() {
        let (at60, at30) = (simulated_error(1000.0 / 60.0), simulated_error(1000.0 / 30.0));
        println!("rms error: 60 fps sender {at60:.3} m, 30 fps sender {at30:.3} m");
        assert!(at60 < 0.14, "{at60}");
        assert!(at30 < 0.11, "{at30}");
    }
}

#[cfg(test)]
mod flow_tests {
    use super::flow_rescan_due;

    #[test]
    fn rescans_only_on_a_new_objective_after_the_gap() {
        assert!(!flow_rescan_due("", "", 600_000));
        assert!(!flow_rescan_due("a", "b", 9_999));
        assert!(flow_rescan_due("a", "b", 10_000));
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn new_replica_ped_inherits_nothing() {
        let mut p = ReplicaPed::default();
        p.weapon.record(0, 0x5875_B5DC, true);
        (p.was_downed, p.was_in_scenario, p.was_melee, p.in_veh_seat) = (true, true, true, 0);
        assert!(!p.weapon.due(60_000, 0x5875_B5DC));
        p = ReplicaPed::default();
        assert!(p.weapon.due(60_000, 0x5875_B5DC));
        assert!(!p.was_downed && !p.was_in_scenario && !p.was_melee);
        assert_eq!(p.in_veh_seat, -128);
    }

    #[test]
    fn failed_weapon_is_retried_but_not_every_frame() {
        let mut w = WeaponSync::default();
        assert!(!w.due(0, 0) && !w.due(0, UNARMED) && !w.due(0, 0xA271_9263));
        assert!(w.due(0, 7));
        w.record(0, 7, false);
        assert!(!w.due(16, 7));
        assert!(w.due(1_000, 7));
        w.record(1_000, 7, false);
        assert!(!w.due(2_500, 7));
        assert!(w.due(3_000, 7));
        // Another weapon does not wait for the backoff of the first.
        assert!(w.due(1_200, 8));
        w.record(3_000, 7, true);
        assert!(!w.due(900_000, 7));
        // Even a permanent failure ends up at a bounded, slow rate.
        for i in 0..40 {
            w.record(1_000_000 + i, 9, false);
        }
        assert!(!w.due(1_020_000, 9));
        assert!(w.due(1_030_100, 9));
        // A pooled ped may still hold something: disarm it once.
        assert!(WeaponSync::unknown().due(0, 0));
    }

    #[test]
    fn rapid_hits_are_summed_and_reported_once() {
        let mut h = HitAccumulator::default();
        h.add(30, None, 1);
        assert_eq!(h.predicted_hp(200.0), 170);
        assert_eq!(h.flush(1_000), Some((30.0, 1)));
        assert_eq!(h.flush(1_016), None);
        h.add(30, None, 1);
        assert_eq!(h.flush(1_032), None);
        h.add(35, None, 1);
        assert_eq!(h.flush(1_064), None);
        // Server confirmed the first report; the two unsent hits stay visible.
        assert_eq!(h.predicted_hp(170.0), 105);
        // Goes out without another hit, and only once.
        assert_eq!(h.flush(1_100), Some((65.0, 1)));
        assert_eq!(h.flush(1_300), None);
        assert_eq!(h.predicted_hp(105.0), 105);
    }

    #[test]
    fn hit_floor_applies_per_report_and_a_kill_counts_whole_health_once() {
        let mut h = HitAccumulator::default();
        for _ in 0..6 {
            h.add(0, None, 0);
        }
        assert_eq!(h.flush(1_000), Some((24.0, 0)));
        h.add(50, None, 1);
        h.add(50, Some(100.0), 1);
        assert_eq!(h.predicted_hp(100.0), 0);
        assert_eq!(h.flush(1_100), Some((100.0, 1)));
        h.add(50, None, 1);
        h.clear();
        assert_eq!(h.flush(2_000), None);
    }

    #[test]
    fn stale_state_stops_moving_where_it_was() {
        let moving = PeerExtState {
            vel: Vec3 { x: 30.0, y: 0.0, z: 0.0 },
            veh_speed: 30.0,
            veh_pos: Vec3 { x: 5.0, y: 6.0, z: 7.0 },
            ..Default::default()
        };
        let mut e = moving.clone();
        hold_if_stale(&mut e, Some(250));
        assert_eq!((e.vel, e.veh_speed), (moving.vel, 30.0));
        for age in [Some(251), None] {
            let mut e = moving.clone();
            hold_if_stale(&mut e, age);
            assert_eq!((e.vel, e.veh_speed), (Vec3::default(), 0.0));
            assert_eq!(e.veh_pos, moving.veh_pos);
        }
    }

    #[test]
    fn revive_undoes_the_downed_state_but_not_god_mode() {
        assert_eq!(revive_cleanup(true, false), ReviveCleanup { clear_downed: true, clear_invincible: true });
        assert_eq!(revive_cleanup(true, true), ReviveCleanup { clear_downed: true, clear_invincible: false });
        assert_eq!(revive_cleanup(false, false), ReviveCleanup { clear_downed: false, clear_invincible: false });
    }

    #[test]
    fn occupied_car_is_kept_until_the_player_is_out() {
        let (car, other) = ([1, 2], [3, 4]);
        assert!(!may_remove_car(car, LocalCar::In(car)));
        let mut h = HeldCars::default();
        h.hold(9, car);
        h.hold(9, car);
        assert_eq!(h.len(), 1);
        assert!(h.take_free(LocalCar::In(car)).is_empty());
        assert!(h.take_free(LocalCar::Unknown).is_empty());
        h.hold(8, other);
        assert_eq!(h.take_free(LocalCar::In(car)), vec![(8, other)]);
        assert_eq!(h.take_free(LocalCar::OnFoot), vec![(9, car)]);
        assert!(h.is_empty());
    }

    #[test]
    fn hostname_is_resolved_and_never_becomes_localhost() {
        let v4: SocketAddr = "203.0.113.5:30120".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::5]:30120".parse().unwrap();
        let ok = server_addr_candidates(" play.example.com:30120 ", |h| {
            assert_eq!(h, "play.example.com:30120");
            Ok(vec![v6, v4])
        });
        assert_eq!(ok, Ok(vec![v4, v6]));
        assert_eq!(server_addr_candidates("203.0.113.5:30120", |_| panic!("literal")), Ok(vec![v4]));
        let err = server_addr_candidates("nope:1", |_| Err(std::io::Error::other("no such host"))).unwrap_err();
        assert!(err.contains("nope:1") && err.contains("no such host"));
        assert!(server_addr_candidates("empty:1", |_| Ok(vec![])).is_err());
    }

    #[test]
    fn game_headings_survive_the_trip_over_the_wire() {
        for rad in [-3.1f32, -1.5, 0.0, 0.7, 3.1] {
            let deg = heading_from_game(rad);
            assert!((0.0..360.0).contains(&deg));
            assert!((heading_to_game(deg) - rad).abs() < 1e-3, "{rad} -> {deg}");
        }
        assert_eq!(heading_from_game(f32::NAN), 0.0);
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        let mut own = Dodge::default();
        assert!(!own.runs() && !own.is_over(9_999, Some(-0.5)));
        own.start(10_000);
        assert!(!own.is_over(11_900, Some(0.4)) && own.runs(), "still winding up");
        assert!(!own.is_over(12_000, Some(-0.2)) && !own.is_over(12_449, Some(0.3)), "down, and rolling");
        assert!(own.is_over(12_450, Some(-0.2)) && !own.is_over(12_500, Some(-0.2)) && !own.runs(), "stood up once");
        own.start(20_000);
        assert!(!own.is_over(22_499, None) && own.is_over(22_500, None), "never seen down");
        own.start(30_000);
        own.forget();
        assert!(!own.is_over(40_000, None), "shot down on the way");
        assert!(near(dodge_way((3.0, -4.0), 1.0), (0.6, -0.8)), "along the movement");
        assert!(near(dodge_way((0.1, 0.0), 0.0), (0.0, 1.0)), "north is ahead at 0");
        assert!(near(dodge_way((f32::NAN, 0.0), heading_to_game(90.0)), (-1.0, 0.0)), "west at 90 degrees");
        assert!((heading_gap_deg(350.0, 10.0) - 20.0).abs() < 1e-3);
        assert!((heading_gap_deg(10.0, 350.0) + 20.0).abs() < 1e-3);
    }

    #[test]
    fn the_walk_goal_lies_where_the_peer_is_going() {
        // Facing west in the game is +pi/2.
        let (x, y) = travel_dir(Vec3::default(), heading_from_game(std::f32::consts::FRAC_PI_2));
        assert!((x + 1.0).abs() < 1e-3 && y.abs() < 1e-3);
        // Backing off while facing north.
        let (x, y) = travel_dir(Vec3 { x: 0.0, y: -2.0, z: 0.0 }, 0.0);
        assert!(x.abs() < 1e-3 && (y + 1.0).abs() < 1e-3);
    }

    #[test]
    fn a_replica_catches_up_and_eases_off() {
        assert_eq!(catch_up_blend(2.0, 0.0), 2.0);
        assert!(catch_up_blend(1.0, 1.0) > 1.0 && catch_up_blend(1.0, -1.0) < 1.0);
        assert_eq!(catch_up_blend(3.0, 9.0), 3.0);
        assert_eq!(catch_up_rate(-5.0), 1.0);
        assert!((catch_up_rate(9.0) - 1.15).abs() < 1e-6);
    }

    #[test]
    fn vehicle_yaw_takes_the_short_way_past_pi() {
        let mid = lerp_angle_rad(3.1, -3.1, 0.5);
        assert!((mid.abs() - std::f32::consts::PI).abs() < 0.01, "{mid}");
    }

    #[test]
    fn a_spawn_is_asked_for_once_and_never_leaks() {
        let mut d = SpawnDesk::default();
        let k = SpawnKey::Npc(7);
        let got = Spawned { wanted: 1, model: 1, ent: [5, 6] };
        assert!(d.request(k, 0));
        assert!(!d.request(k, 100), "still in flight");
        assert_eq!(d.finish(k, got, 400), None);
        assert!(d.holds([5, 6]) && !d.busy(k, 400));
        assert!(!d.request(k, 401), "waiting to be picked up");
        assert_eq!(d.take(k), Some(got));
        assert_eq!(d.take(k), None);
        assert!(d.request(k, 500));
        assert_eq!(d.finish(k, got, 900), None);
        assert!(d.unclaimed(1_000).is_empty());
        assert_eq!(d.unclaimed(4_000), vec![(k, got)], "its owner left meanwhile");
        // A job that never answered can be asked for again, and both results are accounted for.
        assert!(d.request(k, 5_000) && d.request(k, 5_000 + SPAWN_LOST_MS));
        assert_eq!(d.finish(k, got, 40_000), None);
        assert_eq!(d.finish(k, got, 40_001), Some((k, got)));
        // One that was called off is not waited for.
        assert!(d.request(SpawnKey::Npc(8), 50_000));
        d.cancel(SpawnKey::Npc(8));
        assert!(!d.busy(SpawnKey::Npc(8), 50_001) && d.request(SpawnKey::Npc(8), 50_001));
    }

    fn spawn(key: SpawnKey, model: u64, can_wait: bool) -> SpawnJob {
        let spot = (can_wait && matches!(key, SpawnKey::Vehicle(_))).then(|| {
            let (who, pos) = (Uuid::nil(), Vec3::default());
            (Report { who, id: 0, claim: 1, seat: 127, model, pos, rot: pos, vel: pos, street: true }, vec![[9, 9]])
        });
        SpawnJob { key, model, fallback: 0, pos: Vec3::default(), heading_deg: 0.0, can_wait, spot }
    }

    /// Ten vehicles that stand somewhere, with their number as the model.
    fn parked() -> SpawnQueue {
        let mut q = SpawnQueue::default();
        (1..=10).for_each(|id| q.add(spawn(SpawnKey::Vehicle(id), id, true)));
        q
    }

    fn all_in_order(q: &mut SpawnQueue) -> Vec<SpawnKey> {
        std::iter::from_fn(|| q.next(0, |_| true)).map(|(job, _)| job.key).collect()
    }

    #[test]
    fn a_vehicle_somebody_drives_off_with_is_the_next_one() {
        let (mut q, key) = (parked(), SpawnKey::Vehicle(10));
        let (there, on) = (Vec3 { x: 80.0, y: 9.0, z: 5.0 }, Vec3 { x: 95.0, y: 9.0, z: 5.0 });
        q.hurry(key, there, 30.0);
        q.hurry(key, on, 40.0);
        let (job, has_model) = q.next(0, |_| true).unwrap();
        assert!(job.key == key && !job.can_wait && has_model);
        assert!(job.spot.is_none(), "what stands in its old place does not matter any more");
        assert_eq!((job.pos, job.heading_deg), (on, 40.0), "under its driver");
        assert_eq!(all_in_order(&mut q), (1..=9).map(SpawnKey::Vehicle).collect::<Vec<_>>());
        q.hurry(key, there, 30.0);
        assert!(q.next(0, |_| true).is_none(), "nothing is spawned that nobody asked for");
    }

    #[test]
    fn a_vehicle_nobody_wants_any_more_does_not_come() {
        let (mut q, friend) = (parked(), SpawnKey::PeerPed(Uuid::from_u128(3)));
        q.add(spawn(SpawnKey::Vehicle(20), 20, false));
        q.add(spawn(friend, 1, false));
        assert!(q.next(0, |m| m > 20).is_some_and(|(job, _)| job.key == friend));
        q.add(spawn(friend, 1, false));
        let gone: Vec<SpawnKey> = q.give_up(|id| (3..=5).contains(&id)).iter().map(|job| job.key).collect();
        assert_eq!((gone.len(), gone[0]), (8, SpawnKey::Vehicle(20)), "not even one that was driven");
        assert_eq!(all_in_order(&mut q), [&[friend][..], &[3, 4, 5].map(SpawnKey::Vehicle)].concat());
        assert!(q.give_up(|_| false).is_empty());
    }

    #[test]
    fn a_vehicle_that_waits_for_its_model_can_still_be_driven_off() {
        let (mut q, key) = (parked(), SpawnKey::Vehicle(1));
        assert!(q.next(0, |_| false).is_none());
        q.hurry(key, Vec3 { x: 80.0, ..Vec3::default() }, 0.0);
        let (job, _) = q.next(16, |_| true).unwrap();
        assert!(job.key == key && job.spot.is_none() && job.pos.x == 80.0);
    }

    #[test]
    fn a_driven_vehicle_waits_for_no_model_but_its_own() {
        let mut q = parked();
        let friend = SpawnKey::PeerPed(Uuid::from_u128(3));
        assert!(q.next(0, |_| false).is_none(), "the first one's model is on its way");
        q.add(spawn(SpawnKey::Vehicle(20), 20, false));
        q.add(spawn(SpawnKey::Vehicle(21), 21, false));
        assert!(q.next(0, |m| m < 20).is_none(), "nothing else comes in between");
        assert_eq!(q.next(0, |m| m != 21).unwrap().0.key, SpawnKey::Vehicle(20), "whichever is there first");
        // A body holds up the fiber while it loads: vehicles that are ready go before it, the others load meanwhile.
        q.add(spawn(friend, 1, false));
        q.add(spawn(SpawnKey::Vehicle(22), 22, false));
        assert_eq!(q.next(0, |m| m == 21).unwrap().0.key, SpawnKey::Vehicle(21));
        assert_eq!(q.next(0, |_| false).unwrap().0.key, friend);
        assert_eq!(q.next(0, |_| true).unwrap().0.key, SpawnKey::Vehicle(22));
        assert_eq!(q.next(0, |_| true).unwrap().0.key, SpawnKey::Vehicle(1));
    }

    #[test]
    fn a_driven_vehicle_does_not_wait_for_the_pause_between_parked_ones() {
        let mut q = parked();
        q.rest(150);
        assert!(q.next(149, |_| true).is_none());
        q.hurry(SpawnKey::Vehicle(5), Vec3::default(), 0.0);
        assert_eq!(q.next(149, |_| true).unwrap().0.key, SpawnKey::Vehicle(5));
        assert!(q.next(149, |_| true).is_none());
        assert_eq!(q.next(150, |_| true).unwrap().0.key, SpawnKey::Vehicle(1));
    }

    #[test]
    fn a_model_that_never_comes_does_not_hold_up_the_others() {
        let mut q = parked();
        let looks = |q: &mut SpawnQueue| {
            let look = |n| q.next(0, |m| m != 1 && m != 20).map(|(job, has_model)| (n, job.key, has_model));
            (0..).find_map(look).unwrap()
        };
        assert_eq!(looks(&mut q), (MODEL_FRAMES, SpawnKey::Vehicle(1), false));
        assert_eq!(looks(&mut q), (0, SpawnKey::Vehicle(2), true));
        q.add(spawn(SpawnKey::Vehicle(20), 20, false));
        assert_eq!(looks(&mut q), (MODEL_FRAMES, SpawnKey::Vehicle(3), true), "not even one that is driven");
        q.rest(150);
        assert!(q.next(149, |m| m != 20).is_none(), "the others still come one after the other");
        assert_eq!(q.next(149, |_| true).unwrap().0.key, SpawnKey::Vehicle(20), "at once when its model does come");
        let mut q = SpawnQueue::default();
        q.add(spawn(SpawnKey::Vehicle(20), 20, false));
        assert_eq!(looks(&mut q), (2 * MODEL_FRAMES, SpawnKey::Vehicle(20), false));
    }

    #[test]
    fn asked_for_again_a_spawn_is_still_one() {
        let mut q = parked();
        q.add(spawn(SpawnKey::Vehicle(2), 2, true));
        q.add(spawn(SpawnKey::Vehicle(3), 3, false));
        let order = [3, 1, 2, 4, 5, 6, 7, 8, 9, 10].map(SpawnKey::Vehicle);
        assert_eq!(all_in_order(&mut q), order, "and one that can wait keeps its turn");
        q.add(spawn(SpawnKey::Vehicle(4), 4, true));
        assert_eq!(q.clear().len(), 1);
        assert!(q.next(0, |_| true).is_none());
    }

    #[test]
    fn a_stand_in_makes_way_for_the_right_model() {
        let (lucia, pilot) = (0x6B13_B6B4_3F95_9856, 0x1234_5678_9ABC_DEF0);
        assert!(!wants_real_model(lucia, pilot, 5_000, 5_000 + REAL_MODEL_MS - 1));
        assert!(wants_real_model(lucia, pilot, 5_000, 5_000 + REAL_MODEL_MS));
        assert!(wants_real_model(lucia, pilot, 5_000, 900_000), "for as long as it takes");
        assert!(!wants_real_model(pilot, pilot, 0, 900_000), "it is there");
        assert!(!wants_real_model(pilot, pilot & 0xFFFF_FFFF, 0, 900_000), "the same one in 32 bit");
    }

    #[test]
    fn a_body_on_its_way_to_a_player_is_told_from_an_npcs() {
        let mut d = SpawnDesk::default();
        let body = |ent| Spawned { wanted: 1, model: 1, ent };
        assert_eq!(d.finish(SpawnKey::Npc(7), body([5, 6]), 0), None);
        assert_eq!(d.finish(SpawnKey::PeerPed(Uuid::from_u128(3)), body([7, 8]), 0), None);
        assert!(d.holds_player([7, 8]) && !d.holds_player([5, 6]) && !d.holds_player([7, 6]));
        d.take(SpawnKey::PeerPed(Uuid::from_u128(3)));
        assert!(!d.holds_player([7, 8]));
    }

    #[test]
    fn a_calm_npc_goes_back_to_the_game() {
        assert!(!npc_lease_over(10_000, 0));
        assert!(npc_lease_over(NPC_CALM_MS, 0));
    }

    #[test]
    fn a_fence_stops_people_without_stopping_them_along_it() {
        let at = |x: f32, y: f32| Vec3 { x, y, z: 5.0 };
        let f = Fence::new(0.0, 0.0, 100.0, 200.0).unwrap();
        assert_eq!(f.hold(at(50.0, 50.0), at(90.0, 0.0)), None, "inside, whatever the speed");
        assert_eq!(f.hold(at(100.0, 200.0), at(9.0, 9.0)), None, "on the line is inside");
        let (pos, vel) = f.hold(at(101.0, 50.0), at(30.0, 7.0)).unwrap();
        assert_eq!((pos, vel), (at(99.75, 50.0), at(0.0, 7.0)), "slides along");
        let (pos, vel) = f.hold(at(-0.5, 203.0), at(-4.0, 9.0)).unwrap();
        assert_eq!((pos, vel), (at(0.25, 199.75), at(0.0, 0.0)), "in a corner");
        assert_eq!(f.hold(at(-0.5, 50.0), at(6.0, 0.0)).unwrap().1, at(6.0, 0.0), "on the way back in");
        assert_eq!(f.hold(at(400.0, 50.0), at(0.0, 0.0)), None, "too far to be put back from here");
        assert_eq!(f.hold(at(f32::NAN, 50.0), at(0.0, 0.0)), None);
        for bad in [[0.0, 0.0, 10.0, 200.0], [100.0, 0.0, 0.0, 200.0], [0.0, 0.0, f32::INFINITY, 200.0]] {
            assert_eq!(Fence::new(bad[0], bad[1], bad[2], bad[3]), None);
        }
    }

    #[test]
    fn the_camera_puts_the_world_on_the_screen() {
        let at = |x: f32, y: f32, z: f32| Vec3 { x, y, z };
        let mut v = CameraView { pos: at(0.0, 0.0, 10.0), pitch: 0.0, yaw: 0.0, fov: 60f32.to_radians() };
        let near = |a: Option<(f32, f32)>, b: (f32, f32)| {
            let a = a.unwrap();
            assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{a:?} {b:?}");
        };
        near(v.project(at(0.0, 20.0, 10.0)), (0.5, 0.5)); // yaw 0 looks north
        assert_eq!(v.project(at(0.0, -20.0, 10.0)), None);
        assert!(v.project(at(5.0, 20.0, 10.0)).unwrap().0 > 0.5, "east is on the right");
        near(v.project(at(0.0, 20.0, 10.0 + 20.0 * 30f32.to_radians().tan())), (0.5, 0.0));
        assert!(v.project(at(300.0, 20.0, 10.0)).unwrap().0 > 1.0, "beside the screen");
        v.yaw = 90f32.to_radians();
        near(v.project(at(-20.0, 0.0, 10.0)), (0.5, 0.5)); // turning left looks west
        (v.yaw, v.pitch) = (0.0, -45f32.to_radians());
        near(v.project(at(0.0, 10.0, 0.0)), (0.5, 0.5));
    }
}
