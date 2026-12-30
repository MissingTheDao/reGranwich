//! Starting the game without its own menu: the launcher already asked what to play. The game's main loop calls its menu in one state; that call comes here
//! (tools/game/c2rs_calls/port.py). Without a start chosen the menu runs as always, so recordings and checks take the way they always took.
//! What the menu leaves for the game: the number of players, the save slot, the level as text, a loaded save block, and the main loop's state.
use crate::{mem::Mem, OutsideB, Sim};
use std::sync::{atomic::{AtomicBool, Ordering::SeqCst}, OnceLock};

const STATE: u32 = 0x4d03d0;
const PLAYERS: u32 = 0x48b1bc;
const SLOT: u32 = 0x48840c;
const LEVEL_TEXT: u32 = 0x63931c;
const SAVE_BLOCK: u32 = 0x639b30;
const SAVES: u32 = 0x4d1e3c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start { OnePlayer, TwoPlayers, Load(i8) }

impl Start {
    /// `1p`, `2p` or `load:<slot>`
    pub fn parse(s: &str) -> Result<Start, String> {
        match s {
            "1p" => Ok(Start::OnePlayer),
            "2p" => Ok(Start::TwoPlayers),
            _ => s.strip_prefix("load:").and_then(|n| n.parse::<i8>().ok()).filter(|n| *n >= 0).map(Start::Load)
                .ok_or_else(|| format!("start {s:?}: not 1p, 2p or load:<slot>")),
        }
    }
}

static CHOSEN: OnceLock<Start> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static NO_SAVE: AtomicBool = AtomicBool::new(false);

/// Chooses the start; before the game's main function runs.
pub fn choose(s: Start) { let _ = CHOSEN.set(s); }
/// The save to load was not there or could not be read; the game ended without starting.
pub fn save_failed() -> bool { NO_SAVE.load(SeqCst) }

/// The game's main loop wants its menu. Answers as the menu does: 1, with the state set to 5 (start) or 0 (end).
pub fn front_end(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB) -> u32 {
    let Some(start) = CHOSEN.get().copied() else { return crate::gen::f_0041c0f0(mem, sim, out) };
    if STARTED.swap(true, SeqCst) {
        // the player left the game (the pause menu's way out, or No after the last life): back to the launcher
        eprintln!("the game goes back to its first menu, from level {}", mem.u32(mem.u32(SAVE_BLOCK)));
        // REGRANWICH_DIAG_KEYS (test tours with random keys): they left it by chance; it starts again
        if std::env::var_os("REGRANWICH_DIAG_KEYS").is_none() && std::env::var_os("REGRANWICH_DIAG_PADS").is_none() { mem.set_i32(STATE, 0); return 1; }
    }
    // in the menu's order
    mem.set_u8(LEVEL_TEXT, 0);
    mem.set_i32(SLOT, -1);
    let n = crate::gen::f_00428e50(mem, sim, out);
    mem.set_i32(SAVES, n as i32);
    if crate::gen::f_0040e960(mem, sim, out, 1) != 1 { let _ = crate::gen::f_0040e960(mem, sim, out, 0); }
    let players = match start {
        Start::OnePlayer => 1,
        Start::TwoPlayers => 2,
        Start::Load(slot) => {
            mem.set_i32(SLOT, slot as i32);
            if crate::gen::f_00428bf0(mem, sim, out) == 0 { NO_SAVE.store(true, SeqCst); mem.set_i32(STATE, 0); return 1; }
            if mem.u8(mem.u32(SAVE_BLOCK).wrapping_add(0xa4)) & 0x10 == 0 { 1 } else { 2 }
        }
    };
    mem.set_u8(PLAYERS, players);
    mem.set_i32(STATE, 5);
    1
}

#[cfg(test)]
mod tests {
    use super::Start;
    #[test]
    fn start_words() {
        assert_eq!(Start::parse("1p"), Ok(Start::OnePlayer));
        assert_eq!(Start::parse("2p"), Ok(Start::TwoPlayers));
        assert_eq!(Start::parse("load:0"), Ok(Start::Load(0)));
        assert_eq!(Start::parse("load:12"), Ok(Start::Load(12)));
        for bad in ["", "3p", "load", "load:", "load:-1", "load:200", "load:x", "1P "] { assert!(Start::parse(bad).is_err(), "{bad:?}"); }
    }
}
