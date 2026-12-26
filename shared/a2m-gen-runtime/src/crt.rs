//! MSVC C library functions on the memory image, for generated code (c2rs_calls/crt.py). Behaviour of the MSVC 6 runtime in the "C" locale.
use crate::mem::Mem;

fn cstr(mem: &Mem, mut p: u32) -> Vec<u8> {
    let mut v = Vec::new();
    loop { let c = mem.u8(p); if c == 0 { return v; } v.push(c); p = p.wrapping_add(1); }
}

/// strstr: address of the first occurrence of `sub` in `s`, 0 if none; an empty `sub` gives `s`.
pub fn strstr(mem: &mut Mem, s: u32, sub: u32) -> u32 {
    let (h, n) = (cstr(mem, s), cstr(mem, sub));
    if n.is_empty() { return s; }
    h.windows(n.len()).position(|w| w == n.as_slice()).map(|i| s.wrapping_add(i as u32)).unwrap_or(0)
}

/// strncpy: copies at most `n` bytes of `src`, pads with zeros up to `n` (no terminator if `src` is n bytes or longer).
pub fn strncpy(mem: &mut Mem, dst: u32, src: u32, n: u32) -> u32 {
    let mut ended = false;
    for i in 0..n {
        let c = if ended { 0 } else { mem.u8(src.wrapping_add(i)) };
        if c == 0 { ended = true; }
        mem.set_u8(dst.wrapping_add(i), c);
    }
    dst
}

/// strncat: appends at most `n` bytes of `src` to the string at `dst`, always terminated; returns `dst`.
pub fn strncat(mem: &mut Mem, dst: u32, src: u32, n: u32) -> u32 {
    let mut d = dst;
    while mem.u8(d) != 0 { d = d.wrapping_add(1); }
    let mut i = 0u32;
    while i < n {
        let c = mem.u8(src.wrapping_add(i));
        if c == 0 { break; }
        mem.set_u8(d.wrapping_add(i), c);
        i += 1;
    }
    mem.set_u8(d.wrapping_add(i), 0);
    dst
}

/// _strcmpi / _stricmp in the C locale: compares with A-Z folded to a-z; the difference of the first differing
/// (folded) bytes, 0 if equal.
pub fn strcmpi(mem: &mut Mem, a: u32, b: u32) -> i32 {
    let fold = |c: u8| if c.is_ascii_uppercase() { c + 32 } else { c };
    let mut i = 0u32;
    loop {
        let (x, y) = (fold(mem.u8(a.wrapping_add(i))), fold(mem.u8(b.wrapping_add(i))));
        if x != y || x == 0 { return x as i32 - y as i32; }
        i += 1;
    }
}

/// _itoa: `value` in `radix` (2..36) into `buf`, lower-case digits, terminated; a minus sign only for radix 10.
pub fn itoa(mem: &mut Mem, value: i32, buf: u32, radix: i32) -> u32 {
    let r = radix as u32;
    let neg = radix == 10 && value < 0;
    let mut u = if neg { (value as i64).unsigned_abs() as u32 } else { value as u32 };
    let mut digits = Vec::new();
    loop { let d = (u % r) as u8; digits.push(if d < 10 { b'0' + d } else { b'a' + d - 10 }); u /= r; if u == 0 { break; } }
    let mut p = buf;
    if neg { mem.set_u8(p, b'-'); p = p.wrapping_add(1); }
    for &c in digits.iter().rev() { mem.set_u8(p, c); p = p.wrapping_add(1); }
    mem.set_u8(p, 0);
    buf
}

/// __allmul: 64-bit product of (a_hi:a_lo) and (b_hi:b_lo), wrapping.
pub fn allmul(a_lo: u32, a_hi: u32, b_lo: u32, b_hi: u32) -> i64 {
    let a = ((a_hi as u64) << 32 | a_lo as u64) as i64;
    let b = ((b_hi as u64) << 32 | b_lo as u64) as i64;
    a.wrapping_mul(b)
}

/// __alldiv: signed 64-bit division a / (b_hi:b_lo), truncating; division by zero traps in the original and gives 0 here
/// (as c2rs's c_div helpers).
pub fn alldiv(a: i64, b_lo: u32, b_hi: u32) -> i64 {
    let b = ((b_hi as u64) << 32 | b_lo as u64) as i64;
    if b == 0 { 0 } else { a.wrapping_div(b) }
}

/// rand() of the MSVC C library: the LCG state is a game global (`state`, the exe's _holdrand); returns 0..0x7fff.
pub fn msvc_rand(mem: &mut Mem, state: u32) -> u32 {
    let s = mem.u32(state).wrapping_mul(0x343fd).wrapping_add(0x269ec3);
    mem.set_u32(state, s);
    (s >> 0x10) & 0x7fff
}

/// x87 FPATAN (`fpatan(st1, st0)` in the decompile = atan(st1 / st0) with the quadrant). The exe runs at 53-bit
/// precision, so f64::atan2 is the candidate; not guaranteed bit-exact to the x87 result: the per-call proof decides
/// (as reNowhere's helpers::fpatan, 2026-11-18).
pub fn fpatan(y: f64, x: f64) -> f64 { y.atan2(x) }

