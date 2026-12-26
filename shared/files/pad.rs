//! Pad file: the input of a capture run, one record per game step. Platform-independent (host-tested).
//!
//! Layout (little endian):
//! - header 16 bytes: magic `A2MPAD1\0`, u32 step count, u32 flags (bit 0: joystick present; bit 1: the
//!   exe's GetVersion answers Windows 98 during the joystick setup, for games that refuse joysticks on Windows NT);
//! - per step: 32 bytes keyboard bitmap (bit k set = DIK scan code k down), u32 aux flags (bit 0: "any key" for
//!   games that read window key messages; consumed by the game's own trace proxy, not here; bit 1: the joystick is
//!   unplugged in this step, its reads answer DIERR_UNPLUGGED), then, with the joystick flag, 0x50 bytes of DIJOYSTATE
//!   as the game reads it.
//!
//! Steps past the end and steps before the step source is known read as neutral: no key down, joystick centred as
//! recorded in the file's step 0 joystick block, or all zero without one.

pub const MAGIC: &[u8; 8] = b"A2MPAD1\0";
pub const JOY_BYTES: usize = 0x50;
/// aux bit 1: the joystick is unplugged in this step
pub const AUX_UNPLUGGED: u32 = 2;

/// header flags
pub const FLAG_JOYSTICK: u32 = 1;
pub const FLAG_WIN98: u32 = 2;
/// GetVersion on Windows 98 (bit 31 set, 4.10), the answer with FLAG_WIN98
pub const WIN98: u32 = 0xc000_0a04;

/// The DIDEVICEINSTANCEA a game's EnumDevices callback gets for the replay joystick, for every host that replays a pad
/// file (DirectInput 3 size 0x230, zero-padded room for the DirectInput 5 fields; type joystick, subtype traditional).
pub fn joystick_instance(guid: &[u8; 16]) -> [u8; 0x244] {
    let mut i = [0u8; 0x244];
    i[0..4].copy_from_slice(&0x230u32.to_le_bytes());
    i[4..20].copy_from_slice(guid); i[20..36].copy_from_slice(guid);
    i[36..40].copy_from_slice(&0x0104u32.to_le_bytes());
    let name = b"a2m replay pad";
    for o in [40usize, 300] { i[o..o + name.len()].copy_from_slice(name); }
    i
}

#[derive(Debug, PartialEq)]
pub enum PadError { Short, Magic, Size }

pub struct Pad {
    steps: u32,
    joystick: bool,
    win98: bool,
    data: Vec<u8>,
}

impl Pad {
    pub fn parse(b: &[u8]) -> Result<Pad, PadError> {
        if b.len() < 16 { return Err(PadError::Short); }
        if &b[0..8] != MAGIC { return Err(PadError::Magic); }
        let steps = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let flags = u32::from_le_bytes(b[12..16].try_into().unwrap());
        let joystick = flags & 1 != 0;
        let rec = Self::rec_len(joystick);
        if b.len() != 16 + rec * steps as usize { return Err(PadError::Size); }
        Ok(Pad { steps, joystick, win98: joystick && flags & FLAG_WIN98 != 0, data: b[16..].to_vec() })
    }

    pub fn rec_len(joystick: bool) -> usize { 32 + 4 + if joystick { JOY_BYTES } else { 0 } }
    pub fn steps(&self) -> u32 { self.steps }
    pub fn has_joystick(&self) -> bool { self.joystick }
    /// GetVersion answers Windows 98 during the joystick setup of this recording
    pub fn win98(&self) -> bool { self.win98 }

    fn rec(&self, step: u32) -> Option<&[u8]> {
        if step >= self.steps { return None; }
        let n = Self::rec_len(self.joystick);
        Some(&self.data[step as usize * n..(step as usize + 1) * n])
    }

    /// DirectInput keyboard state: 256 bytes, 0x80 for a key down.
    pub fn keyboard(&self, step: Option<u32>, out: &mut [u8]) {
        out.iter_mut().for_each(|x| *x = 0);
        if let Some(r) = step.and_then(|s| self.rec(s)) {
            for k in 0..256usize.min(out.len()) {
                if r[k / 8] & (1 << (k % 8)) != 0 { out[k] = 0x80; }
            }
        }
    }

