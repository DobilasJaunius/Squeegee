//! Widgets on the desktop: clock, how busy the computer is, the programs that use the most, calendar, music, disks.
//! A process of its own, which the first bar starts and which ends with it. Its windows lie right on the desktop, below every
//! other one, so there is only the desktop behind the glass and it is drawn again only when an icon or the wallpaper changes.
//! A new widget needs a line in `KINDS`, a setting, a size and a `draw`; glass, colours and shadows come with pen.rs.
use crate::config::Config;
use crate::glass::{self, Image, On, Rect};
use crate::pen::{self, Masks, PAD, Spot, Theme};
use crate::usage::{Brief, Sampler};
use crate::win::{self, Monitor, Surface};
use crate::{CONFIG_CHANGED, DOCK, dates, quick, system};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Instant, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// The window without a picture that hears about changes.
pub const HOST: PCWSTR = w!("SqueegeeWidgets");
const CLASS: PCWSTR = w!("SqueegeeWidget");
const AGAIN: usize = 2; // timer: screens or wallpaper have changed, and may still be changing
const LOOK: usize = 4; // timer: something on the desktop has changed
const FADE: usize = 5; // timer: a new wallpaper has faded in
const LIFT: usize = 3; // timer: another window came to the front, maybe the desktop itself
const W: f32 = 300.0;
const RADIUS: f32 = 26.0;
const EDGE: f32 = 20.0; // free at the sides of the screen
const GAP: f32 = 12.0; // between two widgets
const FOOT: f32 = 84.0; // for the dock

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind { Clock, Load, Hogs, Calendar, Music, Drives }
/// In the order they are arranged in, with the name in the file and the setting that switches it on.
const KINDS: [(Kind, &str, fn(&mut Config) -> &mut i32); 6] = [(Kind::Clock, "clock", |c| &mut c.clock), (Kind::Load, "load", |c| &mut c.load), (Kind::Hogs, "hogs", |c| &mut c.hogs),
    (Kind::Calendar, "calendar", |c| &mut c.calendar), (Kind::Music, "music", |c| &mut c.music), (Kind::Drives, "drives", |c| &mut c.drives)];
const OWN: i32 = 4; // widget_layout: where the user dragged them

/// Whole sets to start from, for the settings page: name, and what they set.
pub const TEMPLATES: [(&str, &[(&str, i32)]); 5] = [
    ("Side panel", &[("widget_layout", 0), ("widget_back", 1), ("widget_size", 100), ("clock", 1), ("load", 1), ("hogs", 1), ("calendar", 1), ("music", 1), ("drives", 0)]),
    ("Top row", &[("widget_layout", 2), ("widget_back", 1), ("widget_size", 90), ("clock", 1), ("load", 1), ("hogs", 0), ("calendar", 0), ("music", 1), ("drives", 0)]),
    ("Only a clock", &[("widget_layout", 3), ("widget_back", 0), ("widget_size", 170), ("clock", 1), ("load", 0), ("hogs", 0), ("calendar", 0), ("music", 0), ("drives", 0)]),
    ("Monitoring", &[("widget_layout", 1), ("widget_back", 1), ("widget_size", 100), ("clock", 0), ("load", 1), ("hogs", 2), ("calendar", 0), ("music", 0), ("drives", 1)]),
    ("Everything", &[("widget_layout", 3), ("widget_back", 1), ("widget_size", 100), ("clock", 3), ("load", 1), ("hogs", 1), ("calendar", 1), ("music", 1), ("drives", 1)]),
];

#[derive(Clone, PartialEq, Debug)]
enum Act { Tasks, Row(usize), Sort(i32), Month(i32), Media(quick::Job) }
type Pen<'a> = pen::Pen<'a, Act>;

struct Widget {
    kind: Kind,
    hwnd: HWND,
    out: Surface,
    spot: Spot,
    under: u64, // tells whether the desktop below it has changed
    glass: Image,
    shade: f32,
    shown: String, // what is on it, to see when it has to be drawn again
    zones: Vec<(Rect, Act)>,
    masks: Masks,
}

struct Desk {
    host: HWND,
    config: Config,
    theme: Theme,
    all: Vec<Widget>,
    now: Brief,
    sampler: Sampler,
    beat: u32,
    faces: HashMap<String, (String, Option<Image>)>, // name and icon of the programs in the list, by path
    disks: Vec<system::Drive>,
    month: i32, // months away from today
    hot: Option<Act>,
    press: Option<(HWND, (i32, i32), bool)>, // which widget the button went down on, where, and whether it is being moved
    walls: Vec<(Monitor, Image)>, // while one is moved
    stamp: Option<SystemTime>,
    stale: bool, // the desktop may look different now
    icons: (HWND, HWINEVENTHOOK), // their window, and what tells about them
}

thread_local!(static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) });

// ---- places

fn size(kind: Kind, c: &Config, disks: usize) -> (f32, f32) {
    (W, match kind {
        Kind::Clock => if c.clock == 3 { 236.0 } else { 128.0 },
        Kind::Load => 150.0,
        Kind::Hogs => 226.0,
        Kind::Calendar => 268.0,
        Kind::Music => 92.0,
        Kind::Drives => 24.0 + disks.max(1) as f32 * 46.0,
    })
}

