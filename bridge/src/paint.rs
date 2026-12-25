//! What the scripts draw. A call goes straight to the screen, or, between `ui.enter` and `ui.leave`, into a group that
//! moves as one: it slides in and fades in when it appears, its pages push each other aside, and it fades out by itself
//! once its script stops drawing it. So a menu only says what it looks like now, and never how it got there.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// How long a group takes to appear, to go and to change its page.
const IN_MS: f32 = 170.0;
const OUT_MS: f32 = 110.0;
const TURN_MS: f32 = 190.0;
/// A frame that took longer than this must not swallow a movement.
const LONGEST_STEP_MS: u64 = 50;
/// How far a page is pushed, of the window's width.
const PUSH: f32 = 0.022;
/// Every slanted edge leans this much, to the right for each step up: the menus' angle too, see kit.lua.
const LEAN: f32 = 0.5;
const INK: u32 = 0x120D1CE0;
const GROOVE: u32 = 0x3B2A54FF;
/// Until the window has been measured.
const WINDOW: (f32, f32) = (1920.0, 1080.0);
/// Under a leaning edge a fade is made of slices this wide, in pixels, and of so many at most.
const SLICE: f32 = 3.0;
const SLICES: f32 = 16.0;
/// Widths of texts that are kept.
const WIDTHS: usize = 1024;
/// The main loop waits for the game while it arms or changes somebody: how long the last picture stays then, and how long
/// what hangs over somebody in the world, who moves on.
const STILL_MS: u64 = 10_000;
const HANGS_MS: u64 = 100;

/// One drawing call. Positions are fractions of the window, colours 0xRRGGBBAA.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Rect { at: [f32; 4], rgba: u32 },
    Blur { at: [f32; 4], amount: f32, tint: u32 },
    Gradient { at: [f32; 4], from: u32, to: u32, across: bool, radius: f32 },
    Text { text: String, x: f32, y: f32, size: f32, rgba: u32, align: i32, font: i32 },
    /// The corners, x and y in turn.
    Poly { xy: Vec<f32>, rgba: u32 },
    /// A shape without dents whose colour changes from its left end to its right.
    Fade { xy: Vec<f32>, colors: Vec<u32> },
    Line { at: [f32; 4], width: f32, rgba: u32 },
    Clip { at: [f32; 4] },
    Unclip,
}

fn faded(rgba: u32, alpha: f32) -> u32 {
    (rgba & !0xFF) | ((rgba & 0xFF) as f32 * alpha).round() as u32
}

impl Item {
    /// The same call further on and weaker.
    fn moved(mut self, dx: f32, dy: f32, alpha: f32) -> Self {
        let shift = |xy: &mut [f32]| xy.chunks_exact_mut(2).for_each(|p| (p[0], p[1]) = (p[0] + dx, p[1] + dy));
        match &mut self {
            Item::Rect { at, rgba } => {
                shift(&mut at[..2]);
                *rgba = faded(*rgba, alpha);
            }
            Item::Blur { at, amount, tint } => {
                shift(&mut at[..2]);
                *amount *= alpha;
                *tint = faded(*tint, alpha);
            }
            Item::Gradient { at, from, to, .. } => {
                shift(&mut at[..2]);
                (*from, *to) = (faded(*from, alpha), faded(*to, alpha));
            }
            Item::Text { x, y, rgba, .. } => {
                (*x, *y) = (*x + dx, *y + dy);
                *rgba = faded(*rgba, alpha);
            }
            Item::Poly { xy, rgba } => {
                shift(xy);
                *rgba = faded(*rgba, alpha);
            }
            Item::Fade { xy, colors } => {
                shift(xy);
                colors.iter_mut().for_each(|c| *c = faded(*c, alpha));
            }
            Item::Line { at, rgba, .. } => {
                shift(at);
                *rgba = faded(*rgba, alpha);
            }
            Item::Clip { at } => shift(&mut at[..2]),
            Item::Unclip => {}
        }
        self
    }
}

/// The part of a shape without dents on one side of an upright line.
fn cut(xy: &[f32], line: f32, right: bool) -> Vec<f32> {
    let keeps = |x: f32| if right { x >= line } else { x <= line };
    let corners: Vec<(f32, f32)> = xy.chunks_exact(2).map(|p| (p[0], p[1])).collect();
    let mut out = Vec::with_capacity(xy.len() + 4);
    for (i, &(x, y)) in corners.iter().enumerate() {
        let (px, py) = corners[(i + corners.len() - 1) % corners.len()];
        if keeps(px) != keeps(x) {
            out.extend([line, py + (y - py) * (line - px) / (x - px)]);
        }
        if keeps(x) {
            out.extend([x, y]);
        }
    }
    out
}

fn mixed(a: u32, b: u32, t: f32) -> u32 {
    [24, 16, 8, 0].into_iter().fold(0, |all, shift| {
        let (a, b) = ((a >> shift & 0xFF) as f32, (b >> shift & 0xFF) as f32);
        all | ((a + (b - a) * t).round() as u32) << shift
    })
}

