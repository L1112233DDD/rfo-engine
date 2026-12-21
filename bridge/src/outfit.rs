//! Outfit sync rules: payload format, validation and apply throttling. No game calls.
//!
//! An outfit id is the `u32` argument of ViceHook's `outfitApply`.
//! [source: exports of %LOCALAPPDATA%\VODKA\mods\ViceHook.dll (2529792 bytes) | game v1.0.2.1 |
//! disassembly | not verified live]
//! Handles returned by `outfitSave` exist only inside the process that made them and must never
//! be sent. Only ids from the game's own outfit data mean the same thing on every machine.

use uuid::Uuid;

/// Client to server: `1|<model hex16>|<outfit hex8>`. Server to client: `<sender uuid>|` + that.
pub const EVENT: &str = "rfo:outfit";
/// Client to server: asks for the stored outfits of everyone else.
pub const SYNC_EVENT: &str = "rfo:outfit_sync";

const WIRE_LEN: usize = 27;
const RELAY_LEN: usize = 36 + 1 + WIRE_LEN;
const MAX_ATTEMPTS: u8 = 2;
/// `outfitApply` can hold the script fiber for seconds, so a peer cannot trigger it more often.
const MIN_APPLY_INTERVAL_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outfit {
    pub model: u64,
    pub id: u32,
}

/// `outfitApply` itself refuses 0 and a low half of 0xFFFF.
pub fn is_valid_id(id: u32) -> bool {
    id != 0 && (id & 0xFFFF) != 0xFFFF
}

impl Outfit {
    pub fn new(model: u64, id: u32) -> Option<Self> {
        (model != 0 && is_valid_id(id)).then_some(Self { model, id })
    }

    pub fn encode(self) -> String {
        format!("1|{:016X}|{:08X}", self.model, self.id)
    }

    /// Models are compared on the low half because some hashes arrive as 32 bit.
    pub fn fits(self, ped_model: u64) -> bool {
        ped_model != 0 && ped_model as u32 == self.model as u32
    }
}

