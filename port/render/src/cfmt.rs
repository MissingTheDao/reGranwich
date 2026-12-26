//! C library formatting and string helpers, host side (C library rows the generated code calls: sprintf, _strlwr,
//! _strupr, atoi, memcpy). `format` is shared with the sister port (MSVC printf semantics: flags, width, precision,
//! d i u x X o c s p f e g; floats as two words), with one change: bytes map 1:1 to chars (Latin-1) both ways, so
//! strings with bytes >= 0x80 pass unchanged. Fork 2026-12-05 (shared-port rule: reuse, keep game-agnostic).
use sim::mem::Mem;

pub struct Fmt;
impl Fmt {
    pub fn format(mem: &Mem, fmt: u32, va: &[u32]) -> Vec<u8> {
        let fmt_str: String = mem.cstr_bytes(fmt).iter().map(|&b| b as char).collect();
        let mut result = String::new();
        let mut va_idx = 0;
        let mut chars = fmt_str.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                result.push(ch);
                continue;
            }

            let mut flags = String::new();
            while let Some(c) = chars.peek() {
                match *c {
                    '-' | '0' | '+' | ' ' | '#' => {
                        flags.push(*c);
                        chars.next();
                    }
                    _ => break,
                }
            }

            let mut width = String::new();
            if let Some('*') = chars.peek() {
                chars.next();
                if va_idx < va.len() {
                    width = va[va_idx].to_string();
                    va_idx += 1;
                }
            } else {
                while let Some(c) = chars.peek() {
                    if c.is_ascii_digit() {
                        width.push(*c);
                        chars.next();
                    } else {
                        break;
                    }
                }
            }

            let mut precision = String::new();
            if let Some('.') = chars.peek() {
                chars.next();
                if let Some('*') = chars.peek() {
                    chars.next();
                    if va_idx < va.len() {
                        precision = va[va_idx].to_string();
                        va_idx += 1;
                    }
                } else {
                    while let Some(c) = chars.peek() {
                        if c.is_ascii_digit() {
                            precision.push(*c);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
            }

            let mut length_mod = String::new();
            if let Some(c) = chars.peek() {
                match *c {
                    'h' | 'l' | 'L' => {
                        length_mod.push(*c);
                        chars.next();
                    }
                    _ => {}
                }
            }

            let conv = chars.next();
            // C semantics for sign, radix, flags, precision and %e / %g
            let w: usize = width.parse().unwrap_or(0);
            let prec: Option<usize> = if precision.is_empty() { None } else { precision.parse().ok() };
            let (left, zero, plus, space, alt) = (flags.contains('-'), flags.contains('0'), flags.contains('+'), flags.contains(' '), flags.contains('#'));
            let mut next = || { let v = va.get(va_idx).copied().unwrap_or(0); va_idx += 1; v };
            let pad = |body: String, sign: &str, numeric: bool| -> String {
                let len = sign.len() + body.len();
                if len >= w { return format!("{sign}{body}"); }
                let fill = w - len;
                if left { format!("{sign}{body}{}", " ".repeat(fill)) }
                else if zero && numeric { format!("{sign}{}{body}", "0".repeat(fill)) }
                else { format!("{}{sign}{body}", " ".repeat(fill)) }
            };
            let digits = |mut s: String, p: Option<usize>| -> String { if let Some(p) = p { while s.len() < p { s.insert(0, '0'); } } s };
            match conv {
                Some(c @ ('d' | 'i')) => { let _ = c; let v = next() as i32;
                    let sign = if v < 0 { "-" } else if plus { "+" } else if space { " " } else { "" };
                    result.push_str(&pad(digits((v as i64).unsigned_abs().to_string(), prec), sign, prec.is_none())); }
                Some('u') => { let v = next(); result.push_str(&pad(digits(v.to_string(), prec), "", prec.is_none())); }
                Some(c @ ('x' | 'X' | 'o')) => { let v = next();
                    let mut b = match c { 'o' => format!("{v:o}"), 'x' => format!("{v:x}"), _ => format!("{v:X}") };
                    b = digits(b, prec);
                    let pre = if alt && v != 0 { match c { 'o' => "0", 'x' => "0x", _ => "0X" } } else { "" };
                    result.push_str(&pad(b, pre, prec.is_none())); }
                Some('c') => { let v = next(); result.push_str(&pad(((v & 0xff) as u8 as char).to_string(), "", false)); }
                Some('s') => { let p = next(); let mut t = if p == 0 { "(null)".to_string() } else { mem.cstr_bytes(p).iter().map(|&b| b as char).collect::<String>() };
                    if let Some(n) = prec { t = t.chars().take(n).collect(); } result.push_str(&pad(t, "", false)); }
                Some('p') => { let v = next(); result.push_str(&pad(format!("{v:08X}"), "", false)); }
                Some(c @ ('f' | 'F' | 'e' | 'E' | 'g' | 'G')) => {
                    let lo = next(); let hi = next(); let v = f64::from_bits(lo as u64 | ((hi as u64) << 32));
                    let p = prec.unwrap_or(6);
                    let sign = if v.is_sign_negative() && v != 0.0 { "-" } else if plus { "+" } else if space { " " } else { "" };
                    let a = v.abs();
                    let cexp = |a: f64, p: usize, up: bool| -> String { let t = format!("{a:.p$e}"); let (m, e) = t.split_once('e').unwrap();
                        let e: i32 = e.parse().unwrap(); let s = format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()); if up { s.to_uppercase() } else { s } };
                    let body = match c {
                        // the C library of the game: 1.#INF, 1.#QNAN
                        _ if !v.is_finite() => if v.is_nan() { "1.#QNAN".to_string() } else { "1.#INF".to_string() },
                        'f' | 'F' => format!("{a:.p$}"),
                        'e' | 'E' => cexp(a, p, c == 'E'),
                        _ => { let p = if p == 0 { 1 } else { p }; let e = if a == 0.0 { 0 } else { a.log10().floor() as i32 };
                               let mut t = if e < -4 || e >= p as i32 { cexp(a, p - 1, c == 'G') } else { format!("{a:.*}", (p as i32 - 1 - e).max(0) as usize) };
                               if !alt && t.contains('.') { let (m, ex) = match t.find(|ch| ch == 'e' || ch == 'E') { Some(k) => (t[..k].to_string(), t[k..].to_string()), None => (t.clone(), String::new()) };
                                   let m = m.trim_end_matches('0').trim_end_matches('.').to_string(); t = m + &ex; }
                               t }
                    };
                    result.push_str(&pad(body, sign, true)); }
                Some('%') => result.push('%'),
                Some(c) => { result.push('%'); result.push(c); }
                None => result.push('%'),
            }
        }
        result.chars().map(|c| c as u32 as u8).collect()
    }
}