/// The colour at `t` of the way through a list of them.
fn shade(colors: &[u32], t: f32) -> u32 {
    let at = t.clamp(0.0, 1.0) * (colors.len() - 1) as f32;
    let i = (at as usize).min(colors.len().saturating_sub(2));
    mixed(colors[i], *colors.get(i + 1).unwrap_or(&colors[i]), at - i as f32)
}

/// What a fade is drawn with: smooth boxes where the shape is as high at both ends, narrow slices where an edge leans.
/// They meet between two pixels of the window, so nothing is seen there.
fn pieces(xy: &[f32], colors: &[u32], window: (f32, f32)) -> Vec<Item> {
    let pixel = |v: f32, all: f32| (v * all).round() / all;
    let xy: Vec<f32> = xy.chunks_exact(2).flat_map(|p| [pixel(p[0], window.0), pixel(p[1], window.1)]).collect();
    let mut ends: Vec<f32> = xy.iter().step_by(2).copied().collect();
    ends.sort_by(f32::total_cmp);
    let [left, .., right] = ends[..] else { return Vec::new() };
    if colors.is_empty() || xy.len() < 6 || right <= left {
        return Vec::new();
    }
    let color = |x: f32| shade(colors, (x - left) / (right - left));
    let stops = colors.len().max(2) - 1;
    ends.extend((1..stops).map(|i| pixel(left + (right - left) * i as f32 / stops as f32, window.0)));
    ends.sort_by(f32::total_cmp);
    ends.dedup_by(|a, b| (*a - *b).abs() * window.0 < 0.5);
    let mut out = Vec::new();
    if colors.iter().all(|c| c & 0xFF == 0xFF) {
        // On another screen than the window's, the phone's, the pixels are others.
        out.push(Item::Poly { xy: xy.clone(), rgba: color((left + right) * 0.5) });
    }
    for w in ends.windows(2) {
        let part = cut(&cut(&xy, w[0], true), w[1], false);
        let ys = || part.iter().skip(1).step_by(2).copied();
        let (top, low) = (ys().fold(f32::MAX, f32::min), ys().fold(f32::MIN, f32::max));
        if part.len() < 6 || low <= top {
            continue;
        }
        let corner = |x: f32, y: f32| part.chunks_exact(2).any(|p| (p[0] - x).abs() < 1e-5 && (p[1] - y).abs() < 1e-5);
        if [w[0], w[1]].iter().all(|&x| corner(x, top) && corner(x, low)) {
            let at = [w[0], top, w[1] - w[0], low - top];
            out.push(Item::Gradient { at, from: color(w[0]), to: color(w[1]), across: true, radius: 0.0 });
            continue;
        }
        let slices = ((w[1] - w[0]) * window.0 / SLICE).ceil().clamp(1.0, SLICES);
        let at = |i: f32| pixel(w[0] + (w[1] - w[0]) * i / slices, window.0);
        for i in 0..slices as usize {
            let (from, to) = (at(i as f32), at(i as f32 + 1.0));
            let xy = cut(&cut(&part, from, true), to, false);
            if to > from && xy.len() >= 6 {
                out.push(Item::Poly { xy, rgba: color((from + to) * 0.5) });
            }
        }
    }
    out
}

/// Fast at first and slow at the end.
fn eased(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

struct Turn {
    /// The page before, and which way it is pushed.
    old: Vec<Item>,
    way: f32,
    part: f32,
}

struct Group {
    name: String,
    /// Where it comes from.
    from: (f32, f32),
    /// From 0 to 1 while it appears, and back while it goes.
    level: f32,
    page: String,
    turn: Option<Turn>,
    /// What its script drew last.
    items: Vec<Item>,
    /// Drawn in this frame.
    fresh: bool,
    /// On the screen of the phone, which shows nothing its owner does not draw.
    held: bool,
    /// The group it was drawn in, if any.
    inside: Option<String>,
}

struct Open {
    group: usize,
    items: Vec<Item>,
}

/// The keys and the input of ViceHook's that the game does not get, because a menu has them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Kept {
    keys: [u64; 4],
    pub input: u32,
}

impl Kept {
    const NOTHING: Kept = Kept { keys: [0; 4], input: 0 };

    pub fn keys(&self) -> impl Iterator<Item = i32> + '_ {
        (0..256).filter(|&vk| self.keys[vk as usize / 64] >> (vk % 64) & 1 != 0)
    }
}

/// What has been drawn, each item with whether it soon has to go: what hangs over somebody and what was on its way out.
/// ViceHook shows what was drawn in this tick and nothing else, so without it the window would be gone for every tick in
/// which the main loop waits. It forgets what is kept from the game just as fast.
struct Shown {
    /// The last picture that was finished.
    whole: Vec<(Item, bool)>,
    /// The one after it.
    next: Vec<(Item, bool)>,
    /// What went with them.
    kept: Kept,
    keeps: Kept,
    /// How much was drawn in this tick, and whether it finished the picture.
    count: usize,
    finished: bool,
    at: u64,
}

struct Paint {
    now: u64,
    step: f32,
    /// The window's size in pixels.
    window: (f32, f32),
    groups: Vec<Group>,
    /// Begun and not ended, the innermost last.
    open: Vec<Open>,
    /// Inside the phone's screen.
    phone: bool,
    /// What is drawn now is over somebody in the world, or on its way out.
    hangs: bool,
    shown: Shown,
    widths: Option<HashMap<(String, u32, i32), f32>>,
}

