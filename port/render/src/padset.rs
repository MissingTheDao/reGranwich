//! Which set of button pictures fits a controller; the game and the launcher use the same.
pub const SETS: [&str; 6] = ["xbox", "ps", "switch", "gamecube", "steam", "generic"];

/// The icon set for a pad (vendor, product, SDL gamepad type): Steam Input's virtual pads (28de:11ff) say in their type what
/// the pad is, and on a Steam Deck they are its own controls; the Steam Controller of 2015 has the Xbox letters and colours.
pub fn set_for(vendor: u16, product: u16, kind: i32, deck: bool) -> u8 {
    let by_type = |other| match kind { 2 | 3 => 0, 4..=6 => 1, 7..=10 => 2, 11 => 3, 12 => 4, _ => other };
    match (vendor, product) {
        (0x28de, 0x1205) => 4,
        (0x28de, 0x11ff) => if deck { 4 } else { by_type(0) },
        (0x28de, 0x1100..=0x11fe) => 0,
        (0x28de, _) => 4,
        _ => by_type(5),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sets_by_pad() {
        let s = |v, p, t| set_for(v, p, t, false);
        assert_eq!((s(0x28de, 0x1304, 12), s(0x28de, 0x1142, 12), s(0x28de, 0x1205, 0), s(0x28de, 0x11ff, 5), set_for(0x28de, 0x11ff, 2, true)), (4, 0, 4, 1, 4));
        assert_eq!((s(0x45e, 0x2ea, 3), s(0x54c, 0xce6, 6), s(0x57e, 0x2009, 7), s(0x57e, 0x337, 11), s(0x1209, 1, 1)), (0, 1, 2, 3, 5));
    }
}
