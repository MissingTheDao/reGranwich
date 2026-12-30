//! Where everything of a page stands, in the units of the game's old menu (640x480, the origin at its corner): its buttons in their own places with their words under
//! them, lists on its ring page, the saved games in its list page. Before there is a disc to take pictures from, the same pages in a plain frame. No drawing here:
//! the window turns `Cmd`s into pixels and asks `hits` what the mouse is on.
use crate::art::{Art, Pic, Scene};
use crate::options::{CHOSEN, ICON, OPEN};
use crate::pages::{Act, Kind, Page, Question, Step, Topic, View};
use crate::setup::Start;
use crate::text::{self, tr};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink { Title, Label, Text, Lit, Body, Small, Done, Wait }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side { Left, Middle, Right }
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// h: the line's height
    Text { s: String, x: f32, y: f32, h: f32, ink: Ink, side: Side },
    /// a controller button or key cap; (x, y) is its left top
    Icon { name: String, x: f32, y: f32, h: f32 },
    /// a bar filled to `part`
    Bar { x: f32, y: f32, w: f32, h: f32, part: f32, ink: Ink },
    /// one of the menu's golden wheels, dark while its part is open
    Gear { x: f32, y: f32, h: f32, on: bool },
    /// a small box, filled for the chosen one
    Mark { x: f32, y: f32, h: f32, on: bool, ink: Ink },
    Panel { x: f32, y: f32, w: f32, h: f32 },
}
#[derive(Default)]
pub struct Look { pub scene: Option<Scene>, pub buttons: Vec<(Pic, bool)>, pub cmds: Vec<Cmd>, /** item, x, y, w, h; the first that fits counts */ pub hits: Vec<(usize, [f32; 4])> }

/// what the layout has to know about the world
pub struct With<'a> { pub art: Option<&'a Art>, /** width of a text at a line height */ pub measure: &'a dyn Fn(&str, f32) -> f32, /** an icon's width for its height */ pub icon: &'a dyn Fn(&str, f32) -> f32, /** the controller's icon set, None: the keyboard was used last */ pub pad: Option<&'a str> }

/// the menu's button for an item of a page
fn pic(page: &Page, act: &Act) -> Option<Pic> {
    Some(match (page, act) {
        (Page::Ready, Act::Play(Start::One)) => Pic::One, (Page::Ready, Act::Play(Start::Two)) => Pic::Two, (Page::Ready, Act::Go(Page::Load)) => Pic::Load,
        (Page::Ready, Act::Go(Page::Setup)) => Pic::Setup, (Page::Ready, Act::Quit) => Pic::Quit,
        (Page::Setup, Act::Go(Page::Set(Topic::Controls))) => Pic::Controls, (Page::Setup, Act::Go(Page::Set(Topic::Video))) => Pic::Video,
        (Page::Setup, Act::Go(Page::Set(Topic::Language))) => Pic::Language, (Page::Setup, Act::Go(Page::Set(Topic::Sound))) => Pic::Sound,
        _ => return None,
    })
}
/// pages with a way back have it as their last item: the pointing hand
fn has_back(page: &Page) -> bool { matches!(page, Page::Load | Page::Setup | Page::Set(_) | Page::Files | Page::Browse(..) | Page::Tools | Page::Disc) }

pub fn wrap(s: &str, h: f32, w: f32, measure: &dyn Fn(&str, f32) -> f32) -> Vec<String> {
    let (mut out, mut l) = (Vec::new(), String::new());
    for word in s.split_whitespace() {
        let t = if l.is_empty() { word.to_string() } else { format!("{l} {word}") };
        if !l.is_empty() && measure(&t, h) > w { out.push(std::mem::replace(&mut l, word.into())); } else { l = t; }
    }
    if !l.is_empty() { out.push(l); } out
}
/// a text cut to a width, with dots; a path keeps its end
fn cut(s: &str, h: f32, w: f32, measure: &dyn Fn(&str, f32) -> f32) -> String {
    if measure(s, h) <= w { return s.into(); } let c: Vec<char> = s.chars().collect(); let tail = s.contains(['/', '\\']) && !s.contains(' ');
    (1..c.len()).map(|n| if tail { format!("...{}", c[n..].iter().collect::<String>()) } else { format!("{}...", c[..c.len() - n].iter().collect::<String>()) }).find(|t| measure(t, h) <= w).unwrap_or_default()
}