/// Top left corners for things of these sizes on a screen `w` by `h`, all in DIPs. `first` is the clock.
fn arrange(layout: i32, (w, h): (f32, f32), sizes: &[(f32, f32)], first: bool) -> Vec<(f32, f32)> {
    let mut at = vec![];
    if layout < 2 || layout == OWN {
        let (mut x, mut y, mut wide) = (EDGE, EDGE, 0f32);
        for s in sizes {
            if y > EDGE && y + s.1 > h - FOOT {
                (x, y, wide) = (x + wide + GAP, EDGE, 0.0);
            }
            at.push((if layout == 1 { x } else { w - x - s.0 }, y));
            y += s.1 + GAP;
            wide = wide.max(s.0);
        }
        return at;
    }
    let mut top = EDGE;
    let mut rest = sizes;
    if layout == 3 && first && !sizes.is_empty() {
        let s = sizes[0];
        let y = (h * if sizes.len() == 1 { 0.36 } else { 0.24 } - s.1 / 2.0).max(EDGE);
        at.push(((w - s.0) / 2.0, y));
        (top, rest) = (y + s.1 + 2.0 * GAP, &sizes[1..]);
    }
    while !rest.is_empty() {
        let mut wide = -GAP;
        let n = rest.iter().take_while(|s| { wide += s.0 + GAP; wide <= w - 2.0 * EDGE }).count().max(1);
        let row = &rest[..n];
        let mut x = (w - row.iter().map(|s| s.0 + GAP).sum::<f32>() + GAP) / 2.0;
        for s in row {
            at.push((x, top));
            x += s.0 + GAP;
        }
        top += row.iter().fold(0f32, |a, s| a.max(s.1)) + GAP;
        rest = &rest[n..];
    }
    at
}

/// Where a moved widget comes to lie: it clings to the others and to the sides of the screen once it is `near`.
fn cling(r: Rect, others: &[Rect], area: Rect, edge: f32, gap: f32, near: f32) -> (f32, f32) {
    let best = |v: f32, long: f32, from: f32, all: f32, spans: Vec<(f32, f32)>| {
        let mut to = vec![from + edge, from + all - edge - long, from + (all - long) / 2.0];
        to.extend(spans.into_iter().flat_map(|(a, l)| [a, a + l - long, a + l + gap, a - gap - long]));
        to.into_iter().map(|t| (t, (t - v).abs())).filter(|t| t.1 < near).min_by(|a, b| a.1.total_cmp(&b.1)).map_or(v, |t| t.0)
    };
    (best(r.x, r.w, area.x, area.w, others.iter().map(|o| (o.x, o.w)).collect()), best(r.y, r.h, area.y, area.h, others.iter().map(|o| (o.y, o.h)).collect()))
}

fn file() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-widgets.txt")
}

/// The places the user chose: name, screen, and how far from its corner in DIPs.
fn places(text: &str) -> Vec<(String, String, (f32, f32))> {
    text.lines().filter_map(|l| {
        let mut p = l.split('\t');
        let (name, screen) = (p.next()?.to_string(), p.next()?.to_string());
        let mut number = || p.next()?.trim().parse::<f32>().ok().filter(|v| v.is_finite());
        Some((name, screen, (number()?, number()?)))
    }).collect()
}

fn spots(c: &Config, disks: usize, kept: &[(String, String, (f32, f32))]) -> Vec<(Kind, Spot)> {
    let all = win::monitors();
    let Some(main) = all.iter().find(|m| m.main).or(all.first()) else { return vec![] };
    let mut c2 = c.clone();
    let kinds: Vec<_> = KINDS.iter().filter(|k| *(k.2)(&mut c2) > 0).collect();
    let much = c.widget_size as f32 / 100.0;
    let sizes: Vec<_> = kinds.iter().map(|k| size(k.0, c, disks)).collect();
    let s = main.scale * much;
    let free = arrange(c.widget_layout, (main.size().0 as f32 / s, main.size().1 as f32 / s), &sizes, c.clock > 0);
    kinds.iter().zip(sizes).zip(free).map(|((k, size), at)| {
        let own = kept.iter().find(|p| c.widget_layout == OWN && p.0 == k.1).and_then(|p| Some((all.iter().find(|m| m.name == p.1)?, p.2)));
        let (m, at) = own.map_or((main, (at.0 * much, at.1 * much)), |o| o);
        let (scale, a) = (m.scale * much, m.area);
        // never out of reach, whatever has become of the screen
        let x = (a.left as f32 + at.0 * m.scale).min(a.right as f32 - size.0 * scale).max(a.left as f32);
        let y = (a.top as f32 + at.1 * m.scale).min(a.bottom as f32 - size.1 * scale).max(a.top as f32);
        (k.0, Spot { at: ((x - PAD * scale) as i32, (y - PAD * scale) as i32), size, radius: RADIUS, scale })
    }).collect()
}

/// The desktop of a screen with its icons, at half its size, which is enough behind blurred glass.
fn wall(m: &Monitor) -> Image {
    win::desk(m.area, 2).unwrap_or_else(|| win::wallpaper(m.area, 2, m.size().1 / 2))
}

fn print(i: &Image) -> u64 {
    let mut h = DefaultHasher::new();
    i.px.hash(&mut h);
    h.finish()
}

fn crop(m: &Monitor, wall: &Image, p: Spot) -> Image {
    let (w, h) = p.canvas();
    wall.crop((p.at.0 - m.area.left).div_euclid(2), (p.at.1 - m.area.top).div_euclid(2), (w / 2).max(1), (h / 2).max(1))
}

fn middle(p: Spot) -> (i32, i32) {
    let (w, h) = p.canvas();
    (p.at.0 + w / 2, p.at.1 + h / 2)
}

// ---- what is on them

