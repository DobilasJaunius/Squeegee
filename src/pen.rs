//! What everything that floats on the desktop is made of: panels, pop-ups, widgets. A new thing takes its `Theme` from the
//! settings, gets its glass from `plate` (and live glass from `go_live`) and draws with a `Pen`. Then blur, bending, shade,
//! colours and shadows are the ones the user has chosen, without a line of its own for any of them.
use crate::config::Config;
use crate::field::Field;
use crate::glass::{self, Image, Look, On, Rect};
use crate::{FONT, GLYPHS, apps, dates, lens, win};
use std::collections::HashMap;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;

pub const PAD: f32 = 16.0; // around the glass, for its shadow
const SHRINK: i32 = 2; // the picture behind the glass is blurred this much smaller
pub const SPIN: u32 = 80; // milliseconds between two steps of the spinner

/// The part of the settings that everything floating shares.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub look: Look,
    pub shade: f32, // colour against the text, 0 to 1
    pub live: bool, // the background keeps moving
    pub shadow: bool, // behind text and icons
}

impl Theme {
    pub fn of(c: &Config) -> Theme {
        Theme { look: Look { frost: c.panel_frost as f32 / 10.0, ..c.look() }, shade: (c.panel_shade as f32 / 100.0 + if c.icon_shadow == 1 { 0.0 } else { 0.08 }).min(1.0), // text without a shadow needs a calmer background
            live: c.panel_live == 1, shadow: c.icon_shadow == 1 }
    }

    fn blur(&self, scale: f32) -> f32 {
        (self.look.frost * scale / 2.0 / SHRINK as f32).round()
    }
}

/// Where a piece of glass lies: the corner of its canvas on the screen, the size of the glass in DIPs, its corner radius.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spot {
    pub at: (i32, i32),
    pub size: (f32, f32),
    pub radius: f32,
    pub scale: f32,
}

impl Spot {
    pub fn canvas(&self) -> (i32, i32) {
        ((self.size.0 * self.scale + 2.0 * PAD * self.scale) as i32, (self.size.1 * self.scale + 2.0 * PAD * self.scale) as i32)
    }

    /// The glass inside the canvas, in pixels.
    pub fn rect(&self) -> Rect {
        let (pad, s) = (PAD * self.scale, self.scale);
        Rect { x: pad, y: pad, w: self.size.0 * s, h: self.size.1 * s }
    }
}

/// The glass with its shadow over `back`, which is what lies behind the canvas: as large as that or, `SHRINK` times smaller, from
/// `behind`. Also tells whether the text on it should be dark, as 0 or 1.
pub fn plate(p: Spot, mut back: Image, t: &Theme) -> (Image, f32) {
    let (w, h) = p.canvas();
    let shrink = (w as f32 / back.w.max(1) as f32).round().max(1.0);
    let dark = (back.brightness() > 0.6) as u8 as f32;
    let [r, g, b] = glass::opposite(glass::ink(dark)); // a tone against the text
    let all = Rect { x: -2.0, y: -2.0, w: back.w as f32 + 4.0, h: back.h as f32 + 4.0 };
    back.fill(all, 0.0, [r, g, b, (t.shade * 255.0) as u8]);
    let blur = (t.look.frost * p.scale / 2.0 / shrink).round();
    (glass::sheet(w, h, p.rect(), p.radius * p.scale, &back.blur(blur as i32), shrink, p.scale, t.look), dark)
}

/// What the screen shows there now.
pub fn behind(p: Spot) -> Image {
    let (w, h) = p.canvas();
    win::grab(p.at.0, p.at.1, w, h, SHRINK)
}