/// sprintf(buf, fmt, ...): writes the formatted bytes and a NUL; returns the length.
pub fn sprintf(mem: &mut Mem, buf: u32, fmt: u32, va: &[u32]) -> i32 {
    let mut b = Fmt::format(mem, fmt, va);
    let n = b.len();
    b.push(0);
    mem.write_bytes(buf, &b);
    n as i32
}

/// _strlwr / _strupr in the C locale (A-Z / a-z only), in place; returns the pointer.
pub fn strcase(mem: &mut Mem, p: u32, upper: bool) -> u32 {
    let b: Vec<u8> = mem.cstr_bytes(p).iter().map(|&c| if upper { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }).collect();
    mem.write_bytes(p, &b);
    p
}

/// atoi: leading white space, an optional sign, decimal digits; 32-bit wrap as the MSVC accumulator.
pub fn atoi(mem: &Mem, p: u32) -> i32 {
    let s = mem.cstr_bytes(p);
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) { i += 1; }
    let neg = i < s.len() && s[i] == b'-';
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') { i += 1; }
    let mut v: i32 = 0;
    while i < s.len() && s[i].is_ascii_digit() { v = v.wrapping_mul(10).wrapping_add((s[i] - b'0') as i32); i += 1; }
    if neg { v.wrapping_neg() } else { v }
}