/// The same for every widget. `glass` is what it lies on.
fn paint(d: &Desk, kind: Kind, spot: Spot, glass: &Image, shade: f32, masks: &mut Masks) -> (Image, Vec<(Rect, Act)>) {
    let mut img = glass.clone();
    if d.config.widget_back == 0 {
        img = Image::new(glass.w, glass.h);
        img.fill(spot.rect(), spot.radius * spot.scale, [0, 0, 0, 1]); // so that it can be taken hold of
    }
    if masks.len() > 300 { masks.clear() } // a clock makes new ones all day long
    let (pad, clip) = (PAD * spot.scale, Rect { x: 0.0, y: 0.0, w: img.w as f32, h: img.h as f32 });
    let mut p = Pen { img, at: (pad, pad), win: (0.0, 0.0), s: spot.scale, ink: glass::ink(shade), plate: false, hot: &d.hot, masks, zones: vec![], clip, pieces: vec![], skip: false,
        shadow: d.theme.shadow || d.config.widget_back == 0 };
    match kind {
        Kind::Clock => clock(d, &mut p, spot.size),
        Kind::Load => load(d, &mut p),
        Kind::Hogs => hogs(d, &mut p),
        Kind::Calendar => calendar(d, &mut p),
        Kind::Music => music(&mut p, spot.size.1),
        Kind::Drives => drives(d, &mut p),
    }
    (p.img, p.zones)
}

/// Says in a few letters what a widget shows now. Drawn again only when that changes.
fn content(d: &Desk, kind: Kind) -> String {
    let t = dates::now();
    let n = &d.now;
    match kind {
        Kind::Clock if d.config.clock == 1 => win::status().time,
        Kind::Clock => format!("{}:{}:{}", t.wHour, t.wMinute, t.wSecond),
        Kind::Load => format!("{:.0} {:.0} {:.0} {:.0} {}", n.cpu, share(n) * 100.0, n.gpu, n.disk, traffic(n)),
        Kind::Hogs => format!("{:?}", listed(d)),
        Kind::Calendar => format!("{} {} {}", t.wMonth, t.wDay, d.month),
        Kind::Music => quick::state().media.map_or(String::new(), |m| format!("{} {} {} {}", m.title, m.artist, m.playing, m.cover.map_or(0, |c| Arc::as_ptr(&c) as usize))),
        Kind::Drives => d.disks.iter().map(|d| format!("{} {}", d.name, system::size(d.total - d.used))).collect(),
    }
}

fn clock(d: &Desk, p: &mut Pen, (w, h): (f32, f32)) {
    let t = dates::now();
    let date = dates::format(t.wYear as i32, t.wMonth as i32, t.wDay as i32, "dddd, d MMMM");
    if d.config.clock < 3 {
        let time = win::status().time;
        let small = if d.config.clock == 2 { format!("{:02}", t.wSecond) } else { String::new() };
        let wide = p.mask(&time, 60.0, 600, 0.0).0.w as f32 / p.s;
        let more = if small.is_empty() { 0.0 } else { 34.0 };
        let x = (w - wide - more) / 2.0;
        p.text(x, 50.0, &time, 60.0, 600, 0.0, false);
        if more > 0.0 { p.text(x + wide + 6.0, 64.0, &small, 22.0, 500, 0.0, true); }
        return p.center(w / 2.0, 100.0, &date, 15.0, 500, w - 30.0);
    }
    let (cx, cy, r) = (w / 2.0, (h - 26.0) / 2.0 + 4.0, 92.0);
    let on = |turn: f32, far: f32| { let (s, c) = (turn * std::f32::consts::TAU).sin_cos(); (cx + s * far, cy - c * far) };
    for i in 0..60 {
        let (long, thick, alpha) = if i % 15 == 0 { (12.0, 3.0, 230) } else if i % 5 == 0 { (8.0, 2.2, 170) } else { (3.0, 1.2, 90) };
        let turn = i as f32 / 60.0;
        p.line(on(turn, r), on(turn, r - long), thick, On::Text, alpha);
    }
    let (s, m) = (t.wSecond as f32 / 60.0, (t.wMinute as f32 + t.wSecond as f32 / 60.0) / 60.0);
    p.line(on(0.0, 0.0), on((t.wHour as f32 % 12.0 + m) / 12.0, 50.0), 6.0, On::Text, 245);
    p.line(on(0.0, 0.0), on(m, 74.0), 4.0, On::Text, 245);
    p.line(on(s, -14.0), on(s, 80.0), 1.8, On::Icon, 255);
    p.fill(Rect { x: cx - 5.0, y: cy - 5.0, w: 10.0, h: 10.0 }, 5.0, 255);
    p.center(cx, h - 20.0, &date, 14.0, 500, w - 30.0);
}

fn share(n: &Brief) -> f32 {
    n.memory.0 as f32 / n.memory.1.max(1) as f32
}

fn traffic(n: &Brief) -> String {
    format!("\u{2193} {}   \u{2191} {}", crate::usage::speed(n.down), crate::usage::speed(n.up))
}

fn load(d: &Desk, p: &mut Pen) {
    let n = &d.now;
    let cell = (W - 24.0) / 4.0;
    p.zone(Rect { x: 6.0, y: 6.0, w: W - 12.0, h: 138.0 }, RADIUS - 6.0, Act::Tasks);
    for (i, (name, v)) in [("CPU", n.cpu / 100.0), ("Memory", share(n)), ("GPU", n.gpu / 100.0), ("Disk", n.disk / 100.0)].into_iter().enumerate() {
        let x = 12.0 + cell * (i as f32 + 0.5);
        p.dial(x, 46.0, 24.0, 5.0, v);
        p.center(x, 46.0, &format!("{:.0}", v * 100.0), 14.0, 600, 0.0);
        p.center(x, 86.0, name, 12.0, 500, cell);
    }
    p.groove(Rect { x: 18.0, y: 103.0, w: W - 36.0, h: 1.0 });
    p.text(20.0, 123.0, &format!("{:.1} of {:.0} GB", n.memory.0 as f64 / (1u64 << 30) as f64, n.memory.1 as f64 / (1u64 << 30) as f64), 12.0, 500, 110.0, false);
    p.right(W - 20.0, 123.0, &traffic(n), 12.0, 500, true);
}

