//! x87oracle: the comparer side of the native x87 oracle (feature "x87-oracle"; development tooling, never in a player build).
//! Generalised
//! from reNowhere's float-chain prototype comparer (render/examples/x87cmp.rs). No game crate: the game passes a closure
//! that runs its generated function on a prepared memory image.
//!
//! The host (`tools/x87oracle/x87host.c`) runs the ORIGINAL exe's own code natively and streams each case; `compare` reads
//! that stream, rebuilds the case on a clone of the base image (zero ranges, then pokes), calls the closure with the case's
//! arguments, reads the output ranges back from the image and compares them with the original's bytes, the return value
//! (EAX) and, if the stream has them, the ST0 words.
//!
//! A game's comparer example is a few lines (reNowhere's form shown; `byaddr::call` is the game's dispatch by address):
//! ```ignore
//! let base = Mem::load_dump(&a[1]);
//! let rep = x87oracle::compare(&mut stdin, &base, &x87oracle::Opts { st0, show: 10 }, |mem, case| {
//!     let ret = byaddr::call(fnaddr, mem, &sim, &mut log, &case.args).expect("no generated function");
//!     x87oracle::Got { ret, st0: None /* or Some(value.to_bits()) for a function returning f64 */ }
//! }).unwrap();
//! print!("{rep}");
//! ```
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};

/// The memory image API the comparer needs. Implemented for the runtime's `Mem`; a game still on its own memory type
/// wraps it in a newtype and implements these three calls.
pub trait Image: Clone {
    fn u8(&self, a: u32) -> u8;
    fn set_u8(&mut self, a: u32, v: u8);
    fn set_u32(&mut self, a: u32, v: u32);
}

impl Image for crate::mem::Mem {
    fn u8(&self, a: u32) -> u8 { crate::mem::Mem::u8(self, a) }
    fn set_u8(&mut self, a: u32, v: u8) { crate::mem::Mem::set_u8(self, a, v) }
    fn set_u32(&mut self, a: u32, v: u32) { crate::mem::Mem::set_u32(self, a, v) }
}

/// One case of the stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Case {
    /// ranges cleared before the pokes: (address, length)
    pub zeros: Vec<(u32, u32)>,
    /// input words: (address, value)
    pub pokes: Vec<(u32, u32)>,
    /// cdecl stack arguments (0..6)
    pub args: Vec<u32>,
    /// output ranges: (address, length)
    pub outs: Vec<(u32, u32)>,
    /// the original's bytes of each output range
    pub want: Vec<Vec<u8>>,
    /// the original's EAX after the call
    pub ret: u32,
    /// the original's EDX after the call and whether to compare it, when the stream carries them (host run with
    /// `-r <index.tsv>` on a function that returns a 64-bit integer; the flag is 0 after the spec's `ret_lo_only`)
    pub ret_hi: Option<(u32, bool)>,
    /// the original's ST0 stored as a double (fstp m64), when the stream carries it
    pub st0: Option<u64>,
}

fn rd(r: &mut impl Read) -> io::Result<u32> { let mut b = [0u8; 4]; r.read_exact(&mut b)?; Ok(u32::from_le_bytes(b)) }
fn pairs(r: &mut impl Read) -> io::Result<Vec<(u32, u32)>> {
    let n = rd(r)?;
    (0..n).map(|_| Ok((rd(r)?, rd(r)?))).collect()
}

/// Reads the next case; Ok(None) at a clean end of the stream. `st0`: the stream carries the two ST0 words (host run with
/// `-s`, or a spec that calls `ret_st0()`).
pub fn read_case(r: &mut impl Read, st0: bool) -> io::Result<Option<Case>> { read_case64(r, st0, false) }