/// Loads the wallpaper for the parts no window covers, then hands the background over to the live glass. `slot` is one of lens.rs.
pub fn go_live(slot: usize, owner: HWND, p: Spot, t: Theme, dark: bool) {
    let ticket = lens::next(slot);
    if !t.live {
        return;
    }
    let (owner, sigma) = (owner.0 as isize, lens::sigma(t.blur(p.scale)) * SHRINK as f32);
    std::thread::spawn(move || {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let ((w, h), (x, y)) = (p.canvas(), p.at);
        let screen = win::monitor_at((x + w / 2, y + h / 2)).area;
        let strip = screen.bottom - y.max(screen.top);
        let back = win::wallpaper(screen, 1, strip).crop(x - screen.left, 0, w, h);
        lens::show_late(slot, ticket, lens::Pill { owner, x, y, rect: p.rect(), radius: p.radius * p.scale, back, scale: p.scale, look: t.look, sigma, shade: t.shade, tone: None, dark, from: None, stays: false });
    });
}

/// Text, and its shadow if there should be one.
pub type Masks = HashMap<(String, i32, i32, i32), Rc<(Image, Image)>>;

/// What a list looks like without the glass behind it. While scrolling, only the rows that come into view are drawn.
#[derive(Default)]
pub struct Layer {
    pub img: Image,
    pub at: i32, // scrolled by this many pixels
    pub good: bool,
}

/// Draws in DIPs, counted from the top left of the glass.
pub struct Pen<'a, A> {
    pub img: Image,
    pub at: (f32, f32),  // pixel of DIP (0, 0) in `img`
    pub win: (f32, f32), // pixel of the corner of `img` in the window
    pub s: f32,
    pub ink: [u8; 3],
    pub plate: bool, // what is drawn now lies on something painted, so it keeps the plain colour of `ink`
    pub hot: &'a Option<A>,
    pub masks: &'a mut Masks,
    pub zones: Vec<(Rect, A)>,
    pub clip: Rect, // what can be seen, in window pixels
    pub pieces: Vec<lens::Piece>, // where the live glass has to bend
    pub skip: bool, // only a list scrolls, all else is still there from the last frame
    pub shadow: bool,
}

