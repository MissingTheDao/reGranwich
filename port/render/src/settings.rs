//! The port's own settings: the options a player may change, their values per look, and the file they are kept in (settings.cfg next to the
//! saves). Real play only: at the start the file's values become the environment settings the port reads (what the environment already says
//! wins and cannot be changed in the menu); gates, replays and reference runs never read the file. The pages are in menu.rs.
use std::collections::BTreeMap;

/// When a changed value takes effect.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum When { Now, Level, Start }
/// What a row needs in this run to be there at all.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Needs { Nothing, WidePicture, SmoothMotion }

pub struct Opt {
    pub id: &'static str,
    /// 0 = picture, 1 = display, 2 = controls, 3 = advanced
    pub page: usize,
    pub env: &'static [&'static str],
    /// (word of settings_words.tsv or the text itself, the value of each environment name)
    pub values: &'static [(&'static str, &'static [&'static str])],
    /// value number in (Original, Modern)
    pub looks: (usize, usize),
    pub when: When,
    /// the row's last line where it is not `when`'s
    pub note: Option<&'static str>,
    pub needs: Needs,
}
/// The page about the player's screen: its rows belong to no look (a look changes none of them, and they make no own mix); value 0 is where they start.
pub const DISPLAY: usize = 1;
const YES: (&str, &[&str]) = ("yes", &["on"; 4]);
const NO: (&str, &[&str]) = ("no", &["off"; 4]);
const fn sw(id: &'static str, page: usize, env: &'static [&'static str], when: When) -> Opt { Opt { id, page, env, values: &[NO, YES], looks: (0, 1), when, note: None, needs: Needs::Nothing } }

pub const LOOK: &str = "look";
pub const PRESET: &str = "REGRANWICH_PRESET";
pub static OPTS: &[Opt] = &[
    sw("widescreen", 0, &["REGRANWICH_WIDESCREEN", "REGRANWICH_MENU_TEXT_WIDE"], When::Start),
    sw("smooth", 0, &["REGRANWICH_HFR", "REGRANWICH_HFR_BLEND", "REGRANWICH_FADE_IN", "REGRANWICH_NEAR_CUT"], When::Start),
    Opt { values: &[("near", &["off", "off"]), ("far", &["on", "on"])], ..sw("distance", 0, &["REGRANWICH_DRAW_DIST", "REGRANWICH_FAR_OBJECTS"], When::Level) },
    Opt { values: &[("no", &["1"]), ("4x", &["4"])], ..sw("edges", 0, &["REGRANWICH_MSAA"], When::Start) },
    Opt { values: &[("normal", &["off"]), ("brighter", &["on"])], ..sw("brightness", 0, &["REGRANWICH_PS1_LIGHT"], When::Now) },
    Opt { looks: (0, 0), ..sw("fullscreen", DISPLAY, &["REGRANWICH_FULLSCREEN"], When::Now) },
    // lines of the 3D picture: whole multiples of the game's 480, the only sizes it is drawn at (glrender.rs render_factor)
    Opt { looks: (0, 0), values: &[("window", &["window"]), ("480", &["480"]), ("960", &["960"]), ("1440", &["1440"]), ("1920", &["1920"]), ("2400", &["2400"])], ..sw("resolution", DISPLAY, &["RETRO_RENDER_HEIGHT"], When::Now) },
    // without smooth motion every picture is one of the game's 30 a second
    Opt { looks: (0, 0), needs: Needs::SmoothMotion, values: &[("monitor", &["0", "1"]), ("30", &["30", "1"]), ("60", &["60", "1"]), ("120", &["120", "1"]), ("144", &["144", "1"]), ("165", &["165", "1"]), ("240", &["240", "1"]),
        ("320", &["320", "1"]), ("unlimited", &["0", "0"])], ..sw("rate", DISPLAY, &["REGRANWICH_FPS", "REGRANWICH_VSYNC"], When::Now) },
    sw("rstick", 2, &["REGRANWICH_PAD_RSTICK_CAMERA"], When::Now),
    Opt { looks: (0, 0), ..sw("rreverse", 2, &["REGRANWICH_PAD_RSTICK_REVERSED"], When::Now) },
    sw("buttons", 2, &["REGRANWICH_PAD_GLYPHS"], When::Now),
    sw("vibration", 2, &["REGRANWICH_PAD_RUMBLE"], When::Now),   // the game hides its own rows for it on the PC, with a pad too
    sw("unplug", 2, &["REGRANWICH_PAD_AUTOPAUSE"], When::Now),
    Opt { note: Some("course"), ..sw("jump", 2, &["REGRANWICH_JUMP_BUFFER"], When::Now) },
    Opt { values: &[("no", &["0", "0", "blended"]), ("yes", &["16", "2", "split"])], ..sw("textures", 3, &["REGRANWICH_ANISO", "REGRANWICH_EDGE_BLEED", "REGRANWICH_CUTOUT_EDGES"], When::Start) },
    sw("models", 3, &["REGRANWICH_FULL_MODELS"], When::Now),
    sw("letters", 3, &["REGRANWICH_HIRES_2D"], When::Now),
    Opt { needs: Needs::WidePicture, ..sw("hud", 3, &["REGRANWICH_HUD_EDGES"], When::Now) },
    Opt { needs: Needs::WidePicture, note: Some("course"), ..sw("wake", 3, &["REGRANWICH_ACTOR_CONE_WIDE"], When::Level) },
    // repairs of what holds or ends the shipped game for good are on in every look, Original too (the user, 2026-12-30); all other repairs are off in Original
    Opt { looks: (1, 1), ..sw("freezes", 3, &["REGRANWICH_UNKNOWN_ACTION"], When::Start) },
];
pub fn opt(id: &str) -> Option<&'static Opt> { OPTS.iter().find(|o| o.id == id) }

/// The chosen look and what differs from it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Choice { pub modern: bool, over: BTreeMap<&'static str, usize> }
impl Choice {
    pub fn new(modern: bool) -> Choice { Choice { modern, over: BTreeMap::new() } }
    fn plain(&self, o: &Opt) -> usize { if self.modern { o.looks.1 } else { o.looks.0 } }
    pub fn value(&self, o: &Opt) -> usize { self.over.get(o.id).copied().unwrap_or_else(|| self.plain(o)) }
    pub fn set(&mut self, o: &Opt, v: usize) { if v == self.plain(o) { self.over.remove(o.id); } else { self.over.insert(o.id, v); } }
    pub fn own(&self) -> bool { !self.over.is_empty() }
}

/// The settings with what the file holds besides (lines this version does not know are kept) and what the environment fixes.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Settings {
    pub now: Choice,
    /// the display page's rows that are not at value 0
    display: BTreeMap<&'static str, usize>,
    /// the window's last size (without fullscreen) and whether it was maximized
    pub size: Option<(u32, u32, bool)>,
    /// the player's own mix while a plain look is tried on the look row
    kept: Option<Choice>,
    other: Vec<String>,
    fixed: Vec<&'static str>,
}
impl Settings {
    /// From the file's text (None: no file, Modern) and the environment.
    pub fn read(text: Option<&str>, env: impl Fn(&str) -> Option<String>) -> Settings {
        let mut s = Settings { now: Choice::new(true), ..Default::default() };
        let mut rows = Vec::new();
        for l in text.unwrap_or("").lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (k, v) = l.split_once('=').map_or((l, ""), |(k, v)| (k.trim(), v.trim()));
            match (k, v, opt(k)) {
                (LOOK, "modern" | "original", _) => s.now.modern = v == "modern",
                (SIZE, _, _) if size(v).is_some() => s.size = size(v),
                (_, _, Some(o)) if o.values.iter().any(|x| x.0 == v) => rows.push((o, v)),
                _ => { eprintln!("settings: line not understood, kept: {l}"); s.other.push(l.into()); }
            }
        }
        // a look from outside (play.sh original) is that look alone: of the file only the display counts, and the host leaves the file as it is
        if let Some(p) = env(PRESET) { s.fixed.push(LOOK); s.now.modern = p.eq_ignore_ascii_case("modern"); rows.retain(|r| r.0.page == DISPLAY); }
        for (o, v) in rows { s.put(o, o.values.iter().position(|x| x.0 == v).unwrap()); }
        for o in OPTS { if o.env.iter().any(|e| env(e).is_some()) { s.fixed.push(o.id); } }
        s
    }
    pub fn value(&self, o: &Opt) -> usize { if o.page == DISPLAY { self.display.get(o.id).copied().unwrap_or(0) } else { self.now.value(o) } }
    pub fn put(&mut self, o: &Opt, v: usize) { if o.page != DISPLAY { self.now.set(o, v); } else if v == 0 { self.display.remove(o.id); } else { self.display.insert(o.id, v); } }
    /// is this row written down (not at the look's or the display page's own value)?
    fn said(&self, o: &Opt) -> bool { if o.page == DISPLAY { self.display.contains_key(o.id) } else { self.now.over.contains_key(o.id) } }
    /// The file's text.
    pub fn text(&self) -> String {
        let mut t = format!("# reGranwich: what is chosen in the game under options, more settings\n{LOOK} = {}\n", if self.now.modern { "modern" } else { "original" });
        for o in OPTS.iter().filter(|o| self.said(o)) { t += &format!("{} = {}\n", o.id, o.values[self.value(o)].0); }
        if let Some((w, h, m)) = self.size { t += &format!("{SIZE} = {w}x{h}{}\n", if m { " maximized" } else { "" }); }
        for l in &self.other { t += l; t.push('\n'); }
        t
    }
    /// The environment settings of this choice; nothing for what the environment fixes.
    pub fn env(&self) -> Vec<(&'static str, &'static str)> {
        let mut e = Vec::new();
        if !self.is_fixed(LOOK) { e.push((PRESET, if self.now.modern { "modern" } else { "original" })); }
        for o in OPTS.iter().filter(|o| self.said(o) && !self.is_fixed(o.id)) { e.extend(o.env.iter().zip(o.values[self.value(o)].1).map(|(k, v)| (*k, *v))); }
        e
    }
    pub fn is_fixed(&self, id: &str) -> bool { self.fixed.contains(&id) }
    /// 0 = Original, 1 = Modern, 2 = the player's own mix
    pub fn look(&self) -> usize { if self.now.own() { 2 } else { self.now.modern as usize } }
    /// The look row: the next or previous look; the own mix is one of them as long as nothing else is changed.
    pub fn turn_look(&mut self, up: bool) {
        if self.is_fixed(LOOK) { return; }
        if self.now.own() { self.kept = Some(self.now.clone()); }
        let n = if self.kept.is_some() { 3 } else { 2 };
        self.now = match (self.look() + if up { 1 } else { n - 1 }) % n { 2 => self.kept.clone().unwrap(), l => Choice::new(l == 1) };
    }
    /// Another row: the next or previous value; the new one's number.
    pub fn turn(&mut self, o: &Opt, up: bool) -> Option<usize> { self.turn_among(o, up, |_| true) }
    /// The same among the values that can be had here.
    pub fn turn_among(&mut self, o: &Opt, up: bool, can: impl Fn(usize) -> bool) -> Option<usize> {
        if self.is_fixed(o.id) { return None; }
        let (n, was) = (o.values.len(), self.value(o));
        let v = (1..n).map(|k| (was + if up { k } else { n - k }) % n).find(|&v| can(v))?;
        self.put(o, v); if o.page != DISPLAY { self.kept = None; } Some(v)
    }
}

