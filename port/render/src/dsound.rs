//! The silent DirectSound host: the native counterpart of the capture's Wine dsound under the a2m
//! dsound-clock law. Nothing is played. Objects are tokens; their methods arrive as com_call(object, vtable offset,
//! args with `this` first). Buffer data lives in host memory (Lock hands out pointers into it, duplicates share their
//! source's data as in DirectSound). Play cursors and status come from the a2m-clocklaw sound law on the run clock,
//! exactly as the capture answers GetCurrentPosition and GetStatus; the other answers follow DirectSound's contract.
//! The primary buffer (DSBCAPS_PRIMARYBUFFER) is not modelled by the law (as in the capture): it has no data.

use a2m_clocklaw::sound::Buffer;
use sim::mem::Mem;

pub const DS_OK: u32 = 0;
/// Position and status reads of law-modelled buffers (the capture's a2m_sound_reads, logged per step in steps.log).
pub static SOUND_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const DSERR_INVALIDPARAM: u32 = 0x8007_0057;
pub const DSERR_INVALIDCALL: u32 = 0x8878_0032;

pub const TOK_DS: u32 = 0x000d_0010;
pub const TOK_BUF_BASE: u32 = 0x000d_1000;
/// Buffer data region (host memory, outside the game image and its heap).
pub const DATA_AT: u32 = 0x7f40_0000;

const DSERR_OUTOFMEMORY: u32 = 0x8007_000e;
const PRIMARY: u32 = 1;
const LOCK_FROMWRITECURSOR: u32 = 1;
const LOCK_ENTIREBUFFER: u32 = 2;
const PLAY_LOOPING: u32 = 1;

pub struct SoundBuffer {
    pub flags: u32,
    pub data: u32,
    pub law: Buffer,
    /// the shared v1 rule state (a2m-dsrules, Wine's dsound): the checks of SetCurrentPosition, SetFrequency, SetPan,
    /// SetVolume and Lock; positions stay with `law` (the capture proxy's law)
    pub rules: a2m_dsrules::Buf,
    pub format: [u8; 16],
    pub volume: i32,
    pub pan: i32,
    pub released: bool,
}

#[derive(Default)]
pub struct DSound {
    pub created: bool,
    pub buffers: Vec<SoundBuffer>,
    data_next: u32,
    data_mapped: bool,
    /// real play: data and numbers of released buffers, used again. A released one rests until the audio thread has been told (`flush`), so that a
    /// late write or the release itself can not hit what comes after it. A level has about 700 buffers and 2 MB; the region holds 64.
    room: crate::heap::Room,
    idle: Vec<usize>,
    resting: Vec<usize>,
    /// dsound.log in the capture hook's format (device, primary, buffer, duplicate lines with the object tokens), so
    /// the compare tools map host objects to the same creation-order tokens on both sides
    pub log_path: Option<std::path::PathBuf>,
    /// gate runs: the capture law is the reference, so a v1 refusal it would not make fails the run loudly; live runs
    /// answer as v1
    pub strict: bool,
    /// live runs: the audio thread's event channel (a2m-dsmix); None in gate and dry runs (nothing is sent)
    pub sink: Option<std::sync::mpsc::Sender<Vec<a2m_dsmix::Event>>>,
    pending: Vec<a2m_dsmix::Event>,
    /// per buffer index: the voice state last sent (law, volume, pan)
    sent: Vec<Option<(Buffer, i32, i32)>>,
    stored: std::collections::HashSet<u32>,
    /// data given back since the last batch: the audio thread drops its copy (kept, they were most of what the program grew by over hours of play)
    dropped: Vec<u32>,
    /// the last voice used for a sound of the port's own menu pages
    own_voice: u32,
}

