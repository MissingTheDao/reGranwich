//! The launcher's words. Every text a player sees goes through `tr`: English, and the game's other languages from assets/words.tsv (English, French, German, Spanish,
//! Italian, Dutch). What a failed copy or build reports in detail stays English.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::OnceLock;

/// the game's number of the language: 0 English, French, German, Spanish, Italian, (none), 6 Dutch
static LANGUAGE: AtomicUsize = AtomicUsize::new(0);
pub fn set_language(l: usize) { LANGUAGE.store(l, Relaxed); }
pub fn language() -> usize { LANGUAGE.load(Relaxed) }

fn table() -> &'static HashMap<&'static str, Vec<&'static str>> {
    static T: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    T.get_or_init(|| include_str!("../assets/words.tsv").lines().map(|l| { let v: Vec<_> = l.split('\t').collect(); (v[0], v) }).collect())
}
fn word(text: &'static str, language: usize) -> &'static str { let c = match language { 6 => 5, l @ 1..=4 => l, _ => return text }; table().get(text).and_then(|r| r.get(c)).copied().unwrap_or(text) }
pub fn tr(text: &'static str) -> &'static str { word(text, language()) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_table() {
        assert!(table().len() > 80); for (k, r) in table() { assert!(r.len() == 6 && r.iter().all(|w| !w.trim().is_empty()), "{k}"); }
        for (k, r) in table() { assert!(r.iter().all(|w| w.matches("{}").count() == k.matches("{}").count()), "{k}"); }
        let q = include_str!("pages.rs").split('"').find(|t| t.starts_with("Delete the build files?")).unwrap(); assert!(table().contains_key(q) && q.contains("{}"));
        assert_eq!((word("Back", 0), word("Back", 2), word("Back", 5), word("Back", 6), word("no such text", 1)), ("Back", "Zur\u{fc}ck", "Back", "Terug", "no such text"));
    }
    /// every text of the pages is in the table: the capitalised literals of the sources that build them
    #[test]
    fn nothing_is_missing() {
        let mut n = 0;
        for s in [include_str!("pages.rs"), include_str!("look.rs"), include_str!("options.rs")] {
            for line in s.split("#[cfg(test)]").next().unwrap().lines().filter(|l| !l.trim_start().starts_with("//") && !l.contains("const LANGUAGES")) {
                for t in line.split('"').skip(1).step_by(2).filter(|t| t.len() > 2 && t.starts_with(|c: char| c.is_ascii_uppercase()) && !t.contains(['{', '\\'])) { n += 1; assert!(table().contains_key(t), "{t}"); }
            }
        }
        assert!(n > 60, "{n}");
    }
}