static PAINT: Mutex<Paint> = Mutex::new(Paint {
    now: 0,
    step: 0.0,
    window: WINDOW,
    groups: Vec::new(),
    open: Vec::new(),
    phone: false,
    hangs: false,
    shown: Shown {
        whole: Vec::new(),
        next: Vec::new(),
        kept: Kept::NOTHING,
        keeps: Kept::NOTHING,
        count: 0,
        finished: false,
        at: 0,
    },
    widths: None,
});

fn state() -> MutexGuard<'static, Paint> {
    PAINT.lock().unwrap_or_else(|e| e.into_inner())
}

impl Paint {
    fn put(&mut self, items: Vec<Item>) {
        match self.open.last_mut() {
            Some(open) => open.items.extend(items),
            None => {
                for item in items {
                    show(&item, self.window, screen);
                    // The phone keeps its screen by itself.
                    if !self.phone {
                        self.shown.next.push((item, self.hangs));
                        self.shown.count += 1;
                    }
                }
            }
        }
    }

    fn enter(&mut self, name: &str, from: (f32, f32), page: &str, way: f32) {
        let step = self.step;
        let at = self.groups.iter().position(|g| g.name == name).unwrap_or_else(|| {
            self.groups.push(Group {
                name: name.into(),
                from,
                level: 0.0,
                page: page.into(),
                turn: None,
                items: Vec::new(),
                fresh: false,
                held: self.phone,
                inside: None,
            });
            self.groups.len() - 1
        });
        let inside = self.open.last().map(|o| self.groups[o.group].name.clone());
        let group = &mut self.groups[at];
        group.inside = inside;
        // A menu that draws one group in two places moves it on once.
        if !group.fresh {
            group.level = (group.level + step / IN_MS).min(1.0);
            if let Some(turn) = &mut group.turn {
                turn.part += step / TURN_MS;
            }
            group.turn.take_if(|t| t.part >= 1.0);
        }
        (group.from, group.held) = (from, self.phone);
        if group.page != page {
            group.page = page.into();
            group.turn = Some(Turn { old: std::mem::take(&mut group.items), way, part: (step / TURN_MS).min(0.5) });
        }
        group.fresh = true;
        self.open.push(Open { group: at, items: Vec::new() });
    }

    fn leave(&mut self) {
        let Some(open) = self.open.pop() else { return };
        let group = &mut self.groups[open.group];
        group.items = open.items;
        let out = group.look();
        self.put(out);
    }

    fn frame(&mut self, now: u64) {
        self.step = now.saturating_sub(self.now).min(LONGEST_STEP_MS) as f32;
        self.now = now;
    }

    /// What was not drawn in this frame goes, and a little of it is still seen meanwhile.
    fn end(&mut self) {
        while !self.open.is_empty() {
            self.leave();
        }
        let step = self.step;
        let mut going = Vec::new();
        // With whether it turns a page: the old one then has in it what was drawn inside.
        let drawn: Vec<(String, bool)> =
            self.groups.iter().filter(|g| g.fresh).map(|g| (g.name.clone(), g.turn.is_some())).collect();
        self.groups.retain_mut(|g| {
            if std::mem::take(&mut g.fresh) {
                return true;
            }
            g.level -= step / OUT_MS;
            g.turn = None;
            let outer = g.inside.as_ref().map(|name| drawn.iter().find(|(d, _)| d == name));
            if g.level <= 0.0 || g.held || matches!(outer, Some(Some((_, true)))) {
                return false;
            }
            // A group that goes as a whole has this one in it.
            if !matches!(outer, Some(None)) {
                going.extend(g.look());
            }
            true
        });
        self.hangs = true;
        self.put(going);
        self.hangs = false;
        self.shown.whole = std::mem::take(&mut self.shown.next);
        self.shown.kept = std::mem::take(&mut self.shown.keeps);
        self.shown.finished = true;
    }

    /// What the main loop has left out in this tick.
    fn missing(&mut self, now: u64) -> (Vec<Item>, Kept) {
        let s = &mut self.shown;
        let (drawn, finished) = (std::mem::take(&mut s.count), std::mem::take(&mut s.finished));
        if finished {
            s.at = now;
        }
        let age = now.saturating_sub(s.at);
        let all = s.whole.len();
        // One that was begun in an earlier tick lacks its beginning, one that is not finished its end.
        let part = if finished { 0..all.saturating_sub(drawn) } else { drawn.min(all)..all };
        let stays = |hangs: bool| age < if hangs { HANGS_MS } else { STILL_MS };
        let items = s.whole[part].iter().filter(|(_, hangs)| stays(*hangs)).map(|(item, _)| item.clone()).collect();
        (items, if finished || !stays(false) { Kept::NOTHING } else { s.kept })
    }
}

