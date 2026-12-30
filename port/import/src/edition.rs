//! The editions of the game program the port knows. Its code, tables and patches name the European program's addresses; the USA one has the same data at the same
//! places, but its code lies up to 0xf0 bytes further on. So its data goes into the data file with the code addresses in it changed to the European ones.
const MAP: &str = include_str!("../../../tools/game/usa_map.tsv");
const POINTERS: &str = include_str!("../../../tools/game/usa_pointers.tsv");

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edition { Europe, Usa }
impl Edition {
    /// by the program's SHA-256; anything else counts as the European one, whose check is the disc list's
    pub fn of(sha: &str) -> Edition { if sha == "01912902f9ebc3f745ab966bbbb474629f05b5f0bfba8d035247b1cd11da3cac" { Edition::Usa } else { Edition::Europe } }
    /// the disc's files
    pub fn list(self) -> &'static str { match self { Edition::Europe => crate::LIST, Edition::Usa => crate::LIST_USA } }
    /// the name in the data file
    pub fn name(self) -> &'static str { match self { Edition::Europe => "eu-1.0.3.0", Edition::Usa => "us-1.0.3.0" } }
}

fn rows(t: &str) -> impl Iterator<Item = Vec<u32>> + '_ {
    t.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').enumerate().map(|(i, x)| u32::from_str_radix(x, if i == 1 && x.len() < 8 { 10 } else { 16 }).expect("a table of the port")).collect())
}
/// The European address of one in the USA program's code.
fn european(a: u32) -> Option<u32> { rows(MAP).find(|r| a >= r[2] && a - r[2] <= r[1] - r[0]).map(|r| a - r[2] + r[0]) }

/// One data section of the USA program, `at` its address: every code address in it becomes the European one.
pub fn settle(at: u32, data: &mut [u8]) -> Result<usize, String> {
    let mut n = 0; let end = at + data.len() as u32;
    for r in rows(POINTERS) { for k in 0..r[1] {
        let p = r[0] + 4 * k; if p < at || p + 4 > end { continue; }
        let b = &mut data[(p - at) as usize..][..4]; let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        b.copy_from_slice(&european(v).ok_or_else(|| format!("no code address at {p:#x}"))?.to_le_bytes()); n += 1;
    } }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_tables_fit_together() {
        let m: Vec<_> = rows(MAP).collect(); assert!(m.len() > 200 && m.iter().all(|r| r.len() == 3 && r[1] >= r[0]) && m.windows(2).all(|w| w[0][1] < w[1][0]));
        assert_eq!((european(0x401000), european(0x40e0c0), european(0x46b0a0), european(0x480310), european(0x4d24a0)), (Some(0x401000), Some(0x40e0c0), Some(0x46afb0), Some(0x480220), Some(0x4d24a0)));
        let p: Vec<_> = rows(POINTERS).collect(); assert!(p.iter().map(|r| r[1]).sum::<u32>() > 300 && p.windows(2).all(|w| w[0][0] + 4 * w[0][1] <= w[1][0]));
    }
    #[test]
    fn pointers_change_and_the_rest_stays() {
        let r = rows(POINTERS).next().unwrap(); let at = r[0] - 4; let mut d = vec![7u8; 12]; d[4..8].copy_from_slice(&0x46b0a0u32.to_le_bytes());
        if r[1] == 1 { settle(at, &mut d).unwrap(); assert_eq!((&d[..4], &d[4..8], &d[8..]), (&[7u8; 4][..], &0x46afb0u32.to_le_bytes()[..], &[7u8; 4][..])); }
        d[4..8].copy_from_slice(&5u32.to_le_bytes()); assert!(settle(at, &mut d).is_err());
    }
}