    pub fn aux(&self, step: Option<u32>) -> u32 {
        step.and_then(|s| self.rec(s)).map(|r| u32::from_le_bytes(r[32..36].try_into().unwrap())).unwrap_or(0)
    }

    /// The joystick answers "unplugged" in this step (as `joystick`: an unknown step or one past the end follows step 0).
    pub fn joystick_unplugged(&self, step: Option<u32>) -> bool {
        self.joystick && step.and_then(|s| self.rec(s)).or_else(|| self.rec(0))
            .is_some_and(|r| u32::from_le_bytes(r[32..36].try_into().unwrap()) & AUX_UNPLUGGED != 0)
    }

    /// The joystick block of the step; neutral = step 0's block (the file's rest position), zero without a joystick.
    pub fn joystick(&self, step: Option<u32>, out: &mut [u8]) {
        out.iter_mut().for_each(|x| *x = 0);
        if !self.joystick { return; }
        let r = step.and_then(|s| self.rec(s)).or_else(|| self.rec(0));
        if let Some(r) = r {
            let n = JOY_BYTES.min(out.len());
            out[..n].copy_from_slice(&r[36..36 + n]);
        }
    }
}

/// Incremental pad writer (record mode, a2m 2026-12-07): the header first with a provisional step count, then one
/// record per step in step order, the count finalised by `finish`. Written next to the reader so both share the
/// layout (a host round-trip test below).
pub struct PadWriter<W: std::io::Write + std::io::Seek> {
    out: W,
    joystick: bool,
    steps: u32,
}