impl Group {
    /// Its last items as they are to be seen now.
    fn look(&self) -> Vec<Item> {
        let part = eased(self.level);
        let (dx, dy) = (self.from.0 * (1.0 - part), self.from.1 * (1.0 - part));
        let all = |items: &[Item], dx: f32, alpha: f32| -> Vec<Item> {
            if dx == 0.0 && dy == 0.0 && alpha >= 1.0 {
                return items.to_vec();
            }
            items.iter().cloned().map(|i| i.moved(dx, dy, alpha)).collect()
        };
        let Some(turn) = &self.turn else { return all(&self.items, dx, part) };
        let turned = eased(turn.part);
        let mut out = all(&turn.old, dx - turn.way * PUSH * turned, part * (1.0 - turned).powi(2));
        out.extend(all(&self.items, dx + turn.way * PUSH * (1.0 - turned), part * turned));
        out
    }
}

/// Every drawing call of a script.
pub fn draw(item: Item) {
    state().put(vec![item]);
}

/// Begins the group `name`; it comes from `from` away. When `page` is another one than in the last frame, the new page
/// pushes the old one aside, to the left for a `way` of 1 and to the right for -1.
pub fn enter(name: &str, from: (f32, f32), page: &str, way: f32) {
    state().enter(name, from, page, way.clamp(-1.0, 1.0));
}

pub fn leave() {
    state().leave();
}

/// A script that failed half-way has left its groups open.
pub fn settle() {
    let mut p = state();
    while !p.open.is_empty() {
        p.leave();
    }
}

/// Before the scripts of a frame run.
pub fn frame(now: u64, window: Option<(f32, f32)>) {
    let mut p = state();
    p.frame(now);
    if let Some(window) = window.filter(|(w, h)| (0.2..12.0).contains(&(w / h))) {
        if p.window != window {
            p.widths = None;
        }
        p.window = window;
    }
}

/// After them.
pub fn end() {
    state().end();
}

/// A menu has this key for itself in this frame.
pub fn keeps_key(vk: i32) {
    if let Some(vk) = usize::try_from(vk).ok().filter(|vk| *vk < 256) {
        state().shown.keeps.keys[vk / 64] |= 1 << (vk % 64);
    }
}

/// And the input that ViceHook means by these bits.
pub fn keeps_input(bits: u32) {
    state().shown.keeps.input |= bits;
}

/// At the end of every tick, from a script fiber of its own: draws what the main loop has not, because it waits. As long
/// as a menu is seen, the game gets no key and no click that is meant for it.
pub fn again(now: u64) {
    // It may wait anywhere.
    let Ok(mut p) = PAINT.try_lock() else { return };
    let ((items, kept), window) = (p.missing(now), p.window);
    drop(p);
    items.iter().for_each(|item| show(item, window, screen_again));
    if kept != Kept::NOTHING {
        #[cfg(test)]
        fake::keep(kept);
        crate::vicehook::keep_from_game(&kept);
    }
}

/// The scripts are others now, or the screen is not theirs.
pub fn clear() {
    let mut p = state();
    p.groups.clear();
    p.open.clear();
    (p.shown.whole, p.shown.next, p.shown.count) = (Vec::new(), Vec::new(), 0);
    (p.shown.kept, p.shown.keeps) = (Kept::NOTHING, Kept::NOTHING);
}

/// The window's width by its height.
pub fn aspect() -> f32 {
    let (w, h) = state().window;
    w / h
}

/// A bar with slanted ends.
fn slant(x: f32, y: f32, w: f32, h: f32) -> Vec<f32> {
    let lean = (LEAN * h / aspect()).min(w);
    vec![x + lean, y, x + w, y, x + w - lean, y + h, x, y + h]
}

fn bar((x, y): (f32, f32), w: f32, h: f32, part: f32, alpha: f32) {
    let part = if part.is_finite() { part.clamp(0.0, 1.0) } else { 0.0 };
    draw(Item::Poly { xy: slant(x, y, w, h), rgba: faded(GROOVE, alpha) });
    if part > 0.0 {
        let rgba = if part > 0.35 { 0x2ECC71FF } else { 0xE74C3CFF };
        draw(Item::Poly { xy: slant(x, y, (w * part).max(LEAN * h / aspect() * 2.0), h), rgba: faded(rgba, alpha) });
    }
}

fn over_somebody(draw: impl FnOnce()) {
    state().hangs = true;
    draw();
    state().hangs = false;
}

/// The health of something hurt, centred over it.
pub fn health((x, y): (f32, f32), w: f32, part: f32, alpha: f32) {
    over_somebody(|| {
        draw(Item::Poly { xy: slant(x - w / 2.0, y, w, 0.010), rgba: faded(INK, alpha) });
        bar((x - w / 2.0 + 0.003, y + 0.003), w - 0.006, 0.004, part, alpha);
    });
}

/// Over the head of another player; it fades with the distance instead of popping out.
pub fn name_tag((x, y): (f32, f32), text: String, part: f32, alpha: f32) {
    const SIZE: f32 = 0.0132;
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha == 0.0 {
        return;
    }
    let w = (text_width(&text, SIZE, 0) + 0.020).clamp(0.090, 0.260);
    over_somebody(|| {
        draw(Item::Poly { xy: slant(x - w / 2.0, y - 0.005, w, 0.033), rgba: faded(INK, alpha) });
        draw(Item::Text { text, x, y, size: SIZE, rgba: faded(0xFFF8EEFF, alpha), align: 1, font: 0 });
        bar((x - w / 2.0 + 0.006, y + 0.0205), w - 0.014, 0.004, part, alpha);
    });
}