fn log(path: &Option<std::path::PathBuf>, line: String) {
    use std::io::Write;
    if let Some(p) = path {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) { let _ = writeln!(f, "dsound-clock: {line}"); }
    }
}
fn rd(mem: &Mem, p: u32) -> u32 { mem.read_bytes(p, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0) }
fn put(mem: &mut Mem, p: u32, v: u32) { if p != 0 { mem.write_bytes(p, &v.to_le_bytes()); } }

impl DSound {
    fn index(&self, obj: u32) -> Option<usize> {
        let i = obj.checked_sub(TOK_BUF_BASE)?;
        if i % 0x10 != 0 { return None; }
        let i = (i / 0x10) as usize;
        (i < self.buffers.len()).then_some(i)
    }
    pub fn is_object(&self, obj: u32) -> bool { (self.created && obj == TOK_DS) || self.index(obj).is_some() }

    /// DirectSoundCreate(guid, &out, outer)
    pub fn create(&mut self, mem: &mut Mem, out: u32) -> u32 {
        if out == 0 { return DSERR_INVALIDPARAM; }
        self.created = true;
        log(&self.log_path, format!("device {TOK_DS:#x}"));
        put(mem, out, TOK_DS);
        DS_OK
    }

    /// None: no room. The game leaves about 250 KB of a level's sounds unreleased itself (0x429660 frees 10 or 2 buffers of a sound, whatever it made):
    /// 90 level loads took 26 MB. This is room for some 450; after that the game hears "out of memory" and goes on without sound.
    fn alloc(&mut self, mem: &mut Mem, bytes: u32) -> Option<u32> {
        const SIZE: u32 = 0x0800_0000;
        if !self.data_mapped { mem.push_region(DATA_AT, a2m_gen_runtime::pages::Pages::zeroed(SIZE as usize)); self.data_mapped = true; self.data_next = DATA_AT; }
        let n = Self::data_len(bytes);
        if let Some(p) = self.room.take(n) { mem.write_bytes(p, &vec![0; n as usize]); return Some(p); }
        let p = self.data_next;
        if n > SIZE - (p - DATA_AT) { assert!(!self.strict, "native host: sound buffer region full"); eprintln!("sound memory is full"); return None; }
        self.data_next += n;
        Some(p)
    }

    fn data_len(bytes: u32) -> u32 { ((bytes + 15) & !15).max(16) }
    /// (buffers known, bytes of the data region used) so far
    pub fn used(&self) -> (usize, u32) { (self.buffers.len(), self.data_next.saturating_sub(DATA_AT)) }
    /// for the tour: (buffers not released, bytes of their data); (free pieces, bytes, the largest)
    pub fn live(&self) -> (usize, u32) { let mut d: Vec<(u32, u32)> = self.buffers.iter().filter(|b| !b.released && b.data != 0).map(|b| (b.data, Self::data_len(b.law.len))).collect(); let n = d.len(); d.sort(); d.dedup(); (n, d.iter().map(|x| x.1).sum()) }
    pub fn free_room(&self) -> (usize, u32, u32) { self.room.sizes() }
    /// The audio thread knows of every release so far: numbers, and data nobody else plays, are free.
    fn rested(&mut self) {
        for i in std::mem::take(&mut self.resting) {
            let (data, len) = (self.buffers[i].data, self.buffers[i].law.len);
            self.idle.push(i); if let Some(s) = self.sent.get_mut(i) { *s = None; }
            self.buffers[i].data = 0;
            if data != 0 && !self.buffers.iter().any(|b| b.data == data) { if self.stored.remove(&data) { self.dropped.push(data); } self.room.give(data, data + Self::data_len(len)); }
        }
    }
    fn new_buffer(&mut self, b: SoundBuffer) -> u32 {
        if let Some(i) = self.idle.pop() { self.buffers[i] = b; return TOK_BUF_BASE + 0x10 * i as u32; }
        self.buffers.push(b);
        TOK_BUF_BASE + 0x10 * (self.buffers.len() as u32 - 1)
    }