/// MSVC `ldexp(x, e)` = x * 2^e, correctly rounded (scalbn steps as in musl): exact in the normal range,
/// +-inf on overflow, IEEE gradual underflow to a subnormal or +-0 (the CRT's masked-exception results).
/// The steps follow musl libc's scalbn: Copyright © 2005-2020 Rich Felker, et al., MIT licence, LICENSES/musl-MIT.txt.
pub fn ldexp(x: f64, e: i32) -> f64 {
    let (mut y, mut n) = (x, e);
    if n > 1023 {
        y *= f64::from_bits(0x7fe0_0000_0000_0000); n -= 1023;
        if n > 1023 { y *= f64::from_bits(0x7fe0_0000_0000_0000); n -= 1023; if n > 1023 { n = 1023; } }
    } else if n < -1022 {
        // 2^-1022 * 2^53: keep 53 bits so the final step rounds only once
        y *= f64::from_bits(0x0360_0000_0000_0000); n += 1022 - 53;
        if n < -1022 { y *= f64::from_bits(0x0360_0000_0000_0000); n += 1022 - 53; if n < -1022 { n = -1022; } }
    }
    y * f64::from_bits(((0x3ff + n) as u64) << 52)
}

#[cfg(test)]
mod tests {
    #[test]
    fn ldexp_cases() {
        // AIFF 44100 Hz: 80-bit exponent 0x400e, mantissa 0xac44000000000000 -> hi word 0xac440000 at exponent 0x400e-0x401e
        assert_eq!(super::ldexp(2_890_137_600.0, 0x400e - 0x401e), 44100.0);
        assert_eq!(super::ldexp(1.0, 1023), f64::from_bits(0x7fe0_0000_0000_0000));
        assert_eq!(super::ldexp(1.0, 1024), f64::INFINITY);
        assert_eq!(super::ldexp(-3.0, 5000), f64::NEG_INFINITY);
        assert_eq!(super::ldexp(1.0, -1074), f64::from_bits(1));
        assert_eq!(super::ldexp(1.0, -1075), 0.0);   // half the smallest subnormal rounds to even (0)
        assert_eq!(super::ldexp(3.0, -1075), f64::from_bits(2));   // 1.5 ulp rounds to even (2)
        assert_eq!(super::ldexp(0.75, 2), 3.0);
    }

    use super::*;
    fn mem_with(at: u32, bytes: &[u8]) -> Mem { crate::tests::hooks_for_tests(); let mut m = Mem::default(); let mut v = vec![0u8; 0x100]; v[..bytes.len()].copy_from_slice(bytes); m.add(at, v); m }

    #[test]
    fn strings() {
        let mut m = mem_with(0x1000, b"Voodoo2 card\0Voodoo2\0ABC\0abd\0");
        assert_eq!(strstr(&mut m, 0x1000, 0x100d), 0x1000);          // "Voodoo2" at the start
        assert_eq!(strstr(&mut m, 0x100d, 0x1015), 0);               // "ABC" not in "Voodoo2"
        assert_eq!(strcmpi(&mut m, 0x1015, 0x1019), b'c' as i32 - b'd' as i32);   // "abc" vs "abd"
        assert_eq!(strcmpi(&mut m, 0x1015, 0x1015), 0);
        strncpy(&mut m, 0x1080, 0x1015, 5);                           // "ABC" + 2 zero pads
        assert_eq!((0..5).map(|i| m.u8(0x1080 + i)).collect::<Vec<_>>(), b"ABC\0\0");
    }

    #[test]
    fn strncat_cases() {
        let mut m = mem_with(0x1000, b"ab\0");
        m.write_bytes(0x1080, b"cdef\0");
        assert_eq!(strncat(&mut m, 0x1000, 0x1080, 2), 0x1000);
        assert_eq!(m.cstr_bytes(0x1000), b"abcd");
        strncat(&mut m, 0x1000, 0x1080, 10);   // n past the end of src: the whole src
        assert_eq!(m.cstr_bytes(0x1000), b"abcdcdef");
        strncat(&mut m, 0x1000, 0x1080, 0);
        assert_eq!(m.cstr_bytes(0x1000), b"abcdcdef");
    }

    #[test]
    fn itoa_and_64bit() {
        let mut m = mem_with(0x2000, &[]);
        itoa(&mut m, -42, 0x2000, 10);
        assert_eq!((0..4).map(|i| m.u8(0x2000 + i)).collect::<Vec<_>>(), b"-42\0");
        itoa(&mut m, -1, 0x2010, 16);                                 // no sign for radix 16: 0xffffffff
        assert_eq!((0..9).map(|i| m.u8(0x2010 + i)).collect::<Vec<_>>(), b"ffffffff\0");
        assert_eq!(allmul(150_000, 0, 1000, 0), 150_000_000);
        assert_eq!(alldiv(150_000_000, 0xac44, 0), 150_000_000 / 44_100);
        assert_eq!(alldiv(-7, 2, 0), -3);
        assert_eq!(alldiv(5, 0, 0), 0);
    }
}