/// What `draw` draws goes to the phone's screen.
pub fn on_phone<R>(draw: impl FnOnce() -> R) -> R {
    // What has been begun outside goes on afterwards.
    let outside = std::mem::take(&mut state().open);
    state().phone = true;
    let out = draw();
    settle();
    let mut p = state();
    p.phone = false;
    p.open = outside;
    out
}

/// How wide a text is, of the window's width.
pub fn text_width(text: &str, size: f32, font: i32) -> f32 {
    let key = (text.to_string(), size.to_bits(), font);
    if let Some(width) = state().widths.as_ref().and_then(|w| w.get(&key)) {
        return *width;
    }
    let width = measure(text, size, font);
    // Nothing is measured before the window is there.
    if width > 0.0 {
        let mut p = state();
        let widths = p.widths.get_or_insert_with(HashMap::new);
        if widths.len() >= WIDTHS {
            widths.clear();
        }
        widths.insert(key, width);
    }
    width
}

fn show(item: &Item, window: (f32, f32), screen: fn(&Item)) {
    match item {
        Item::Fade { xy, colors } => pieces(xy, colors, window).iter().for_each(screen),
        item => screen(item),
    }
}

fn screen(item: &Item) {
    #[cfg(test)]
    fake::note(item);
    crate::vicehook::show_item(item);
}

fn screen_again(item: &Item) {
    #[cfg(test)]
    fake::note(item);
    crate::vicehook::hand_over(item);
}

fn measure(text: &str, size: f32, font: i32) -> f32 {
    let width = crate::vicehook::text_width(text, size, font);
    #[cfg(test)]
    let width = if width > 0.0 { width } else { fake::measure(text, size, font) };
    width
}

/// The screen of the tests. Texts are as wide as Windows makes them.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::RefCell;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LPARAM, SIZE};
    use windows::Win32::Graphics::Gdi::*;

    /// ViceHook's own fonts: family, weight and width in percent.
    pub const FONTS: [(&str, i32, i32); 6] = [
        ("Segoe UI Semibold", 600, 100),
        ("Impact", 400, 100),
        ("Bahnschrift Condensed", 700, 75),
        ("Bahnschrift SemiCondensed", 600, 87),
        ("Bahnschrift Light", 300, 100),
        ("Georgia", 400, 100),
    ];
    const FIRST_MADE: i32 = 64;
    const EM: i32 = 1000;

    thread_local! {
        static SCREEN: RefCell<Vec<Item>> = const { RefCell::new(Vec::new()) };
        static MADE: RefCell<Vec<(String, i32)>> = const { RefCell::new(Vec::new()) };
        static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
    }

    pub fn keep(kept: Kept) {
        KEPT.set(Some(kept));
    }

    /// What was kept from the game while the main loop waited, since the last time.
    pub fn kept() -> Option<Kept> {
        KEPT.take()
    }

    pub fn note(item: &Item) {
        if !crate::cover::up() {
            SCREEN.with_borrow_mut(|s| s.push(item.clone()));
        }
    }

    /// What has been drawn since the last time.
    pub fn drawn() -> Vec<Item> {
        SCREEN.with_borrow_mut(std::mem::take)
    }

    /// The fonts scripts asked for, the first of them number 64.
    pub fn made() -> Vec<(String, i32)> {
        MADE.with_borrow(Clone::clone)
    }

    pub fn font(family: &str, weight: i32) -> Option<i32> {
        unsafe extern "system" fn found(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, seen: LPARAM) -> i32 {
            *(seen.0 as *mut bool) = true;
            0
        }
        let mut look = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        for (to, from) in look.lfFaceName.iter_mut().zip(family.encode_utf16().take(31)) {
            *to = from;
        }
        let mut seen = false;
        // SAFETY: the callback runs inside the call.
        unsafe {
            let dc = CreateCompatibleDC(None);
            EnumFontFamiliesExW(dc, &look, Some(found), LPARAM(&mut seen as *mut bool as isize), 0);
            let _ = DeleteDC(dc);
        }
        seen.then(|| {
            MADE.with_borrow_mut(|made| {
                let new = (family.to_string(), weight);
                let at = made.iter().position(|f| *f == new).unwrap_or_else(|| {
                    made.push(new);
                    made.len() - 1
                });
                FIRST_MADE + at as i32
            })
        })
    }

    pub fn measure(text: &str, size: f32, font: i32) -> f32 {
        let made = made();
        let (family, weight) = match made.get((font - FIRST_MADE) as usize) {
            Some((family, weight)) => (family.as_str(), *weight),
            None => FONTS.get(font as usize).map_or((FONTS[0].0, FONTS[0].1), |f| (f.0, f.1)),
        };
        let mut wide = SIZE::default();
        // SAFETY: everything made here is let go here.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let f = CreateFontW(-EM, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, 0, 0, &HSTRING::from(family));
            let before = SelectObject(dc, f);
            let letters: Vec<u16> = text.encode_utf16().collect();
            let _ = GetTextExtentPoint32W(dc, &letters, &mut wide);
            SelectObject(dc, before);
            let _ = DeleteObject(f);
            let _ = DeleteDC(dc);
        }
        wide.cx as f32 / EM as f32 * size / aspect()
    }
}