fn hex(s: &str, len: usize) -> Option<u64> {
    if s.len() != len || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

pub fn parse(payload: &str) -> Option<Outfit> {
    if payload.len() != WIRE_LEN {
        return None;
    }
    let mut parts = payload.split('|');
    if parts.next()? != "1" {
        return None;
    }
    let model = hex(parts.next()?, 16)?;
    let id = u32::try_from(hex(parts.next()?, 8)?).ok()?;
    if parts.next().is_some() {
        return None;
    }
    Outfit::new(model, id)
}

pub fn parse_relay(payload: &str) -> Option<(Uuid, Outfit)> {
    if payload.len() != RELAY_LEN {
        return None;
    }
    let (sender, rest) = payload.split_once('|')?;
    let sender = Uuid::parse_str(sender).ok()?;
    if sender.is_nil() {
        return None;
    }
    Some((sender, parse(rest)?))
}

/// What has been tried on one replica ped.
#[derive(Clone, Copy, Debug, Default)]
pub struct ApplyState {
    ped: [u64; 2],
    id: u32,
    attempts: u8,
    done: bool,
    last_ms: u64,
}

impl ApplyState {
    pub fn wants(&self, ped: [u64; 2], id: u32, now: u64) -> bool {
        let same = self.ped == ped && self.id == id;
        if same && (self.done || self.attempts >= MAX_ATTEMPTS) {
            return false;
        }
        self.last_ms == 0 || now.saturating_sub(self.last_ms) >= MIN_APPLY_INTERVAL_MS
    }

    pub fn record(&mut self, ped: [u64; 2], id: u32, now: u64, ok: bool) {
        if self.ped != ped || self.id != id {
            self.attempts = 0;
        }
        self.ped = ped;
        self.id = id;
        self.attempts = self.attempts.saturating_add(1);
        self.done = ok;
        self.last_ms = now.max(1);
    }

    /// The ped is gone or about to be reused. The throttle survives.
    pub fn forget_ped(&mut self) {
        self.ped = [0, 0];
        self.attempts = 0;
        self.done = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUCIA: u64 = 0x6B13_B6B4_3F95_9856;

    #[test]
    fn payload_round_trip() {
        let o = Outfit::new(LUCIA, 0x8AB4_E6C3).unwrap();
        assert_eq!(o.encode(), "1|6B13B6B43F959856|8AB4E6C3");
        assert_eq!(parse(&o.encode()), Some(o));
        let sender = Uuid::from_u128(7);
        assert_eq!(parse_relay(&format!("{sender}|{}", o.encode())), Some((sender, o)));
    }

    #[test]
    fn hostile_payloads_are_rejected() {
        for p in [
            "",
            "1|6B13B6B43F959856|00000000",
            "1|6B13B6B43F959856|1234FFFF",
            "1|0000000000000000|8AB4E6C3",
            "2|6B13B6B43F959856|8AB4E6C3",
            "1|6B13B6B43F959856|+AB4E6C3",
            "1|6B13B6B43F959856|8AB4E6C",
            "1|6B13B6B43F959856|8AB4E6C3|",
            "1|6B13B6B43F95985|68AB4E6C3",
            "1|6B13B6B43F95985é|8AB4E6C",
        ] {
            assert_eq!(parse(p), None, "{p}");
        }
        assert_eq!(parse(&"A".repeat(100_000)), None);
        let good = "1|6B13B6B43F959856|8AB4E6C3";
        assert_eq!(parse_relay(&format!("{}|{good}", Uuid::nil())), None);
        assert_eq!(parse_relay(good), None);
        assert_eq!(parse_relay(&format!("{}|{good}", "z".repeat(36))), None);
    }

    #[test]
    fn model_match_and_throttle() {
        let o = Outfit::new(LUCIA, 5).unwrap();
        assert!(o.fits(LUCIA) && o.fits(LUCIA & 0xFFFF_FFFF));
        assert!(!o.fits(0) && !o.fits(1));

        let ped = [1, 2];
        let mut s = ApplyState::default();
        assert!(s.wants(ped, 5, 0));
        s.record(ped, 5, 1_000, false);
        assert!(!s.wants(ped, 5, 2_000));
        assert!(s.wants(ped, 5, 11_000));
        s.record(ped, 5, 11_000, false);
        assert!(!s.wants(ped, 5, 60_000), "gives up after two failures");
        assert!(s.wants(ped, 6, 60_000), "a changed outfit is tried");
        s.record(ped, 6, 60_000, true);
        assert!(!s.wants(ped, 6, 90_000));
        assert!(!s.wants([3, 4], 6, 61_000), "respawn still honours the interval");
        assert!(s.wants([3, 4], 6, 90_000));
        s.forget_ped();
        assert!(s.wants(ped, 6, 90_000));
    }

    /// Runs the real server script against a stand-in `rfo` table.
    #[test]
    fn server_relay_script() {
        let lua = mlua::Lua::new();
        lua.load(
            r#"
            now, sent, net = 10000, {}, {}
            rfo = {
                side = "server",
                now_ms = function() return now end,
                on_net = function(e, f) net[e] = f end,
                on_tick = function(f) tick = f end,
                on_leave = function(f) leave = f end,
                emit_all_clients = function(e, p) sent[#sent + 1] = "*|" .. p end,
                emit_client = function(id, e, p) sent[#sent + 1] = id .. "|" .. p end,
            }
            "#,
        )
        .exec()
        .unwrap();
        lua.load(include_str!("../../resources/outfit_sync/server/main.lua"))
            .exec()
            .unwrap();
        lua.load(
            r#"
            local a, b = "1|6B13B6B43F959856|8AB4E6C3", "1|6B13B6B43F959856|00000005"
            net["rfo:outfit"]("A", "n", "junk")
            net["rfo:outfit"]("A", "n", "1|6B13B6B43F959856|1234ffff")
            net["rfo:outfit"]("A", "n", string.rep("x", 4096))
            assert(#sent == 0)
            net["rfo:outfit"]("A", "n", a)
            net["rfo:outfit"]("A", "n", b)
            assert(#sent == 1 and sent[1] == "*|A|" .. a)
            now = now + 2000
            tick()
            assert(#sent == 2 and sent[2] == "*|A|" .. b)
            net["rfo:outfit_sync"]("A")
            assert(#sent == 2)
            net["rfo:outfit_sync"]("B")
            assert(#sent == 3 and sent[3] == "B|A|" .. b)
            leave("A")
            now = now + 5000
            net["rfo:outfit_sync"]("B")
            assert(#sent == 3)
            "#,
        )
        .exec()
        .unwrap();
    }
}