impl<A: Clone + PartialEq> Pen<'_, A> {
    pub fn px(&self, r: Rect) -> Rect {
        Rect { x: self.at.0 + r.x * self.s, y: self.at.1 + r.y * self.s, w: r.w * self.s, h: r.h * self.s }
    }

    pub fn sees(&self, r: Rect) -> bool {
        let (r, near) = (self.px(r), 12.0 * self.s); // its shadow may be seen already
        let y = r.y + self.win.1;
        y - near < self.clip.y + self.clip.h && y + r.h + near > self.clip.y
    }

    pub fn fill(&mut self, r: Rect, radius: f32, alpha: u8) {
        if self.skip {
            return;
        }
        let [a, b, c] = glass::paint(self.ink, On::Icon);
        self.img.fill(self.px(r), radius * self.s, [a, b, c, alpha]);
    }

    /// A line between two things, cut into the glass.
    pub fn groove(&mut self, r: Rect) {
        if !self.skip {
            self.img.groove(self.px(r), self.s, false);
        }
    }

    pub fn tile(&mut self, r: Rect, radius: f32, alpha: u8) {
        // only what is switched on gets the colour, the glass itself stays clear
        let (q, [a, b, c]) = (self.px(r), if alpha > 200 { glass::paint(self.ink, On::Icon) } else { self.ink });
        if self.sees(r) {
            let round = (radius * self.s).min(q.w / 2.0).min(q.h / 2.0);
            self.pieces.push([q.x + self.win.0, q.y + self.win.1, q.w, q.h, round, self.clip.y, self.clip.y + self.clip.h, 1.0]);
        }
        if !self.skip {
            self.img.tile(q, radius * self.s, [a, b, c, alpha], self.s);
        }
    }

    /// A glass button. It gets brighter under the mouse.
    pub fn button(&mut self, r: Rect, radius: f32, act: A) {
        self.tile(r, radius, if self.hot.as_ref() == Some(&act) { 62 } else { 26 });
        self.place(r, act);
    }

    /// A place that reacts to the mouse.
    pub fn zone(&mut self, r: Rect, radius: f32, act: A) {
        if self.hot.as_ref() == Some(&act) {
            self.fill(r, radius, 30);
        }
        self.place(r, act);
    }

    pub fn place(&mut self, r: Rect, act: A) {
        let (p, c) = (self.px(r), self.clip);
        let (x, y) = (p.x + self.win.0, p.y + self.win.1);
        let (x0, y0) = (x.max(c.x), y.max(c.y));
        let (x1, y1) = ((x + p.w).min(c.x + c.w), (y + p.h).min(c.y + c.h));
        if x1 > x0 && y1 > y0 {
            self.zones.push((Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }, act));
        }
    }

    /// A line of text, fading out at `most` wide. Weight 0 means a glyph.
    pub fn mask(&mut self, text: &str, size: f32, weight: i32, most: f32) -> Rc<(Image, Image)> {
        let (px, most) = (size * self.s, (most * self.s) as i32);
        self.masks.entry((text.into(), px as i32, weight, most)).or_insert_with(|| {
            let mut m = if weight == 0 { win::text(text, GLYPHS, px, 400) } else { win::text(text, FONT, px, weight) };
            if most > 0 {
                m = cut(m, most, px);
            }
            let halo = if self.shadow { m.halo(self.s) } else { Image::default() };
            Rc::new((m, halo))
        }).clone()
    }

    /// The name below an icon, in up to two lines. `y` is its top.
    pub fn label(&mut self, x: f32, y: f32, name: &str, size: f32, most: f32) {
        let (px, most) = (size * self.s, (most * self.s) as i32);
        // the minus keeps it apart from the same text in one line
        let m = self.masks.entry((name.into(), px as i32, -400, most)).or_insert_with(|| {
            let line = |t: &str| win::text(t, FONT, px, 400);
            let (a, b) = wrap(name, |t| line(t).w <= most);
            let a = cut(line(a), most, px);
            let m = if b.is_empty() { a } else {
                let b = cut(line(b), most, px);
                let mut both = Image::new(a.w.max(b.w), a.h + b.h);
                both.paste(&a, (both.w - a.w) / 2, 0);
                both.paste(&b, (both.w - b.w) / 2, a.h);
                both
            };
            let halo = if self.shadow { m.halo(self.s) } else { Image::default() };
            Rc::new((m, halo))
        }).clone();
        self.put(&m, x - m.0.w as f32 / self.s / 2.0, y + m.0.h as f32 / self.s / 2.0, false, On::Text);
    }

    pub fn put(&mut self, (m, halo): &(Image, Image), x: f32, y: f32, quiet: bool, on: On) {
        if self.skip {
            return;
        }
        let other = glass::opposite(self.ink);
        let c = if quiet { std::array::from_fn(|i| (self.ink[i] as f32 * 0.78 + other[i] as f32 * 0.22) as u8) } else { self.ink };
        // floor, so a row looks the same wherever the list is scrolled to
        let (x, y) = ((self.at.0 + x * self.s).floor() as i32, (self.at.1 + y * self.s - m.h as f32 / 2.0).floor() as i32);
        if self.shadow {
            let pad = (halo.w - m.w) / 2;
            self.img.mask(halo, x - pad, y - pad, other);
        }
        self.img.mask(m, x, y, if self.plate { c } else { glass::paint(c, on) });
    }

    /// Text starting at `x`, with its middle at `y`. Returns its width.
    pub fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: i32, most: f32, quiet: bool) -> f32 {
        let m = self.mask(text, size, weight, most);
        self.put(&m, x, y, quiet, if weight == 0 { On::Icon } else { On::Text });
        m.0.w as f32 / self.s
    }

    pub fn center(&mut self, x: f32, y: f32, text: &str, size: f32, weight: i32, most: f32) {
        let m = self.mask(text, size, weight, most);
        self.put(&m, x - m.0.w as f32 / self.s / 2.0, y, false, On::Text);
    }

    pub fn glyph(&mut self, x: f32, y: f32, c: char, size: f32) {
        let m = self.mask(&c.to_string(), size, 0, 0.0);
        self.put(&m, x - m.0.w as f32 / self.s / 2.0, y, false, On::Icon);
    }

    pub fn image(&mut self, x: f32, y: f32, img: &Image, size: f32) {
        if !self.skip {
            self.img.draw(img, self.at.0 + x * self.s, self.at.1 + y * self.s, size * self.s);
        }
    }

    /// What has been typed, with the caret and the selection, or `hint` if that is nothing. At most `most` letters, around the caret.
    pub fn field(&mut self, x: f32, y: f32, f: &Field, secret: bool, hint: &str, size: f32, most: usize) {
        let letters: Vec<char> = if secret { vec!['\u{2022}'; f.len()] } else { f.text.chars().collect() };
        let from = f.caret.saturating_sub(most);
        let part = |a: usize, b: usize| letters[a.clamp(from, letters.len())..b.clamp(from, letters.len()).min(from + most)].iter().collect::<String>();
        let wide = |p: &mut Pen<A>, to: usize| {
            let t = part(from, to.max(from));
            if t.is_empty() { 0.0 } else { p.mask(&t, size, 400, 0.0).0.w as f32 / p.s + 1.0 }
        };
        let (a, b) = f.selection();
        if a != b {
            let (a, b) = (wide(self, a), wide(self, b));
            self.fill(Rect { x: x + a, y: y - 10.0, w: b - a, h: 20.0 }, 4.0, 80);
        }
        let caret = x + wide(self, f.caret);
        if f.is_empty() {
            self.text(x + 7.0, y, hint, size, 400, 0.0, true);
        } else {
            self.text(x, y, &part(from, letters.len()), size, 400, 0.0, false);
        }
        self.fill(Rect { x: caret, y: y - 9.0, w: 1.5, h: 18.0 }, 0.75, 230);
    }

    /// Eight dots chasing each other. The panel draws itself again and again while there is one.
    pub fn spinner(&mut self, x: f32, y: f32, r: f32) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() / SPIN as u128 % 8;
        for i in 0..8 {
            let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            let behind = (now as i32 - i).rem_euclid(8) as f32;
            let d = r * 0.42;
            self.fill(Rect { x: x + sin * r - d / 2.0, y: y - cos * r - d / 2.0, w: d, h: d }, d, (245.0 - behind * 29.0) as u8);
        }
    }

    /// Icon of an app or file, or a gear for settings.
    pub fn icon(&mut self, x: f32, y: f32, target: &str, size: f32) {
        if target.starts_with("ms-settings:") || target.starts_with("::") {
            self.glyph(x, y, '\u{E713}', size * 0.65);
        } else if let Some(i) = apps::icon(target, (36.0 * self.s) as i32) {
            self.image(x, y, &i, size);
        }
    }

    /// Draws a list on `layer` and puts that on `base` inside `r`, moved up by `scroll`. Nothing gets painted outside
    /// `r`, and what goes on beyond an edge melts away there. `draw` returns where it ended, and so does this.
    pub fn inside(&mut self, r: Rect, scroll: f32, base: &Image, layer: &mut Layer, draw: impl FnOnce(&mut Pen<A>) -> f32) -> f32 {
        const MELT: f32 = 26.0;
        let p = self.px(r);
        let (x, y, w, h) = (p.x as i32, p.y as i32, p.w.max(0.0) as i32, p.h.max(0.0) as i32);
        let at = (scroll * self.s).round() as i32;
        let by = at - layer.at;
        let keep = layer.good && (layer.img.w, layer.img.h) == (w, h) && by.abs() < h;
        let (from, rows) = if !keep { (0, h) } else if by >= 0 { (h - by, by) } else { (0, -by) };
        if keep { layer.img.shift(by) } else { layer.img = Image::new(w, h) }
        (layer.at, layer.good) = (at, true);
        let mut inner = Pen {
            img: Image::new(w, rows),
            at: (self.at.0 - x as f32, self.at.1 - (y + at + from) as f32),
            win: (self.win.0 + x as f32, self.win.1 + (y + from) as f32),
            clip: Rect { x: self.win.0 + x as f32, y: self.win.1 + y as f32, w: w as f32, h: h as f32 },
            s: self.s, ink: self.ink, plate: self.plate, hot: self.hot, masks: &mut *self.masks, zones: std::mem::take(&mut self.zones),
            pieces: std::mem::take(&mut self.pieces), skip: rows == 0, shadow: self.shadow,
        };
        let end = draw(&mut inner);
        let Pen { img, zones, pieces, .. } = inner;
        layer.img.paste(&img, 0, from);
        (self.zones, self.pieces) = (zones, pieces);
        let much = |hidden: f32| (hidden / MELT).clamp(0.0, 1.0);
        self.img.compose(base, &layer.img, (x, y), MELT * self.s, much(scroll), much(end - r.y - r.h - scroll));
        end
    }

    pub fn slider(&mut self, y: f32, w: f32, level: f32, act: A) {
        let (x, r) = (58.0, 9.0);
        let w = w - x - 28.0;
        self.tile(Rect { x: x - 2.0, y: y - 5.0, w: w + 4.0, h: 10.0 }, 5.0, 34);
        self.fill(Rect { x, y: y - 3.0, w: (w * level).max(6.0), h: 6.0 }, 3.0, 190);
        // the knob is solid and always white, with a hair of grey around it so it also shows on a bright background
        let knob = self.px(Rect { x: x + w * level - 13.0, y: y - r, w: 26.0, h: 2.0 * r });
        if !self.skip {
            let rim = 0.75 * self.s;
            let around = Rect { x: knob.x - rim, y: knob.y - rim, w: knob.w + 2.0 * rim, h: knob.h + 2.0 * rim };
            self.img.fill(around, around.h / 2.0, [0, 0, 0, 40]);
            self.img.fill(knob, knob.h / 2.0, [255; 4]);
        }
        if self.sees(Rect { x, y: y - r, w, h: 2.0 * r }) {
            let p = self.px(Rect { x, y: y - 14.0, w, h: 28.0 });
            self.zones.push((Rect { x: p.x + self.win.0, y: p.y + self.win.1, ..p }, act)); // no highlight; its edges are 0 and 100 %
        }
    }

    /// Three switches: glyph, name, on, what it does, and the list the arrow beside it shows, with whether that is there now.
    pub fn tiles(&mut self, y: f32, w: f32, tiles: [(char, &str, bool, A, Option<(A, bool)>); 3]) {
        let cell = (w - 32.0 - 16.0) / 3.0;
        for (i, (c, name, on, act, more)) in tiles.into_iter().enumerate() {
            let r = Rect { x: 16.0 + i as f32 * (cell + 8.0), y, w: cell, h: 46.0 };
            self.tile(r, 18.0, if on { 215 } else { 26 });
            let split = if more.is_some() { cell * 0.66 } else { cell };
            let ink = self.ink;
            if on {
                (self.ink, self.plate) = (glass::against(ink, On::Icon), true);
            }
            self.zone(Rect { w: split, ..r }, 16.0, act);
            self.glyph(r.x + split / 2.0, y + 23.0, c, 17.0);
            if let Some((more, shown)) = more {
                self.zone(Rect { x: r.x + split, w: cell - split, ..r }, 16.0, more);
                self.glyph(r.x + split + (cell - split) / 2.0 - 2.0, y + 23.0, if shown { '\u{E70D}' } else { '\u{E76C}' }, 11.0);
            }
            (self.ink, self.plate) = (ink, false);
            self.center(r.x + cell / 2.0, y + 58.0, name, 11.5, 400, cell);
        }
    }
}