#[cfg(test)]
mod tests {
    use super::fake::drawn;
    use super::*;

    fn text(s: &str) -> Item {
        Item::Text { text: s.into(), x: 0.5, y: 0.5, size: 0.02, rgba: 0xFFFFFFFF, align: 0, font: 0 }
    }

    fn start() -> impl Drop {
        let turn = crate::one_test_at_a_time();
        clear();
        drawn();
        frame(1_000, None);
        turn
    }

    /// One frame of 33 ms in which `script` runs.
    fn tick(script: impl FnOnce()) -> Vec<Item> {
        let now = state().now + 33;
        frame(now, None);
        script();
        end();
        drawn()
    }

    /// What is shown `ms` after the last frame began while the main loop has not come to its end.
    fn meanwhile(ms: u64) -> Vec<Item> {
        let now = state().now + ms;
        again(now);
        drawn()
    }

    fn menu(page: &str, way: f32, s: &str) {
        enter("menu", (-0.02, 0.0), page, way);
        draw(text(s));
        leave();
    }

    /// The x and the alpha of the text `s`, when it is on the screen.
    fn seen(items: &[Item], s: &str) -> Option<(f32, u32)> {
        items.iter().find_map(|i| match i {
            Item::Text { text, x, rgba, .. } if text == s => Some((*x, rgba & 0xFF)),
            _ => None,
        })
    }

    #[test]
    fn outside_of_groups_nothing_changes() {
        let _turn = start();
        assert_eq!(tick(|| draw(text("score"))), [text("score")]);
        assert_eq!(tick(|| {}), []);
    }

    #[test]
    fn the_picture_stays_while_the_main_loop_waits() {
        let _turn = start();
        let frame = || {
            tick(|| {
                draw(text("score"));
                on_phone(|| draw(text("on the phone")));
                menu("", 0.0, "row");
            })
        };
        let mut whole = frame();
        for _ in 0..12 {
            assert_eq!(meanwhile(0), [], "the main loop has drawn it in this tick itself");
            whole = frame();
        }
        whole.retain(|i| *i != text("on the phone"));
        assert_eq!((meanwhile(0), whole.len()), (vec![], 2));
        for ms in [16, 33, 1_000, 6_000] {
            assert_eq!(meanwhile(ms), whole, "{ms}");
        }
        assert_eq!(meanwhile(60_000), [], "nobody comes back any more");
        frame();
        assert_eq!(meanwhile(0), []);
        assert_eq!(meanwhile(16), whole);
        clear();
        assert_eq!(meanwhile(33), [], "these scripts are gone");
    }

    #[test]
    fn a_wait_in_the_middle_of_a_picture_leaves_no_gap_in_it() {
        let _turn = start();
        let some = |names: &[&str]| names.iter().for_each(|s| draw(text(s)));
        let texts = |names: &[&str]| names.iter().map(|s| text(s)).collect::<Vec<_>>();
        tick(|| some(&["a", "b", "c"]));
        meanwhile(0);
        let now = state().now + 33;
        frame(now, None);
        some(&["a"]);
        assert_eq!(drawn(), texts(&["a"]));
        assert_eq!(meanwhile(0), texts(&["b", "c"]), "the rest is as it was");
        assert_eq!(meanwhile(16), texts(&["a", "b", "c"]), "a new tick begins with nothing");
        some(&["b", "new"]);
        end();
        assert_eq!(drawn(), texts(&["b", "new"]));
        assert_eq!(meanwhile(33), texts(&["a"]), "its beginning was drawn before the wait");
        assert_eq!(meanwhile(50), texts(&["a", "b", "new"]));
    }

    #[test]
    fn what_hangs_over_somebody_does_not_stay_in_the_air() {
        let _turn = start();
        tick(|| {
            name_tag((0.5, 0.5), "Ali".into(), 1.0, 1.0);
            health((0.3, 0.3), 0.07, 0.5, 1.0);
            draw(text("score"));
        });
        meanwhile(0);
        assert_eq!(meanwhile(66).len(), 8, "a short wait is not seen");
        assert_eq!(meanwhile(400), [text("score")]);
    }

    #[test]
    fn a_menu_that_is_still_seen_still_has_its_keys() {
        let _turn = start();
        let kept = |ms| {
            meanwhile(ms);
            fake::kept().map(|k| (k.keys().collect::<Vec<_>>(), k.input))
        };
        let open = || {
            tick(|| {
                [0x0D, 0x1B, 0xFF, 256, -1].into_iter().for_each(keeps_key);
                keeps_input(4);
                keeps_input(8);
            })
        };
        open();
        assert_eq!(kept(0), None, "in this tick the main loop has seen to it");
        for ms in [16, 33, 6_000] {
            assert_eq!(kept(ms), Some((vec![0x0D, 0x1B, 0xFF], 12)), "{ms}");
        }
        assert_eq!(kept(60_000), None, "nothing is seen of it any more");
        // In the middle of a frame it is the last whole one that counts.
        open();
        kept(0);
        let now = state().now + 33;
        frame(now, None);
        assert_eq!(kept(0), Some((vec![0x0D, 0x1B, 0xFF], 12)));
        end();
        assert_eq!((kept(0), kept(16)), (None, None), "it is closed");
        open();
        clear();
        assert_eq!(kept(33), None, "these scripts are gone");
    }

