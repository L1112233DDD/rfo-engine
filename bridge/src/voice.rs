//! Reads which voice a character speaks with, straight from its speech object. Script thread only.
//!
//! The native named GET_AMBIENT_VOICE_NAME_HASH in the public lists does not return a voice: it
//! hands back a managed script object (seen live: a new pointer on every call).
//!
//! Provenance of every value below:
//! build 1794606036 (PE timestamp 0x6AF783D4) | read from the disassembly of
//! `game_scarlett_master.exe` at the rva given | prologues match once in .text.

use crate::clothing::{read, Game};
use std::cell::RefCell;

/// [rva] `(CPed*, 8) -> speech object`; SET_AMBIENT_VOICE_NAME calls it with 8 at rva 0x4C04017.
const SPEECH_OF: usize = 0x00A6_0AF0;
const SPEECH_OF_BYTES: &[u8] = &[
    0x48, 0x83, 0xEC, 0x28, 0xE8, 0xE7, 0x00, 0x00, 0x00, 0x48, 0x8D, 0x48, 0x68, 0x48, 0x85, 0xC0, 0x48, 0x0F, 0x45,
    0xC1, 0x48, 0x83, 0xC4, 0x28, 0xC3,
];
/// [rva] `(voice holder, out u32)`: the ped's voice group, 0xFFFFFFFF when it has none.
const GROUP_OF: usize = 0x02A9_4AD0;
const GROUP_OF_BYTES: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0xC7, 0x02, 0xFF, 0xFF, 0xFF, 0xFF, 0x48, 0x8B, 0x41, 0x18,
    0x48, 0x85, 0xC0, 0x74, 0x70,
];
/// [vtable offset] speech object -> voice holder, called at rva 0x4C040F0.
const VT_HOLDER: usize = 0x48;
/// [field] chosen voice inside the holder, written at rva 0x2A949B0.
const HOLDER_VOICE: usize = 0x20;
/// [field] unfinished name hash inside a voice, finished by the function at rva 0x2A94B70.
const VOICE_NAME: usize = 0x08;
/// [field] speech object flags; bit 1 is what SET_IS_SCRIPTED_SPEECH_DISABLED writes at rva 0x4C03975.
const SPEECH_FLAGS: usize = 0x4A;
/// [rva] the game's "no voice" entry, compared at rva 0x194E126.
const NO_VOICE: usize = 0x07C3_0998;

type FnSpeechOf = unsafe extern "system" fn(usize, u32) -> usize;
type FnHolder = unsafe extern "system" fn(usize) -> usize;
type FnGroupOf = unsafe extern "system" fn(usize, *mut u32);

/// `voice` is 0 until the game picked one; it does that when the ped first speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Voice {
    pub voice: u32,
    pub group: u32,
    /// Lines written for the story characters are off for this ped.
    pub story_lines_off: bool,
}

/// Last step of joaat, as at rva 0x2A94B78.
pub fn finish_joaat(partial: u32) -> u32 {
    let a = partial.wrapping_mul(9);
    let b = a ^ (a >> 11);
    b.wrapping_mul(0x8001)
}

struct Reader {
    game: Game,
    speech_of: FnSpeechOf,
    group_of: FnGroupOf,
}

thread_local! {
    static READER: RefCell<Option<Result<Reader, ()>>> = const { RefCell::new(None) };
}

impl Reader {
    fn open(base: usize) -> Result<Self, String> {
        let game = Game::open(base)?;
        for (name, rva, bytes) in [("speech_of", SPEECH_OF, SPEECH_OF_BYTES), ("voice_group_of", GROUP_OF, GROUP_OF_BYTES)] {
            if bytes.iter().enumerate().any(|(i, b)| read::<u8>(base + rva + i) != Some(*b)) {
                return Err(format!("{name} does not match at rva 0x{rva:X} (patched or hooked)"));
            }
        }
        // SAFETY: both are function entries whose bytes were just matched.
        unsafe {
            Ok(Self {
                game,
                speech_of: std::mem::transmute::<usize, FnSpeechOf>(base + SPEECH_OF),
                group_of: std::mem::transmute::<usize, FnGroupOf>(base + GROUP_OF),
            })
        }
    }

    unsafe fn voice(&self, ped: usize) -> Option<Voice> {
        let speech = (self.speech_of)(ped, 8);
        let vt = read::<usize>(speech).filter(|&p| self.game.in_image(p))?;
        let f = read::<usize>(vt + VT_HOLDER).filter(|&p| self.game.in_image(p))?;
        let holder = std::mem::transmute::<usize, FnHolder>(f)(speech);
        let chosen = read::<usize>(holder + HOLDER_VOICE)?;
        let none = read::<usize>(self.game.base() + NO_VOICE)?;
        let voice = if chosen == 0 || chosen == none { 0 } else { finish_joaat(read::<u32>(chosen + VOICE_NAME)?) };
        let mut group = u32::MAX;
        (self.group_of)(holder, &mut group);
        Some(Voice {
            voice,
            group: if group >= u32::MAX - 1 { 0 } else { group },
            story_lines_off: read::<u8>(speech + SPEECH_FLAGS)? & 2 != 0,
        })
    }
}

/// `None` when the ped has no speech object yet or this is not the build the addresses belong to.
///
/// # Safety
/// Game script thread only.
pub unsafe fn read_voice(base: usize, handle: [u64; 2]) -> Option<Voice> {
    if base == 0 || handle == [0, 0] {
        return None;
    }
    READER.with(|cell| {
        let mut slot = cell.borrow_mut();
        let reader = slot
            .get_or_insert_with(|| {
                Reader::open(base).map_err(|e| crate::log_line(&format!("character voices disabled: {e}")))
            })
            .as_ref()
            .ok()?;
        let ped = match reader.game.local_ped(handle) {
            Some(p) => p,
            None => reader.game.find_ped(handle).ok()??,
        };
        reader.voice(ped)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishes_a_name_hash_like_the_game() {
        let partial = b"lucia".iter().fold(0u32, |h, &c| {
            let h = h.wrapping_add(u32::from(c));
            let h = h.wrapping_add(h << 10);
            h ^ (h >> 6)
        });
        // [game scripts: Hash("lucia") | VISE ambient-speech notes, heard live]
        assert_eq!(finish_joaat(partial), 0x2FE5_AF54);
    }
}
