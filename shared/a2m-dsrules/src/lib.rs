//! a2m-dsrules: DirectSound buffer rules, shared.
//! Game-agnostic: no addresses, no host, no clock.
//!
//! Two layers:
//! - the rules ([`Buf`]): what a DirectSound buffer answers and refuses (status, error returns, alignment, the Lock
//!   split), as functions of the buffer's state, the play cursor the caller supplies and whether a one-shot has ended.
//!   A rule that moves the play position says so in its return value ([`PlayEffect`], `set_pos`'s new position); the
//!   position itself is not part of the rules.
//! - position laws: where the play cursor is. [`StepLaw`] is reNowhere's step clock (moved unchanged, bit-exact),
//!   [`UsLaw`] the microsecond law of capture and gate runs (a2m-clocklaw's sound law under these rules). A live mixer
//!   has no law: it reports its own position and end and calls the rules directly.
//! [`StepBuf`] / [`UsBuf`] pair the rules with a law in the order the hosts call them.
//!
//! Version V1, measured on real Windows (Windows 11 build 26300: probe/dsprobe.c and its answers beside it, 2026-12-25) and
//! described in Microsoft's IDirectSoundBuffer pages:
//! - GetStatus: PLAYING | LOOPING only while playing; a stopped buffer is 0
//! - SetCurrentPosition: newpos >= buflen -> E_INVALIDARG, no change; else aligned down to the block
//! - Lock: outputs zeroed first; writecursor >= buflen or writebytes > buflen -> DSERR_INVALIDPARAM; split at the buffer's end
//! - SetFrequency: primary or no CTRLFREQUENCY -> DSERR_CONTROLUNAVAIL; 0 = the format's rate; outside 100..200000 ->
//!   DSERR_INVALIDPARAM
//! - SetPan: outside -10000..10000 -> DSERR_INVALIDPARAM; no CTRLPAN -> DSERR_CONTROLUNAVAIL
//! - SetVolume: outside -10000..0 -> DSERR_INVALIDPARAM; no CTRLVOLUME -> DSERR_CONTROLUNAVAIL
//! - Play: a playing buffer only takes the new flags; a stopped one starts at its position. Stop keeps the position.
//!   A one-shot that reaches its end stops with its position back at 0.
//! V1 answers two calls as Wine does, not as Windows, because recorded runs name it and it never changes meaning: a Lock of
//! 0 bytes is fine (Windows: DSERR_INVALIDPARAM; a host for players refuses it itself), and SetFrequency checks the control
//! flag before the range (Windows: the range first, as for pan and volume; only the error code differs).
//! Not a rule: the write cursor's lead over the play cursor. It depends on the device (30 ms in the measurement while
//! playing, 0 when stopped); each host passes its own
//! (reNowhere 0: bugs.exe never reads the write cursor; a2m-clocklaw's capture law 30 ms) and records it with the run.

pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const DSERR_INVALIDPARAM: u32 = 0x8007_0057;
pub const DSERR_CONTROLUNAVAIL: u32 = 0x8878_001e;
pub const CTRLFREQUENCY: u32 = 0x20;
pub const CTRLPAN: u32 = 0x40;
pub const CTRLVOLUME: u32 = 0x80;
/// Play flags / Lock flags
pub const DSBPLAY_LOOPING: u32 = 1;
pub const DSBLOCK_FROMWRITECURSOR: u32 = 1;
pub const DSBLOCK_ENTIREBUFFER: u32 = 2;

/// The rule version. The string ("v1") is what recordings and run provenance store; it never changes meaning.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Version {
    #[default]
    V1,
}

impl Version {
    pub fn name(self) -> &'static str { match self { Version::V1 => "v1" } }
    /// the first whitespace-separated token ("v1   (comment)" parses)
    pub fn parse(s: &str) -> Option<Version> {
        match s.split_whitespace().next().unwrap_or("") { "v1" => Some(Version::V1), _ => None }
    }
}

/// Which rule refused a call: returned with the HRESULT so the caller can log or count error paths.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrKind {
    SetPosPastEnd,
    FreqNoControl,
    FreqOutOfRange,
    PanOutOfRange,
    PanNoControl,
    VolumeOutOfRange,
    VolumeNoControl,
    LockOffsetPastEnd,
    LockTooLarge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Err { pub hr: u32, pub kind: ErrKind }

impl ErrKind {
    pub fn hr(self) -> u32 {
        match self {
            ErrKind::SetPosPastEnd => E_INVALIDARG,
            ErrKind::FreqNoControl | ErrKind::PanNoControl | ErrKind::VolumeNoControl => DSERR_CONTROLUNAVAIL,
            _ => DSERR_INVALIDPARAM,
        }
    }
    fn err<T>(self) -> Result<T, Err> { Err(Err { hr: self.hr(), kind: self }) }
}

