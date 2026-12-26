//! The sound-position law of capture and gate runs: a sound buffer's play cursor is a
//! function of the run clock, never of a real audio device, so stream state machines that poll it behave the same in
//! every run and in the native port's silent host. Semantics follow reNowhere's dstrace step clock (perf-0.4), with
//! the clock in microseconds instead of steps and positions block-aligned:
//! - a playing buffer's position = base + floor((now - base_time) * freq * align / 1e6), aligned down to the block;
//!   looping buffers wrap at their length; a one-shot stops at its length (status: not playing);
//! - Play rebases at the position reached; a one-shot that ran to its end starts again from 0;
//! - Stop, SetCurrentPosition and SetFrequency rebase at the position reached;
//! - GetCurrentPosition: a finished one-shot reports 0 (DirectSound resets it); write cursor = play + 30 ms of bytes;
//! - GetStatus: 1 = playing, 4 = looping.
//! Reads do not advance the clock (the caller peeks it).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    pub len: u32,
    pub freq: u32,
    pub align: u32,
    pub playing: bool,
    pub looping: bool,
    base_pos: u32,
    base_us: u64,
}

impl Buffer {
    pub fn new(len: u32, freq: u32, align: u32) -> Buffer {
        Buffer { len, freq, align: align.max(1), playing: false, looping: false, base_pos: 0, base_us: 0 }
    }
    /// A duplicate: the same format, stopped at 0.
    pub fn duplicate(&self) -> Buffer { Buffer::new(self.len, self.freq, self.align) }

    /// (position, still playing) at `now_us`, without changing the state.
    pub fn pos_at(&self, now_us: u64) -> (u32, bool) {
        if !self.playing || self.len == 0 { return (self.base_pos, false); }
        let bytes = now_us.saturating_sub(self.base_us) as u128 * self.freq as u128 * self.align as u128 / 1_000_000;
        let bytes = (bytes as u64 / self.align as u64) * self.align as u64;
        let p = self.base_pos as u64 + bytes;
        if self.looping { ((p % self.len as u64) as u32, true) }
        else if p >= self.len as u64 { (self.len, false) }
        else { (p as u32, true) }
    }
    fn rebase(&mut self, now_us: u64) {
        let (p, playing) = self.pos_at(now_us);
        self.base_pos = if p >= self.len && !self.looping { self.len } else { p };
        self.base_us = now_us;
        self.playing = playing;
    }
    pub fn play(&mut self, now_us: u64, looping: bool) {
        self.rebase(now_us);
        if self.base_pos >= self.len { self.base_pos = 0; }
        self.playing = true;
        self.looping = looping;
        self.base_us = now_us;
    }
    pub fn stop(&mut self, now_us: u64) { self.rebase(now_us); self.playing = false; }
    pub fn set_pos(&mut self, now_us: u64, pos: u32) { self.rebase(now_us); self.base_pos = pos.min(self.len); self.base_us = now_us; }
    pub fn set_freq(&mut self, now_us: u64, freq: u32) { self.rebase(now_us); if freq != 0 { self.freq = freq; } }
    /// (play, write) cursors.
    pub fn cursors(&self, now_us: u64) -> (u32, u32) {
        let (p, _) = self.pos_at(now_us);
        let p = if p >= self.len { 0 } else { p };
        let lead = ((self.freq as u64 * self.align as u64 * 3 / 100) as u32 / self.align) * self.align;
        (p, if self.len > 0 { (p + lead) % self.len } else { 0 })
    }
    /// DSBSTATUS bits.
    pub fn status(&self, now_us: u64) -> u32 {
        let (_, playing) = self.pos_at(now_us);
        if playing { 1 | if self.looping { 4 } else { 0 } } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 22050 Hz, 16-bit stereo: align 4, 88200 bytes per second
    fn ring() -> Buffer { Buffer::new(88_200 * 2, 22_050, 4) }

    #[test]
    fn looping_position_follows_the_clock() {
        let mut b = ring();
        b.play(1_000_000, true);
        assert_eq!(b.cursors(1_000_000).0, 0);
        // 0.5 s later: 44100 bytes
        assert_eq!(b.cursors(1_500_000).0, 44_100);
        // 1/30 s: 2940 bytes exactly (88200 / 30)
        assert_eq!(b.cursors(1_033_333).0, 2_936);   // floor(33333 * 88200 / 1e6) = 2939.97 -> 2939 -> aligned 2936
        // 2.5 s: wraps at 176400
        assert_eq!(b.cursors(3_500_000).0, 220_500 % 176_400);
        assert_eq!(b.status(3_500_000), 5);
        // write cursor: +30 ms = 2646 bytes, aligned down to the 4-byte block = 2644
        assert_eq!(b.cursors(1_500_000).1, 44_100 + 2_644);
    }

    #[test]
    fn one_shot_ends_and_restarts() {
        let mut b = Buffer::new(8_820, 22_050, 4);   // 0.1 s
        b.play(0, false);
        assert_eq!(b.status(50_000), 1);
        assert_eq!(b.cursors(50_000).0, 4_408);   // 0.05 s = 4410 bytes -> aligned 4408
        assert_eq!(b.status(100_000), 0);
        assert_eq!(b.cursors(200_000).0, 0);       // finished: reports 0
        b.play(300_000, false);                    // ran to its end: starts again from 0
        assert_eq!(b.cursors(300_000).0, 0);
        assert_eq!(b.status(300_000), 1);
    }

    #[test]
    fn stop_setpos_setfreq_rebase() {
        let mut b = ring();
        b.play(0, true);
        b.stop(500_000);
        assert_eq!(b.cursors(900_000).0, 44_100);  // stopped: stays
        assert_eq!(b.status(900_000), 0);
        b.set_pos(900_000, 1_000);
        b.play(1_000_000, true);
        assert_eq!(b.cursors(1_100_000).0, 1_000 + 8_820);
        b.set_freq(1_100_000, 44_100);             // twice the rate from here on
        assert_eq!(b.cursors(1_200_000).0, 1_000 + 8_820 + 17_640);
        assert_eq!(b.duplicate(), Buffer::new(176_400, 44_100, 4));
    }
}
