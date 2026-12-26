//! The original program's texts (its string resources, by number, from game-data.bin: image.rs) and the two host rows that use them (boot closure):
//! - `LoadStringA(hinst, id, buf, max)`: the string, at most max-1 characters plus NUL, returns the length copied;
//!   a missing id returns 0 with an empty string (as Wine);
//! - 0x42ef20 (`load_string`): the string `id` (LoadStringA into 0x1c00 bytes) with the string at 0x4d2020 appended,
//!   split at `~` by strcspn (0x46f030): segment number `language` (the byte at 0x639b48) is copied without its last
//!   character (each `~` is followed by one more character, the step is length + 2); fewer segments: nothing written.
//!   The size argument is not used (decompile 0x42ef20).
//! The EU exe has one string language (0x409). ANSI = the UTF-16 code units below 0x100 (Latin-1 / cp1252 range);
//! others become '?'.

use sim::mem::Mem;
use std::collections::HashMap;

/// game globals the 0x42ef20 contract reads (EU)
pub const APPEND_STR: u32 = 0x4d2020;
pub const LANGUAGE: u32 = 0x639b48;

#[derive(Default, Clone)]
pub struct Strings { pub table: HashMap<u32, Vec<u8>> }

impl Strings {
    /// LoadStringA into game memory.
    pub fn load_string_a(&self, mem: &mut Mem, id: u32, buf: u32, max: u32) -> u32 {
        if buf == 0 || max == 0 { return 0; }
        let Some(s) = self.table.get(&id) else { mem.write_bytes(buf, &[0]); return 0 };
        let n = s.len().min(max as usize - 1);
        let mut v = s[..n].to_vec(); v.push(0);
        mem.write_bytes(buf, &v);
        n as u32
    }

    /// 0x42ef20 in host terms.
    pub fn load_lang_string(&self, mem: &mut Mem, id: u32, out: u32) {
        let mut s: Vec<u8> = self.table.get(&id).map(|s| s[..s.len().min(0x1bff)].to_vec()).unwrap_or_default();
        s.extend_from_slice(&mem.cstr_bytes(APPEND_STR));
        let lang = mem.read_bytes(LANGUAGE, 1).map(|b| b[0]).unwrap_or(0) as u32;
        let seg = |p: usize| s.get(p..).map(|t| t.iter().take_while(|&&c| c != 0 && c != b'~').count()).unwrap_or(0);
        let (mut p, mut n, mut k) = (0usize, seg(0), 0u32);
        if n == 0 { return; }
        while k != lang {
            p += n + 2;
            k += 1;
            if p > s.len() { return; }
            n = seg(p);
            if n < 1 { return; }
        }
        let mut v = s[p..p + n - 1].to_vec();
        v.push(0);
        mem.write_bytes(out, &v);
    }
}

/// strcspn (0x46f030): characters of `s` before the first one in `set`.
pub fn strcspn(mem: &Mem, s: u32, set: u32) -> u32 {
    let set = mem.cstr_bytes(set);
    mem.cstr_bytes(s).iter().take_while(|c| !set.contains(c)).count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mem() -> Mem { let mut m = Mem::default(); m.add(0x400000, vec![0; 0x240000]); m }

    #[test]
    fn language_segments() {
        let mut st = Strings::default();
        st.table.insert(2, b"Insert the CD!~\nCD einlegen!~\nInserez le CD!~\n".to_vec());
        let mut m = mem();
        m.write_bytes(LANGUAGE, &[1]);
        st.load_lang_string(&mut m, 2, 0x500000);
        assert_eq!(m.cstr_bytes(0x500000), b"CD einlegen");      // segment 1 without its last character
        m.write_bytes(LANGUAGE, &[0]);
        st.load_lang_string(&mut m, 2, 0x500100);
        assert_eq!(m.cstr_bytes(0x500100), b"Insert the CD");
        m.write_bytes(LANGUAGE, &[5]);
        st.load_lang_string(&mut m, 2, 0x500200);
        assert_eq!(m.cstr_bytes(0x500200), b"");                 // too few segments: nothing written
    }

    #[test]
    fn loadstring_and_strcspn() {
        let mut st = Strings::default();
        st.table.insert(5, b"BUGS_TAZ".to_vec());
        let mut m = mem();
        assert_eq!(st.load_string_a(&mut m, 5, 0x500000, 0x104), 8);
        assert_eq!(st.load_string_a(&mut m, 5, 0x500100, 4), 3);
        assert_eq!(m.cstr_bytes(0x500100), b"BUG");
        assert_eq!(st.load_string_a(&mut m, 99, 0x500200, 10), 0);
        m.write_bytes(0x500300, b"abc~def\0~\0");
        assert_eq!(strcspn(&m, 0x500300, 0x500308), 3);
    }

}
