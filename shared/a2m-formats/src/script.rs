// script.rs

use std::vec::Vec;

/// What a top-level byte of a load script means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Top {
    /// a section follows: one code byte, then entries (opcode + argument bytes) until `end_entry()`, which is consumed
    Section,
    /// a top-level item without arguments (the byte itself is the item)
    Item,
    /// the end of the script (consumed)
    End,
    /// not valid at top level
    Bad,
}

/// Argument size of an opcode inside a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgSize {
    Fixed(usize),
    /// not handled by the original's switch (no default case): the opcode alone is skipped, 0 argument bytes
    Unlisted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// prelude pair (marker byte, value byte), e.g. (b'D', x)
    Prelude(u8, u8),
    /// a top-level item byte (Top::Item)
    Top(u8),
    /// a section: code and its entries (opcode, argument bytes) in order
    Section { code: u8, entries: Vec<(u8, Vec<u8>)> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptError {
    /// input ended before the end byte
    Truncated,
    UnknownSection { code: u8, at: usize },
    UnknownTopLevel { byte: u8, at: usize },
}

pub trait Grammar {
    fn top(&self, byte: u8) -> Top;
    fn end_entry(&self) -> u8;
    /// false = this section code is not known (parse returns UnknownSection)
    fn known_section(&self, code: u8) -> bool;
    fn arg_size(&self, section: u8, op: u8) -> ArgSize;
    /// optional prelude at the start: returns the prelude items and the offset where the top level starts.
    /// Default: no prelude, start 0.
    fn prelude(&self, _b: &[u8]) -> Result<(Vec<Item>, usize), ScriptError> { Ok((Vec::new(), 0)) }
}

/// Parses a script: prelude, then top-level bytes until Top::End.
/// Returns (items, bytes consumed including the end byte, unlisted (section, opcode) pairs met, in order, with repeats).
/// Every index is bounds-checked: short input gives Err(Truncated), never a panic.
pub fn parse<G: Grammar>(g: &G, b: &[u8]) -> Result<(Vec<Item>, usize, Vec<(u8, u8)>), ScriptError> {
    let mut items: Vec<Item> = Vec::new();
    let mut unlisted: Vec<(u8, u8)> = Vec::new();
    // Call g.prelude(b) first
    let (prelude_items, start_offset) = g.prelude(b)?;
    items.extend(prelude_items);
    let mut i = start_offset;

    // Main loop
    while i < b.len() {
        match g.top(b[i]) {
            Top::End => {
                i += 1;
                return Ok((items, i, unlisted));
            }
            Top::Item => {
                items.push(Item::Top(b[i]));
                i += 1;
            }
            Top::Section => {
                i += 1;
                if i >= b.len() {
                    return Err(ScriptError::Truncated);
                }
                let code = b[i];
                i += 1;
                if !g.known_section(code) {
                    return Err(ScriptError::UnknownSection { code, at: i - 1 });
                }

                let mut entries: Vec<(u8, Vec<u8>)> = Vec::new();
                loop {
                    if i >= b.len() {
                        return Err(ScriptError::Truncated);
                    }
                    if b[i] == g.end_entry() {
                        i += 1;
                        break;
                    }
                    let op = b[i];
                    i += 1;

                    match g.arg_size(code, op) {
                        ArgSize::Fixed(n) => {
                            if i + n > b.len() {
                                return Err(ScriptError::Truncated);
                            }
                            entries.push((op, b[i..i + n].to_vec()));
                            i += n;
                        }
                        ArgSize::Unlisted => {
                            entries.push((op, vec![]));
                            unlisted.push((code, op));
                        }
                    }
                }
                items.push(Item::Section { code, entries });
            }
            Top::Bad => {
                return Err(ScriptError::UnknownTopLevel { byte: b[i], at: i });
            }
        }
    }

    Err(ScriptError::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    // Review 2026-12-04: the drafted tests swapped ',' and '+' and used ASCII digits as section codes; rewritten with
    // the grammar of the spec and recomputed byte counts.
    struct TestGrammar;

    impl Grammar for TestGrammar {
        fn top(&self, byte: u8) -> Top {
            match byte {
                b',' => Top::Section,
                b'+' => Top::Item,
                b'.' => Top::End,
                _ => Top::Bad,
            }
        }
        fn end_entry(&self) -> u8 { b'-' }
        fn known_section(&self, code: u8) -> bool { code == 1 || code == 2 }
        fn arg_size(&self, section: u8, op: u8) -> ArgSize {
            match (section, op) {
                (1, 0x10) => ArgSize::Fixed(2),
                (2, 0x20) => ArgSize::Fixed(0),
                _ => ArgSize::Unlisted,
            }
        }
    }

    #[test]
    fn section_item_end() {
        // , 01 | 10 a b | - + .   = 8 bytes
        let b = [b',', 1, 0x10, b'a', b'b', b'-', b'+', b'.'];
        let (items, used, unl) = parse(&TestGrammar, &b).unwrap();
        assert_eq!(used, 8);
        assert_eq!(items, vec![Item::Section { code: 1, entries: vec![(0x10, b"ab".to_vec())] }, Item::Top(b'+')]);
        assert!(unl.is_empty());
    }

    #[test]
    fn zero_size_and_unlisted() {
        // , 02 | 20 | 33 | - .   (0x33 unlisted in section 2)
        let b = [b',', 2, 0x20, 0x33, b'-', b'.'];
        let (items, used, unl) = parse(&TestGrammar, &b).unwrap();
        assert_eq!(used, 6);
        assert_eq!(items, vec![Item::Section { code: 2, entries: vec![(0x20, vec![]), (0x33, vec![])] }]);
        assert_eq!(unl, vec![(2, 0x33)]);
    }

    #[test]
    fn trailing_bytes_not_consumed() {
        let b = [b'+', b'.', 0xff, 0xff];
        let (_, used, _) = parse(&TestGrammar, &b).unwrap();
        assert_eq!(used, 2);
    }

    #[test]
    fn errors() {
        assert_eq!(parse(&TestGrammar, &[b',', 1, 0x10, b'a']), Err(ScriptError::Truncated));
        assert_eq!(parse(&TestGrammar, &[b',', 1, 0x10, b'a', b'b']), Err(ScriptError::Truncated));
        assert_eq!(parse(&TestGrammar, &[b',']), Err(ScriptError::Truncated));
        assert_eq!(parse(&TestGrammar, &[b',', 3, b'-', b'.']), Err(ScriptError::UnknownSection { code: 3, at: 1 }));
        assert_eq!(parse(&TestGrammar, &[b'X', b'.']), Err(ScriptError::UnknownTopLevel { byte: b'X', at: 0 }));
        assert_eq!(parse(&TestGrammar, &[]), Err(ScriptError::Truncated));
    }
}