/// What Play did to the position: a stopped buffer starts at its current position (the law rebases there); a playing
/// one keeps playing and only takes the new flags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayEffect { Started, FlagsOnly }

/// A Lock's region: (offset, first part, second part after the wrap).
pub type LockRegion = (u32, u32, u32);

/// One secondary (or primary) buffer's rule state. Fields are read through getters; they change only through the rule
/// methods. The play position is not here (see the position laws).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buf {
    size: u32,
    rate: u32,
    align: u32,
    freq: u32,
    caps: u32,
    primary: bool,
    playing: bool,
    looping: bool,
}

impl Buf {
    /// `rate` = the format's sample rate, `align` = its block align (bytes per sample frame, 0 taken as 1), `caps` =
    /// the creation flags (CTRLFREQUENCY / CTRLPAN / CTRLVOLUME), `primary` = the primary buffer.
    pub fn new(size: u32, rate: u32, align: u32, caps: u32, primary: bool) -> Buf {
        Buf { size, rate, align: align.max(1), freq: rate, caps, primary, playing: false, looping: false }
    }
    pub fn size(&self) -> u32 { self.size }
    pub fn rate(&self) -> u32 { self.rate }
    pub fn align(&self) -> u32 { self.align }
    /// the set frequency (the format's rate until SetFrequency)
    pub fn freq(&self) -> u32 { self.freq }
    /// the frequency the position advances at (the format's rate when none is set)
    pub fn eff_freq(&self) -> u32 { if self.freq != 0 { self.freq } else { self.rate } }
    pub fn caps(&self) -> u32 { self.caps }
    pub fn primary(&self) -> bool { self.primary }
    pub fn playing(&self) -> bool { self.playing }
    pub fn looping(&self) -> bool { self.looping }

    /// Before every call: a playing one-shot that has `ended` (the position law or the mixer says so) stops; its
    /// position goes back to 0 (the law's part). Returns whether it stopped.
    pub fn settle(&mut self, ended: bool) -> bool {
        if ended && self.playing && !self.looping { self.playing = false; true } else { false }
    }
    /// GetStatus (after settle)
    pub fn status(&self) -> u32 {
        if self.playing { 1 | if self.looping { 4 } else { 0 } } else { 0 }
    }
    /// GetCurrentPosition's write cursor for play cursor `cur` and the host's `lead` in bytes
    pub fn write_cursor(&self, cur: u32, lead: u32) -> u32 {
        if lead == 0 { cur } else { (cur + lead) % self.size.max(1) }
    }
    /// Play(flags)
    pub fn play(&mut self, flags: u32) -> PlayEffect {
        let e = if self.playing { PlayEffect::FlagsOnly } else { PlayEffect::Started };
        self.playing = true;
        self.looping = flags & DSBPLAY_LOOPING != 0;
        e
    }
    /// Stop (the position stays where it is: the law's part)
    pub fn stop(&mut self) { self.playing = false; }
    /// SetCurrentPosition: Ok(the new position, aligned down to the block)
    pub fn set_pos(&self, p: u32) -> Result<u32, Err> {
        if p >= self.size { return ErrKind::SetPosPastEnd.err(); }
        Ok(p - p % self.align)
    }
    /// SetFrequency (0 = the format's rate)
    pub fn set_freq(&mut self, f: u32) -> Result<(), Err> {
        if self.primary || self.caps & CTRLFREQUENCY == 0 { return ErrKind::FreqNoControl.err(); }
        let f = if f == 0 { self.rate } else { f };
        if !(100..=200_000).contains(&f) { return ErrKind::FreqOutOfRange.err(); }
        self.freq = f;
        Ok(())
    }
    /// SetPan: Ok when the pan is taken
    pub fn check_pan(&self, pan: i32) -> Result<(), Err> {
        if !(-10_000..=10_000).contains(&pan) { return ErrKind::PanOutOfRange.err(); }
        if self.caps & CTRLPAN == 0 { return ErrKind::PanNoControl.err(); }
        Ok(())
    }
    /// SetVolume: Ok when the volume is taken
    pub fn check_volume(&self, vol: i32) -> Result<(), Err> {
        if !(-10_000..=0).contains(&vol) { return ErrKind::VolumeOutOfRange.err(); }
        if self.caps & CTRLVOLUME == 0 { return ErrKind::VolumeNoControl.err(); }
        Ok(())
    }
    /// Lock(off, bytes, flags) with the current `write` cursor. The caller clears the four outputs first, also when this
    /// returns an error (measured).
    pub fn lock(&self, write: u32, off: u32, bytes: u32, flags: u32) -> Result<LockRegion, Err> {
        let o = if flags & DSBLOCK_FROMWRITECURSOR != 0 { write } else { off };
        let bytes = if flags & DSBLOCK_ENTIREBUFFER != 0 { self.size } else { bytes };
        if o >= self.size { return ErrKind::LockOffsetPastEnd.err(); }
        if bytes > self.size { return ErrKind::LockTooLarge.err(); }
        let n1 = bytes.min(self.size - o);
        Ok((o, n1, bytes - n1))
    }
}

