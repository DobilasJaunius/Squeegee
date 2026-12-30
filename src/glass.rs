//! Liquid glass on the CPU. Plain pixel math, no Windows calls.
//! Pixels are premultiplied 0xAARRGGBB, which is what UpdateLayeredWindow wants.
use std::sync::Mutex;

// Look. All lengths are in DIPs and get multiplied by the screen scale.
// lens.hlsl draws the same glass on the graphics card and gets these constants too.
pub const BEZEL: f32 = 20.0; // width of the curved edge
pub const DISPERSION: f32 = 0.07; // red/blue split at the edge
pub const SATURATION: f32 = 1.35;
pub const SHADOW: f32 = 0.30;
pub const TILE_BEZEL: f32 = 11.0; // the same edge on the small pieces inside a panel

/// The part of the look the user can change.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub frost: f32, // blur, so icons stay readable
    pub bend: f32,  // how far the very edge bends the background
    pub tint: f32,  // white mixed into the body, 0 to 1
    pub hue: [f32; 3], // colour of the light caught in the glass, 0 to 1 each
    pub glow: f32,  // how much of it, 0 to 1
}

#[derive(Clone, Default, PartialEq)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A piece of glass at one moment. Between two of them lies everything one turns into the other through.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Form {
    pub rect: Rect,
    pub scale: f32, // how thick its edge is
    pub look: Look,
    pub shade: f32, // how much of `tone` is mixed in
    pub tone: [f32; 3],
    pub seen: f32, // 0 to 1
}

impl Form {
    /// `t` may go a little past 1, as a spring does. Only the outline follows it there.
    pub fn toward(&self, to: &Form, t: f32) -> Form {
        let go = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let k = t.clamp(0.0, 1.0);
        let (a, b, l, m) = (&self.rect, &to.rect, &self.look, &to.look);
        Form {
            rect: Rect { x: go(a.x, b.x, t), y: go(a.y, b.y, t), w: go(a.w, b.w, t).max(1.0), h: go(a.h, b.h, t).max(1.0) },
            scale: go(self.scale, to.scale, k), shade: go(self.shade, to.shade, k), tone: std::array::from_fn(|i| go(self.tone[i], to.tone[i], k)),
            look: Look { frost: go(l.frost, m.frost, k), bend: go(l.bend, m.bend, k), tint: go(l.tint, m.tint, k), glow: go(l.glow, m.glow, k), hue: std::array::from_fn(|i| go(l.hue[i], m.hue[i], k)) },
            seen: go(self.seen, to.seen, (k * 3.0).min(1.0)), // it is there early, and grows for the rest of the time
        }
    }

    pub fn radius(&self) -> f32 {
        self.rect.w.min(self.rect.h) / 2.0
    }
}

const HALO: f32 = 0.75; // darkest the shadow behind text gets
const HALO_GAIN: f32 = 4.5; // thin strokes blur to almost nothing without it

pub const LIGHT: [u8; 3] = [255, 255, 255];
pub const DARK: [u8; 3] = [20, 24, 32];

/// Text colour on the way from white (0) to dark (1), unless the user wants always the same.
pub fn ink(t: f32) -> [u8; 3] {
    if let Some(Paint::Exact(c)) = PAINT.lock().unwrap()[On::Text as usize] {
        return c;
    }
    let t = t * t * (3.0 - 2.0 * t); // slow start and end
    std::array::from_fn(|i| (LIGHT[i] as f32 + (DARK[i] as f32 - LIGHT[i] as f32) * t).round() as u8)
}

/// Chosen colours for text, and for icons and sliders. None: as light or dark as `ink` says.
pub static PAINT: Mutex<[Option<Paint>; 2]> = Mutex::new([None, None]);
#[derive(Clone, Copy, PartialEq)]
pub enum Paint {
    Hue([f32; 3]),  // as light or dark as the background needs
    Exact([u8; 3]), // LIGHT or DARK on any background
}

#[derive(Clone, Copy, PartialEq)]
pub enum On {
    Text,
    Icon,
}

/// The chosen colour in the shade of `ink`: a light version instead of white, a deep one instead of dark, so it stays readable.
pub fn paint(ink: [u8; 3], on: On) -> [u8; 3] {
    match PAINT.lock().unwrap()[on as usize] {
        None => ink,
        Some(Paint::Hue(hue)) => tinted(ink, hue, on),
        Some(Paint::Exact(c)) => c,
    }
}

/// What stands out against something painted with `paint(ink, on)`.
pub fn against(ink: [u8; 3], on: On) -> [u8; 3] {
    opposite(match PAINT.lock().unwrap()[on as usize] { Some(Paint::Exact(c)) => c, _ => ink })
}