pub fn lay(page: &Page, v: &View, with: &With) -> Look {
    let mut l = Look::default(); let m = with.measure; let own = with.art.is_none();
    let text = |s: &str, x: f32, y: f32, h: f32, ink: Ink, side: Side| Cmd::Text { s: s.into(), x, y, h, ink, side };
    if !own { l.scene = Some(match page { Page::Ready => Scene::Title, Page::Load | Page::Browse(..) => Scene::List, _ => Scene::Rings }); }
    let mut rows: Vec<usize> = Vec::new();
    for (i, it) in v.items.iter().enumerate() {
        let lit = i == v.selected; let Some(art) = with.art else { rows.push(i); continue };
        let back = has_back(page) && i + 1 == v.items.len() && matches!(it.act, Act::Go(_));
        let Some(p) = pic(page, &it.act).or(back.then_some(Pic::Back)) else { rows.push(i); continue };
        let ((x, y), (w, h)) = (p.place(), art.size(p)); let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32); l.buttons.push((p, lit));
        l.cmds.push(text(art.word(p, text::language()).unwrap_or(&it.text), x + w / 2.0, y + h, 27.0, if lit { Ink::Lit } else { Ink::Label }, Side::Middle)); l.hits.push((i, [x, y, w, h + 27.0]));
    }
    // the frame the page's own text and lines stand in
    let list = l.scene == Some(Scene::List);
    let (x0, x1, y0, y1) = if own { (52.0, 588.0, 140.0, 446.0) } else if list { (92.0, 548.0, 58.0, 338.0) } else if has_back(page) { (128.0, 600.0, 62.0, 428.0) } else { (60.0, 580.0, 62.0, 440.0) }; let (mid, w) = ((x0 + x1) / 2.0, x1 - x0);
    if own { l.cmds.insert(0, Cmd::Panel { x: x0 - 16.0, y: y0 - 6.0, w: w + 32.0, h: y1 - y0 + 12.0 }); }
    let (big, mid_h, small) = if own { (27.0, 19.0, 15.0) } else { (38.0, 24.0, 18.0) }; let mut y = y0;
    // the menu's own name for the page
    let title = if *page == Page::Setup { with.art.and_then(|a| a.word(Pic::Setup, text::language())).unwrap_or(&v.title) } else { &v.title };
    if *page != Page::Ready { l.cmds.push(text(title, if own || list { mid } else { 320.0 }, if own { y0 } else { 14.0 }, big, Ink::Title, Side::Middle)); if own { y += big + 5.0; } }
    // the small lines stand at the bottom of the frame, on the title page at the top
    let notes: Vec<String> = v.small.iter().flat_map(|s| if s.contains(' ') { wrap(s, small, w, m) } else { vec![s.clone()] }).map(|s| cut(&s, small, w, m)).collect();
    let mut bottom = y1 - if list { 0.0 } else { (notes.len().max(matches!(page, Page::Set(_)) as usize)) as f32 * small };
    for (k, s) in notes.iter().enumerate() { l.cmds.push(text(s, if *page == Page::Ready { 320.0 } else { mid }, if *page == Page::Ready { 2.0 + k as f32 * small } else if list { 344.0 + k as f32 * small } else { bottom + k as f32 * small }, small, Ink::Small, Side::Middle)); }
    if *page == Page::Setup && !own { for &i in &rows { let it = &v.items[i]; let w = m(&it.text, 27.0); l.cmds.push(text(&it.text, 320.0, 398.0, 27.0, if i == v.selected { Ink::Lit } else { Ink::Label }, Side::Middle)); l.hits.push((i, [320.0 - w / 2.0, 398.0, w, 27.0])); } rows.clear(); }
    for s in &v.body {
        // a page that only says something, or a folder's name over its list
        let h = if matches!(page, Page::Browse(..)) { small } else { mid_h };
        for t in if s.contains(' ') { wrap(s, h, w, m) } else { vec![s.clone()] } { l.cmds.push(text(&cut(&t, h, w, m), mid, y, h, Ink::Body, Side::Middle)); y += h; } y += 4.0;
    }
    if !v.steps.is_empty() {
        for (k, (s, st)) in v.steps.iter().enumerate() {
            let ink = match st { Step::Done => Ink::Done, Step::Now => Ink::Lit, Step::Open => Ink::Wait };
            l.cmds.push(text(&format!("{}. {}", k + 1, tr(s)), x0 + if k < 4 { 8.0 } else { w / 2.0 + 8.0 }, y + 6.0 + (k % 4) as f32 * (mid_h + 2.0), mid_h, ink, Side::Left));
        }
        y += 4.0 * (mid_h + 2.0) + 14.0;
    }
    if v.part.is_some() || matches!(page, Page::Building | Page::Copying) {
        let part = v.part.unwrap_or(0.0).clamp(0.0, 1.0);
        if own { l.cmds.push(Cmd::Bar { x: x0 + 20.0, y: y + 8.0, w: w - 40.0, h: 14.0, part, ink: Ink::Lit }); y += 34.0; }
        else { let p = w / 12.0; for k in 0..12 { l.cmds.push(Cmd::Gear { x: x0 + k as f32 * p + 2.0, y: y + 4.0, h: 40.0, on: part * 12.0 + 1e-3 >= (k + 1) as f32 }); } y += 56.0; }
    }
    if *page == Page::Building { bottom -= 4.0; }
    // the lines, as many as there is room for; the chosen one stays in sight
    let n = rows.len(); let (most, least) = if own { (24.0, 19.0) } else if list { (23.0, 23.0) } else { (31.0, 25.0) };
    if n > 0 {
        let room = (bottom - y).max(least); let shown = ((room / least) as usize).clamp(1, n); let step = (room / shown as f32).min(most); let h = (step - 1.0).min(if own { 20.0 } else { 27.0 });
        // a short list stands lower
        if !own && !list { y += ((room - shown as f32 * step) * 0.3).max(0.0); }
        let at = rows.iter().position(|i| *i == v.selected).unwrap_or(if v.selected > rows[n - 1] { n - 1 } else { 0 }); let first = at.saturating_sub(shown / 2).min(n - shown);
        let values = rows.iter().any(|i| v.items[*i].value.is_some()); let wide = |i: usize| m(&v.items[i].text, h);
        // names left, values in a column behind the longest name
        let column = values.then(|| (x0 + rows.iter().map(|i| wide(*i)).fold(0.0, f32::max) + 34.0).clamp(x0 + w * 0.42, x0 + w * 0.68));
        for (k, &i) in rows[first..first + shown].iter().enumerate() {
            let (it, ty) = (&v.items[i], y + k as f32 * step); let lit = i == v.selected; let ink = if lit { Ink::Lit } else { Ink::Text };
            l.hits.push((i, [x0, ty, w, step]));
            let Some(vx) = column else {
                let left = list && !matches!(it.act, Act::Go(ref p) if !matches!(p, Page::Browse(..)));
                l.cmds.push(if left { text(&cut(&it.text, h, w - 16.0, m), x0 + 8.0, ty, h, ink, Side::Left) } else { text(&cut(&it.text, h, w, m), mid, ty, h, ink, Side::Middle) }); continue;
            };
            l.cmds.push(text(&cut(&it.text, h, if it.value.is_some() { vx - x0 - 6.0 } else { w }, m), x0, ty, h, ink, Side::Left));
            let Some(val) = &it.value else { continue }; let waits = lit && v.waiting;
            if waits { l.cmds.push(text("...", vx, ty, h, Ink::Lit, Side::Left)); continue; }
            if val == CHOSEN || val == OPEN { l.cmds.push(Cmd::Mark { x: vx, y: ty + h * 0.2, h: h * 0.6, on: val == CHOSEN, ink }); continue; }
            if let Some(n) = val.strip_prefix(ICON) { l.cmds.push(Cmd::Icon { name: format!("{}_{n}", with.pad.unwrap_or("generic")), x: vx, y: ty + h * 0.1, h: h * 0.8 }); continue; }
            let turns = matches!(it.act, Act::Row(_, _, Kind::Turn));
            if let Some(p) = val.strip_suffix(" %").and_then(|p| p.parse::<f32>().ok()).filter(|_| turns) {
                l.cmds.push(Cmd::Bar { x: vx, y: ty + h * 0.25, w: (x1 - vx - 62.0).max(40.0), h: h * 0.5, part: p / 100.0, ink }); l.cmds.push(text(val, x1, ty, h, ink, Side::Right)); continue;
            }
            l.cmds.push(text(&cut(val, h, x1 - vx, m), vx, ty, h, if lit { Ink::Lit } else { Ink::Body }, Side::Left));
        }
        // more above or below
        for (more, ty) in [(first > 0, y - 12.0), (first + shown < n, y + shown as f32 * step - 4.0)] { if more { l.cmds.push(text("...", x1, ty, 16.0, Ink::Small, Side::Right)); } }
    }
    if *page == Page::Load && !own && n > 0 { let lit = v.selected < n; let (x, y) = Pic::Gear.place(); let (w, h) = with.art.map_or((0, 0), |a| a.size(Pic::Gear)); l.buttons.push((Pic::Gear, lit)); if lit { l.hits.push((v.selected, [x as f32, y as f32, w as f32, h as f32])); } }
    // which button does what
    let (yes, no) = match with.pad { Some(p) => (format!("{p}_south"), format!("{p}_east")), None => ("key_enter".into(), "key_ESC".into()) };
    let mut hints = Vec::new(); if n + l.buttons.len() > 0 && !v.waiting { hints.push((yes, tr("Select"))); }
    match page { Page::Copying => {} Page::Ready => hints.push((no, tr("Quit"))), Page::Ask(Question::CleanUp) => hints.push((no, tr("Keep"))), _ if v.waiting => hints.push(("key_ESC".into(), tr("Cancel"))), _ if v.items.last().is_some_and(|i| i.act == Act::Quit) => hints.push((no, tr("Quit"))), _ if has_back(page) => hints.push((no, tr("Back"))), _ => hints.push((no, tr("Cancel"))) }
    let (mut x, h) = (632.0, 14.0);
    if let Some(s) = &v.corner { l.cmds.push(text(s, 640.0 - x, 463.0, h, Ink::Small, Side::Left)); }
    for (icon, s) in hints.iter().rev() { l.cmds.push(text(s, x, 463.0, h, Ink::Small, Side::Right)); x -= m(s, h) + 4.0; let iw = (with.icon)(icon, h); l.cmds.push(Cmd::Icon { name: icon.clone(), x: x - iw, y: 463.0, h }); x -= iw + 10.0; }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Item;
    fn with(art: Option<&Art>) -> With<'_> { With { art, measure: &|s, h| s.chars().count() as f32 * h * 0.45, icon: &|_, h| h * 1.3, pad: None } }
    fn view(items: Vec<(&str, Option<&str>, Act)>, selected: usize) -> View { View { title: "t".into(), body: vec![], small: vec![], items: items.into_iter().map(|(t, v, act)| Item { text: t.into(), value: v.map(Into::into), act }).collect(), selected, steps: vec![], part: None, corner: None, waiting: false } }

    #[test]
    fn a_long_list_keeps_the_chosen_line_in_sight() {
        for own_rows in [3usize, 40] { for sel in [0, 1, own_rows / 2, own_rows - 1] {
            let v = view((0..own_rows).map(|_| ("x", None, Act::Build)).collect(), sel); let l = lay(&Page::Tools, &v, &with(None));
            assert!(l.hits.iter().any(|h| h.0 == sel), "{own_rows} {sel}"); assert!(l.hits.iter().all(|(_, [x, y, w, h])| *x >= 0.0 && *y >= 140.0 && x + w <= 640.0 && y + h <= 447.0));
        } }
    }
    #[test]
    fn values_stand_in_one_column_and_a_volume_is_a_bar() {
        let a = |r, k| Act::Row(Topic::Sound, r, k); let l = lay(&Page::Set(Topic::Sound), &view(vec![("music", Some("50 %"), a(0, Kind::Turn)), ("a longer name", Some("x"), a(1, Kind::Turn)), ("k", Some("\u{3}south"), a(2, Kind::Wait))], 0), &with(None));
        let bar = l.cmds.iter().find_map(|c| if let Cmd::Bar { x, part, .. } = c { Some((*x, *part)) } else { None }).unwrap(); assert_eq!(bar.1, 0.5);
        assert!(l.cmds.iter().any(|c| matches!(c, Cmd::Text { s, x, .. } if s == "x" && *x == bar.0))); assert!(l.cmds.iter().any(|c| matches!(c, Cmd::Icon { name, .. } if name == "generic_south")));
    }
    #[test]
    fn texts_are_broken_and_cut() {
        let m: &dyn Fn(&str, f32) -> f32 = &|s, _| s.chars().count() as f32; assert_eq!(wrap("aa bb cc", 1.0, 5.0, m), ["aa bb", "cc"]); assert!(wrap(" ", 1.0, 5.0, m).is_empty());
        assert_eq!((cut("abcdefgh", 1.0, 6.0, m), cut("/home/x/games", 1.0, 9.0, m), cut("abc", 1.0, 3.0, m)), ("abc...".into(), ".../games".into(), "abc".into()));
    }
    #[test]
    fn a_waiting_line_says_so() {
        let mut v = view(vec![("jump", Some("A"), Act::Row(Topic::Keys(0), 0, Kind::Wait)), ("Back", None, Act::Go(Page::Setup))], 0); v.waiting = true;
        let l = lay(&Page::Set(Topic::Keys(0)), &v, &with(None)); assert!(l.cmds.iter().any(|c| matches!(c, Cmd::Text { s, .. } if s == "..."))); assert!(!l.cmds.iter().any(|c| matches!(c, Cmd::Text { s, .. } if s == "A" || s == "Select")));
    }
}