/// The five on the list: name, path, processor and memory as text.
fn listed(d: &Desk) -> Vec<(String, String, String, String)> {
    let mut v: Vec<_> = d.now.apps.iter().collect();
    if d.config.hogs == 2 { v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem))) } else { v.sort_by_key(|a| std::cmp::Reverse(a.mem)) }
    v.into_iter().take(5).map(|a| (d.faces.get(&a.path).map_or_else(|| a.name.clone(), |f| f.0.clone()), a.path.clone(), format!("{:.0}%", a.cpu), system::size(a.mem))).collect()
}

fn hogs(d: &Desk, p: &mut Pen) {
    let (cpu, mem) = (W - 100.0, W - 20.0);
    p.text(20.0, 22.0, "Using the most", 13.0, 600, 130.0, false);
    for (x, w, name, by) in [(cpu, 48.0, "CPU", 2), (mem, 66.0, "Memory", 1)] {
        p.zone(Rect { x: x - w + 6.0, y: 10.0, w, h: 24.0 }, 12.0, Act::Sort(by));
        p.right(x, 22.0, name, 12.0, if d.config.hogs == by { 700 } else { 400 }, d.config.hogs != by);
    }
    p.groove(Rect { x: 18.0, y: 38.0, w: W - 36.0, h: 1.0 });
    for (i, (name, path, c, m)) in listed(d).into_iter().enumerate() {
        let y = 60.0 + i as f32 * 34.0;
        p.zone(Rect { x: 10.0, y: y - 16.0, w: W - 20.0, h: 32.0 }, 14.0, Act::Row(i));
        if let Some((_, Some(icon))) = d.faces.get(&path) { p.image(32.0, y, icon, 22.0) }
        p.text(52.0, y, &name, 13.0, 500, 108.0, false);
        p.right(cpu, y, &c, 12.5, 500, d.config.hogs != 2);
        p.right(mem, y, &m, 12.5, 500, d.config.hogs == 2);
    }
}

fn calendar(d: &Desk, p: &mut Pen) {
    let t = dates::now();
    let (year, month) = dates::add_months(t.wYear as i32, t.wMonth as i32, d.month);
    p.zone(Rect { x: 12.0, y: 10.0, w: W - 96.0, h: 28.0 }, 14.0, Act::Month(0));
    p.text(20.0, 24.0, &dates::format(year, month, 1, "MMMM yyyy"), 14.0, 600, W - 110.0, false);
    for (x, c, by) in [(W - 60.0, '\u{E76B}', -1), (W - 28.0, '\u{E76C}', 1)] {
        p.button(Rect { x: x - 13.0, y: 11.0, w: 26.0, h: 26.0 }, 13.0, Act::Month(by));
        p.glyph(x, 24.0, c, 10.0);
    }
    p.month((12.0, 54.0), W - 24.0, 32.0, (year, month));
}

fn music(p: &mut Pen, h: f32) {
    let Some(m) = quick::state().media else {
        p.glyph(38.0, h / 2.0, '\u{E8D6}', 22.0);
        p.text(68.0, h / 2.0, "Nothing is playing", 13.5, 500, W - 90.0, true);
        return;
    };
    if let Some(c) = &m.cover { p.image(46.0, h / 2.0, c, 60.0) } else { p.glyph(46.0, h / 2.0, '\u{E8D6}', 26.0) }
    p.text(88.0, 23.0, &m.title, 13.5, 600, W - 106.0, false);
    p.text(88.0, 41.0, &m.artist, 12.0, 400, W - 106.0, true);
    for (i, (c, job)) in [('\u{E892}', quick::Job::Previous), (if m.playing { '\u{E769}' } else { '\u{E768}' }, quick::Job::PlayPause), ('\u{E893}', quick::Job::Next)].into_iter().enumerate() {
        let x = 102.0 + i as f32 * 38.0;
        p.button(Rect { x: x - 14.0, y: 54.0, w: 28.0, h: 28.0 }, 14.0, Act::Media(job));
        p.glyph(x, 68.0, c, 12.0);
    }
}

fn drives(d: &Desk, p: &mut Pen) {
    for (i, one) in d.disks.iter().enumerate() {
        let y = 28.0 + i as f32 * 46.0;
        p.text(20.0, y, &one.name, 13.0, 500, 160.0, false);
        p.right(W - 20.0, y, &format!("{} free", system::size(one.total - one.used)), 12.0, 400, true);
        p.bar(Rect { x: 20.0, y: y + 13.0, w: W - 40.0, h: 7.0 }, one.used as f32 / one.total.max(1) as f32);
    }
}

// ---- the desk

impl Desk {
    fn draw(&mut self, i: usize) {
        let mut masks = std::mem::take(&mut self.all[i].masks);
        let w = &self.all[i];
        let (img, zones) = paint(self, w.kind, w.spot, &w.glass, w.shade, &mut masks);
        let shown = content(self, w.kind);
        let w = &mut self.all[i];
        (w.masks, w.zones, w.shown) = (masks, zones, shown);
        w.out.present(w.hwnd, &img, w.spot.at.0, w.spot.at.1);
    }

    /// Can any of it be seen? Five places are enough to tell.
    fn sees(&self, w: &Widget) -> bool {
        let r = w.spot.rect();
        [(0.5, 0.5), (0.1, 0.2), (0.9, 0.2), (0.1, 0.8), (0.9, 0.8)].iter().any(|(x, y)| unsafe {
            WindowFromPoint(POINT { x: w.spot.at.0 + (r.x + r.w * x) as i32, y: w.spot.at.1 + (r.y + r.h * y) as i32 }) == w.hwnd
        })
    }