fn tinted(ink: [u8; 3], hue: [f32; 3], on: On) -> [u8; 3] {
    let dark = (LIGHT[0] - ink[0]) as f32 / (LIGHT[0] - DARK[0]) as f32;
    let (much, deep) = if on == On::Text { (0.55, 0.42) } else { (0.78, 0.62) };
    std::array::from_fn(|i| {
        let light = 1.0 + (hue[i] - 1.0) * much;
        ((light + (hue[i] * deep - light) * dark).clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

/// The colour that stands out against `rgb`, which lies between LIGHT and DARK.
pub fn opposite(rgb: [u8; 3]) -> [u8; 3] {
    std::array::from_fn(|i| (LIGHT[i] as i32 + DARK[i] as i32 - rgb[i] as i32).clamp(0, 255) as u8)
}

fn channels(p: u32) -> [f32; 4] {
    [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32, (p >> 24) as f32]
}

fn pack(c: [f32; 4]) -> u32 {
    let b = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u32;
    b(c[3]) << 24 | b(c[0]) << 16 | b(c[1]) << 8 | b(c[2])
}

fn over(dst: u32, src: [f32; 4]) -> u32 {
    let d = channels(dst);
    let k = 1.0 - src[3] / 255.0;
    pack([src[0] + d[0] * k, src[1] + d[1] * k, src[2] + d[2] * k, src[3] + d[3] * k])
}

/// Lays a colour over `dst` with alpha `a`, 0 to 255. Two channels at a time, much faster than `over`.
fn lay(dst: u32, rgb: [u8; 3], a: u32) -> u32 {
    let c = 0xFF000000 | (rgb[0] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[2] as u32;
    let mix = |c: u32, d: u32| {
        let t = (c & 0xFF00FF) * a + (d & 0xFF00FF) * (255 - a) + 0x800080;
        (t + (t >> 8 & 0xFF00FF)) >> 8 & 0xFF00FF
    };
    mix(c >> 8, dst >> 8) << 8 | mix(c, dst)
}

/// Premultiplied `top`, weakened by `k` of 255, over `dst`.
fn stack(dst: u32, top: u32, k: u32) -> u32 {
    let times = |v: u32, k: u32| {
        let t = (v & 0xFF00FF) * k + 0x800080;
        (t + (t >> 8 & 0xFF00FF)) >> 8 & 0xFF00FF
    };
    let top = if k == 255 { top } else { times(top >> 8, k) << 8 | times(top, k) };
    let left = 255 - (top >> 24);
    if left == 0 { top } else { top + (times(dst >> 8, left) << 8 | times(dst, left)) }
}

/// Signed distance to a capsule-ended rectangle, and the outward normal.
fn sdf(x: f32, y: f32, r: Rect, radius: f32) -> (f32, f32, f32) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let (px, py) = (x - cx, y - cy);
    let (qx, qy) = (px.abs() - r.w / 2.0 + radius, py.abs() - r.h / 2.0 + radius);
    let (sx, sy) = (px.signum(), py.signum());
    if qx > 0.0 && qy > 0.0 {
        let l = qx.hypot(qy).max(1e-4);
        (l - radius, sx * qx / l, sy * qy / l)
    } else if qx > qy {
        (qx - radius, sx, 0.0)
    } else {
        (qy - radius, 0.0, sy)
    }
}

/// How strongly the edge with this normal catches the light from the top left. The far side shines a little too.
fn glint(nx: f32, ny: f32) -> f32 {
    let facing = nx * -0.45 + ny * -0.893;
    if facing > 0.0 { facing.powi(2) } else { facing.powi(2) * 0.55 }
}

/// The strongest colour in a picture, made clear and bright. A picture without colours gives a calm blue.
pub fn main_colour(img: &Image) -> [f32; 3] {
    let mut bins = [[0f32; 4]; 12]; // by hue: summed colour, and how much there is
    for p in img.px.iter().step_by(61) {
        let c = [p >> 16 & 255, p >> 8 & 255, p & 255].map(|v| v as f32 / 255.0);
        let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let d = hi - lo;
        if d < 0.06 {
            continue;
        }
        let h = if hi == c[0] { ((c[1] - c[2]) / d).rem_euclid(6.0) } else if hi == c[1] { (c[2] - c[0]) / d + 2.0 } else { (c[0] - c[1]) / d + 4.0 };
        let bin = &mut bins[(h * 2.0) as usize % 12];
        (0..3).for_each(|i| bin[i] += c[i] * d);
        bin[3] += d;
    }
    let best = bins.iter().max_by(|a, b| a[3].total_cmp(&b[3])).unwrap();
    if best[3] < img.px.len() as f32 / 61.0 * 0.004 {
        return [0.35, 0.6, 1.0];
    }
    let lo = best[0].min(best[1]).min(best[2]) * 0.7;
    let hi = (best[0].max(best[1]).max(best[2]) - lo).max(1e-4);
    std::array::from_fn(|i| (best[i] - lo) / hi)
}

impl Image {
    pub fn new(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(0), h.max(0)); // a window can be too small for what lies on it
        Image { w, h, px: vec![0; (w * h) as usize] }
    }

    fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let x = (x - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as i32, y as i32);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x: i32, y: i32| channels(self.px[(y * self.w + x) as usize]);
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|i| {
            (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy
        })
    }

    /// Icons come with straight alpha. Blending that as premultiplied leaves a bright border.
    pub fn premultiply(&mut self) {
        for p in &mut self.px {
            let c = channels(*p);
            let a = c[3] / 255.0;
            *p = pack([c[0] * a, c[1] * a, c[2] * a, c[3]]);
        }
    }

    /// True if some colour is brighter than its alpha allows, so it cannot be premultiplied yet.
    pub fn is_straight(&self) -> bool {
        self.px.iter().any(|p| (p >> 16 & 255).max(p >> 8 & 255).max(p & 255) > p >> 24)
    }

    /// True for a thin line all the way around with nothing right inside it.
    pub fn is_framed(&self) -> bool {
        let ring = |k: i32, test: &dyn Fn(u32) -> bool| {
            let (r, b) = (self.w - 1 - k, self.h - 1 - k);
            let at = |x: i32, y: i32| test(self.px[(y * self.w + x) as usize] >> 24);
            (k..=r).all(|x| at(x, k) && at(x, b)) && (k..=b).all(|y| at(k, y) && at(r, y))
        };
        self.w > 16 && self.h > 16 && (0..3).any(|k| ring(k, &|a| a > 0) && ring(k + 2, &|a| a == 0))
    }

    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> Image {
        let mut out = Image::new(w, h);
        for j in 0..h {
            let sy = (y + j).clamp(0, self.h - 1);
            if x >= 0 && x + w <= self.w {
                let (to, from) = ((j * w) as usize, (sy * self.w + x) as usize);
                out.px[to..to + w as usize].copy_from_slice(&self.px[from..from + w as usize]);
                continue;
            }
            for i in 0..w {
                let sx = (x + i).clamp(0, self.w - 1);
                out.px[(j * w + i) as usize] = self.px[(sy * self.w + sx) as usize];
            }
        }
        out
    }

    /// Nothing to see, but the mouse still lands on it: alpha 1 of 255 where the glass is.
    pub fn see_through(&self) -> Image {
        Image { w: self.w, h: self.h, px: self.px.iter().map(|p| if p >> 24 > 250 { 0x01000000 } else { 0 }).collect() }
    }

    pub fn paste(&mut self, src: &Image, x: i32, y: i32) {
        for j in 0..src.h {
            let (to, from) = (((y + j) * self.w + x) as usize, (j * src.w) as usize);
            self.px[to..to + src.w as usize].copy_from_slice(&src.px[from..from + src.w as usize]);
        }
    }

    /// Lays a picture over this one, pixel on pixel.
    pub fn stamp(&mut self, src: &Image, x: i32, y: i32) {
        let (from, to) = ((-x).clamp(0, src.w) as usize, (self.w - x).clamp(0, src.w) as usize);
        if from >= to {
            return;
        }
        for j in (-y).max(0)..src.h.min(self.h - y) {
            let (row, at) = ((j * src.w) as usize, ((y + j) * self.w + x + from as i32) as usize);
            for (d, s) in self.px[at..].iter_mut().zip(&src.px[row + from..row + to]) {
                *d = if *d == 0 { *s } else { stack(*d, *s, 255) };
            }
        }
    }

    pub fn round_corners(&mut self, radius: f32) {
        let r = Rect { x: 0.0, y: 0.0, w: self.w as f32, h: self.h as f32 };
        for (i, p) in self.px.iter_mut().enumerate() {
            let (x, y) = (i as i32 % self.w, i as i32 / self.w);
            let a = (0.5 - sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius).0).clamp(0.0, 1.0);
            *p = pack(channels(*p).map(|c| c * a));
        }
    }

    /// Three box blurs, close enough to a gaussian.
    pub fn blur(&self, radius: i32) -> Image {
        let mut img = self.clone();
        if radius < 1 || self.px.is_empty() {
            return img;
        }
        for _ in 0..3 {
            for vertical in [false, true] {
                let src = img.px.clone();
                let (lines, len) = if vertical { (img.w, img.h) } else { (img.h, img.w) };
                let at = |l: i32, i: i32| if vertical { (i * img.w + l) as usize } else { (l * img.w + i) as usize };
                let n = (radius * 2 + 1) as u32;
                for l in 0..lines {
                    let mut sum = [0u32; 4];
                    let get = |i: i32| src[at(l, i.clamp(0, len - 1))].to_le_bytes();
                    for i in -radius..=radius {
                        get(i).iter().zip(&mut sum).for_each(|(b, s)| *s += *b as u32);
                    }
                    for i in 0..len {
                        img.px[at(l, i)] = u32::from_le_bytes(sum.map(|s| (s / n) as u8));
                        get(i - radius).iter().zip(&mut sum).for_each(|(b, s)| *s -= *b as u32);
                        get(i + radius + 1).iter().zip(&mut sum).for_each(|(b, s)| *s += *b as u32);
                    }
                }
            }
        }
        img
    }

    /// Average brightness, 0 to 1. Decides between white and dark text.
    pub fn brightness(&self) -> f32 {
        let sum: f32 = self.px.iter().map(|p| { let c = channels(*p); c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114 }).sum();
        sum / 255.0 / self.px.len().max(1) as f32
    }

    /// Smaller, every pixel the average of all it covers. At most `size` wide and high.
    pub fn shrunk(&self, size: i32) -> Image {
        let k = self.w.max(self.h) as f32 / size.max(1) as f32;
        if k <= 1.0 { return self.clone() }
        let mut out = Image::new((self.w as f32 / k).round() as i32, (self.h as f32 / k).round() as i32);
        for y in 0..out.h {
            for x in 0..out.w {
                let ((x0, y0), (mut s, mut n)) = (((x as f32 * k) as i32, (y as f32 * k) as i32), ([0f32; 4], 0f32));
                for v in y0..(((y + 1) as f32 * k).ceil() as i32).min(self.h) {
                    for u in x0..(((x + 1) as f32 * k).ceil() as i32).min(self.w) {
                        let c = channels(self.px[(v * self.w + u) as usize]);
                        (0..4).for_each(|i| s[i] += c[i]);
                        n += 1.0;
                    }
                }
                out.px[(y * out.w + x) as usize] = pack(s.map(|v| v / n.max(1.0)));
            }
        }
        out
    }

    /// Draws `src` centred on (cx, cy), `size` pixels wide.
    pub fn draw(&mut self, src: &Image, cx: f32, cy: f32, size: f32) {
        if src.w == 0 || size <= 0.0 {
            return;
        }
        let k = src.w as f32 / size;
        let h = src.h as f32 / k;
        let (l, t) = (cx - size / 2.0, cy - h / 2.0);
        for y in (t.floor() as i32).max(0)..((t + h).ceil() as i32).min(self.h) {
            for x in (l.floor() as i32).max(0)..((l + size).ceil() as i32).min(self.w) {
                let (u, v) = (x as f32 + 0.5 - l, y as f32 + 0.5 - t);
                // soft outer pixel, so icons do not shimmer while they grow
                let edge = (u + 0.5).min(v + 0.5).min(size - u + 0.5).min(h - v + 0.5).clamp(0.0, 1.0);
                let c = src.sample(u * k, v * k).map(|c| c * edge);
                let i = (y * self.w + x) as usize;
                self.px[i] = over(self.px[i], c);
            }
        }
    }

    /// The pixels of row `y` that are at least `edge` away from the outline of the rounded rectangle. May be none.
    fn body(&self, r: Rect, radius: f32, edge: f32, y: i32) -> std::ops::Range<i32> {
        let in_y = (y as f32 + 0.5 - r.y).min(r.y + r.h - y as f32 - 0.5);
        let off = if in_y > radius { edge } else { radius.max(edge) };
        let (a, b) = (((r.x + off).ceil() as i32).clamp(0, self.w), ((r.x + r.w - off).floor() as i32).clamp(0, self.w));
        if in_y > edge && b > a { a..b } else { 0..0 }
    }

    /// One colour over many pixels in a row. Most of the time there is nothing below, and then every result is the same.
    fn lay_row(&mut self, at: std::ops::Range<usize>, c: [u8; 4]) {
        let (rgb, a) = ([c[0], c[1], c[2]], c[3] as u32);
        let plain = lay(0, rgb, a);
        for p in &mut self.px[at] {
            *p = if *p == 0 { plain } else { lay(*p, rgb, a) };
        }
    }

    /// Flat anti-aliased rounded rectangle. `rgba` is not premultiplied.
    pub fn fill(&mut self, r: Rect, radius: f32, rgba: [u8; 4]) {
        if rgba[3] == 0 {
            return;
        }
        for y in ((r.y - 1.0) as i32).max(0)..((r.y + r.h + 2.0) as i32).min(self.h) {
            let (body, row) = (self.body(r, radius.max(1.0), 1.0, y), (y * self.w) as usize);
            self.lay_row(row + body.start as usize..row + body.end as usize, rgba);
            for x in ((r.x - 1.0) as i32).max(0)..((r.x + r.w + 2.0) as i32).min(self.w) {
                if body.contains(&x) {
                    continue;
                }
                let (d, ..) = sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius.min(r.w / 2.0).min(r.h / 2.0));
                let a = ((0.5 - d).clamp(0.0, 1.0) * rgba[3] as f32 + 0.5) as u32;
                if a > 0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = lay(self.px[i], [rgba[0], rgba[1], rgba[2]], a);
                }
            }
        }
    }

    /// The outline of a rounded rectangle, `thick` pixels wide and inside of it.
    pub fn ring(&mut self, r: Rect, radius: f32, thick: f32, rgb: [u8; 3]) {
        for y in (r.y as i32).max(0)..((r.y + r.h) as i32 + 1).min(self.h) {
            for x in (r.x as i32).max(0)..((r.x + r.w) as i32 + 1).min(self.w) {
                let d = sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius.min(r.w / 2.0).min(r.h / 2.0)).0;
                let a = ((0.5 - d).clamp(0.0, 1.0) - (0.5 - d - thick).clamp(0.0, 1.0)) * 255.0;
                if a > 0.5 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = lay(self.px[i], rgb, a as u32);
                }
            }
        }
    }

    /// Part of a ring `thick` wide around `r`, from the top clockwise, with round ends. `level` 1 is all of it.
    pub fn arc(&mut self, (cx, cy): (f32, f32), r: f32, thick: f32, level: f32, rgba: [u8; 4]) {
        if level <= 0.0 { return }
        let turn = std::f32::consts::TAU;
        let end = level * turn;
        let tip = |a: f32| (cx + a.sin() * r, cy - a.cos() * r);
        let far = r + thick / 2.0 + 1.0;
        for y in ((cy - far) as i32).max(0)..((cy + far) as i32 + 1).min(self.h) {
            for x in ((cx - far) as i32).max(0)..((cx + far) as i32 + 1).min(self.w) {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let angle = dx.atan2(-dy).rem_euclid(turn);
                let mut d = (dx.hypot(dy) - r).abs();
                if level < 1.0 && angle > end {
                    d = [0.0, end].map(|a| { let t = tip(a); (x as f32 + 0.5 - t.0).hypot(y as f32 + 0.5 - t.1) }).into_iter().fold(f32::MAX, f32::min);
                }
                let a = (thick / 2.0 + 0.5 - d).clamp(0.0, 1.0) * rgba[3] as f32;
                if a >= 1.0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = lay(self.px[i], [rgba[0], rgba[1], rgba[2]], a as u32);
                }
            }
        }
    }

    /// A straight line with round ends.
    pub fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), thick: f32, rgba: [u8; 4]) {
        let (vx, vy, m) = (bx - ax, by - ay, thick / 2.0 + 1.0);
        let long = (vx * vx + vy * vy).max(1e-4);
        for y in ((ay.min(by) - m) as i32).max(0)..((ay.max(by) + m) as i32 + 1).min(self.h) {
            for x in ((ax.min(bx) - m) as i32).max(0)..((ax.max(bx) + m) as i32 + 1).min(self.w) {
                let (px, py) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
                let t = ((px * vx + py * vy) / long).clamp(0.0, 1.0);
                let a = (thick / 2.0 + 0.5 - (px - vx * t).hypot(py - vy * t)).clamp(0.0, 1.0) * rgba[3] as f32;
                if a >= 1.0 {
                    let i = (y * self.w + x) as usize;
                    self.px[i] = lay(self.px[i], [rgba[0], rgba[1], rgba[2]], a as u32);
                }
            }
        }
    }

    /// Makes the rows and columns given see-through to `k` of 255.
    pub fn weaken(&mut self, (x0, x1): (i32, i32), (y0, y1): (i32, i32), k: impl Fn(i32) -> u32) {
        let (x0, x1) = (x0.clamp(0, self.w) as usize, x1.clamp(0, self.w) as usize);
        for y in y0.max(0)..y1.min(self.h) {
            let (k, row) = (k(y), y as usize * self.w as usize);
            if x1 > x0 && k < 255 {
                self.px[row + x0..row + x1].iter_mut().for_each(|p| *p = if k == 0 { 0 } else { stack(0, *p, k) });
            }
        }
    }

    /// A thick piece of glass lying on the big one: a see-through body, an edge that glows where the light falls in, and
    /// a thin soft rim. No shadow, that looked harsh. lens.hlsl bends the background below it as well.
    pub fn tile(&mut self, r: Rect, radius: f32, rgba: [u8; 4], scale: f32) {
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        let bezel = TILE_BEZEL * scale;
        for y in (r.y as i32).max(0)..((r.y + r.h) as i32 + 1).min(self.h) {
            let body = rgba[3] as f32 / 255.0 * (1.15 - 0.3 * ((y as f32 - r.y) / r.h).clamp(0.0, 1.0)); // brighter at the top
            let flat = (body * 255.0 + 0.5) as u32;
            let (inner, row) = (self.body(r, radius, bezel, y), (y * self.w) as usize);
            self.lay_row(row + inner.start as usize..row + inner.end as usize, [rgba[0], rgba[1], rgba[2], flat.min(255) as u8]);
            for x in (r.x as i32).max(0)..((r.x + r.w) as i32 + 1).min(self.w) {
                let i = (y * self.w + x) as usize;
                if inner.contains(&x) {
                    continue;
                }
                let (d, nx, ny) = sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let g = glint(nx, ny);
                    let rim = (1.0 - (d + 0.9 * scale).abs() / (1.3 * scale)).clamp(0.0, 1.0) * (0.09 + 0.30 * g);
                    let glow = (1.0 + d / bezel).clamp(0.0, 1.0).powi(2) * (0.04 + 0.16 * g);
                    let white = (rim + glow).min(1.0);
                    let (a, b) = (body.min(1.0) * (1.0 - white) * cover, 255.0 * white * cover);
                    self.px[i] = over(self.px[i], [rgba[0] as f32 * a + b, rgba[1] as f32 * a + b, rgba[2] as f32 * a + b, 255.0 * a + b]);
                }
            }
        }
    }

    /// A groove cut into the glass, `r.w` long around the middle of `r`: the upper wall lies in the shade, the lower one catches
    /// the light, and it gets shallow towards its ends. With `bend` what is behind it is squeezed together, like in a real cut.
    pub fn groove(&mut self, r: Rect, scale: f32, bend: bool) {
        let (mid, deep) = (r.y + r.h / 2.0, 2.4 * scale);
        let (y0, y1) = (((mid - deep) as i32).max(0), ((mid + deep) as i32 + 1).min(self.h - 1));
        for x in (r.x as i32).max(0)..((r.x + r.w) as i32).min(self.w) {
            let end = (x as f32 + 0.5 - r.x).min(r.x + r.w - x as f32 - 0.5) / (26.0 * scale);
            let k = { let e = end.clamp(0.0, 1.0); e * e * (3.0 - 2.0 * e) };
            let column: Vec<u32> = (y0..=y1).map(|y| {
                let v = ((y as f32 + 0.5 - mid) / deep).clamp(-1.0, 1.0);
                let wall = (1.0 - v * v).max(0.0);
                let mut c = if bend { pack(self.sample(x as f32 + 0.5, mid + v * deep * (1.0 + 2.6 * wall * k))) } else { self.px[(y * self.w + x) as usize] };
                let steep = (v * std::f32::consts::PI).sin(); // -1 in the middle of the upper wall, 1 of the lower one
                c = lay(c, [0, 0, 0], ((-steep).max(0.0) * k * 50.0) as u32);
                lay(c, LIGHT, (steep.max(0.0) * k * 78.0) as u32)
            }).collect();
            for (y, c) in (y0..=y1).zip(column) {
                self.px[(y * self.w + x) as usize] = c;
            }
        }
    }

    /// Goes back towards `before`, a picture of the same size. 1 leaves everything as it is.
    pub fn mix(&mut self, before: &Image, t: f32) {
        let k = (t.clamp(0.0, 1.0) * 255.0) as u32;
        for (p, b) in self.px.iter_mut().zip(&before.px) {
            if p != b {
                *p = stack(0, *p, k) + stack(0, *b, 255 - k);
            }
        }
    }

    /// Replaces the part at (x, y) with `top` over what `base` has there. The first and last `len` rows melt away;
    /// `above` and `below` say how much, 0 to 1.
    pub fn compose(&mut self, base: &Image, top: &Image, (x, y): (i32, i32), len: f32, above: f32, below: f32) {
        for j in 0..top.h {
            let near = |rows: i32, much: f32| 1.0 - much * (1.0 - (rows as f32 + 0.5) / len).max(0.0);
            let k = (near(j, above) * near(top.h - 1 - j, below) * 255.0 + 0.5) as u32;
            let (from, to) = ((j * top.w) as usize, ((y + j) * self.w + x) as usize);
            let w = top.w as usize;
            for ((d, b), t) in self.px[to..to + w].iter_mut().zip(&base.px[to..to + w]).zip(&top.px[from..from + w]) {
                *d = if *t == 0 { *b } else { stack(*b, *t, k) };
            }
        }
    }

    /// Moves everything up by `by` rows, or down if it is negative. The rows that come free are emptied.
    pub fn shift(&mut self, by: i32) {
        let (n, len) = ((by.unsigned_abs() as usize * self.w as usize).min(self.px.len()), self.px.len());
        if by >= 0 {
            self.px.copy_within(n.., 0);
            self.px[len - n..].fill(0);
        } else {
            self.px.copy_within(..len - n, n);
            self.px[..n].fill(0);
        }
    }

    /// Paints a coverage mask with a soft shadow in the colour opposite to `ink`, so it can be read on any background.
    pub fn readable(&mut self, m: &Image, x: i32, y: i32, ink: [u8; 3], rgb: [u8; 3], scale: f32) {
        let halo = m.halo(scale);
        let pad = (halo.w - m.w) / 2;
        self.mask(&halo, x - pad, y - pad, opposite(if rgb == LIGHT || rgb == DARK { rgb } else { ink }));
        self.mask(m, x, y, rgb);
    }

    /// The shadow for `readable`, larger than the mask by the same margin on every side.
    pub fn halo(&self, scale: f32) -> Image {
        let m = self;
        let r = (2.0 * scale).round().max(1.0) as i32;
        let pad = r * 3; // as far as the blur reaches
        let mut halo = Image::new(m.w + 2 * pad, m.h + 2 * pad);
        for j in 0..m.h {
            let to = ((j + pad) * halo.w + pad) as usize;
            let from = (j * m.w) as usize;
            halo.px[to..to + m.w as usize].copy_from_slice(&m.px[from..from + m.w as usize]);
        }
        let mut halo = halo.blur(r);
        for p in &mut halo.px {
            *p = ((*p & 255) as f32 * HALO_GAIN).min(255.0 * HALO) as u32;
        }
        halo
    }

    /// Paints a coverage mask (text) in one colour.
    pub fn mask(&mut self, m: &Image, x: i32, y: i32, rgb: [u8; 3]) {
        let (from, to) = ((-x).max(0), m.w.min(self.w - x));
        if from >= to {
            return;
        }
        for j in (-y).max(0)..m.h.min(self.h - y) {
            let at = ((y + j) * self.w + x + from) as usize;
            let row = &m.px[(j * m.w + from) as usize..(j * m.w + to) as usize];
            for (d, m) in self.px[at..].iter_mut().zip(row) {
                if m & 255 > 0 {
                    *d = lay(*d, rgb, m & 255);
                }
            }
        }
    }
}