/// sscanf for the formats the game has ("Language=%i", "FirstTime=%i"): literals, white space, %i (0x.. hexadecimal, 0.. octal) and %d. The number of
/// values stored; -1 at the end of the text before the first one. Another format stops the program, as an unwritten one should.
pub fn sscanf(mem: &mut Mem, s: u32, fmt: u32, va: &[u32]) -> i32 {
    let (s, f) = (mem.cstr_bytes(s), mem.cstr_bytes(fmt));
    let space = |c: u8| matches!(c, b' ' | 0x09..=0x0d);
    let (mut i, mut k, mut n) = (0, 0, 0usize);
    while k < f.len() {
        if space(f[k]) { while i < s.len() && space(s[i]) { i += 1; } k += 1; continue; }
        if f[k] != b'%' { if i >= s.len() { return if n == 0 { -1 } else { n as i32 }; } if s[i] != f[k] { break; } i += 1; k += 1; continue; }
        let conv = f.get(k + 1).copied().unwrap_or(0); assert!(matches!(conv, b'i' | b'd'), "sscanf: format {:?}", String::from_utf8_lossy(&f)); k += 2;
        while i < s.len() && space(s[i]) { i += 1; }
        if i >= s.len() { return if n == 0 { -1 } else { n as i32 }; }
        let neg = s[i] == b'-'; let mut j = i + matches!(s[i], b'-' | b'+') as usize;
        let hex = |j: usize| s.get(j).is_some_and(|c| c.is_ascii_hexdigit());
        let base = if conv == b'd' || s.get(j) != Some(&b'0') { 10 } else if matches!(s.get(j + 1), Some(b'x' | b'X')) && hex(j + 2) { j += 2; 16 } else { 8 };
        let from = j; let mut v = 0u32;
        while let Some(d) = s.get(j).and_then(|&c| (c as char).to_digit(base)) { v = v.wrapping_mul(base).wrapping_add(d); j += 1; }
        if j == from { break; }
        mem.write_bytes(va[n], &(if neg { v.wrapping_neg() } else { v }).to_le_bytes()); n += 1; i = j;
    }
    n as i32
}

/// memcpy(dst, src, n): returns dst.
pub fn memcpy(mem: &mut Mem, dst: u32, src: u32, n: u32) -> u32 {
    if n > 0 { if let Some(b) = mem.read_bytes(src, n as usize) { mem.write_bytes(dst, &b); } }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m() -> Mem { let mut m = Mem::default(); m.add(0x500000, vec![0; 0x2000]); m }
    #[test]
    fn sscanf_reads_the_start_up_file() {
        let mut mem = m();
        let mut t = |s: &str, f: &str| { mem.write_bytes(0x500000, format!("{s}\0").as_bytes()); mem.write_bytes(0x500200, format!("{f}\0").as_bytes()); mem.write_bytes(0x500400, &77u32.to_le_bytes());
            (sscanf(&mut mem, 0x500000, 0x500200, &[0x500400]), mem.u32(0x500400) as i32) };
        assert_eq!(t("Language=3\n", "Language=%i"), (1, 3)); assert_eq!(t("Language= -12", "Language=%i"), (1, -12));
        assert_eq!(t("FirstTime=0x1F", "FirstTime=%i"), (1, 31)); assert_eq!(t("FirstTime=010", "FirstTime=%i"), (1, 8)); assert_eq!(t("FirstTime=0", "FirstTime=%i"), (1, 0));
        assert_eq!(t("Other=3", "Language=%i"), (0, 77)); assert_eq!(t("Language=x", "Language=%i"), (0, 77)); assert_eq!(t("Language=", "Language=%i"), (-1, 77)); assert_eq!(t("", "Language=%i"), (-1, 77));
    }
    #[test]
    fn printf_and_helpers() {
        let mut mem = m();
        mem.write_bytes(0x500000, b"Install Path : %s (%d, %5.2f, %04X) %c\0");
        mem.write_bytes(0x500100, b"C:\\tb\xe9\0");
        let x = 1.5f64.to_bits();
        let n = sprintf(&mut mem, 0x501000, 0x500000, &[0x500100, (-7i32) as u32, x as u32, (x >> 32) as u32, 0xbeef, b'Z' as u32]);
        assert_eq!(mem.cstr_bytes(0x501000), b"Install Path : C:\\tb\xe9 (-7,  1.50, BEEF) Z");
        assert_eq!(n as usize, mem.cstr_bytes(0x501000).len());
        mem.write_bytes(0x500200, b"  -123abc\0");
        assert_eq!(atoi(&mem, 0x500200), -123);
        mem.write_bytes(0x500300, b"MiXeD\0");
        strcase(&mut mem, 0x500300, false);
        assert_eq!(mem.cstr_bytes(0x500300), b"mixed");
        assert_eq!(memcpy(&mut mem, 0x500400, 0x500300, 3), 0x500400);
        assert_eq!(mem.read_bytes(0x500400, 3).unwrap(), b"mix");
    }
}
