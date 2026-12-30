//! What our glass windows have in common, Settings and Task Manager: drawing on clear ground, things that light up under the
//! mouse, and a frame of their own. pane.rs puts the glass below what is drawn.
use crate::config::Config;
use crate::field::Field;
use crate::glass::{self, Image, Look, On, Paint, Rect};
use crate::lens::{CAP, Piece};
use crate::pane::{self, Pane, Shape};
use crate::{GLYPHS, panel, system, win};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

pub const TITLE: f32 = 48.0; // height of the title bar
pub const FACE: &str = "Segoe UI Variable Text";
pub const PAD: f32 = 16.0; // around the glass, for its shadow and for pulling at the edge
pub const RADIUS: f32 = 26.0;
/// Something behind the window has changed.
pub const BEHIND: u32 = WM_APP + 20;
pub const LOOK: usize = 2; // timer: which windows are behind
pub const RED: Rgb = [235, 64, 52];

pub type Rgb = [u8; 3];
pub type Area = Rect;

/// Colours for white text on dark glass or the other way round.
#[derive(Clone, Copy)]
pub struct Tone { pub light: bool, pub ink: Rgb, pub text: Rgb, pub grey: Rgb, pub accent: Rgb, pub on: Rgb }

/// The text and icon colours chosen for the dock count here too. Always white or always dark text decides about the glass as well.
pub fn tone(light: bool) -> Tone {
    let light = match glass::PAINT.lock().unwrap()[On::Text as usize] { Some(Paint::Exact(c)) => c == glass::DARK, _ => light };
    let ink = if light { glass::DARK } else { glass::LIGHT };
    let text = glass::paint(ink, On::Text);
    Tone { light, ink, text, grey: mix(text, glass::opposite(ink), 0.24), accent: glass::paint(ink, On::Icon), on: glass::against(ink, On::Icon) }
}