/// A `w` by `h` canvas with one glass pill on it. `backdrop` is what lies behind it, same size.
/// The edge bends inward, so it never looks outside the canvas.
pub fn pill(w: i32, h: i32, r: Rect, backdrop: &Image, scale: f32, look: Look) -> Image {
    let back = backdrop.blur((look.frost * scale / 2.0).round() as i32);
    sheet(w, h, r, r.h.min(r.w) / 2.0, &back, 1.0, scale, look)
}

/// Glass of any size and corner radius. `back` is already blurred, and `shrink` times smaller than the canvas.
pub fn sheet(w: i32, h: i32, r: Rect, radius: f32, back: &Image, shrink: f32, scale: f32, look: Look) -> Image {
    let mut out = Image::new(w, h);
    let width = w.max(1) as usize;
    let rows = (h as usize).div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get().min(8))).max(1);
    std::thread::scope(|s| {
        for (i, part) in out.px.chunks_mut(rows * width).enumerate() {
            s.spawn(move || sheet_rows(part, width, i * rows, r, radius, back, shrink, scale, look));
        }
    });
    out
}

fn sheet_rows(px: &mut [u32], w: usize, top: usize, r: Rect, radius: f32, back: &Image, shrink: f32, scale: f32, look: Look) {
    let bezel = (BEZEL * scale).min(radius);
    let bend = look.bend * scale * bezel / (BEZEL * scale);
    for (j, row) in px.chunks_mut(w).enumerate() {
        for (x, out) in row.iter_mut().enumerate() {
            let (px, py) = (x as f32 + 0.5, (top + j) as f32 + 0.5);
            let (d, nx, ny) = sdf(px, py, r, radius);
            let drop = sdf(px, py - 3.0 * scale, r, radius).0.max(0.0) / (7.0 * scale);
            let shade = SHADOW * (-drop * drop).exp();
            let shade = if shade < 0.004 { 0.0 } else { shade };
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let mut c = [0.0, 0.0, 0.0, 255.0 * shade * (1.0 - cover)];
            if cover > 0.0 {
                let t = (-d / bezel).clamp(0.0, 1.0);
                // slope of a rounded glass edge: steep at the rim, flat inside
                let lens = 1.0 - (1.0 - (1.0 - t) * (1.0 - t)).max(0.0).sqrt();
                let seen = |k: f32| {
                    let s = bend * lens * k;
                    back.sample((px - nx * s) / shrink, (py - ny * s) / shrink)
                };
                let g = seen(1.0);
                let mut rgb = if lens > 0.01 {
                    [seen(1.0 - DISPERSION)[0], g[1], seen(1.0 + DISPERSION)[2]]
                } else {
                    [g[0], g[1], g[2]]
                };
                let grey = rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114;
                // bright thin rim where the light hits, weaker on the far side
                let rim = (1.0 - (d + 0.9 * scale).abs() / (0.9 * scale)).clamp(0.0, 1.0);
                let glint = glint(nx, ny);
                let glow = (1.0 - t).powi(3) * (0.05 + 0.13 * glint);
                let white = look.tint + glow + rim * (0.16 + 0.62 * glint);
                // coloured light gathers at the edges and at the bottom, the middle stays nearly clear
                let tone = look.glow * (0.10 + 0.22 * ((py - r.y) / r.h).clamp(0.0, 1.0) + 0.50 * (1.0 - t).powi(2));
                for (v, hue) in rgb.iter_mut().zip(look.hue) {
                    *v = (grey + (*v - grey) * SATURATION).clamp(0.0, 255.0);
                    *v += (hue * 255.0 - *v) * tone;
                    *v += (255.0 - *v) * white.min(1.0);
                }
                for i in 0..3 {
                    c[i] = rgb[i] * cover;
                }
                c[3] += 255.0 * cover;
            }
            *out = pack(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_is_solid_inside_clear_outside_and_validly_premultiplied() {
        let mut back = Image::new(200, 80);
        for (i, p) in back.px.iter_mut().enumerate() {
            *p = 0xFF000000 | if i % 7 < 3 { 0xF0F0F0 } else { 0x2040A0 };
        }
        let r = Rect { x: 30.0, y: 20.0, w: 140.0, h: 50.0 };
        let img = pill(200, 80, r, &back, 1.0, Look { frost: 2.2, bend: 26.0, tint: 0.1, ..Default::default() });
        assert_eq!(img.px[45 * 200 + 100] >> 24, 255);
        assert_eq!(img.px[0] >> 24, 0);
        for p in &img.px {
            let a = p >> 24;
            assert!((p >> 16 & 255) <= a && (p >> 8 & 255) <= a && (p & 255) <= a, "{p:08x}");
        }
    }

    #[test]
    fn soft_icon_edges_leave_no_bright_border() {
        // half-transparent orange on black must come out as darker orange, not brighter
        let mut icon = Image { w: 4, h: 4, px: vec![0x80FF8040; 16] };
        assert!(icon.is_straight());
        icon.premultiply();
        assert!(!icon.is_straight());
        let mut out = Image { w: 4, h: 4, px: vec![0xFF000000; 16] };
        out.draw(&icon, 2.0, 2.0, 4.0);
        assert_eq!(out.px[5], 0xFF804020);
    }

    #[test]
    fn finds_the_frame_windows_draws_around_small_icons() {
        let mut icon = Image::new(40, 40);
        icon.fill(Rect { x: 12.0, y: 12.0, w: 16.0, h: 16.0 }, 0.0, [200, 100, 0, 255]);
        assert!(!icon.is_framed());
        for i in 0..40 {
            for k in [i, 39 * 40 + i, i * 40, i * 40 + 39] {
                icon.px[k] = 0x40404040;
            }
        }
        assert!(icon.is_framed());
        let mut full = Image::new(40, 40);
        full.fill(Rect { x: 0.0, y: 0.0, w: 40.0, h: 40.0 }, 0.0, [200, 100, 0, 255]);
        assert!(!full.is_framed()); // a square icon is not a frame
    }

    #[test]
    fn fast_blending_is_off_by_one_at_most() {
        for dst in [0u32, 0x01000000, 0xFF336699, 0x80402010, 0xFFFFFFFF] {
            for a in 0..=255u32 {
                let k = a as f32;
                let exact = channels(over(dst, [250.0 * k / 255.0, 120.0 * k / 255.0, 3.0 * k / 255.0, k]));
                let fast = channels(lay(dst, [250, 120, 3], a));
                assert!((0..4).all(|i| (exact[i] - fast[i]).abs() <= 1.0), "{dst:08X} {a}");
            }
        }
        // premultiplied layers, the way the scrolling lists are put on the glass
        for (dst, top, k) in [(0xFF336699u32, 0x80402010u32, 255u32), (0x01000000, 0xFFFFFFFF, 128), (0xFFFFFFFF, 0x7F7F7F7F, 255), (0xFF000000, 0x33331100, 40)] {
            let weak = channels(top).map(|c| c * k as f32 / 255.0);
            let (exact, fast) = (channels(over(dst, weak)), channels(stack(dst, top, k)));
            assert!((0..4).all(|i| (exact[i] - fast[i]).abs() <= 2.0), "{dst:08X} {top:08X} {k}");
        }
        // a mask partly outside the picture
        let m = Image { w: 4, h: 4, px: vec![255; 16] };
        let mut img = Image::new(5, 5);
        for (x, y) in [(-2, -2), (3, 3), (-9, 0), (0, 9)] {
            img.mask(&m, x, y, LIGHT);
        }
        assert_eq!(img.px.iter().filter(|p| **p != 0).count(), 8);
    }

    #[test]
    fn a_groove_has_a_dark_and_a_light_wall_and_soft_ends() {
        for (bend, ground) in [(true, 0xFF808080u32), (false, 0)] {
            let mut i = Image { w: 200, h: 20, px: vec![ground; 4000] };
            i.groove(Rect { x: 10.0, y: 10.0, w: 180.0, h: 0.0 }, 2.0, bend);
            let at = |x: usize, y: usize| i.px[y * 200 + x];
            assert!(at(100, 7) & 255 <= ground & 255 && at(100, 7) != ground);
            assert!(at(100, 12) & 255 > ground & 255);
            assert!([at(10, 12), at(100, 1), at(100, 18), at(5, 12)].iter().all(|p| *p == ground));
        }
    }

    #[test]
    fn chosen_colours_stay_readable() {
        let grey = |c: [u8; 3]| c[0] as f32 * 0.3 + c[1] as f32 * 0.59 + c[2] as f32 * 0.11;
        let both = |hue, on| (tinted(LIGHT, hue, on), tinted(DARK, hue, on));
        let (text, icon) = (both([0.55, 0.38, 1.0], On::Text), both([0.1, 0.1, 1.0], On::Icon)); // purple, and the darkest blue
        assert!(grey(text.0) > 170.0 && grey(text.1) < 60.0 && text.0[2] > text.0[1], "{text:?}");
        assert!(grey(icon.0) > 80.0 && grey(icon.1) < 60.0, "{icon:?}");
    }

    #[test]
    fn finds_the_colour_of_a_picture() {
        let mut i = Image { w: 100, h: 100, px: vec![0xFF808080; 10000] };
        assert_eq!(main_colour(&i), [0.35, 0.6, 1.0]);
        i.px[..6000].fill(0xFF205020);
        i.px[6000..7000].fill(0xFF602020);
        let c = main_colour(&i);
        assert!(c[1] == 1.0 && c[0] < 0.5 && c[2] < 0.5, "{c:?}");
    }

    #[test]
    fn a_ring_fills_clockwise_from_the_top() {
        let mut i = Image::new(100, 100);
        i.arc((50.0, 50.0), 40.0, 6.0, 0.25, [255; 4]);
        let at = |x: usize, y: usize| i.px[y * 100 + x] >> 24;
        assert!(at(78, 22) == 255 && at(89, 45) > 200 && at(50, 50) == 0 && at(22, 22) == 0 && at(22, 78) == 0 && at(78, 78) == 0);
    }

    #[test]
    fn one_form_turns_into_another() {
        let a = Form { rect: Rect { x: 40.0, y: 90.0, w: 20.0, h: 6.0 }, scale: 0.5, shade: 0.25, seen: 0.0, ..Default::default() };
        let b = Form { rect: Rect { x: 0.0, y: 40.0, w: 100.0, h: 56.0 }, scale: 1.0, shade: 0.0, seen: 1.0, ..Default::default() };
        assert_eq!((a.toward(&b, 0.0), a.toward(&b, 1.0)), (a, b));
        let past = a.toward(&b, 1.05);
        assert!(past.rect.w > 100.0 && past.rect.h > 56.0 && past.scale == 1.0 && past.seen == 1.0);
        assert!((0..=20).map(|i| a.toward(&b, i as f32 / 20.0)).all(|f| f.radius() * 2.0 <= f.rect.w && f.rect.y + f.rect.h <= 96.1));
    }

    #[test]
    fn blur_keeps_flat_colour() {
        let img = Image { w: 9, h: 5, px: vec![0xFF336699; 45] };
        assert_eq!(img.blur(3).px, img.px);
    }
}