pub const SIZE: &str = "size";
fn size(v: &str) -> Option<(u32, u32, bool)> {
    let (v, max) = v.strip_suffix("maximized").map_or((v, false), |v| (v.trim(), true));
    let (w, h) = v.split_once('x')?; let ok = |n: &str| n.parse::<u32>().ok().filter(|n| (200..=16384).contains(n));
    Some((ok(w)?, ok(h)?, max))
}

/// Writes the file whole or not at all.
pub fn save(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
    let tmp = path.with_extension("tmp"); std::fs::write(&tmp, text)?; std::fs::rename(&tmp, path)
}

const LANGUAGES: usize = 7;   // the order of the game's language byte 0x639b48 and of the table's columns
/// A word of the pages in a language (0 = English .. 6 = Dutch), in the game's character set; a text that is no word of the table stands for itself.
pub fn word(id: &str, language: usize) -> Vec<u8> {
    let w = include_str!("../assets/settings_words.tsv").lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').collect::<Vec<_>>()).find(|r| r[0] == id);
    let t = w.map_or(id, |r| r[2 + if language < LANGUAGES { language } else { 0 }]);
    t.chars().map(|c| u8::try_from(c as u32).expect("settings_words.tsv: a letter outside the game's font")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn none(_: &str) -> Option<String> { None }
    #[test]
    fn table_is_whole() {
        assert!(OPTS.len() > 10 && (0..4).all(|p| OPTS.iter().any(|o| o.page == p)));
        let mut names: Vec<&str> = OPTS.iter().flat_map(|o| o.env.iter().copied()).collect(); let n = names.len(); names.sort(); names.dedup(); assert_eq!(names.len(), n);
        for o in OPTS {
            assert!(o.values.len() > 1 && o.looks.0 < o.values.len() && o.looks.1 < o.values.len() && o.values.iter().all(|v| v.1.len() >= o.env.len()), "{}", o.id);
            for w in [o.id].into_iter().chain(o.values.iter().map(|v| v.0)).chain(o.note).filter(|w| !w.starts_with(|c: char| c.is_ascii_digit())) { assert!(include_str!("../assets/settings_words.tsv").contains(&format!("\n{w}\t")), "{w}"); }
        }
        assert_eq!((word("no", 2), word("4x", 2), word("more", 9), word("distance", 3)), (b"nein".to_vec(), b"4x".to_vec(), b"more settings".to_vec(), b"distancia de visi\xf3n".to_vec()));
    }
    #[test]
    fn file_and_environment() {
        let s = Settings::read(None, none); assert_eq!((s.look(), s.env()), (1, vec![(PRESET, "modern")]));
        let mut s = Settings::read(Some("# x\nlook = original\njump=yes\nfuture = 3\nedges = 9x\n"), none);
        assert_eq!(s.look(), 2); assert_eq!(s.env(), vec![(PRESET, "original"), ("REGRANWICH_JUMP_BUFFER", "on")]);
        assert!(s.text().ends_with("look = original\njump = yes\nfuture = 3\nedges = 9x\n"));
        assert_eq!(Settings::read(Some(&s.text()), none).text(), s.text());
        s.turn(opt("smooth").unwrap(), true); assert_eq!(s.env().len(), 2 + 4);
        // the environment wins and fixes the row
        let mut s = Settings::read(Some("look = original\nedges = 4x\nrstick = no"), |k| (k == PRESET || k == "REGRANWICH_JUMP_BUFFER").then(|| "modern".to_string()));
        assert!(s.now.modern && s.env().is_empty() && !s.now.own(), "nothing of the file"); s.turn_look(true); assert_eq!(s.turn(opt("jump").unwrap(), true), None); assert!(s.now.modern);
    }
    #[test]
    fn freezes_are_repaired_in_every_look() {
        let o = opt("freezes").unwrap(); assert_eq!((o.looks, o.values[1].1[0], o.values[0].1[0]), ((1, 1), "on", "off"));
        for l in ["original", "modern"] {
            let mut s = Settings::read(Some(&format!("look = {l}\n")), none); assert_eq!((s.now.value(o), s.env().len()), (1, 1), "{l}: the look's own value, nothing to say");
            s.turn(o, true); assert_eq!((s.look(), s.now.value(o)), (2, 0)); assert_eq!(s.env()[1], ("REGRANWICH_UNKNOWN_ACTION", "off")); assert!(s.text().contains("\nfreezes = no\n"));
            s.turn(o, true); assert_eq!(s.now.modern as usize, s.look(), "{l} again");
        }
    }
    #[test]
    fn display_belongs_to_no_look() {
        let mut s = Settings::read(Some("fullscreen = yes\nresolution = 1440\nrate = unlimited\nsize = 1280x960 maximized\n"), none);
        assert_eq!((s.look(), s.size), (1, Some((1280, 960, true)))); assert_eq!(Settings::read(Some(&s.text()), none), s);
        assert_eq!(s.env()[1..], [("REGRANWICH_FULLSCREEN", "on"), ("RETRO_RENDER_HEIGHT", "1440"), ("REGRANWICH_FPS", "0"), ("REGRANWICH_VSYNC", "0")]);
        s.turn_look(true); assert_eq!((s.look(), s.env().len()), (0, 5)); let r = opt("rate").unwrap(); assert_eq!(s.turn(r, true), Some(0)); assert_eq!((s.look(), s.env().len()), (0, 3));
        let o = opt("resolution").unwrap(); assert_eq!(s.turn_among(o, true, |v| v < 4), Some(0)); assert_eq!(s.turn_among(o, false, |v| v < 4), Some(3)); assert_eq!(s.turn_among(o, true, |v| v == 3), None);
        // a look from outside leaves the display to the file; what the environment says of the display wins
        let s = Settings::read(Some("jump = no\nfullscreen = yes\nrate = 60"), |k| match k { PRESET => Some("original".into()), "REGRANWICH_VSYNC" => Some("1".into()), _ => None });
        assert_eq!(s.env(), [("REGRANWICH_FULLSCREEN", "on")]);
        for bad in ["", "1x1", "axb", "1280", "1280x99999", "1280x960 big"] { assert_eq!(size(bad), None, "{bad}"); }
    }
    #[test]
    fn looks_and_the_own_mix() {
        let mut s = Settings::read(None, none); let j = opt("jump").unwrap();
        s.turn_look(true); assert_eq!(s.look(), 0); s.turn_look(true); assert_eq!(s.look(), 1);
        s.turn(j, true); assert_eq!((s.look(), s.now.value(j)), (2, 0));
        s.turn_look(true); assert_eq!((s.look(), s.now.value(j)), (0, 0)); s.turn_look(true); assert_eq!((s.look(), s.now.value(j)), (1, 1));
        s.turn_look(true); assert_eq!((s.look(), s.now.value(j)), (2, 0)); s.turn_look(false); assert_eq!(s.look(), 1);
        s.turn(j, true); s.turn(j, true); assert_eq!(s.look(), 1); s.turn_look(false); s.turn_look(false); assert_eq!(s.look(), 1, "back at the look's own values: no mix is left");
    }
}