pub fn within(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// `H` names the things that can be clicked.
pub struct Ink<H> {
    pub hwnd: HWND,
    pub scale: f32,
    pub size: (f32, f32), // of the window, before scaling
    pub img: Image,
    pub masks: HashMap<(String, u32, i32), Rc<Image>>,
    pub kept: HashMap<(String, i32, i32), Rc<Image>>, // tiles and pictures as they were drawn
    pub tone: Tone,
    pub hits: Vec<(Rect, H)>,
    pub over: Option<H>,
    pub down: Option<H>,
    pub glow: Vec<(H, f32)>, // how much each thing is lit by the mouse
    pub clip: (f32, f32), // first and last row where what is drawn now can be seen
    pub arrived: f32, // how far what scrolls has come in, 0 to 1
    pub pieces: Vec<Piece>,
    pub pane: Option<Pane>,
    stepped: Option<Instant>, // the last frame of a movement
    pub stale: bool, // the picture on the glass has to be drawn anew
    busy: Option<Instant>, // a window behind was moved a moment ago
    pub look: (Look, f32, f32), // with blur and shade
    pub active: bool,
}

impl<H: Copy + PartialEq> Ink<H> {
    pub fn new(hwnd: HWND, scale: f32) -> Self {
        Ink { hwnd, scale, size: (0.0, 0.0), img: Image::new(0, 0), masks: HashMap::new(), kept: HashMap::new(), tone: tone(system::theme("AppsUseLightTheme")), hits: vec![],
            over: None, down: None, glow: vec![], clip: (0.0, 1e5), arrived: 1.0, pieces: vec![], pane: None, stepped: None, stale: true, busy: None,
            look: (Config::default().look(), 0.0, 0.0), active: true }
    }

    // ---- drawing, in units that `scale` turns into pixels

    pub fn clear(&mut self) {
        self.hits.clear();
        self.pieces.clear();
        self.img.px.fill(0);
        self.clip = (0.0, 1e5);
    }

    /// Notes where something is, and says whether the mouse is on it and presses it.
    pub fn hit(&mut self, r: Rect, h: H) -> (bool, bool) {
        self.hits.push((r, h));
        (self.over == Some(h) && self.down.is_none_or(|d| d == h), self.down == Some(h))
    }

    /// A plain box. Much faster than one with round corners.
    pub fn plain(&mut self, r: Rect, c: Rgb) {
        let s = self.scale;
        let (l, t) = (((r.x * s).round() as i32).clamp(0, self.img.w), ((r.y * s).round() as i32).clamp(0, self.img.h));
        let (right, end) = ((((r.x + r.w) * s).round() as i32).clamp(l, self.img.w), (((r.y + r.h) * s).round() as i32).clamp(t, self.img.h));
        let p = 0xFF000000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
        for y in t..end {
            self.img.px[(y * self.img.w + l) as usize..(y * self.img.w + right) as usize].fill(p);
        }
    }

    pub fn px(&self, r: Rect) -> Rect {
        let s = self.scale;
        rect(r.x * s, r.y * s, r.w * s, r.h * s)
    }

    pub fn ring(&mut self, r: Rect, radius: f32, c: Rgb) {
        self.img.ring(self.px(r), radius * self.scale, 1.5 * self.scale, c);
    }

    pub fn fill(&mut self, r: Rect, radius: f32, c: Rgb, a: f32) {
        self.img.fill(self.px(r), radius * self.scale, [c[0], c[1], c[2], a.clamp(0.0, 255.0) as u8]);
    }

    /// A piece of glass on the glass, also for the graphics card, which bends what is behind it.
    pub fn tile(&mut self, r: Rect, radius: f32, alpha: f32) {
        let (s, k, q) = (self.scale, self.tone.ink, self.px(r));
        let q = rect(q.x.round(), q.y.round(), q.w.round(), q.h.round());
        if r.y + r.h < self.clip.0 || r.y > self.clip.1 || alpha < 1.0 {
            return;
        }
        let strong = if self.clip.0 > 0.0 { self.arrived } else { 1.0 };
        let round = (radius * s).min(q.w / 2.0).min(q.h / 2.0);
        self.pieces.push([q.x + PAD * s, q.y + PAD * s, q.w, q.h, round, (self.clip.0 + PAD) * s, (self.clip.1 + PAD) * s, strong]);
        let alpha = alpha.min(255.0) as u8 & !3; // fewer steps to keep while it lights up
        let made = self.keep(format!("{radius} {alpha}"), q, |i| i.tile(rect(0.0, 0.0, q.w, q.h), radius * s, [k[0], k[1], k[2], alpha], s));
        self.img.stamp(&made, q.x as i32, q.y as i32);
    }

    /// A small picture as large as `r`, made only once.
    pub fn keep(&mut self, name: String, r: Rect, make: impl FnOnce(&mut Image)) -> Rc<Image> {
        if self.kept.len() > 120 {
            self.kept.clear();
        }
        let (w, h) = (r.w as i32, r.h as i32);
        self.kept.entry((name, w, h)).or_insert_with(|| { let mut i = Image::new(w, h); make(&mut i); Rc::new(i) }).clone()
    }

    /// Takes away what is drawn there.
    pub fn erase(&mut self, r: Rect) {
        let q = self.px(r);
        self.img.weaken((q.x.round() as i32, (q.x + q.w).round() as i32), (q.y.round() as i32, (q.y + q.h).round() as i32), |_| 0);
    }

    /// How lit this is by the mouse, 0 to 1. It comes and goes softly.
    pub fn lit(&self, h: H) -> f32 {
        self.glow.iter().find(|g| g.0 == h).map_or(0.0, |g| g.1)
    }

    /// A sheet that lies over the page. What is below it on the page is left out, so only the glass shows through.
    pub fn sheet(&mut self, r: Rect, radius: f32) {
        let k = self.tone;
        for (i, a) in [10.0, 14.0, 20.0].into_iter().enumerate() {
            let m = 9.0 - 3.0 * i as f32; // a soft shadow
            self.fill(rect(r.x - m, r.y - m + 3.0, r.w + 2.0 * m, r.h + 2.0 * m), radius + m, [0; 3], a);
        }
        // row by row, so that the round corners keep what is beside them
        let (q, round) = (self.px(rect(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0)), (radius - 1.0) * self.scale);
        for y in q.y.round().max(0.0) as i32..((q.y + q.h).round() as i32).min(self.img.h) {
            let up = (round - (y as f32 + 0.5 - q.y).min(q.y + q.h - y as f32 - 0.5)).clamp(0.0, round);
            let cut = round - (round * round - up * up).max(0.0).sqrt();
            self.img.weaken(((q.x + cut).ceil() as i32, (q.x + q.w - cut).floor() as i32), (y, y + 1), |_| 0);
        }
        self.fill(r, radius, glass::opposite(k.ink), 150.0);
        let clip = std::mem::replace(&mut self.clip, (0.0, 1e5));
        self.tile(r, radius, 22.0);
        self.clip = clip;
    }

    pub fn letters(&mut self, t: &str, face: &str, px: f32, weight: i32) -> Rc<Image> {
        let px = (px * self.scale).round();
        if self.masks.len() > 1500 {
            self.masks.clear();
        }
        self.masks.entry((t.to_string(), px as u32, weight)).or_insert_with(|| Rc::new(win::text(t, face, px, weight))).clone()
    }

    pub fn wide(&mut self, t: &str, px: f32, weight: i32) -> f32 {
        self.letters(t, FACE, px, weight).w as f32 / self.scale
    }

    /// Text with its middle at `y`, faded out where it is wider than `most`. Gives back its width.
    pub fn say(&mut self, t: &str, x: f32, y: f32, px: f32, weight: i32, c: Rgb, most: f32) -> f32 {
        let m = self.letters(t, FACE, px, weight);
        let s = self.scale;
        let top = (y * s - m.h as f32 / 2.0).round() as i32;
        if top > self.img.h || top + m.h < 0 {
            return m.w as f32 / s;
        }
        let most = (most * s) as i32;
        let left = (x * s).round() as i32;
        if m.w > most {
            self.img.mask(&crate::pen::cut((*m).clone(), most.max(1), px * s), left, top, c);
        } else {
            self.img.mask(&m, left, top, c);
        }
        m.w.min(most) as f32 / s
    }

    pub fn glyph(&mut self, g: char, cx: f32, cy: f32, px: f32, c: Rgb) {
        let m = self.letters(&g.to_string(), GLYPHS, px, 400);
        self.img.mask(&m, (cx * self.scale - m.w as f32 / 2.0).round() as i32, (cy * self.scale - m.h as f32 / 2.0).round() as i32, c);
    }

    pub fn lines(&mut self, t: &str, px: f32, most: f32) -> Vec<String> {
        let mut out = vec![String::new()];
        for word in t.split(' ') {
            let last = out.last().unwrap().clone();
            let longer = if last.is_empty() { word.to_string() } else { format!("{last} {word}") };
            if last.is_empty() || self.wide(&longer, px, 400) <= most { *out.last_mut().unwrap() = longer } else { out.push(word.into()) }
        }
        out
    }

    pub fn input(&mut self, r: Rect, f: &Field, hint: &str, secret: bool, on: bool, lit: f32) {
        let (k, radius) = (self.tone, r.h / 2.0);
        self.tile(r, radius, if on { 52.0 } else { 26.0 + 22.0 * lit });
        if on {
            self.ring(r, radius, k.accent);
        }
        let ink = k.text;
        let t: String = if secret { "\u{2022}".repeat(f.len()) } else { f.text.clone() };
        let (x, y, px) = (r.x + 16.0, r.y + r.h / 2.0 - 0.5, 14.0);
        if t.is_empty() {
            self.say(hint, x, y, px, 400, k.grey, r.w - 32.0);
        }
        let upto = |s: &mut Self, n: usize| if n == 0 { 0.0 } else { let p: String = t.chars().take(n).collect(); s.wide(&p, px, 400) };
        // the end stays in sight in a text longer than the box
        let room = r.w - 52.0;
        let gone = (upto(self, f.caret) - room).max(0.0);
        let skip = (0..=t.chars().count()).find(|n| upto(self, *n) >= gone).unwrap_or(0);
        let from = upto(self, skip);
        let (a, b) = f.selection();
        if on && a != b {
            let (a, b) = (upto(self, a.max(skip)) - from, upto(self, b.max(skip)) - from);
            self.fill(rect(x + a, r.y + 7.0, (b - a).min(room), r.h - 14.0), 4.0, k.accent, 90.0);
        }
        let shown: String = t.chars().skip(skip).collect();
        if !shown.is_empty() {
            self.say(&shown, x, y, px, 400, ink, room);
        }
        if on {
            let c = upto(self, f.caret) - from;
            self.plain(rect(x + c, r.y + 8.0, 1.0, r.h - 16.0), ink);
        }
    }

    /// The three buttons at the top right.
    pub fn caption(&mut self, close: H, max: H, min: H) {
        let (k, w, y) = (self.tone, self.size.0, 31.0);
        let ink = if self.active { k.text } else { k.grey };
        let big = unsafe { IsZoomed(self.hwnd) }.as_bool();
        for (i, (h, g)) in [(close, '\u{E8BB}'), (max, if big { '\u{E923}' } else { '\u{E922}' }), (min, '\u{E921}')].into_iter().enumerate() {
            let mid = w - 34.0 - 38.0 * i as f32;
            // the hit is larger than the button, up to the edge
            self.hit(rect(mid - 19.0, 0.0, if i == 0 { w - mid + 19.0 } else { 38.0 }, TITLE), h);
            let (lit, r) = (self.lit(h), rect(mid - 15.0, y - 15.0, 30.0, 30.0));
            self.tile(r, 15.0, 26.0 + if i == 0 { 0.0 } else { 40.0 * lit });
            if i == 0 {
                self.fill(r, 15.0, RED, 235.0 * lit);
            }
            self.glyph(g, mid, y, 9.5, if i == 0 { mix(ink, [255; 3], lit) } else { ink });
        }
    }

    /// Lights up what the mouse is on. `moving` is whether anything else moves. False when everything stands still.
    pub fn light(&mut self, moving: bool) -> bool {
        // within a tenth of a second, and out a little slower
        let dt = self.stepped.replace(Instant::now()).map_or(0.007, |t| t.elapsed().as_secs_f32().min(0.05));
        let over = self.over.filter(|o| self.down.is_none_or(|d| d == *o));
        if let Some(o) = over && !self.glow.iter().any(|g| g.0 == o) {
            self.glow.push((o, 0.0));
        }
        let mut fading = false;
        self.glow.retain_mut(|(h, v)| {
            let to = if Some(*h) == over { 1.0 } else { 0.0 };
            fading |= *v != to;
            *v = if to > *v { (*v + dt / 0.10).min(to) } else { (*v - dt / 0.18).max(to) };
            *v > 0.0
        });
        if !moving && !fading {
            self.stepped = None;
        }
        moving || fading
    }

    /// What scrolls between `top` and `low`, right of `left`, melts away at both ends. While it is new it comes in softly.
    pub fn melt(&mut self, left: f32, top: f32, low: f32) {
        let (s, end, t) = (self.scale, (self.img.w, self.img.h), self.arrived);
        let (left, top, low, soft) = ((left * s) as i32, (top * s) as i32, (low * s) as i32, 14.0 * s);
        self.img.weaken((left, end.0), (0, top), |_| 0);
        self.img.weaken((left, end.0), (top, top + soft as i32), |y| ((y - top) as f32 / soft * 255.0) as u32);
        self.img.weaken((left, end.0), (low - soft as i32, low), |y| ((low - y) as f32 / soft * 255.0) as u32);
        self.img.weaken((left, end.0), (low, end.1), |_| 0);
        if t < 1.0 {
            self.img.weaken((left, end.0), (top, end.1), |_| (t * 255.0) as u32);
        }
    }

    // ---- the window

    /// True if the size is new.
    pub fn resize(&mut self, w: i32, h: i32, scale: f32) -> bool {
        if scale != self.scale {
            self.scale = scale;
            self.masks.clear();
            self.kept.clear();
        }
        let new = (self.img.w, self.img.h) != (w, h);
        if new {
            self.img = Image::new(w, h);
            self.size = (w as f32 / scale, h as f32 / scale);
            self.kept.retain(|k, _| k.2 < 400); // the sheet below the list of pages is as high as the window
        }
        new
    }

    /// Takes over the size of the window. None: there is nothing to draw on, else whether it is new.
    pub fn measure(&mut self) -> Option<bool> {
        let mut r = RECT::default();
        unsafe { _ = GetClientRect(self.hwnd, &mut r) };
        let (scale, pad) = (unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0, self.pad());
        let inner = (r.right - 2 * pad as i32, r.bottom - 2 * pad as i32);
        if inner.0 <= 0 || inner.1 <= 0 || unsafe { IsIconic(self.hwnd) }.as_bool() {
            return None;
        }
        Some(self.resize(inner.0, inner.1, scale))
    }

    /// Puts what was drawn on the glass. `new` says that it was drawn just now, `moving` that the next picture is due.
    pub fn show(&mut self, new: bool, moving: bool) {
        let (mut r, mut at) = (RECT::default(), POINT::default());
        unsafe {
            _ = GetClientRect(self.hwnd, &mut r);
            _ = ClientToScreen(self.hwnd, &mut at);
        }
        let (scale, pad) = (self.scale, self.pad());
        if new && pad == 0.0 {
            self.pieces.iter_mut().for_each(|p| { p[0] -= PAD * scale; p[1] -= PAD * scale; p[5] -= PAD * scale; p[6] -= PAD * scale });
        }
        self.stale = false;
        let mut pane = self.pane.take();
        let shown = pane.as_mut().map_or(Ok(()), |p| p.present(self.hwnd, &self.shape((at.x, at.y), (r.right, r.bottom), pad), &self.img, new));
        self.pane = pane;
        if let Err(e) = shown {
            // the graphics driver can restart under us
            win::note(&format!("glass window: {e}"));
            self.pane = None;
            self.pane = Pane::new(tell, pane::wallpaper()).ok();
            self.stale = true;
        }
        let busy = self.busy.is_some_and(|t| t.elapsed().as_millis() < 300);
        if moving || busy {
            unsafe {
                _ = DwmFlush(); // one picture per refresh of the screen
                if busy { self.look_behind() }
                _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Space around the glass, none when it fills the screen.
    pub fn pad(&self) -> f32 {
        if unsafe { IsZoomed(self.hwnd) }.as_bool() { 0.0 } else { (PAD * self.scale).round() }
    }

    /// `at` and `size` are those of the whole window, in pixels.
    pub fn shape(&self, at: (i32, i32), size: (i32, i32), pad: f32) -> Shape<'_> {
        let (k, s) = (self.tone, self.scale);
        let [r, g, b] = glass::opposite(k.ink).map(|c| c as f32 / 255.0);
        Shape { at, size, pad, radius: if pad > 0.0 { RADIUS * s } else { 0.01 }, scale: s, look: self.look.0, sigma: self.look.1, tone: [r, g, b, self.look.2],
            cap: if k.light { -CAP } else { CAP }, pieces: &self.pieces }
    }

    /// Draws again if something behind the window is different.
    pub fn look_behind(&mut self) {
        let mut r = RECT::default();
        let hidden = unsafe { _ = GetWindowRect(self.hwnd, &mut r); IsIconic(self.hwnd).as_bool() } || self.look.2 >= 1.0 || (!self.active && win::ours().name == win::monitor_of(self.hwnd).name && win::fullscreen() == Some(true));
        // Under other windows nothing is drawn. The last picture stays, so nothing flashes when it comes out again, and Windows stops
        // copying by itself once both buffers of a capture are full.
        let Some(p) = &mut self.pane else { return };
        if !self.active && !hidden && covered(self.hwnd, r) {
            return p.rest(self.hwnd, r);
        }
        let (new, moved) = p.look_behind(self.hwnd, r, hidden, self.active).unwrap_or((true, false));
        if moved {
            self.busy = Some(Instant::now()); // most likely it goes on: follow it at every refresh of the screen
        }
        if new {
            unsafe { _ = InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    pub fn dirty(&mut self) {
        self.stale = true;
        unsafe { _ = InvalidateRect(Some(self.hwnd), None, false) };
    }

    pub fn colours(&mut self) {
        let c = Config::load();
        self.tone = tone(system::theme("AppsUseLightTheme"));
        self.look = (Look { frost: c.window_blur as f32 / 10.0, ..c.look() }, crate::lens::sigma(c.window_blur as f32 / 10.0 * self.scale), c.window_shade as f32 / 100.0);
        self.kept.clear();
        self.stale = true;
    }
}

/// No part of the window can be seen, as far as five places tell. Our own glass counts as nothing: it shows what is behind it.
/// While a dialog of ours is open the window is disabled and `WindowFromPoint` looks through it, so then it counts as seen.
fn covered(hwnd: HWND, r: RECT) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(hwnd) }.as_bool() && [(1, 1), (9, 1), (5, 5), (1, 9), (9, 9)].iter().all(|(x, y)| unsafe {
        let at = POINT { x: r.left + (r.right - r.left) * x / 10, y: r.top + (r.bottom - r.top) * y / 10 };
        let top = GetAncestor(WindowFromPoint(at), GA_ROOT);
        let mut class = [0u16; 8];
        GetClassNameW(top, &mut class);
        top != hwnd && !String::from_utf16_lossy(&class).starts_with("Squeege")
    })
}

/// Called from the threads that capture windows.
pub fn tell() {
    let h = WINDOW.load(Relaxed);
    if !TOLD.swap(true, Relaxed) {
        unsafe { _ = PostMessageW(Some(HWND(h as _)), BEHIND, WPARAM(0), LPARAM(0)) };
    }
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TOLD: AtomicBool = AtomicBool::new(false); // one message is on its way already

/// Call when BEHIND has come.
pub fn heard() {
    TOLD.store(false, Relaxed);
}

fn dpi(h: HWND) -> u32 {
    unsafe { GetDpiForWindow(h) }.max(96)
}

/// Where the mouse is on the glass, from a mouse message.
pub fn mouse_at(h: HWND, lp: LPARAM) -> (f32, f32) {
    let (s, pad) = (dpi(h) as f32 / 96.0, if unsafe { IsZoomed(h) }.as_bool() { 0.0 } else { PAD });
    (lp.0 as i16 as f32 / s - pad, (lp.0 >> 16) as i16 as f32 / s - pad)
}

/// The mouse becomes a text cursor where something can be typed. `text` says where that is.
pub fn beam(h: HWND, msg: u32, lp: LPARAM, text: impl FnOnce(f32, f32) -> bool) -> bool {
    if msg != WM_SETCURSOR || lp.0 as u16 as u32 != HTCLIENT {
        return false;
    }
    let mut p = POINT::default();
    unsafe {
        _ = (GetCursorPos(&mut p), ScreenToClient(h, &mut p));
        let (x, y) = mouse_at(h, LPARAM((p.x & 0xFFFF | p.y << 16) as isize));
        let on = text(x, y);
        if on {
            SetCursor(LoadCursorW(None, IDC_IBEAM).ok());
        }
        on
    }
}

/// Sizes that a window can have for a moment, such as while it is made small. Drawing must live through all of them.
#[cfg(test)]
pub const TINY: [(i32, i32); 9] = [(1, 1), (40, 40), (150, 20), (205, 300), (500, 300), (700, 400), (900, 60), (60, 900), (900, 600)];

/// The messages about our own frame. `least` is the smallest size, `used` whether there is something to click at a place.
pub fn frame(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, least: (f32, f32), used: impl FnOnce(f32, f32) -> Option<bool>) -> Option<LRESULT> {
    let s = dpi(h) as f32 / 96.0;
    let edge = || unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi(h)) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi(h)) };
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => {
                // all of it is ours; a maximized window reaches over the edge of the screen by its frame
                let (r, over) = (&mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0], if IsZoomed(h).as_bool() { edge() } else { 0 });
                (r.left, r.top, r.right, r.bottom) = (r.left + over, r.top + over, r.right - over, r.bottom - over);
            }
            WM_NCACTIVATE | WM_ERASEBKGND => return Some(LRESULT(1)), // nothing for Windows to draw there
            WM_NCHITTEST => {
                let (mut p, mut r) = (POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 }, RECT::default());
                _ = ScreenToClient(h, &mut p);
                _ = GetClientRect(h, &mut r);
                let (pad, grip) = if IsZoomed(h).as_bool() { (0, 0) } else { ((PAD * s).round() as i32, ((PAD + 3.0) * s) as i32) };
                if grip > 0 {
                    // more room in the corners, there it goes both ways
                    let side = |v: i32, end: i32, much: i32| if v < much { 0 } else if v >= end - much { 2 } else { 1 };
                    let (a, b) = (side(p.x, r.right, grip), side(p.y, r.bottom, grip));
                    if a != 1 || b != 1 {
                        let (a, b) = (side(p.x, r.right, grip * 2), side(p.y, r.bottom, grip * 2));
                        return Some(LRESULT([[HTTOPLEFT, HTTOP, HTTOPRIGHT], [HTLEFT, HTCLIENT, HTRIGHT], [HTBOTTOMLEFT, HTBOTTOM, HTBOTTOMRIGHT]][b][a] as isize));
                    }
                }
                let (x, y) = ((p.x - pad) as f32 / s, (p.y - pad) as f32 / s);
                return Some(LRESULT(if used(x, y) == Some(false) && y < TITLE { HTCAPTION } else { HTCLIENT } as isize));
            }
            WM_GETMINMAXINFO => {
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: ((least.0 + 2.0 * PAD) * s) as i32, y: ((least.1 + 2.0 * PAD) * s) as i32 };
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            _ => return None,
        }
    }
    Some(LRESULT(0))
}