/// reNowhere's step clock (PLAN 'Audio timing', 2026-11-17), moved unchanged from its sim/src/dsmodel.rs (V1 path):
/// `now` counts clock units, `per` units make one step, and a playing buffer advances eff_freq * align / 30 bytes per
/// whole step (integer bytes per step, aligned down to the block). A one-shot ends at its exact audio length.
/// SetFrequency does not rebase (bit-exactness with recorded runs; not a shared rule).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepLaw {
    /// the clock count at which the current stretch of play started
    play_start: u64,
    /// the position at play_start
    start_pos: u32,
}

impl StepLaw {
    pub fn play_start(&self) -> u64 { self.play_start }
    pub fn start_pos(&self) -> u32 { self.start_pos }
    pub fn cursor(&self, b: &Buf, now: u64, per: u64) -> u32 {
        if !b.playing || per == 0 { return self.start_pos; }
        let steps = now.saturating_sub(self.play_start) / per;
        let bps = b.eff_freq() as u64 * b.align as u64 / 30;
        let mut pos = self.start_pos as u64 + steps * bps;
        pos -= pos % b.align as u64;
        if b.looping { (pos % b.size.max(1) as u64) as u32 } else { pos.min(b.size as u64) as u32 }
    }
    /// whether a playing one-shot has passed its exact audio length
    pub fn ended(&self, b: &Buf, now: u64, per: u64) -> bool {
        if !b.playing || b.looping || per == 0 { return false; }
        let rate = b.eff_freq() as u128 * b.align as u128;
        if rate == 0 { return false; }
        now.saturating_sub(self.play_start) as u128 * rate >= (b.size - self.start_pos) as u128 * 30 * per as u128
    }
    fn reset(&mut self) { self.start_pos = 0; }
    fn started(&mut self, now: u64, cur: u32) { self.start_pos = cur; self.play_start = now; }
    fn stopped(&mut self, cur: u32) { self.start_pos = cur; }
    fn moved(&mut self, now: u64, p: u32) { self.start_pos = p; self.play_start = now; }
}

/// The rules with reNowhere's step law, in reNowhere's call order (settle before every method).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepBuf { pub buf: Buf, pub law: StepLaw }

impl StepBuf {
    pub fn new(size: u32, rate: u32, align: u32, caps: u32, primary: bool) -> StepBuf {
        StepBuf { buf: Buf::new(size, rate, align, caps, primary), law: StepLaw::default() }
    }
    pub fn cursor(&self, now: u64, per: u64) -> u32 { self.law.cursor(&self.buf, now, per) }
    pub fn ended(&self, now: u64, per: u64) -> bool { self.law.ended(&self.buf, now, per) }
    /// an ended one-shot stops at position 0; returns whether anything changed
    pub fn settle(&mut self, now: u64, per: u64) -> bool {
        if self.law.ended(&self.buf, now, per) {
            let ch = self.buf.playing || self.law.start_pos != 0;
            self.buf.settle(true);
            self.law.reset();
            ch
        } else { false }
    }
    pub fn status(&self) -> u32 { self.buf.status() }
    /// reNowhere's lead is 0 (bugs.exe never reads the write cursor)
    pub fn write_cursor(&self, cur: u32, lead: u32) -> u32 { self.buf.write_cursor(cur, lead) }
    /// Play(flags) at play cursor `cur`
    pub fn play(&mut self, now: u64, cur: u32, flags: u32) {
        if self.buf.play(flags) == PlayEffect::Started { self.law.started(now, cur); }
    }
    /// Stop at play cursor `cur`
    pub fn stop(&mut self, cur: u32) { self.buf.stop(); self.law.stopped(cur); }
    pub fn set_pos(&mut self, now: u64, p: u32) -> Result<(), Err> { let q = self.buf.set_pos(p)?; self.law.moved(now, q); Ok(()) }
    pub fn set_freq(&mut self, f: u32) -> Result<(), Err> { self.buf.set_freq(f) }
    pub fn lock(&self, cur: u32, lead: u32, off: u32, bytes: u32, flags: u32) -> Result<LockRegion, Err> {
        self.buf.lock(self.buf.write_cursor(cur, lead), off, bytes, flags)
    }
}