    #[test]
    fn a_menu_on_its_way_out_does_not_stand_still_in_it() {
        let _turn = start();
        for _ in 0..12 {
            tick(|| menu("", 0.0, "row"));
        }
        let going = tick(|| draw(text("score")));
        assert!(seen(&going, "row").is_some_and(|(_, alpha)| alpha > 100), "{going:?}");
        meanwhile(0);
        assert!(seen(&meanwhile(33), "row").is_some(), "a short wait is not seen");
        assert_eq!(meanwhile(400), [text("score")]);
        assert!(seen(&tick(|| draw(text("score"))), "row").is_some(), "and then it goes on");
    }

    #[test]
    fn a_menu_slides_in_and_stands_still() {
        let _turn = start();
        let mut last = (0.0, 0);
        for i in 0..12 {
            let at = seen(&tick(|| menu("", 0.0, "row")), "row").expect("it is drawn from the first frame on");
            assert!(at.0 >= last.0 && at.1 >= last.1, "{i}: {last:?} {at:?}");
            assert!(i > 0 || (at.0 < 0.5 && at.1 < 255), "{at:?}");
            last = at;
        }
        assert_eq!(last, (0.5, 255), "exactly where the script put it");
    }

    #[test]
    fn a_menu_nobody_draws_fades_and_is_gone() {
        let _turn = start();
        for _ in 0..12 {
            tick(|| menu("", 0.0, "row"));
        }
        let going: Vec<_> = (0..6).map(|_| seen(&tick(|| {}), "row").map_or(0, |(_, a)| a)).collect();
        assert!(going[0] > 0 && going[0] < 255 && going.windows(2).all(|w| w[1] <= w[0]), "{going:?}");
        assert_eq!(going[5], 0);
        assert!(state().groups.is_empty());
    }

    #[test]
    fn it_comes_back_from_where_it_was() {
        let _turn = start();
        for _ in 0..12 {
            tick(|| menu("", 0.0, "row"));
        }
        let left = seen(&tick(|| {}), "row").unwrap().1;
        let back = seen(&tick(|| menu("", 0.0, "row")), "row").unwrap().1;
        assert!(back >= left, "one frame without it is no flicker: {left} {back}");
    }

    #[test]
    fn a_page_pushes_the_other_aside() {
        let _turn = start();
        for _ in 0..12 {
            tick(|| menu("one", 1.0, "first"));
        }
        let turning = tick(|| menu("two", 1.0, "second"));
        let (old, new) = (seen(&turning, "first").unwrap(), seen(&turning, "second").unwrap());
        assert!(old.0 < 0.5 && old.1 < 255, "{old:?}");
        assert!(new.0 > 0.5 && new.1 < 255, "{new:?}");
        let mut last = turning;
        for _ in 0..8 {
            last = tick(|| menu("two", 1.0, "second"));
        }
        assert_eq!(last, [text("second")]);
        // And back the other way.
        let turning = tick(|| menu("one", -1.0, "first"));
        assert!(seen(&turning, "second").unwrap().0 > 0.5 && seen(&turning, "first").unwrap().0 < 0.5);
    }

    #[test]
    fn a_long_frame_swallows_no_movement() {
        let _turn = start();
        let now = state().now + 400;
        frame(now, None);
        menu("", 0.0, "row");
        end();
        assert!(seen(&drawn(), "row").unwrap().1 < 200);
    }

    #[test]
    fn groups_nest_and_a_failed_script_leaves_none_open() {
        let _turn = start();
        let both = || {
            enter("menu", (0.0, 0.0), "", 0.0);
            draw(text("frame"));
            enter("body", (0.0, 0.0), "", 0.0);
            draw(text("row"));
            leave();
            draw(text("hints"));
            leave();
        };
        for _ in 0..12 {
            tick(both);
        }
        assert_eq!(tick(both), [text("frame"), text("row"), text("hints")]);
        // They go together, each once.
        let going = tick(|| {});
        assert_eq!(going.len(), 3, "{going:?}");
        assert_eq!(seen(&going, "row"), seen(&going, "frame"));
        // The inner one alone.
        tick(both);
        let alone = tick(|| {
            enter("menu", (0.0, 0.0), "", 0.0);
            draw(text("frame"));
            leave();
        });
        assert!(alone.len() == 2 && seen(&alone, "row").unwrap().1 < seen(&alone, "frame").unwrap().1, "{alone:?}");
        let after = tick(|| {
            enter("menu", (0.0, 0.0), "", 0.0);
            draw(text("frame"));
            settle();
            draw(text("another script"));
        });
        assert_eq!(seen(&after, "another script"), Some((0.5, 255)));
        assert!(state().open.is_empty());
    }