/// As `read_case`; `ret64`: the stream carries EDX and its compare flag after EAX (see `ret64_in_index`).
pub fn read_case64(r: &mut impl Read, st0: bool, ret64: bool) -> io::Result<Option<Case>> {
    let mut b = [0u8; 4];
    // a clean end only between cases
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut b[got..])?;
        if n == 0 { return if got == 0 { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) }; }
        got += n;
    }
    let nz = u32::from_le_bytes(b);
    let zeros = (0..nz).map(|_| Ok((rd(r)?, rd(r)?))).collect::<io::Result<_>>()?;
    let pokes = pairs(r)?;
    let na = rd(r)?;
    let args = (0..na).map(|_| rd(r)).collect::<io::Result<_>>()?;
    let outs = pairs(r)?;
    let mut want = Vec::with_capacity(outs.len());
    for &(_, n) in &outs {
        let mut v = vec![0u8; ((n as usize) + 3) & !3];
        r.read_exact(&mut v)?;
        v.truncate(n as usize);
        want.push(v);
    }
    let ret = rd(r)?;
    let ret_hi = if ret64 {
        let hi = rd(r)?;
        match rd(r)? { 0 => Some((hi, false)), 1 => Some((hi, true)), _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 64-bit-return stream (EDX flag is neither 0 nor 1)")) }
    } else { None };
    let st0 = if st0 { let lo = rd(r)?; Some(lo as u64 | (rd(r)? as u64) << 32) } else { None };
    Ok(Some(Case { zeros, pokes, args, outs, want, ret, ret_hi, st0 }))
}

impl Case {
    /// The case's input image: a clone of `base`, zero ranges cleared, then the pokes written (the host's order).
    pub fn prepare<M: Image>(&self, base: &M) -> M {
        let mut m = base.clone();
        for &(a, n) in &self.zeros { for k in 0..n { m.set_u8(a.wrapping_add(k), 0); } }
        for &(a, v) in &self.pokes { m.set_u32(a, v); }
        m
    }
}

/// What the game's closure reports from its run of one case.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Got {
    /// the generated function's u32 return value; None for a void function (not compared)
    pub ret: Option<u32>,
    /// its float return as f64 bits; None = not compared (also when the stream has no ST0 words)
    pub st0: Option<u64>,
}

/// Comparer options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opts {
    /// the stream carries ST0 words
    pub st0: bool,
    /// difference lines to keep in the report
    pub show: usize,
}

impl Default for Opts { fn default() -> Self { Opts { st0: false, show: 10 } } }

/// The comparison result. `Display` prints the summary in the prototype's format.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub cases: u64,
    pub bad_cases: u64,
    /// differing 32-bit output words (a short last word of a range counts as one)
    pub bad_words: u64,
    /// cases whose return value (EAX) differs
    pub bad_ret: u64,
    /// cases whose ST0 value differs
    pub bad_st0: u64,
    /// `compare_width` only: cases whose return matches in its declared width and differs in the bits of EAX above it
    /// (not a difference; shown so that a wrong width in the index does not hide one silently)
    pub above_width: u64,
    /// the largest float distance seen (output words as f32, ST0 as f64), with its description
    pub worst: (u64, String),
    /// differing words per "range start + offset within 16 bytes" (where a pattern shows)
    pub per_off: BTreeMap<String, u64>,
    /// the first `Opts::show` differences
    pub lines: Vec<String>,
}

/// Distance in units in the last place of two f32 bit patterns (both on one ordered integer line; +0 and -0 are equal).
pub fn ulp32(a: u32, b: u32) -> u64 {
    let ord = |x: u32| -> i64 { if x & 0x8000_0000 != 0 { -((x & 0x7fff_ffff) as i64) } else { x as i64 } };
    (ord(a) - ord(b)).unsigned_abs()
}

/// Distance in units in the last place of two f64 bit patterns.
pub fn ulp64(a: u64, b: u64) -> u64 {
    let ord = |x: u64| -> i128 { if x >> 63 != 0 { -((x & !(1u64 << 63)) as i128) } else { x as i128 } };
    (ord(a) - ord(b)).unsigned_abs().min(u64::MAX as u128) as u64
}

/// Reads every case of `r`, runs it with `run` on the prepared image and compares outputs, return value and ST0.
/// `run` gets the image (zeroed and poked) and the case (its `args`); it calls the generated function and says what it
/// returned. Output ranges are read from the image after `run`.
pub fn compare<M: Image, R: Read>(r: &mut R, base: &M, o: &Opts, mut run: impl FnMut(&mut M, &Case) -> Got) -> io::Result<Report> {
    compare_impl(r, base, o, false, |m, c| (run(m, c), 0))
}