/// The microsecond law of capture and gate runs (a2m-clocklaw's sound law) under these
/// rules: a playing buffer's position = base + floor((now - base_us) * eff_freq * align / 1e6), aligned down to the
/// block; looping buffers wrap; a one-shot ends at its length. Stop, SetCurrentPosition, SetFrequency and a Play that
/// changes the flags rebase at the position reached. Differences from a2m-clocklaw's own Buffer (decided by its users,
/// not here): SetCurrentPosition past the end is refused (V1) instead of clamped, and the write-cursor lead is the
/// caller's parameter (clocklaw: 30 ms).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsLaw { base_pos: u32, base_us: u64 }

impl UsLaw {
    /// (position, still playing) at `now_us`
    pub fn pos_at(&self, b: &Buf, now_us: u64) -> (u32, bool) {
        if !b.playing || b.size == 0 { return (self.base_pos, false); }
        let bytes = now_us.saturating_sub(self.base_us) as u128 * b.eff_freq() as u128 * b.align as u128 / 1_000_000;
        let bytes = (bytes as u64 / b.align as u64) * b.align as u64;
        let p = self.base_pos as u64 + bytes;
        if b.looping { ((p % b.size as u64) as u32, true) } else if p >= b.size as u64 { (b.size, false) } else { (p as u32, true) }
    }
    pub fn cursor(&self, b: &Buf, now_us: u64) -> u32 { let (p, _) = self.pos_at(b, now_us); if p >= b.size { 0 } else { p } }
    pub fn ended(&self, b: &Buf, now_us: u64) -> bool { b.playing && !b.looping && !self.pos_at(b, now_us).1 }
    fn rebase(&mut self, b: &Buf, now_us: u64) { self.base_pos = self.cursor(b, now_us); self.base_us = now_us; }
}

/// The rules with the microsecond law.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsBuf { pub buf: Buf, pub law: UsLaw }

impl UsBuf {
    pub fn new(size: u32, rate: u32, align: u32, caps: u32, primary: bool) -> UsBuf {
        UsBuf { buf: Buf::new(size, rate, align, caps, primary), law: UsLaw::default() }
    }
    pub fn cursor(&self, now_us: u64) -> u32 { self.law.cursor(&self.buf, now_us) }
    pub fn settle(&mut self, now_us: u64) -> bool {
        if self.law.ended(&self.buf, now_us) { self.buf.settle(true); self.law.base_pos = 0; self.law.base_us = now_us; true } else { false }
    }
    pub fn status(&mut self, now_us: u64) -> u32 { self.settle(now_us); self.buf.status() }
    /// (play, write) cursors with the host's lead in bytes
    pub fn cursors(&mut self, now_us: u64, lead: u32) -> (u32, u32) {
        self.settle(now_us);
        let p = self.cursor(now_us);
        (p, self.buf.write_cursor(p, lead))
    }
    pub fn play(&mut self, now_us: u64, flags: u32) {
        self.settle(now_us);
        if self.buf.playing { self.law.rebase(&self.buf, now_us); }
        if self.buf.play(flags) == PlayEffect::Started { self.law.base_us = now_us; }
    }
    pub fn stop(&mut self, now_us: u64) { self.settle(now_us); self.law.rebase(&self.buf, now_us); self.buf.stop(); }
    pub fn set_pos(&mut self, now_us: u64, p: u32) -> Result<(), Err> {
        self.settle(now_us);
        let q = self.buf.set_pos(p)?;
        self.law.base_pos = q; self.law.base_us = now_us;
        Ok(())
    }
    pub fn set_freq(&mut self, now_us: u64, f: u32) -> Result<(), Err> {
        self.settle(now_us);
        let before = (self.law, self.buf);
        self.law.rebase(&self.buf, now_us);
        let r = self.buf.set_freq(f);
        if r.is_err() { self.law = before.0; self.buf = before.1; }   // a refused call changes nothing
        r
    }
    pub fn lock(&mut self, now_us: u64, lead: u32, off: u32, bytes: u32, flags: u32) -> Result<LockRegion, Err> {
        let (_, w) = self.cursors(now_us, lead);
        self.buf.lock(w, off, bytes, flags)
    }
}

#[cfg(test)]
mod tests;