    /// A method of one of the host's DirectSound objects; `now_us` = the run clock (peeked, not advanced).
    pub fn call(&mut self, mem: &mut Mem, obj: u32, slot: u32, args: &[u32], now_us: u64) -> u32 {
        let a = |k: usize| args.get(k).copied().unwrap_or(0);
        if obj == TOK_DS {
            return match slot {
                0x00 => { put(mem, a(2), 0); E_NOINTERFACE }
                0x04 => 2,
                0x08 => 0,
                0x0c => {
                    // CreateSoundBuffer(desc, &out, outer): DSBUFFERDESC dwSize, dwFlags, dwBufferBytes, dwReserved, lpwfxFormat
                    let (desc, out) = (a(1), a(2));
                    if desc == 0 || out == 0 { return DSERR_INVALIDPARAM; }
                    let (flags, bytes, wfx) = (rd(mem, desc + 4), rd(mem, desc + 8), rd(mem, desc + 16));
                    let mut format = [0u8; 16];
                    let law = if flags & PRIMARY != 0 { Buffer::new(0, 0, 1) } else {
                        if wfx == 0 || bytes == 0 { put(mem, out, 0); return DSERR_INVALIDPARAM; }
                        format.copy_from_slice(&mem.read_bytes(wfx, 16).unwrap_or_else(|| vec![0; 16]));
                        let rate = u32::from_le_bytes([format[4], format[5], format[6], format[7]]);
                        let align = u16::from_le_bytes([format[12], format[13]]) as u32;
                        Buffer::new(bytes, rate, align)
                    };
                    let data = if flags & PRIMARY != 0 { 0 } else if let Some(p) = self.alloc(mem, bytes) { p } else { put(mem, out, 0); return DSERR_OUTOFMEMORY };
                    let (len, rate, align) = (law.len, law.freq, law.align);
                    let rules = a2m_dsrules::Buf::new(len, rate, align, flags, flags & PRIMARY != 0);
                    let t = self.new_buffer(SoundBuffer { flags, data, law, rules, format, volume: 0, pan: 0, released: false });
                    if flags & PRIMARY != 0 { log(&self.log_path, format!("primary {t:#x}")); }
                    else { log(&self.log_path, format!("buffer {t:#x}: {len} bytes, {rate} Hz, align {align}")); }
                    put(mem, out, t);
                    DS_OK
                }
                0x10 => {
                    // GetCaps(DSCAPS): only dwSize is checked; no hardware caps (all other fields 0)
                    let p = a(1); if p == 0 { return DSERR_INVALIDPARAM; }
                    let size = rd(mem, p);
                    if size < 4 { return DSERR_INVALIDPARAM; }
                    for off in (4..size).step_by(4) { put(mem, p + off, 0); }
                    DS_OK
                }
                0x14 => {
                    // DuplicateSoundBuffer(src, &out): same data and format, stopped at 0
                    let (src, out) = (a(1), a(2));
                    let Some(i) = self.index(src) else { put(mem, out, 0); return DSERR_INVALIDPARAM };
                    if self.buffers[i].flags & PRIMARY != 0 { put(mem, out, 0); return DSERR_INVALIDCALL; }
                    let s = &self.buffers[i];
                    let b = SoundBuffer { flags: s.flags, data: s.data, law: s.law.duplicate(), rules: a2m_dsrules::Buf::new(s.rules.size(), s.rules.rate(), s.rules.align(), s.rules.caps(), s.rules.primary()), format: s.format, volume: s.volume, pan: s.pan, released: false };
                    let t = self.new_buffer(b);
                    log(&self.log_path, format!("duplicate {src:#x} -> {t:#x}"));
                    put(mem, out, t);
                    DS_OK
                }
                0x18 | 0x1c | 0x24 | 0x28 => DS_OK,
                0x20 => { put(mem, a(1), 0); DS_OK }
                _ => E_NOTIMPL,
            };
        }
        let Some(i) = self.index(obj) else { panic!("native host: com_call on an unknown sound object {obj:#x}") };
        let b = &mut self.buffers[i];
        // REGRANWICH_DIAG_DSRULES=1 (diagnostic only): log every call where the v1 rule table (a2m-dsrules, Wine's dsound)
        // would answer differently from this host, to decide whether adopting it changes any blessed capture
        if crate::env_set!("REGRANWICH_DIAG_DSRULES") {
            // positive control: every call of a rule-relevant method, with the buffer's creation flags
            let name = match slot { 0x2c => "Lock", 0x34 => "SetCurrentPosition", 0x3c => "SetVolume", 0x40 => "SetPan", 0x44 => "SetFrequency", _ => "" };
            if !name.is_empty() { eprintln!("dsrules-call: {name} flags {:#x}", b.flags); }
            let ctrl = |bit: u32| b.flags & PRIMARY == 0 && b.flags & bit == 0;   // DSBCAPS_CTRL* missing (v1: CONTROLUNAVAIL)
            let edge = match slot {
                0x34 => if a(1) >= b.law.len { Some(format!("SetCurrentPosition {:#x} >= len {:#x}", a(1), b.law.len)) }
                        else if b.law.align > 1 && a(1) % b.law.align != 0 { Some(format!("SetCurrentPosition {:#x} unaligned (align {})", a(1), b.law.align)) } else { None },
                0x44 => if ctrl(0x20) { Some(format!("SetFrequency without CTRLFREQUENCY (flags {:#x})", b.flags)) }
                        else { (a(1) == 0 || a(1) < 100 || a(1) > 200_000).then(|| format!("SetFrequency {}", a(1))) },
                0x2c => (a(2) == 0 && a(7) & 2 == 0).then(|| "Lock 0 bytes".to_string()),
                0x40 => if ctrl(0x40) { Some(format!("SetPan without CTRLPAN (flags {:#x})", b.flags)) }
                        else { ((a(1) as i32) < -10000 || (a(1) as i32) > 10000).then(|| format!("SetPan {}", a(1) as i32)) },
                0x3c => if ctrl(0x80) { Some(format!("SetVolume without CTRLVOLUME (flags {:#x})", b.flags)) }
                        else { ((a(1) as i32) < -10000 || (a(1) as i32) > 0).then(|| format!("SetVolume {}", a(1) as i32)) },
                _ => None,
            };
            if let Some(e) = edge { eprintln!("dsrules-edge: {e}"); }
        }
        let strict = self.strict;
        match slot {
            0x00 => { put(mem, a(2), 0); E_NOINTERFACE }
            0x04 => 2,
            0x08 => { if !b.released && !strict { self.resting.push(i); } b.released = true; if self.sink.is_some() { self.pending.push(a2m_dsmix::Event::Release { voice: i as u32 }); } 0 }
            0x0c => {
                // GetCaps(DSBCAPS): dwSize, dwFlags, dwBufferBytes, dwUnlockTransferRate, dwPlayCpuOverhead
                let p = a(1); if p == 0 { return DSERR_INVALIDPARAM; }
                let size = rd(mem, p);
                let v = [size, b.flags, b.law.len, 0, 0];
                for k in 1..(size as usize / 4).min(5) { put(mem, p + 4 * k as u32, v[k]); }
                DS_OK
            }
            0x10 => {
                // counted as the capture's sound hook counts (law-modelled buffers only: not the primary)
                if b.flags & PRIMARY == 0 { SOUND_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
                let (p, w) = b.law.cursors(now_us);
                // REGRANWICH_DIAG_WRITECURSOR=1 (diagnostic only, never a gate result): the write cursor half a buffer
                // away from the play cursor, to prove by trace that the game never uses it (gates must stay equal)
                let w = if crate::env_set!("REGRANWICH_DIAG_WRITECURSOR") && b.law.len > 0 { (p + b.law.len / 2) % b.law.len } else { w };
                put(mem, a(1), p); put(mem, a(2), w);
                DS_OK
            }
            0x14 => {
                // GetFormat(wfx, size, &written)
                let (p, size, wr) = (a(1), a(2), a(3));
                let n = size.min(16);
                if p != 0 { mem.write_bytes(p, &b.format[..n as usize]); }
                put(mem, wr, 16);
                DS_OK
            }
            0x18 => { put(mem, a(1), b.volume as u32); DS_OK }
            0x1c => { put(mem, a(1), b.pan as u32); DS_OK }
            0x20 => { put(mem, a(1), b.law.freq); DS_OK }
            0x24 => { if b.flags & PRIMARY == 0 { SOUND_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); } put(mem, a(1), b.law.status(now_us)); DS_OK }
            0x28 => DSERR_INVALIDCALL,
            0x2c => {
                // Lock(offset, bytes, &p1, &n1, &p2, &n2, flags)
                if b.flags & PRIMARY != 0 { return DSERR_INVALIDCALL; }
                let len = b.law.len;
                let flags = a(7);
                // v1: the outputs are cleared first, also on an error (Wine); the checks come from the shared table
                for k in 3..=6 { if a(k) != 0 { put(mem, a(k), 0); } }
                // Lock is Wine's own in the capture (the capture law answers only GetCurrentPosition / GetStatus), and the v1
                // rules are Wine's (a2m-dsrules, buffer.c audit): a v1 refusal is the reference answer in gate runs too, not a
                // finding (rec-full1-acc step 35551: Lock of 0xffffd06c bytes, the game's own negative size; Wine refuses it)
                if let Err(e) = b.rules.lock(b.law.cursors(now_us).1, a(1), a(2), flags) { return e.hr; }
                // FROMWRITECURSOR: the capture's Lock is Wine's own (the law answers only GetCurrentPosition and
                // GetStatus). Wine: write cursor = mix position, plus its device write lead only while playing. The
                // lead is a device property not in the capture: with a playing buffer a replay stops, real play takes the clock law's write cursor.
                let offset = if flags & LOCK_FROMWRITECURSOR != 0 {
                    let (p, playing) = b.law.pos_at(now_us);
                    if playing && strict { panic!("native host: not implemented yet: Lock from the write cursor of a playing buffer"); }
                    let p = if playing { b.law.cursors(now_us).1 } else { p };
                    if p >= len { 0 } else { p }
                } else { a(1) };
                let bytes = if flags & LOCK_ENTIREBUFFER != 0 { len } else { a(2) };
                if offset >= len || bytes > len || bytes == 0 { return DSERR_INVALIDPARAM; }
                let n1 = bytes.min(len - offset);
                put(mem, a(3), b.data + offset); put(mem, a(4), n1);
                put(mem, a(5), if bytes > n1 { b.data } else { 0 }); put(mem, a(6), bytes - n1);
                DS_OK
            }
            0x30 => { if b.flags & PRIMARY == 0 { b.law.play(now_us, a(3) & PLAY_LOOPING != 0); } DS_OK }
            0x34 => {
                if b.flags & PRIMARY != 0 { return DSERR_INVALIDCALL; }
                match b.rules.set_pos(a(1)) {
                    Ok(p) => {
                        // a long looping buffer (the music's stream) moved while it plays: the sound thread follows with a jump, its "resync"
                        if crate::playtimes::on() { if let (was, true) = b.law.pos_at(now_us) { let s = b.law.freq.max(1) as f64 * b.law.align as f64;
                            if b.law.looping && b.law.len as f64 > 3.0 * s { eprintln!("live-audio: the game moves a playing sound from {:.2} to {:.2} s of {:.2}", was as f64 / s, p as f64 / s, b.law.len as f64 / s); } } }
                        b.law.set_pos(now_us, p); DS_OK
                    }
                    Err(e) => v1_refusal(strict, "SetCurrentPosition", a(1), e),
                }
            }
            0x38 => {
                if b.flags & PRIMARY == 0 { return DSERR_INVALIDCALL; }
                if let Some(f) = mem.read_bytes(a(1), 16) { b.format.copy_from_slice(&f); }
                DS_OK
            }
            0x3c => match b.rules.check_volume(a(1) as i32) { Ok(()) => { b.volume = a(1) as i32; DS_OK } Err(e) => v1_refusal(strict, "SetVolume", a(1), e) },
            0x40 => match b.rules.check_pan(a(1) as i32) { Ok(()) => { b.pan = a(1) as i32; DS_OK } Err(e) => v1_refusal(strict, "SetPan", a(1), e) },
            0x44 => {
                if b.flags & PRIMARY != 0 { return DSERR_INVALIDCALL; }
                match b.rules.set_freq(a(1)) { Ok(()) => { b.law.set_freq(now_us, a(1)); DS_OK } Err(e) => v1_refusal(strict, "SetFrequency", a(1), e) }
            }
            0x48 => { if b.flags & PRIMARY == 0 { b.law.stop(now_us); } DS_OK }
            0x4c => {
                // Unlock(p1, n1, p2, n2): live runs send the written bytes to the audio thread
                if self.sink.is_some() {
                    for (p, n) in [(a(1), a(2)), (a(3), a(4))] {
                        if p != 0 && n != 0 && p >= b.data {
                            let bytes = mem.read_bytes(p, n as usize).unwrap_or_default();
                            self.pending.push(a2m_dsmix::Event::Write { id: b.data, offset: p - b.data, data: bytes });
                        }
                    }
                }
                DS_OK
            }
            0x50 => DS_OK,
            _ => E_NOTIMPL,
        }
    }
}