/// The width in bits of the integer return of function `f` per the generated tree's `index.tsv`: 8, 16, 32 or 64;
/// 0 for a function that returns nothing or a float. An address that is not in the index is an error.
pub fn ret_width_in_index(index: &std::path::Path, f: u32) -> io::Result<u32> {
    for l in std::fs::read_to_string(index)?.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() >= 4 && u32::from_str_radix(c[0], 16) == Ok(f) && c[0] != "addr" {
            return Ok(match c[3] { "u8" | "i8" => 8, "u16" | "i16" => 16, "u32" | "i32" => 32, "u64" | "i64" => 64, _ => 0 });
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, format!("{f:#x} is not in {}", index.display())))
}

/// `compare` for a function whose return is narrower than EAX (`ret_bits` 8 or 16, from `ret_width_in_index`): only
/// AL / AX is compared, because the original leaves whatever it had in the rest of EAX and the port returns a
/// widened value. Cases that match in the width and differ above it are counted in `Report::above_width` and printed
/// in the summary. `ret_bits` 32 is `compare`; any other value is an error (64 bits: `compare64`).
pub fn compare_width<M: Image, R: Read>(r: &mut R, base: &M, o: &Opts, ret_bits: u32, mut run: impl FnMut(&mut M, &Case) -> Got) -> io::Result<Report> {
    let mask = match ret_bits { 8 => 0xff, 16 => 0xffff, 32 => u32::MAX,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("compare_width: return width {ret_bits} (8, 16 or 32; a 64-bit return goes to compare64)"))) };
    compare_impl_w(r, base, o, false, mask, |m, c| (run(m, c), 0))
}

/// What the closure of `compare64` reports: the generated function's whole 64-bit return value (EDX:EAX).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Got64 {
    pub ret: u64,
    /// as `Got::st0`
    pub st0: Option<u64>,
}

/// Does the generated tree's `index.tsv` (addr, name, params, ret) say that function `f` returns a 64-bit integer?
/// The host decides from the same file (`x87host -r <index.tsv>`), so both ends agree on the stream without a spec
/// having to ask for it. An address that is not in the index is an error.
pub fn ret64_in_index(index: &std::path::Path, f: u32) -> io::Result<bool> {
    for l in std::fs::read_to_string(index)?.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() >= 4 && u32::from_str_radix(c[0], 16) == Ok(f) && c[0] != "addr" { return Ok(matches!(c[3], "u64" | "i64")); }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, format!("{f:#x} is not in {}", index.display())))
}

/// `compare` for a function that returns a 64-bit integer, on a stream written with `x87host -r <index.tsv>`: EAX and
/// EDX are both compared (EDX not in the cases where the spec called `ret_lo_only`). A wrong half counts in `bad_ret`.
pub fn compare64<M: Image, R: Read>(r: &mut R, base: &M, o: &Opts, mut run: impl FnMut(&mut M, &Case) -> Got64) -> io::Result<Report> {
    compare_impl(r, base, o, true, |m, c| { let g = run(m, c); (Got { ret: Some(g.ret as u32), st0: g.st0 }, (g.ret >> 32) as u32) })
}

fn compare_impl<M: Image, R: Read>(r: &mut R, base: &M, o: &Opts, ret64: bool, run: impl FnMut(&mut M, &Case) -> (Got, u32)) -> io::Result<Report> {
    compare_impl_w(r, base, o, ret64, u32::MAX, run)
}