    /// Once a second. Nothing is read or drawn for what lies below other windows.
    fn tick(&mut self) {
        if unsafe { FindWindowW(DOCK, None) }.is_err() {
            return unsafe { PostQuitMessage(0) };
        }
        if self.stamp != win::wallpaper_stamp() {
            self.arrange();
            unsafe { SetTimer(Some(self.host), FADE, 1500, None) }; // the new wallpaper fades in
        }
        self.listen();
        let seen: Vec<bool> = self.all.iter().map(|w| self.sees(w)).collect();
        self.stale |= self.beat % 60 == 59; // small pictures of files come late, and nobody tells
        if self.stale && seen.contains(&true) {
            self.look();
        }
        let any = |k: &[Kind]| self.all.iter().zip(&seen).any(|(w, s)| *s && k.contains(&w.kind));
        let (busy, music, disks) = (any(&[Kind::Load, Kind::Hogs]), any(&[Kind::Music]), any(&[Kind::Drives]));
        if busy && self.beat.is_multiple_of(2) {
            self.read();
        }
        if disks && self.beat.is_multiple_of(30) {
            self.disks = system::drives();
        }
        self.beat += 1;
        thread_local!(static PLAYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
        if PLAYS.replace(music) != music {
            quick::watch(false, music);
        }
        for (i, seen) in seen.into_iter().enumerate() {
            if seen && content(self, self.all[i].kind) != self.all[i].shown {
                self.draw(i);
            }
        }
    }

    /// Hears about the desktop icons, also after Explorer has started anew.
    fn listen(&mut self) {
        let icons = win::desktop_icons().unwrap_or_default();
        if icons == self.icons.0 {
            return;
        }
        unsafe {
            _ = UnhookWinEvent(self.icons.1);
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(icons, Some(&mut pid));
            let hook = if thread == 0 { HWINEVENTHOOK::default() } else { SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_NAMECHANGE, None, Some(icon_changed), pid, thread, WINEVENT_OUTOFCONTEXT) };
            self.icons = (icons, hook);
        }
        self.stale = true;
    }

    /// Makes the glass anew where the desktop below it looks different.
    fn look(&mut self) {
        if self.press.is_some() {
            return; // while one is being moved it has a picture of its own; `tick` comes back to this
        }
        self.stale = false;
        let mut walls: Vec<(Monitor, Image)> = vec![];
        for i in 0..self.all.len() {
            let spot = self.all[i].spot;
            let m = win::monitor_at(middle(spot));
            if !walls.iter().any(|w| w.0 == m) { walls.push((m.clone(), wall(&m))) }
            let back = crop(&m, &walls.iter().find(|w| w.0 == m).unwrap().1, spot);
            let under = print(&back);
            if under != self.all[i].under {
                let (glass, shade) = pen::plate(spot, back, &self.theme);
                let w = &mut self.all[i];
                (w.under, w.glass, w.shade) = (under, glass, shade);
                self.draw(i);
            }
        }
    }

    fn read(&mut self) {
        self.now = self.sampler.read();
        if self.config.hogs == 0 { return }
        if self.faces.len() > 60 { self.faces.clear() }
        for (_, path, ..) in listed(self) {
            self.faces.entry(path.clone()).or_insert_with(|| {
                let name = win::AppId { id: String::new(), exe: path.clone() }.name();
                let name = if path.ends_with("\\svchost.exe") { "Windows services" } else { name.trim() };
                (name.into(), win::icon(&path, 48))
            });
        }
    }