    #[test]
    fn a_turning_page_takes_along_what_is_in_it() {
        let _turn = start();
        let view = |page: &str, rows: &str| {
            enter("view", (0.0, 0.0), page, 1.0);
            enter(rows, (0.0, 0.0), "", 0.0);
            draw(text(rows));
            leave();
            leave();
        };
        for _ in 0..12 {
            tick(|| view("main", "friends"));
        }
        for frame in 0..8 {
            let now = tick(|| view("servers", "servers"));
            let old: Vec<_> = now.iter().filter(|i| matches!(i, Item::Text { text, .. } if text == "friends")).collect();
            assert!(old.len() <= 1, "{frame}: they stand still over the new page: {old:?}");
            assert_eq!(old.is_empty(), frame > 4, "{frame}");
        }
        assert_eq!(tick(|| view("servers", "servers")), [text("servers")]);
    }

    #[test]
    fn the_phone_goes_with_its_owner() {
        let _turn = start();
        let page = || on_phone(|| menu("", 0.0, "app"));
        for _ in 0..3 {
            assert!(seen(&tick(page), "app").is_some());
        }
        assert_eq!(tick(|| {}), [], "nothing of the phone's screen is left on the game's");
    }

    #[test]
    fn a_fade_covers_its_shape_without_gaps() {
        let area = |xy: &[f32]| {
            let p: Vec<_> = xy.chunks_exact(2).collect();
            (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f32>().abs() / 2.0
        };
        let sum = |all: &[Item]| -> f32 {
            all.iter()
                .map(|i| match i {
                    Item::Poly { xy, .. } => area(xy),
                    Item::Gradient { at, .. } => at[2] * at[3],
                    other => panic!("{other:?}"),
                })
                .sum()
        };
        // On whole pixels of the window, as they are drawn.
        let bar = [400.0 / 1920.0, 0.1, 0.6, 0.1, 1130.0 / 1920.0, 0.2, 370.0 / 1920.0, 0.2];
        let sunset = [0xD9486AFF, 0xFF7F5CFF, 0xFFD98AFF];
        let solid = pieces(&bar, &sunset, WINDOW);
        assert!(solid.len() < 28, "{} calls for one bar", solid.len());
        assert!(matches!(&solid[0], Item::Poly { xy, rgba: 0xFF7F5CFF } if area(xy) > 0.99 * area(&bar)), "something under all of it");
        assert!((sum(&solid[1..]) - area(&bar)).abs() < 1e-5);
        let boxes: Vec<_> = solid.iter().filter_map(|i| match i {
            Item::Gradient { at, from, to, .. } => Some((at[0], at[0] + at[2], *from, *to)),
            _ => None,
        }).collect();
        assert_eq!(boxes.len(), 2, "one for each half of the sunset");
        assert_eq!((boxes[0].1, boxes[0].3), (boxes[1].0, boxes[1].2), "they meet in the same colour");
        let through = pieces(&bar, &[0xD9486A80, 0xFFD98A80], WINDOW);
        assert!((sum(&through) - area(&bar)).abs() < 1e-5, "side by side");
        // A cut corner, and what is no shape.
        let plate = [0.1, 0.2, 0.12, 0.1, 0.5, 0.1, 0.5, 0.3, 0.1, 0.3];
        assert!((sum(&pieces(&plate, &sunset, WINDOW)[1..]) - area(&plate)).abs() < 2e-4);
        assert!(pieces(&bar, &[], WINDOW).is_empty() && pieces(&bar[..4], &[1], WINDOW).is_empty());
        assert!(pieces(&bar, &[0x112233FF], WINDOW).iter().all(|i| matches!(i, Item::Poly { rgba: 0x112233FF, .. }
            | Item::Gradient { from: 0x112233FF, to: 0x112233FF, .. })));
    }

    #[test]
    fn a_name_tag_fits_its_text_and_fades_away() {
        let _turn = start();
        let wide = |items: &[Item]| match &items[0] {
            Item::Poly { xy, rgba } => (xy[2] - xy[6], rgba & 0xFF),
            other => panic!("{other:?}"),
        };
        let short = tick(|| name_tag((0.5, 0.5), "Ali".into(), 1.0, 1.0));
        let long = tick(|| name_tag((0.5, 0.5), "a player with a rather long name | 42 ms".into(), 0.2, 0.5));
        assert_eq!(short.len(), 4);
        assert!(wide(&long).0 > wide(&short).0 && wide(&long).1 < wide(&short).1);
        assert_eq!(tick(|| name_tag((0.5, 0.5), "Ali".into(), 1.0, -0.2)), []);
        assert_eq!(tick(|| name_tag((0.5, 0.5), "Ali".into(), f32::NAN, 1.0)).len(), 3, "no health, no bar in the groove");
    }

    #[test]
    fn nothing_is_drawn_over_the_loading_screen() {
        let _turn = start();
        crate::cover::pretend(true);
        let hidden = tick(|| menu("", 0.0, "row"));
        crate::cover::pretend(false);
        assert_eq!(hidden, []);
        assert_eq!(tick(|| draw(text("row"))).len(), 1);
    }
}