/// Makes a hidden glass window. `place` shows it.
pub unsafe fn create(class: PCWSTR, title: PCWSTR, wndproc: WNDPROC) -> HWND {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        RegisterClassW(&WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: wndproc, hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() });
        let work = win::monitor_here().work;
        let h = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, title, WS_OVERLAPPEDWINDOW, work.left, work.top, 800, 600, None, None, Some(inst), None).expect("window");
        let corners = DWMWCP_DONOTROUND;
        _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as _, 4);
        // no frame and shadow from Windows, those would be square
        _ = DwmSetWindowAttribute(h, DWMWA_NCRENDERING_POLICY, &DWMNCRP_DISABLED as *const _ as _, 4);
        WINDOW.store(h.0 as isize, Relaxed);
        panel::listen(h);
        h
    }
}

/// Shows the window in the middle of the screen, at most this large.
pub unsafe fn place(h: HWND, (w, high): (f32, f32)) {
    unsafe {
        let (work, s) = (win::monitor_of(h).work, dpi(h) as f32 / 96.0);
        let (w, high) = ((((w + 2.0 * PAD) * s) as i32).min(work.right - work.left), (((high + 2.0 * PAD) * s) as i32).min(work.bottom - work.top));
        _ = SetWindowPos(h, None, (work.left + work.right - w) / 2, (work.top + work.bottom - high) / 2, w, high, SWP_FRAMECHANGED | SWP_NOZORDER);
        _ = ShowWindow(h, SW_SHOWNORMAL);
        win::come_forward(h);
        SetTimer(Some(h), 1, 1000, None);
        SetTimer(Some(h), LOOK, 60, None);
    }
}