impl DSound {
    /// Live runs, once per pump: the buffers not yet sent (Store), every changed voice state (Voice) and the queued
    /// Unlock writes go to the audio thread in one batch. Nothing happens without a sink (gate and dry runs).
    pub fn flush(&mut self, mem: &Mem, now_us: u64) {
        let Some(tx) = self.sink.clone() else { self.rested(); self.dropped.clear(); return };
        if self.sent.len() < self.buffers.len() { self.sent.resize(self.buffers.len(), None); }
        // first of all: the same place may be stored anew in this batch
        let mut ev: Vec<a2m_dsmix::Event> = std::mem::take(&mut self.dropped).into_iter().map(|id| a2m_dsmix::Event::Free { id }).collect();
        for (i, b) in self.buffers.iter().enumerate() {
            if b.flags & PRIMARY != 0 || b.released || b.data == 0 { continue; }
            if self.stored.insert(b.data) {
                ev.push(a2m_dsmix::Event::Store { id: b.data, data: mem.read_bytes(b.data, b.law.len as usize).unwrap_or_default() });
            }
            let now = (b.law, b.volume, b.pan);
            if self.sent[i] != Some(now) {
                self.sent[i] = Some(now);
                let (channels, bits) = (u16::from_le_bytes([b.format[2], b.format[3]]), u16::from_le_bytes([b.format[14], b.format[15]]));
                ev.push(a2m_dsmix::Event::Voice { voice: i as u32, data_id: b.data, channels, bits, law: b.law, volume: b.volume, pan: b.pan });
            }
        }
        // the port's pages in the pause menu sound as the game's: the same samples, as voices of their own (the game's requests stay the game's)
        for n in crate::menu::take_sounds() {
            self.own_voice = (self.own_voice + 1) % 4;
            let Some((b, volume)) = crate::voicetable::sound(mem, n).and_then(|(o, v)| Some((&self.buffers[self.index(o)?], v))) else { eprintln!("settings: no menu sound {n:#x}"); continue };
            if crate::env_set!("REGRANWICH_DIAG_VOICES") { eprintln!("menu sound {n:#x}: buffer {:#x}, {} bytes, volume {volume}, the game's last {}", b.data, b.law.len, b.volume); }
            let mut law = b.law.duplicate(); law.play(now_us, false);
            let (channels, bits) = (u16::from_le_bytes([b.format[2], b.format[3]]), u16::from_le_bytes([b.format[14], b.format[15]]));
            ev.push(a2m_dsmix::Event::Voice { voice: u32::MAX - self.own_voice, data_id: b.data, channels, bits, law, volume, pan: 0 });
        }
        // stores first: a write to a buffer must not arrive before its store
        let writes = std::mem::take(&mut self.pending);
        ev.extend(writes);
        if !ev.is_empty() && tx.send(ev).is_err() { self.sink = None; }
        self.rested();
    }
}