impl<A: Clone + PartialEq> Pen<'_, A> {
    /// A bar that fills up from the left.
    pub fn bar(&mut self, r: Rect, level: f32) {
        self.tile(r, r.h / 2.0, 34);
        if level > 0.0 {
            self.fill(Rect { w: (r.w * level.min(1.0)).max(r.h), ..r }, r.h / 2.0, 200);
        }
    }

    /// A ring that fills up clockwise from the top.
    pub fn dial(&mut self, x: f32, y: f32, r: f32, thick: f32, level: f32) {
        let (cx, cy, r, thick) = (self.at.0 + x * self.s, self.at.1 + y * self.s, r * self.s, thick * self.s);
        let c = glass::paint(self.ink, On::Icon);
        self.img.arc((cx, cy), r, thick, 1.0, [self.ink[0], self.ink[1], self.ink[2], 40]);
        self.img.arc((cx, cy), r, thick, level.clamp(0.0, 1.0), [c[0], c[1], c[2], 230]);
    }

    /// The days of a month in seven columns, with their names above. `y` is where those are; a row is `step` high.
    pub fn month(&mut self, (left, y): (f32, f32), w: f32, step: f32, (year, month): (i32, i32)) {
        let t = dates::now();
        let (start, cell, r) = (dates::week_start(), w / 7.0, step * 0.45);
        let x = |i: i32| left + (i % 7) as f32 * cell + cell / 2.0;
        for i in 0..7 {
            // 1 January 2023 was a Sunday
            self.center(x(i), y, &dates::format(2023, 1, 1 + (start + i) % 7, "ddd"), 11.0, 600, cell);
        }
        let lead = (dates::weekday(year, month, 1) - start).rem_euclid(7);
        for day in 1..=dates::days_in(year, month) {
            let i = lead + day - 1;
            let (y, ink) = (y + 30.0 * (step / 38.0) + (i / 7) as f32 * step, self.ink);
            if (year, month, day) == (t.wYear as i32, t.wMonth as i32, t.wDay as i32) {
                self.tile(Rect { x: x(i) - r, y: y - r, w: 2.0 * r, h: 2.0 * r }, r, 220);
                (self.ink, self.plate) = (glass::against(ink, On::Icon), true);
            }
            self.center(x(i), y, &day.to_string(), 13.0, 500, cell);
            (self.ink, self.plate) = (ink, false);
        }
    }

    /// A straight line with round ends.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), thick: f32, on: On, alpha: u8) {
        let [r, g, bl] = glass::paint(self.ink, on);
        let to = |p: (f32, f32)| (self.at.0 + p.0 * self.s, self.at.1 + p.1 * self.s);
        self.img.line(to(a), to(b), thick * self.s, [r, g, bl, alpha]);
    }

    /// Text that ends at `x`.
    pub fn right(&mut self, x: f32, y: f32, text: &str, size: f32, weight: i32, quiet: bool) {
        let m = self.mask(text, size, weight, 0.0);
        self.put(&m, x - m.0.w as f32 / self.s, y, quiet, On::Text);
    }
}

/// Fades the end of a line that is wider than `most`.
pub fn cut(m: Image, most: i32, px: f32) -> Image {
    if m.w <= most {
        return m;
    }
    let mut m = m.crop(0, 0, most, m.h);
    for (i, p) in m.px.iter_mut().enumerate() {
        let left = (most - i as i32 % most) as f32 / (px * 1.5);
        *p = ((*p & 255) as f32 * left.min(1.0)) as u32;
    }
    m
}

/// Breaks a name at the last space that still fits. A first word that is too long stays in one line.
pub fn wrap(name: &str, fits: impl Fn(&str) -> bool) -> (&str, &str) {
    if fits(name) {
        return (name, "");
    }
    name.rmatch_indices(' ').map(|(i, _)| (&name[..i], &name[i + 1..])).find(|(a, _)| fits(a)).unwrap_or((name, ""))
}