    /// Makes, moves and removes windows until they are what the settings say.
    fn arrange(&mut self) {
        self.config = Config::load();
        if self.config.widgets == 0 {
            return unsafe { PostQuitMessage(0) };
        }
        self.stamp = win::wallpaper_stamp();
        if self.config.drives == 1 { self.disks = system::drives() }
        self.theme = Theme::of(&self.config);
        let want = spots(&self.config, self.disks.len(), &places(&std::fs::read_to_string(file()).unwrap_or_default()));
        let mut old = std::mem::take(&mut self.all);
        let mut walls: Vec<(Monitor, Image)> = vec![];
        let (mut new, from) = (vec![], old.len());
        for (kind, spot) in want {
            let m = win::monitor_at(middle(spot));
            if !walls.iter().any(|w| w.0 == m) { walls.push((m.clone(), wall(&m))) }
            let back = crop(&m, &walls.iter().find(|w| w.0 == m).unwrap().1, spot);
            let under = print(&back);
            let (glass, shade) = pen::plate(spot, back, &self.theme);
            let out = Surface::new(glass.w, glass.h);
            let at = old.iter().position(|w| w.kind == kind);
            let hwnd = at.map_or_else(|| { let h = window(CLASS); new.push(h); h }, |i| old.remove(i).hwnd);
            self.all.push(Widget { kind, hwnd, out, spot, under, glass, shade, shown: String::new(), zones: vec![], masks: Masks::new() });
        }
        for i in 0..self.all.len() {
            if new.contains(&self.all[i].hwnd) {
                // comes in from nothing
                let w = &mut self.all[i];
                let empty = Image::new(w.glass.w, w.glass.h);
                w.out.present(w.hwnd, &empty, w.spot.at.0, w.spot.at.1);
                unsafe { _ = SetWindowPos(w.hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
            } else {
                self.draw(i);
            }
        }
        if new.is_empty() && old.is_empty() {
            return;
        }
        // pictures of the new ones, made before the fading starts
        let coming: Vec<(usize, Image)> = (0..self.all.len()).filter(|i| new.contains(&self.all[*i].hwnd)).map(|i| {
            let mut masks = Masks::new();
            let w = &self.all[i];
            (i, paint(self, w.kind, w.spot, &w.glass, w.shade, &mut masks).0)
        }).collect();
        let (start, long) = (Instant::now(), if from == 0 { 0.35 } else { 0.18 });
        loop {
            let t = (start.elapsed().as_secs_f32() / long).min(1.0);
            for (i, img) in &coming {
                let w = &mut self.all[*i];
                w.out.present_at(w.hwnd, img, w.spot.at.0, w.spot.at.1, (t * 255.0) as u8);
            }
            for w in &old {
                w.out.show(w.hwnd, w.spot.at.0, w.spot.at.1, ((1.0 - t) * 255.0) as u8);
            }
            if t >= 1.0 {
                break;
            }
            unsafe { _ = DwmFlush() };
        }
        old.iter().for_each(|w| unsafe { _ = DestroyWindow(w.hwnd) });
        for (i, _) in coming { self.draw(i) } // for the places that react to the mouse
    }

    fn at(&self, h: HWND, (x, y): (i32, i32)) -> Option<Act> {
        let (x, y) = (x as f32, y as f32);
        self.all.iter().find(|w| w.hwnd == h)?.zones.iter().rev().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).map(|z| z.1.clone())
    }

    fn touch(&mut self, hot: Option<Act>) {
        if hot != self.hot {
            let old = std::mem::replace(&mut self.hot, hot);
            for i in 0..self.all.len() {
                if self.all[i].zones.iter().any(|z| Some(&z.1) == old.as_ref() || Some(&z.1) == self.hot.as_ref()) { self.draw(i) }
            }
        }
    }

    /// The mouse is at this place on the screen with a widget in its hand, which it took at `grip`.
    fn carry(&mut self, h: HWND, mouse: (i32, i32), grip: (i32, i32)) {
        let Some(i) = self.all.iter().position(|w| w.hwnd == h) else { return };
        let m = win::monitor_at(mouse);
        if !self.walls.iter().any(|w| w.0 == m) { self.walls.push((m.clone(), wall(&m))) }
        let old = self.all[i].spot;
        let scale = m.scale * self.config.widget_size as f32 / 100.0;
        let k = scale / old.scale; // another screen may have another scale, and the grip stays below the mouse
        let grip = ((grip.0 as f32 * k) as i32, (grip.1 as f32 * k) as i32);
        let mut spot = Spot { at: (mouse.0 - grip.0, mouse.1 - grip.1), scale, ..old };
        let on = |p: Spot| { let r = p.rect(); Rect { x: p.at.0 as f32 + r.x, y: p.at.1 as f32 + r.y, ..r } };
        let others: Vec<Rect> = self.all.iter().filter(|w| w.hwnd != h).map(|w| on(w.spot)).collect();
        let a = m.area;
        let area = Rect { x: a.left as f32, y: a.top as f32, w: (a.right - a.left) as f32, h: (a.bottom - a.top) as f32 };
        let (x, y) = cling(on(spot), &others, area, EDGE * scale, GAP * scale, 9.0 * m.scale);
        spot.at = ((x - PAD * scale).round() as i32, (y - PAD * scale).round() as i32);
        if spot == old {
            return;
        }
        let back = crop(&m, &self.walls.iter().find(|w| w.0 == m).unwrap().1, spot);
        let under = print(&back);
        let (glass, shade) = pen::plate(spot, back, &self.theme);
        let w = &mut self.all[i];
        if (glass.w, glass.h) != (w.out.w, w.out.h) { w.out = Surface::new(glass.w, glass.h) }
        if k != 1.0 { self.press = Some((h, grip, true)) }
        (w.spot, w.under, w.glass, w.shade) = (spot, under, glass, shade);
        self.draw(i);
    }

    /// From now on they stay where they are now.
    fn keep(&mut self) {
        self.walls.clear();
        let line = |w: &Widget| {
            let (m, r) = (win::monitor_at(middle(w.spot)), w.spot.rect());
            let name = KINDS.iter().find(|k| k.0 == w.kind).unwrap().1;
            format!("{name}\t{}\t{:.1}\t{:.1}\n", m.name, ((w.spot.at.0 - m.area.left) as f32 + r.x) / m.scale, ((w.spot.at.1 - m.area.top) as f32 + r.y) / m.scale)
        };
        // those that are off now may come back to where they were
        let old = places(&std::fs::read_to_string(file()).unwrap_or_default());
        let off = old.iter().filter(|p| !self.all.iter().any(|w| KINDS.iter().any(|k| k.0 == w.kind && k.1 == p.0))).map(|p| format!("{}\t{}\t{}\t{}\n", p.0, p.1, p.2.0, p.2.1));
        if let Err(e) = std::fs::write(file(), self.all.iter().map(line).chain(off).collect::<String>()) {
            return win::note(&format!("could not save the places of the widgets: {e}"));
        }
        if self.config.widget_layout != OWN { change(|c| c.widget_layout = OWN) }
    }
}

/// Changes a setting and tells everyone, us too.
pub fn change(edit: impl FnOnce(&mut Config)) {
    let mut c = Config::load();
    edit(&mut c);
    if let Err(e) = c.save() {
        win::note(&format!("could not save the settings: {e}"));
    }
    win::tell_bars(CONFIG_CHANGED, 0);
}

/// Behind which window a widget has to lie to be right above the desktop. That is not always at the bottom: "Show desktop" does
/// not hide the windows, it puts the desktop in front of them. None if it is there already.
fn above_desktop(widget: HWND) -> Option<HWND> {
    unsafe {
        let Some(mut h) = win::desktop() else { return Some(HWND_BOTTOM) };
        while let Ok(above) = GetWindow(h, GW_HWNDPREV) {
            if above == widget {
                return None;
            }
            let mut class = [0u16; 32];
            let n = GetClassNameW(above, &mut class) as usize;
            if class[..n] != *CLASS.as_wide() {
                // behind one that is always on top it would be so too
                return Some(if GetWindowLongW(above, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as i32 != 0 { HWND_TOP } else { above });
            }
            h = above;
        }
        Some(HWND_TOP)
    }
}

extern "system" fn icon_changed(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    // many of these come at once; only the last one counts
    if let Some(host) = with(|d| (d.icons.0 == h).then_some(d.host)).flatten() {
        unsafe { SetTimer(Some(host), LOOK, 200, None) };
    }
}

extern "system" fn came_forward(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if let Some(host) = with(|d| d.host) {
        lift();
        unsafe { SetTimer(Some(host), LIFT, 60, None) }; // Windows may not be done yet
    }
}

fn lift() {
    // asked to move by hand, WM_WINDOWPOSCHANGING knows where to; it must not find the desk borrowed
    let all = with(|d| d.all.iter().map(|w| w.hwnd).collect::<Vec<_>>()).unwrap_or_default();
    for h in all {
        if above_desktop(h).is_some() { unsafe { _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) } }
    }
}

fn window(class: PCWSTR) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap().into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() });
        // with a name, so that live glass shows them like any other window; not in Alt+Tab, because of the tool window
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW, class, w!("Squeegee widget"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).unwrap_or_default()
    }
}

