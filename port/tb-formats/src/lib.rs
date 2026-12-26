//! reGranwich: Time Busters' load-script grammar (chunk 1 of a level pack) for the shared parser formats::script.
//! Tables from the loader 0x4347c0 (EU; USA 0x434890) and its record parser 0x433b80 (EU addresses differ by the
//! edition map).
use formats::script::{Grammar, Top, ArgSize, Item, ScriptError, parse};

pub struct TimeBusters;

/// Argument bytes of the nested object records 0x4d..=0x60 (`M`..`` ` ``), as the record parser 0x433b80 advances.
fn rec_size(op: u8) -> usize {
    const REC: [usize; 20] = [2, 4, 8, 8, 8, 8, 6, 12, 12, 16, 20, 8, 4, 8, 8, 2, 8, 12, 16, 8];
    REC[(op - 0x4d) as usize]
}

impl Grammar for TimeBusters {
    fn top(&self, byte: u8) -> Top {
        match byte {
            0x2c => Top::Section,
            0x2b => Top::Item,
            0x4a => Top::Item,
            0x2e => Top::End,
            _ => Top::Bad,
        }
    }

    fn end_entry(&self) -> u8 {
        0x2d
    }

    fn known_section(&self, code: u8) -> bool {
        matches!(code, 0x00 | 0x05 | 0x07 | 0x08 | 0x09 | 0x0a | 0x63 | 0x20 | 0x22 | 0x28 | 0x35 | 0x46 | 0x3a | 0x48)
    }

    fn arg_size(&self, section: u8, op: u8) -> ArgSize {
        match section {
            0x00 => match op {
                0x01 => ArgSize::Fixed(8),
                0x02 => ArgSize::Fixed(8),
                0x04 => ArgSize::Fixed(12),
                0x43 => ArgSize::Fixed(12),
                0x4b => ArgSize::Fixed(56),
                0x4c => ArgSize::Fixed(56),
                _ => ArgSize::Unlisted,
            },
            0x05 => match op {
                0x06 => ArgSize::Fixed(3),
                _ => ArgSize::Unlisted,
            },
            0x07 | 0x08 | 0x09 | 0x0a | 0x63 => {
                match op {
                    0x0b => ArgSize::Fixed(4),
                    0x0c => ArgSize::Fixed(4),
                    0x0f => ArgSize::Fixed(2),
                    0x10 => ArgSize::Fixed(12),
                    0x11 => ArgSize::Fixed(6),
                    0x12 => ArgSize::Fixed(12),
                    0x13 => ArgSize::Fixed(1),
                    0x15 => ArgSize::Fixed(1),
                    0x16 => ArgSize::Fixed(28),
                    0x19 => ArgSize::Fixed(4),
                    0x1a => ArgSize::Fixed(4),
                    0x1b => ArgSize::Fixed(6),
                    0x1c => ArgSize::Fixed(8),
                    0x1d => ArgSize::Fixed(4),
                    0x1e => ArgSize::Fixed(2),
                    0x1f => ArgSize::Fixed(1),
                    0x27 => ArgSize::Fixed(4),
                    0x2f => ArgSize::Fixed(48),
                    0x31 => ArgSize::Fixed(12),
                    0x37 => ArgSize::Fixed(10),
                    0x38 => ArgSize::Fixed(2),
                    0x39 => ArgSize::Fixed(12),
                    0x40 => ArgSize::Fixed(20),
                    0x41 => ArgSize::Fixed(6),
                    0x45 => ArgSize::Fixed(2),
                    0x61 => ArgSize::Fixed(14),
                    0x65 => ArgSize::Fixed(2),
                    0x4d..=0x60 => ArgSize::Fixed(rec_size(op)),
                    _ => ArgSize::Unlisted,
                }
            },
            0x20 => match op {
                0x10 => ArgSize::Fixed(12),
                0x11 => ArgSize::Fixed(6),
                0x12 => ArgSize::Fixed(12),
                0x21 => ArgSize::Fixed(4),
                0x24 => ArgSize::Fixed(8),
                0x38 => ArgSize::Fixed(2),
                0x42 => ArgSize::Fixed(1),
                _ => ArgSize::Unlisted,
            },
            0x22 => match op {
                0x24 => ArgSize::Fixed(8),
                0x25 => ArgSize::Fixed(8),
                0x26 => ArgSize::Fixed(4),
                0x27 => ArgSize::Fixed(4),
                0x3e => ArgSize::Fixed(12),
                0x0d => ArgSize::Fixed(12),
                0x3f => ArgSize::Fixed(8),
                0x4d..=0x60 => ArgSize::Fixed(rec_size(op)),
                _ => ArgSize::Unlisted,
            },
            0x28 => match op {
                0x29 => ArgSize::Fixed(8),
                _ => ArgSize::Unlisted,
            },
            0x35 => match op {
                0x36 => ArgSize::Fixed(8),
                _ => ArgSize::Unlisted,
            },
            0x46 => match op {
                0x47 => ArgSize::Fixed(8),
                _ => ArgSize::Unlisted,
            },
            0x3a => match op {
                0x2a => ArgSize::Fixed(8),
                0x3c => ArgSize::Fixed(14),
                0x3d => ArgSize::Fixed(36),
                0x66 => ArgSize::Fixed(3),
                _ => ArgSize::Unlisted,
            },
            0x48 => match op {
                0x49 => ArgSize::Fixed(56),
                0x68 => ArgSize::Fixed(56),
                _ => ArgSize::Unlisted,
            },
            _ => ArgSize::Unlisted,
        }
    }