/// A v1 refusal (a2m-dsrules): in gate runs the capture law is the reference and never refuses here, so the run fails
/// loudly (a finding, not something to answer silently); live runs answer as v1.
fn v1_refusal(strict: bool, what: &str, arg: u32, e: a2m_dsrules::Err) -> u32 {
    if strict { panic!("dsound: v1 rule refuses {what}({arg:#x}) ({:?}) where the capture law accepts it (gate finding)", e.kind); }
    e.hr
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_secondary_lock_and_law() {
        let mut d = DSound::default();
        let mut m = Mem::default();
        m.add(0x500000, vec![0; 0x1000]);
        assert_eq!(d.create(&mut m, 0x500000), DS_OK);
        assert!(d.is_object(TOK_DS));
        // primary: desc at 0x500100
        m.write_bytes(0x500100, &[0x14, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(d.call(&mut m, TOK_DS, 0x0c, &[TOK_DS, 0x500100, 0x500004, 0], 0), DS_OK);
        let prim = rd(&m, 0x500004);
        // 16-bit stereo 22050 Hz format at 0x500200, secondary of 0x1000 bytes
        let wfx: [u8; 16] = [1, 0, 2, 0, 0x22, 0x56, 0, 0, 0x88, 0x58, 1, 0, 4, 0, 16, 0];
        m.write_bytes(0x500200, &wfx);
        assert_eq!(d.call(&mut m, prim, 0x38, &[prim, 0x500200], 0), DS_OK);
        let mut desc = vec![0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0];
        desc.extend(0x500200u32.to_le_bytes());
        m.write_bytes(0x500120, &desc);
        assert_eq!(d.call(&mut m, TOK_DS, 0x0c, &[TOK_DS, 0x500120, 0x500008, 0], 0), DS_OK);
        let sb = rd(&m, 0x500008);
        // lock 0x800 bytes from 0xc00: wraps
        assert_eq!(d.call(&mut m, sb, 0x2c, &[sb, 0xc00, 0x800, 0x500300, 0x500304, 0x500308, 0x50030c, 0], 0), DS_OK);
        assert_eq!(rd(&m, 0x500300), DATA_AT + 0xc00);
        assert_eq!(rd(&m, 0x500304), 0x400);
        assert_eq!(rd(&m, 0x500308), DATA_AT);
        assert_eq!(rd(&m, 0x50030c), 0x400);
        // play looping at t=0; after 10 ms: 22050*4/100 = 882 bytes, aligned to 4 = 880
        assert_eq!(d.call(&mut m, sb, 0x30, &[sb, 0, 0, 1], 0), DS_OK);
        assert_eq!(d.call(&mut m, sb, 0x10, &[sb, 0x500310, 0x500314], 10_000), DS_OK);
        assert_eq!(rd(&m, 0x500310), 880);
        assert_eq!(d.call(&mut m, sb, 0x24, &[sb, 0x500318], 10_000), DS_OK);
        assert_eq!(rd(&m, 0x500318), 5);
        // duplicate shares data, starts stopped
        assert_eq!(d.call(&mut m, TOK_DS, 0x14, &[TOK_DS, sb, 0x50031c], 10_000), DS_OK);
        let dup = rd(&m, 0x50031c);
        assert_eq!(d.buffers[d.index(dup).unwrap()].data, DATA_AT);
        assert_eq!(d.call(&mut m, dup, 0x24, &[dup, 0x500318], 20_000), DS_OK);
        assert_eq!(rd(&m, 0x500318), 0);
    }
    #[test]
    fn long_play_uses_released_sounds_again() {
        let mut m = Mem::default(); m.add(0x500000, vec![0; 0x1000]);
        let mut d = DSound::default(); d.create(&mut m, 0x500000);
        m.write_bytes(0x500200, &[1, 0, 1, 0, 0x22, 0x56, 0, 0, 0x44, 0xac, 0, 0, 2, 0, 16, 0]);
        let mut desc = |m: &mut Mem, n: u32| { let mut b = vec![0x14, 0, 0, 0, 0, 0, 0, 0]; b.extend(n.to_le_bytes()); b.extend([0; 4]); b.extend(0x500200u32.to_le_bytes()); m.write_bytes(0x500120, &b); };
        let (tx, rx) = std::sync::mpsc::channel(); d.sink = Some(tx);
        let mut used = (0, 0);
        for level in 0..100 {
            let mut all = Vec::new();
            for i in 0..60u32 {
                desc(&mut m, 0x2000 + i * 0x700); assert_eq!(d.call(&mut m, TOK_DS, 0x0c, &[TOK_DS, 0x500120, 0x500008, 0], 0), DS_OK); let b = rd(&m, 0x500008); all.push(b);
                for _ in 0..8 { d.call(&mut m, TOK_DS, 0x14, &[TOK_DS, b, 0x500008], 0); all.push(rd(&m, 0x500008)); }
            }
            assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), all.len());
            // two live originals never share data
            let mut at: Vec<(u32, u32)> = all.iter().step_by(9).map(|b| { let b = &d.buffers[d.index(*b).unwrap()]; (b.data, b.law.len) }).collect(); at.sort();
            assert!(at.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0));
            d.flush(&m, 0);
            // a write just before the release: it goes out for the old sound, and nobody gets the room before
            let b = all[0]; d.call(&mut m, b, 0x4c, &[b, at[0].0, 16, 0, 0], 0);
            for b in &all { d.call(&mut m, *b, 0x08, &[*b], 0); }
            if level == 0 { assert!(d.room.take(16).is_none(), "free before the audio thread knows"); }
            d.flush(&m, 0);
            if level == 1 { used = d.used(); }
        }
        assert_eq!(d.used(), used, "no growth"); assert_eq!(used.0, 540); drop(rx);
        desc(&mut m, 0x0700_0000); assert_eq!(d.call(&mut m, TOK_DS, 0x0c, &[TOK_DS, 0x500120, 0x500008, 0], 0), DS_OK);
        assert_eq!((d.call(&mut m, TOK_DS, 0x0c, &[TOK_DS, 0x500120, 0x500008, 0], 0), rd(&m, 0x500008)), (DSERR_OUTOFMEMORY, 0));
        // a gate run keeps the recorded numbers and places: nothing is used again
        let mut g = DSound { strict: true, ..Default::default() }; let mut m2 = Mem::default(); m2.add(0x500000, vec![0; 0x1000]); m2.write_bytes(0x500200, &m.read_bytes(0x500200, 16).unwrap()); g.create(&mut m2, 0x500000);
        for k in 0..3 { desc(&mut m2, 0x100); g.call(&mut m2, TOK_DS, 0x0c, &[TOK_DS, 0x500120, 0x500008, 0], 0); let b = rd(&m2, 0x500008); assert_eq!(b, TOK_BUF_BASE + 0x10 * k); g.call(&mut m2, b, 0x08, &[b], 0); g.flush(&m2, 0); }
    }
}