impl<W: std::io::Write + std::io::Seek> PadWriter<W> {
    pub fn new(out: W, joystick: bool) -> std::io::Result<Self> { Self::with_flags(out, if joystick { FLAG_JOYSTICK } else { 0 }) }
    pub fn with_flags(mut out: W, flags: u32) -> std::io::Result<Self> {
        let joystick = flags & FLAG_JOYSTICK != 0;
        out.write_all(MAGIC)?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&flags.to_le_bytes())?;
        out.flush()?;
        Ok(PadWriter { out, joystick, steps: 0 })
    }
    /// The next step's record: the keyboard as DirectInput states (0x80 = down), the aux flags, the joystick block.
    pub fn push(&mut self, keys: &[u8; 256], aux: u32, joy: Option<&[u8; JOY_BYTES]>) -> std::io::Result<()> {
        let mut bits = [0u8; 32];
        for (k, &v) in keys.iter().enumerate() { if v & 0x80 != 0 { bits[k / 8] |= 1 << (k % 8); } }
        self.out.write_all(&bits)?;
        self.out.write_all(&aux.to_le_bytes())?;
        if self.joystick { self.out.write_all(joy.map(|j| &j[..]).unwrap_or(&[0u8; JOY_BYTES]))?; }
        self.steps += 1;
        Ok(())
    }
    pub fn steps(&self) -> u32 { self.steps }
    pub fn into_inner(self) -> W { self.out }
    /// Writes the step count into the header (also safe to call repeatedly, e.g. periodically while recording).
    pub fn finish(&mut self) -> std::io::Result<()> {
        use std::io::SeekFrom;
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(8))?;
        self.out.write_all(&self.steps.to_le_bytes())?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(steps: &[([u8; 32], u32, Option<[u8; JOY_BYTES]>)]) -> Vec<u8> {
        let joy = steps.first().map(|s| s.2.is_some()).unwrap_or(false);
        let mut b = MAGIC.to_vec();
        b.extend((steps.len() as u32).to_le_bytes());
        b.extend((joy as u32).to_le_bytes());
        for (k, aux, j) in steps {
            b.extend(k); b.extend(aux.to_le_bytes());
            if let Some(j) = j { b.extend(j); }
        }
        b
    }

    #[test]
    fn keyboard_bits_to_states() {
        let mut k = [0u8; 32];
        k[0x1c / 8] |= 1 << (0x1c % 8);   // DIK_RETURN 0x1c
        k[0xc8 / 8] |= 1 << (0xc8 % 8);   // DIK_UP 0xc8
        let p = Pad::parse(&file(&[([0; 32], 0, None), (k, 1, None)])).unwrap();
        let mut s = [0xffu8; 256];
        p.keyboard(Some(1), &mut s);
        assert_eq!(s[0x1c], 0x80);
        assert_eq!(s[0xc8], 0x80);
        assert_eq!(s.iter().filter(|&&x| x != 0).count(), 2);
        assert_eq!(p.aux(Some(1)), 1);
        p.keyboard(Some(0), &mut s);
        assert!(s.iter().all(|&x| x == 0));
    }

    #[test]
    fn neutral_past_end_and_unknown_step() {
        let mut k = [0u8; 32]; k[0] = 0xff;
        let p = Pad::parse(&file(&[(k, 3, None)])).unwrap();
        let mut s = [0u8; 256];
        p.keyboard(Some(1), &mut s); assert!(s.iter().all(|&x| x == 0));
        p.keyboard(None, &mut s); assert!(s.iter().all(|&x| x == 0));
        assert_eq!(p.aux(None), 0);
        assert_eq!(p.aux(Some(0)), 3);
    }

    #[test]
    fn joystick_rest_is_step_zero() {
        let mut rest = [0u8; JOY_BYTES]; rest[0..4].copy_from_slice(&32767i32.to_le_bytes());
        rest[0x20..0x24].copy_from_slice(&0xffff_ffffu32.to_le_bytes());   // POV centred
        let mut push = rest; push[0x30] = 0x80;   // button 0
        let p = Pad::parse(&file(&[([0; 32], 0, Some(rest)), ([0; 32], 0, Some(push))])).unwrap();
        assert!(p.has_joystick());
        let mut j = [0u8; JOY_BYTES];
        p.joystick(Some(1), &mut j); assert_eq!(j[0x30], 0x80);
        p.joystick(Some(9), &mut j); assert_eq!(j, rest);
        p.joystick(None, &mut j); assert_eq!(j, rest);
    }

    #[test]
    fn unplugged_per_step() {
        let r = [0u8; JOY_BYTES];
        let p = Pad::parse(&file(&[([0; 32], 2, Some(r)), ([0; 32], 1, Some(r)), ([0; 32], 3, Some(r))])).unwrap();
        assert_eq!([Some(0), Some(1), Some(2), Some(3), None].map(|s| p.joystick_unplugged(s)), [true, false, true, true, true]);
        let p = Pad::parse(&file(&[([0; 32], 2, None)])).unwrap();
        assert!(!p.joystick_unplugged(Some(0)), "no joystick in the file");
    }

    #[test]
    fn windows_98_flag_is_opt_in() {
        let mut b = file(&[([0; 32], 0, Some([0; JOY_BYTES]))]);
        assert!(!Pad::parse(&b).unwrap().win98());
        b[12] = 3;
        let p = Pad::parse(&b).unwrap();
        assert!(p.win98() && p.has_joystick());
        let mut w = PadWriter::with_flags(std::io::Cursor::new(Vec::new()), FLAG_JOYSTICK | FLAG_WIN98).unwrap();
        w.push(&[0; 256], 0, Some(&[0; JOY_BYTES])).unwrap(); w.finish().unwrap();
        assert_eq!(w.into_inner().into_inner(), b);
    }

    #[test]
    fn writer_round_trip() {
        let src = file(&[([0; 32], 0, None), ({ let mut k = [0u8; 32]; k[0xc8 / 8] |= 1 << (0xc8 % 8); k }, 1, None)]);
        let p = Pad::parse(&src).unwrap();
        let mut w = PadWriter::new(std::io::Cursor::new(Vec::new()), false).unwrap();
        for s in 0..p.steps() {
            let mut keys = [0u8; 256];
            p.keyboard(Some(s), &mut keys);
            w.push(&keys, p.aux(Some(s)), None).unwrap();
        }
        w.finish().unwrap();
        assert_eq!(w.out.into_inner(), src, "record of a replayed pad must be byte-identical");
    }

    #[test]
    fn bad_files() {
        assert_eq!(Pad::parse(b"short").err(), Some(PadError::Short));
        let mut b = file(&[([0; 32], 0, None)]); b[0] = b'X';
        assert_eq!(Pad::parse(&b).err(), Some(PadError::Magic));
        let mut b = file(&[([0; 32], 0, None)]); b.pop();
        assert_eq!(Pad::parse(&b).err(), Some(PadError::Size));
    }
}