    fn prelude(&self, b: &[u8]) -> Result<(Vec<Item>, usize), ScriptError> {
        if b.len() >= 2 && b[0] == 0x2c && b[1] == 0x44 {
            let mut i = 1;
            let mut items = Vec::new();
            loop {
                if i >= b.len() {
                    return Err(ScriptError::Truncated);
                }
                if b[i] == 0x2d {
                    return Ok((items, i + 1));
                }
                if b[i] == 0x44 {
                    if i + 1 >= b.len() {
                        return Err(ScriptError::Truncated);
                    }
                    items.push(Item::Prelude(0x44, b[i + 1]));
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else {
            Ok((Vec::new(), 0))
        }
    }
}

pub fn parse_tb(b: &[u8]) -> Result<(Vec<Item>, usize, Vec<(u8, u8)>), ScriptError> {
    parse(&TimeBusters, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(items: &[Item], k: usize) -> (u8, Vec<(u8, Vec<u8>)>) {
        match &items[k] { Item::Section { code, entries } => (*code, entries.clone()), other => panic!("not a section: {:?}", other) }
    }

    #[test]
    fn one_section() {
        // , 3a | 66 a b c | - .   = 8 bytes
        let b = [0x2c, 0x3a, 0x66, 1, 2, 3, 0x2d, 0x2e];
        let (items, used, unl) = parse_tb(&b).unwrap();
        assert_eq!(used, 8);
        assert_eq!(items.len(), 1);
        assert_eq!(sec(&items, 0), (0x3a, vec![(0x66, vec![1, 2, 3])]));
        assert!(unl.is_empty());
    }

    #[test]
    fn object_section_records_unlisted_and_items() {
        // , 07 | 4d x x | 0f y y | 62 | 57 + 20 bytes | -  + J .
        let mut b = vec![0x2c, 0x07, 0x4d, 9, 9, 0x0f, 7, 7, 0x62, 0x57];
        b.extend([5u8; 20]);
        b.extend([0x2d, 0x2b, 0x4a, 0x2e]);
        let (items, used, unl) = parse_tb(&b).unwrap();
        assert_eq!(used, b.len());
        assert_eq!(items.len(), 3);
        let (code, e) = sec(&items, 0);
        assert_eq!(code, 0x07);
        assert_eq!(e, vec![(0x4d, vec![9, 9]), (0x0f, vec![7, 7]), (0x62, vec![]), (0x57, vec![5; 20])]);
        assert_eq!(items[1], Item::Top(0x2b));
        assert_eq!(items[2], Item::Top(0x4a));
        assert_eq!(unl, vec![(0x07, 0x62)]);
    }

    #[test]
    fn section_22_takes_records() {
        let b = [0x2c, 0x22, 0x5c, 1, 2, 0x2d, 0x2e];   // 0x5c = '\\', 2 bytes
        let (items, used, _) = parse_tb(&b).unwrap();
        assert_eq!(used, 7);
        assert_eq!(sec(&items, 0), (0x22, vec![(0x5c, vec![1, 2])]));
    }

    #[test]
    fn prelude() {
        // , D 05 -   then , 28 | 29 + 8 | - .
        let mut b = vec![0x2c, 0x44, 0x05, 0x2d, 0x2c, 0x28, 0x29];
        b.extend([0u8; 8]);
        b.extend([0x2d, 0x2e]);
        let (items, used, _) = parse_tb(&b).unwrap();
        assert_eq!(used, 17);
        assert_eq!(items[0], Item::Prelude(0x44, 0x05));
        assert_eq!(sec(&items, 1), (0x28, vec![(0x29, vec![0; 8])]));
    }

    #[test]
    fn truncated_argument() {
        let mut b = vec![0x2c, 0x3a, 0x3d];
        b.extend([0u8; 35]);   // 0x3d needs 36
        assert_eq!(parse_tb(&b), Err(ScriptError::Truncated));
    }

    #[test]
    fn unknown_section_and_top_level() {
        assert_eq!(parse_tb(&[0x2c, 0x99, 0x2d, 0x2e]), Err(ScriptError::UnknownSection { code: 0x99, at: 1 }));
        assert_eq!(parse_tb(&[0x41]), Err(ScriptError::UnknownTopLevel { byte: 0x41, at: 0 }));
        assert_eq!(parse_tb(&[]), Err(ScriptError::Truncated));
    }
}