fn with<R>(f: impl FnOnce(&mut Desk) -> R) -> Option<R> {
    DESK.with(|d| d.try_borrow_mut().ok()?.as_mut().map(f))
}

fn menu(h: HWND) {
    let Some((kind, c)) = with(|d| Some((d.all.iter().find(|w| w.hwnd == h)?.kind, d.config.clone()))).flatten() else { return };
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, t: &str, icon| crate::menus::add(m, crate::menus::LAST, id, t, icon);
        if kind == Kind::Clock { add(4, "Next clock face", '\u{E823}') }
        if matches!(kind, Kind::Load | Kind::Hogs) { add(3, "Task Manager", '\u{E9D9}') }
        add(1, "Hide this one", '\u{ED1A}');
        _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        if c.widget_layout == OWN { add(5, "Arrange down the right side", '\u{E90D}') }
        add(2, "Widget settings", '\u{E713}');
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        _ = SetForegroundWindow(h); // or the menu will not close when clicking elsewhere
        let pick = TrackPopupMenu(m, TPM_RETURNCMD, p.x, p.y, None, h, None).0;
        _ = DestroyMenu(m);
        match pick {
            1 => change(|c| *(KINDS.iter().find(|k| k.0 == kind).unwrap().2)(c) = 0),
            2 => win::launch("ms-settings:squeegee-widgets"),
            3 => win::tasks(),
            4 => change(|c| c.clock = c.clock % 3 + 1),
            5 => change(|c| c.widget_layout = 0),
            _ => {}
        }
    }
}

fn run_act(a: Act) {
    match a {
        Act::Tasks | Act::Row(_) => win::tasks(),
        Act::Sort(by) => change(|c| c.hogs = by),
        Act::Month(by) => _ = with(|d| {
            d.month = if by == 0 { 0 } else { (d.month + by).clamp(-1200, 1200) };
            for i in 0..d.all.len() { if d.all[i].kind == Kind::Calendar { d.draw(i) } }
        }),
        Act::Media(job) => {
            quick::ask(job);
            _ = with(|d| for i in 0..d.all.len() { if d.all[i].kind == Kind::Music { d.draw(i) } });
        }
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let mouse = || { let mut p = POINT::default(); unsafe { _ = GetCursorPos(&mut p) }; (p.x, p.y) };
    let host = with(|d| d.host == h) == Some(true);
    match msg {
        WM_TIMER if host && wp.0 == AGAIN => {
            unsafe { _ = KillTimer(Some(h), AGAIN) };
            with(|d| d.arrange());
        }
        WM_TIMER if host && matches!(wp.0, LOOK | FADE) => {
            unsafe { _ = KillTimer(Some(h), wp.0) };
            with(|d| { d.stale = true; if d.all.iter().any(|w| d.sees(w)) { d.look() } });
        }
        WM_TIMER if host => {
            if wp.0 == LIFT { unsafe { _ = KillTimer(Some(h), LIFT) } }
            lift();
            with(|d| d.tick());
        }
        CONFIG_CHANGED if host => {
            // a dragged slider sends many of these; only the last one matters
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, Some(h), CONFIG_CHANGED, CONFIG_CHANGED, PM_REMOVE) }.as_bool() {}
            with(|d| d.arrange());
        }
        WM_DISPLAYCHANGE if host => unsafe { _ = SetTimer(Some(h), AGAIN, 700, None) },
        WM_WINDOWPOSCHANGING if !host => unsafe {
            let p = &mut *(lp.0 as *mut WINDOWPOS);
            // whatever happens, they stay on the desktop
            if let Some(after) = above_desktop(h) {
                p.hwndInsertAfter = after;
                p.flags &= !SWP_NOZORDER;
            } else {
                p.flags |= SWP_NOZORDER;
            }
            return LRESULT(0);
        },
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            unsafe { SetCapture(h) };
            with(|d| d.press = Some((h, at, false)));
        }
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            unsafe { _ = TrackMouseEvent(&mut t) };
            with(|d| match d.press {
                Some((p, grip, moves)) if p == h => {
                    let far = ((at.0 - grip.0) as f32).hypot((at.1 - grip.1) as f32) > 7.0;
                    if moves || far {
                        d.press = Some((h, grip, true));
                        d.carry(h, mouse(), grip);
                    }
                }
                _ => { let hot = d.at(h, at); d.touch(hot) }
            });
        }
        WM_MOUSELEAVE => _ = with(|d| d.touch(None)),
        WM_LBUTTONUP => {
            unsafe { _ = ReleaseCapture() };
            let act = with(|d| match d.press.take() {
                Some((p, _, true)) if p == h => { d.keep(); None }
                Some((p, ..)) if p == h => d.at(h, at),
                _ => None,
            }).flatten();
            if let Some(a) = act { run_act(a) }
        }
        WM_CAPTURECHANGED => _ = with(|d| if d.press.take().is_some_and(|p| p.2) { d.keep() }),
        WM_RBUTTONUP => menu(h),
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