fn compare_impl_w<M: Image, R: Read>(r: &mut R, base: &M, o: &Opts, ret64: bool, mask: u32, mut run: impl FnMut(&mut M, &Case) -> (Got, u32)) -> io::Result<Report> {
    let mut rep = Report::default();
    while let Some(c) = read_case64(r, o.st0, ret64)? {
        let mut mem = c.prepare(base);
        let (got, got_hi) = run(&mut mem, &c);
        rep.cases += 1;
        let n = rep.cases;
        let mut bad = false;
        let note = |rep: &mut Report, ulp: u64, desc: String| {
            if ulp > rep.worst.0 || rep.worst.1.is_empty() { rep.worst = (ulp, desc.clone()); }   // the first difference until a larger one
            if rep.lines.len() < o.show { rep.lines.push(desc); }
        };
        if let Some((oh, true)) = c.ret_hi {
            let rp = got.ret.unwrap_or(0);
            if rp != c.ret || got_hi != oh {
                bad = true; rep.bad_ret += 1;
                note(&mut rep, 0, format!("case {n}: return port {got_hi:#010x}:{rp:#010x} orig {oh:#010x}:{:#010x} (EDX:EAX); args {:x?}", c.ret, c.args));
            }
        } else if let Some(rp) = got.ret {
            if (rp ^ c.ret) & mask != 0 { bad = true; rep.bad_ret += 1; note(&mut rep, 0, format!("case {n}: return port {rp:#x} orig {:#x}; args {:x?}", c.ret, c.args)); }
            else if rp != c.ret { rep.above_width += 1; }
        }
        if let (Some(ps), Some(os)) = (got.st0, c.st0) {
            if ps != os {
                bad = true; rep.bad_st0 += 1;
                let ulp = ulp64(ps, os);
                note(&mut rep, ulp, format!("case {n}: ST0 port {ps:#018x} ({}) orig {os:#018x} ({}), {ulp} ulp (f64); args {:x?}",
                    f64::from_bits(ps), f64::from_bits(os), c.args));
            }
        }
        for (k, &(a, len)) in c.outs.iter().enumerate() {
            let mut w = 0;
            while w < len {
                let wl = (len - w).min(4);
                let mut pb = [0u8; 4]; let mut ob = [0u8; 4];
                for j in 0..wl { pb[j as usize] = mem.u8(a + w + j); ob[j as usize] = c.want[k][(w + j) as usize]; }
                if pb != ob {
                    bad = true; rep.bad_words += 1;
                    let (pw, ow) = (u32::from_le_bytes(pb), u32::from_le_bytes(ob));
                    *rep.per_off.entry(format!("{a:#x}+{:#x}", w % 16)).or_insert(0) += 1;
                    let ulp = if wl == 4 { ulp32(pw, ow) } else { 0 };
                    note(&mut rep, ulp, format!("case {n} at {:#x}: port {pw:#010x} ({}) orig {ow:#010x} ({}), {ulp} ulp; args {:x?}",
                        a + w, f32::from_bits(pw), f32::from_bits(ow), c.args));
                }
                w += 4;
            }
        }
        if bad { rep.bad_cases += 1; }
    }
    Ok(rep)
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for l in &self.lines { writeln!(f, "{l}")?; }
        writeln!(f, "{} cases, {} with a difference, {} differing words, {} return, {} ST0; worst {} ulp",
            self.cases, self.bad_cases, self.bad_words, self.bad_ret, self.bad_st0, self.worst.0)?;
        if self.above_width != 0 { writeln!(f, "{} cases equal in the return width, different in the bits of EAX above it (not compared)", self.above_width)?; }
        if !self.worst.1.is_empty() { writeln!(f, "worst: {}", self.worst.1)?; }
        for (k, v) in &self.per_off { writeln!(f, "  {k}: {v} words")?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a flat test image: 64 KiB at 0x1000
    #[derive(Clone)]
    struct Flat(Vec<u8>);
    impl Image for Flat {
        fn u8(&self, a: u32) -> u8 { self.0[(a - 0x1000) as usize] }
        fn set_u8(&mut self, a: u32, v: u8) { self.0[(a - 0x1000) as usize] = v; }
        fn set_u32(&mut self, a: u32, v: u32) { for k in 0..4 { self.set_u8(a + k, (v >> (8 * k)) as u8); } }
    }

    fn words(v: &[u32]) -> Vec<u8> { v.iter().flat_map(|w| w.to_le_bytes()).collect() }

    /// one case: zero 0x1000+16, poke 0x1004 = 2.0f, args [0x1004], out 0x1008 len 6 (bytes), ret 7
    fn stream(out: &[u8; 6], ret: u32, st0: Option<u64>) -> Vec<u8> {
        let mut s = words(&[1, 0x1000, 16, 1, 0x1004, 2.0f32.to_bits(), 1, 0x1004, 1, 0x1008, 6]);
        s.extend_from_slice(out); s.extend_from_slice(&[0, 0]);
        s.extend(words(&[ret]));
        if let Some(v) = st0 { s.extend(words(&[v as u32, (v >> 32) as u32])); }
        s
    }

    /// the "generated function": out = in * 3 as f32, then 0xabcd as u16; returns 7; ST0 = in as f64
    fn port(m: &mut Flat, c: &Case) -> Got {
        let x = f32::from_bits(u32::from_le_bytes([m.u8(c.args[0]), m.u8(c.args[0] + 1), m.u8(c.args[0] + 2), m.u8(c.args[0] + 3)]));
        m.set_u32(0x1008, (x * 3.0).to_bits()); m.set_u8(0x100c, 0xcd); m.set_u8(0x100d, 0xab);
        Got { ret: Some(7), st0: Some((x as f64).to_bits()) }
    }

    #[test]
    fn equal_and_different() {
        let base = Flat(vec![0x55; 0x10000]);
        let mut good = [0u8; 6]; good[..4].copy_from_slice(&6.0f32.to_bits().to_le_bytes()); good[4] = 0xcd; good[5] = 0xab;
        let mut s = stream(&good, 7, Some(2.0f64.to_bits()));
        let mut bad = good; bad[..4].copy_from_slice(&(6.0f32.to_bits() + 3).to_le_bytes()); bad[5] = 0xac;
        s.extend(stream(&bad, 8, Some(2.0f64.to_bits() + 1)));
        let rep = compare(&mut &s[..], &base, &Opts { st0: true, show: 10 }, port).unwrap();
        assert_eq!((rep.cases, rep.bad_cases, rep.bad_words, rep.bad_ret, rep.bad_st0), (2, 1, 2, 1, 1));
        assert_eq!(rep.worst.0, 3);
        assert_eq!(rep.per_off.get("0x1008+0x0"), Some(&1));
        assert_eq!(rep.per_off.get("0x1008+0x4"), Some(&1));
        // without ST0 in the stream: a truncated tail is an error, not a silent end
        let s2 = stream(&good, 7, None);
        assert_eq!(compare(&mut &s2[..], &base, &Opts::default(), port).unwrap().bad_cases, 0);
        assert!(compare(&mut &s2[..s2.len() - 2], &base, &Opts::default(), port).is_err());
    }

    /// a 64-bit return: the stream carries EDX and its flag after EAX; a wrong high half fails, a right one passes,
    /// and a case the spec marked `ret_lo_only` (flag 0) is compared on EAX alone
    #[test]
    fn ret64_high_half() {
        let base = Flat(vec![0x55; 0x10000]);
        let mut good = [0u8; 6]; good[..4].copy_from_slice(&6.0f32.to_bits().to_le_bytes()); good[4] = 0xcd; good[5] = 0xab;
        let case = |eax: u32, edx: u32, flag: u32| { let mut s = stream(&good, eax, None); s.extend(words(&[edx, flag])); s };
        let port64 = |hi: u32| move |m: &mut Flat, c: &Case| { port(m, c); Got64 { ret: (hi as u64) << 32 | 7, st0: None } };
        let run = |s: &[u8], hi: u32| compare64(&mut &s[..], &base, &Opts::default(), port64(hi)).unwrap();
        // the original returned 0x00000012:00000007
        let s = case(7, 0x12, 1);
        assert_eq!((run(&s, 0x12).bad_cases, run(&s, 0x12).bad_ret), (0, 0));
        // a port that sign-extends its low half (high half 0) fails, and the report names both halves
        let r = run(&s, 0);
        assert_eq!((r.bad_cases, r.bad_ret, r.bad_words), (1, 1, 0));
        assert!(r.lines[0].contains("0x00000000:0x00000007 orig 0x00000012:0x00000007"), "{}", r.lines[0]);
        // a wrong low half fails too
        assert_eq!(run(&case(8, 0x12, 1), 0x12).bad_ret, 1);
        // flag 0 (ret_lo_only): EDX is skipped, EAX still compared
        assert_eq!(run(&case(7, 0x12, 0), 0).bad_ret, 0);
        assert_eq!(run(&case(8, 0x12, 0), 0).bad_ret, 1);
        // the old comparer on a 64-bit stream must not end silently, nor compare64 on an old stream
        assert!(compare(&mut &[s.clone(), s.clone()].concat()[..], &base, &Opts::default(), port).is_err());
        assert!(compare64(&mut &stream(&good, 7, None)[..], &base, &Opts::default(), port64(0)).is_err());
        // a flag word that is neither 0 nor 1 is a format error
        assert!(compare64(&mut &case(7, 0x12, 2)[..], &base, &Opts::default(), port64(0x12)).is_err());
    }

    /// a 16-bit return: the original leaves old bits in the upper half of EAX; only AX counts, the rest is reported
    #[test]
    fn ret_width_mask() {
        let base = Flat(vec![0x55; 0x10000]);
        let mut good = [0u8; 6]; good[..4].copy_from_slice(&6.0f32.to_bits().to_le_bytes()); good[4] = 0xcd; good[5] = 0xab;
        let mut s = stream(&good, 0x1234_0007, None);          // same AX, other upper half
        s.extend(stream(&good, 7, None));                      // equal
        s.extend(stream(&good, 0x1234_0008, None));            // AX differs
        let run = |bits: u32| compare_width(&mut &s[..], &base, &Opts::default(), bits, port).unwrap();
        let r = run(16);
        assert_eq!((r.cases, r.bad_cases, r.bad_ret, r.above_width), (3, 1, 1, 1));
        assert!(format!("{r}").contains("1 cases equal in the return width"));
        let r = run(8);
        assert_eq!((r.bad_ret, r.above_width), (1, 1));
        // 32 bits is the plain comparison, and its report is the one `compare` prints
        let r = run(32);
        assert_eq!((r.bad_ret, r.above_width), (2, 0));
        assert_eq!(format!("{r}"), format!("{}", compare(&mut &s[..], &base, &Opts::default(), port).unwrap()));
        assert!(compare_width(&mut &s[..], &base, &Opts::default(), 64, port).is_err());
        assert!(compare_width(&mut &s[..], &base, &Opts::default(), 0, port).is_err());
    }

    #[test]
    fn ret_width_index() {
        let p = std::env::temp_dir().join(format!("a2m_x87_width_{}.tsv", std::process::id()));
        std::fs::write(&p, "addr\tname\tparams\tret\n00401000\tf\t\tu16\n00401010\tf\t\ti8\n00401020\tf\t\tnone\n00401030\tf\t\tu64\n00401040\tf\t\ti32\n00401050\tf\t\tf64\n").unwrap();
        let w = |f| ret_width_in_index(&p, f).unwrap();
        assert_eq!((w(0x401000), w(0x401010), w(0x401020), w(0x401030), w(0x401040), w(0x401050)), (16, 8, 0, 64, 32, 0));
        assert!(ret_width_in_index(&p, 0x401060).is_err());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn ret64_index() {
        let p = std::env::temp_dir().join(format!("a2m_x87_index_{}.tsv", std::process::id()));
        std::fs::write(&p, "addr\tname\tparams\tret\n00401000\tf_00401000\tp0:u32\tu64\n00401010\tf_00401010\t\ti32\n00401020\tf_00401020\t\tnone\n0040a000\tf_0040a000\t\ti64\n").unwrap();
        assert_eq!((ret64_in_index(&p, 0x401000).unwrap(), ret64_in_index(&p, 0x401010).unwrap(), ret64_in_index(&p, 0x401020).unwrap(), ret64_in_index(&p, 0x40a000).unwrap()), (true, false, false, true));
        assert!(ret64_in_index(&p, 0x401030).is_err());
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn prepare_zeroes_then_pokes() {
        let s = stream(&[0; 6], 0, None);
        let c = read_case(&mut &s[..], false).unwrap().unwrap();
        let m = c.prepare(&Flat(vec![0x55; 0x10000]));
        assert_eq!((m.u8(0x1000), m.u8(0x100f), m.u8(0x1010)), (0, 0, 0x55));
        assert_eq!(m.u8(0x1007), (2.0f32.to_bits() >> 24) as u8);
    }

    #[test]
    fn ulps() {
        assert_eq!(ulp32(0x8000_0000, 0), 0);
        assert_eq!(ulp32(1, 0x8000_0001), 2);
        assert_eq!(ulp64(1.0f64.to_bits(), 1.0f64.to_bits() + 5), 5);
        assert_eq!(ulp64(0x8000_0000_0000_0001, 1), 2);
    }
}