fn desk(host: HWND) -> Desk {
    let config = Config::load();
    Desk { host, theme: Theme::of(&config), config, all: vec![], now: Brief::default(), sampler: Sampler::new(), beat: 0, faces: HashMap::new(), disks: vec![], month: 0, hot: None, press: None, walls: vec![], stamp: None, stale: false, icons: Default::default() }
}

pub fn run() {
    unsafe {
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        win::dark_menus();
        let host = window(HOST);
        let mut d = desk(host);
        d.read();
        std::thread::sleep(std::time::Duration::from_millis(150)); // there has to be some time to compare
        d.read();
        d.arrange();
        DESK.set(Some(d));
        SetTimer(Some(host), 1, 1000, None);
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(came_forward), 0, 0, WINEVENT_OUTOFCONTEXT);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apart(all: &[Rect]) -> bool {
        all.iter().enumerate().all(|(i, a)| all[i + 1..].iter().all(|b| a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y))
    }

    #[test]
    fn templates_fit_the_screen_and_never_overlap() {
        for (_, sets) in TEMPLATES {
            let mut c = Config::default();
            for (key, v) in sets {
                let r = crate::config::ROWS.iter().find(|r| r.key == *key).unwrap();
                assert!((r.min..=r.max).contains(v));
                *(r.field)(&mut c) = *v;
            }
            for (w, h) in [(1920.0, 1080.0), (1707.0, 1067.0), (3440.0, 1440.0)] {
                let k = c.widget_size as f32 / 100.0;
                let kinds: Vec<_> = KINDS.iter().filter(|k| *(k.2)(&mut c) > 0).collect();
                let sizes: Vec<_> = kinds.iter().map(|k| size(k.0, &c, 2)).collect();
                let at = arrange(c.widget_layout, (w / k, h / k), &sizes, c.clock > 0);
                let all: Vec<Rect> = at.iter().zip(&sizes).map(|(a, s)| Rect { x: a.0, y: a.1, w: s.0, h: s.1 }).collect();
                assert_eq!(all.len(), sizes.len());
                assert!(apart(&all), "{all:?}");
                assert!(all.iter().all(|r| r.x >= 0.0 && r.x + r.w <= w / k && r.y >= 0.0 && r.y + r.h <= h / k), "{w} {all:?}");
            }
        }
    }

    #[test]
    fn every_place_lights_up_alone() {
        let mut d = desk(HWND::default());
        d.disks = system::drives();
        d.now.apps = (0..5).map(|i| crate::usage::App { name: format!("program {i}"), ..Default::default() }).collect();
        for (kind, ..) in KINDS {
            let spot = Spot { at: (0, 0), size: size(kind, &d.config, 1), radius: RADIUS, scale: 1.0 };
            let (w, h) = spot.canvas();
            let (_, zones) = paint(&d, kind, spot, &Image::new(w, h), 0.0, &mut Masks::new());
            assert!(zones.iter().enumerate().all(|(i, a)| zones[i + 1..].iter().all(|b| a.1 != b.1)), "{kind:?} {zones:?}");
        }
    }

    #[test]
    fn a_moved_widget_clings_to_what_is_near() {
        let area = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        let other = Rect { x: 400.0, y: 300.0, w: 200.0, h: 100.0 };
        let put = |x, y| cling(Rect { x, y, w: 200.0, h: 80.0 }, &[other], area, 20.0, 12.0, 9.0);
        assert_eq!(put(25.0, 15.0), (20.0, 20.0));
        assert_eq!(put(405.0, 415.0), (400.0, 412.0)); // right below the other one, and in line with it
        assert_eq!(put(100.0, 150.0), (100.0, 150.0)); // nothing near
    }

    #[test]
    fn places_survive_a_broken_file() {
        let p = places("clock\t\\\\.\\DISPLAY1\t12.5\t30\nbroken\nload\tx\tNaN\t3\n\nmusic\ty\t1\t-4\n");
        assert_eq!(p, [("clock".into(), "\\\\.\\DISPLAY1".into(), (12.5, 30.0)), ("music".into(), "y".into(), (1.0, -4.0))]);
    }

    /// Draws them all into one picture: `look.exe widgets_picture --ignored`. The folder comes from SQUEEGEE_OUT.
    #[test]
    #[ignore]
    fn widgets_picture() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut d = desk(HWND::default());
        d.read();
        std::thread::sleep(std::time::Duration::from_millis(900));
        d.read();
        d.disks = system::drives();
        quick::watch(false, true);
        std::thread::sleep(std::time::Duration::from_millis(900));
        for (name, sets) in TEMPLATES {
            for (key, v) in sets { *(crate::config::ROWS.iter().find(|r| r.key == *key).unwrap().field)(&mut d.config) = *v }
            d.config.paint();
            let m = win::monitors().into_iter().find(|m| m.main).unwrap();
            let half = wall(&m);
            let mut all = win::wallpaper(m.area, 1, m.size().1);
            for (kind, spot) in spots(&d.config, d.disks.len(), &[]) {
                let start = Instant::now();
                let (glass, shade) = pen::plate(spot, crop(&m, &half, spot), &d.theme);
                let made = start.elapsed();
                let (img, _) = paint(&d, kind, spot, &glass, shade, &mut Masks::new());
                println!("{name} {kind:?} glass {made:?}, all {:?}", start.elapsed());
                all.stamp(&img, spot.at.0 - m.area.left, spot.at.1 - m.area.top);
            }
            let out = std::env::var("SQUEEGEE_OUT").unwrap_or(".".into());
            let bytes: Vec<u8> = all.px.iter().flat_map(|p| p.to_le_bytes()).collect();
            std::fs::write(format!("{out}/widgets-{}.{}x{}.raw", name.replace(' ', "-"), all.w, all.h), bytes).unwrap();
        }
    }
}
