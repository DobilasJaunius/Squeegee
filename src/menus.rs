//! Glass over the classic menus of every program: the right-click menus of the desktop and of files, tray menus, our own.
//!
//! The real menu stays where it is and does all the work, only nearly invisible. A window of ours that lets every click
//! through lies exactly on top of it and shows the same entries. Nothing runs inside the other program.
//! Whatever cannot be read or drawn keeps its normal look.
use crate::config::Config;
use crate::glass::{self, Image, Rect};
use crate::{FONT, GLYPHS, win};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::SIGDN_PARENTRELATIVEPARSING;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

const MENU: PCWSTR = w!("#32768"); // what Windows calls the window of a classic menu
const GET_MENU: u32 = 0x1E1; // MN_GETHMENU
const SHRINK: i32 = 2;
const PAD: f32 = 16.0; // room for the shadow
const COLUMN: f32 = 34.0; // the icons are left of this
const LOOKS: [u32; 8] = [0, 2, 6, 20, 60, 120, 240, 480]; // frames after which the icons are looked at again, some come late

#[derive(Clone, PartialEq, Default, Debug)]
struct Item {
    r: (i32, i32, i32, i32), // left, top, width, height inside the menu
    text: String,
    keys: String, // the shortcut on the right
    kind: u32,
    state: u32,
    more: bool,
    sign: Option<char>, // the icon, in a menu of ours
}

struct Menu {
    real: HWND,
    ours: HWND,
    menu: HMENU,
    rect: RECT,
    since: Instant,
    frames: u32, // since it was drawn first, 0 = not yet
    waited: u32,
    items: Vec<Item>,
    icons: Vec<Image>,
    lit: Vec<f32>,
    glass: Image,
    carved: Image, // the glass with its grooves
    content: Image,
    shade: f32,
    alpha: f32,
    closing: bool,
    plain: bool, // no column for icons
    s: f32,
    out: win::Surface,
}

thread_local!(static OPEN: RefCell<Vec<Menu>> = const { RefCell::new(vec![]) });

fn see_through(h: HWND, on: bool) -> bool {
    unsafe {
        let style = GetWindowLongW(h, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as i32;
        if on {
            SetWindowLongW(h, GWL_EXSTYLE, style | layered);
            SetLayeredWindowAttributes(h, COLORREF(0), 1, LWA_ALPHA).is_ok() // at 0 it would no longer get clicks
        } else {
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongW(h, GWL_EXSTYLE, style & !layered);
            true
        }
    }
}

/// Makes every menu visible again, for when we ended while one was open. Windows uses these windows more than once.
pub fn restore() {
    unsafe {
        let mut h = HWND::default();
        while let Ok(next) = FindWindowExW(None, Some(h), MENU, None) {
            see_through(next, false);
            h = next;
        }
    }
}

/// Marks the entries of our own menus. The icon stands behind it, where other programs keep numbers of their own.
const OURS: usize = 0x5371_7565 << 32;
pub const LAST: u32 = u32::MAX;

/// Puts an entry with an icon into a menu of ours, which any of our windows may open.
pub fn add(menu: HMENU, at: u32, id: usize, text: &str, icon: char) {
    let mut text: Vec<u16> = text.replace('&', "&&").encode_utf16().chain([0]).collect();
    let m = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_ID | MIIM_STRING | MIIM_DATA, wID: id as u32,
        dwItemData: OURS | icon as usize, dwTypeData: PWSTR(text.as_mut_ptr()), ..Default::default() };
    unsafe { _ = InsertMenuItemW(menu, at, true, &m) };
}

fn sign(data: usize) -> Option<char> {
    (data >> 32 == OURS >> 32).then(|| char::from_u32(data as u32)).flatten()
}

/// "&Undo\tCtrl+Z" is "Undo" and "Ctrl+Z".
fn label(raw: &str) -> (String, String) {
    let (text, keys) = raw.split_once('\t').unwrap_or((raw, ""));
    (text.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().into(), keys.trim().into())
}

fn read(menu: HMENU, rect: &RECT, h: HWND) -> Option<Vec<Item>> {
    unsafe {
        let n = GetMenuItemCount(Some(menu));
        if n <= 0 {
            return None;
        }
        (0..n as u32).map(|i| {
            let mut buf = [0u16; 260];
            let mut m = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING | MIIM_DATA,
                dwTypeData: PWSTR(buf.as_mut_ptr()), cch: 259, ..Default::default() };
            GetMenuItemInfoW(menu, i, true, &mut m).ok()?;
            let mut r = RECT::default();
            if GetMenuItemRect(Some(h), menu, i, &mut r).is_err() || r.left < rect.left || r.right > rect.right {
                return None; // measured differently than we do
            }
            let (text, keys) = label(&String::from_utf16_lossy(&buf[..(m.cch as usize).min(259)]));
            Some(Item { r: (r.left - rect.left, r.top - rect.top, r.right - r.left, r.bottom - r.top), text, keys, kind: m.fType.0, state: m.fState.0, more: !m.hSubMenu.is_invalid(), sign: sign(m.dwItemData) })
        }).collect()
    }
}

/// Cuts what is drawn at `r` out of a picture of the menu, by leaving out the colour of its background, `bg`.
/// Letters, which means grey things right of `letters`, get the colour `ink`.
fn cut_out(p: &Image, r: (i32, i32, i32, i32), bg: u32, letters: i32, ink: [u8; 3]) -> Image {
    let part = p.crop(r.0, r.1, r.2, r.3);
    let rgb = |v: u32| [v >> 16 & 255, v >> 8 & 255, v & 255];
    let far = |v: u32| (0..3).map(|i| rgb(v)[i].abs_diff(rgb(bg)[i])).max().unwrap();
    // what can be reached from the border without leaving the background colour. Dark parts inside an icon stay.
    let (w, n) = (part.w.max(1) as usize, part.px.len());
    let mut open = vec![false; n];
    let mut next: Vec<usize> = (0..n).filter(|i| i % w == 0 || i % w == w - 1 || *i < w || i + w >= n).collect();
    let beside = |i: usize| [(i % w > 0).then(|| i - 1), (i % w < w - 1).then_some(i + 1), i.checked_sub(w), (i + w < n).then_some(i + w)];
    while let Some(i) = next.pop() {
        if !open[i] && far(part.px[i]) < 6 {
            open[i] = true;
            next.extend(beside(i).into_iter().flatten());
        }
    }
    let mut out = Image::new(part.w, part.h);
    for (i, v) in part.px.iter().enumerate() {
        let c = rgb(*v);
        let grey = c.iter().max().unwrap() - c.iter().min().unwrap() < 40;
        let letter = i as i32 % part.w >= letters && grey;
        let edge = |i: usize| beside(i).into_iter().flatten().any(|j| open[j]);
        if !letter && !open[i] && edge(i) {
            // the soft edge is a mix of the icon and the menu. The icon is what its neighbours further in are, and the menu is taken out
            let (b, mut full) = (rgb(bg).map(|v| v as f32), c.map(|v| v as f32));
            for j in beside(i).into_iter().flatten().filter(|j| !open[*j]) {
                if far(part.px[j]) as f32 > (0..3).map(|k| (full[k] - b[k]).abs()).fold(0.0, f32::max) { full = rgb(part.px[j]).map(|v| v as f32) }
            }
            let (up, down) = (0..3).fold((0.0, 0.001), |s, k| (s.0 + (c[k] as f32 - b[k]) * (full[k] - b[k]), s.1 + (full[k] - b[k]).powi(2)));
            let a = (up / down).clamp(0.0, 1.0);
            let c: [u32; 3] = std::array::from_fn(|k| (c[k] as f32 - (1.0 - a) * b[k]).clamp(0.0, a * 255.0) as u32);
            out.px[i] = ((a * 255.0) as u32) << 24 | c[0] << 16 | c[1] << 8 | c[2];
            continue;
        }
        let a = if letter { far(*v) * 255 / 200 } else if open[i] { 0 } else { 255 }.min(255);
        let c = if letter { ink.map(u32::from) } else { c };
        out.px[i] = a << 24 | c[0] * a / 255 << 16 | c[1] * a / 255 << 8 | c[2] * a / 255;
    }
    out
}

/// Icons of the programs that have an entry in menus, sharper than the small pictures in there. None while it is looked for.
static SHARP: LazyLock<Mutex<HashMap<(String, i32), Option<Image>>>> = LazyLock::new(Default::default);
static APPS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| win::folder_items("shell:AppsFolder", SIGDN_PARENTRELATIVEPARSING));

/// The program an entry is about: its name is in the text, as whole words.
fn program<'a>(text: &str, apps: &'a [(String, String)]) -> Option<&'a str> {
    let t = format!(" {} ", text.to_lowercase().replace(['.', '\u{2026}', '"'], " "));
    let known = [("open with code", "visual studio code"), ("microsoft defender", "windows security"), ("7-zip", "7-zip file manager")];
    let name = known.iter().find(|k| t.contains(k.0)).map(|k| k.1);
    apps.iter().filter(|a| match name { Some(n) => a.0.to_lowercase() == n, None => a.0.len() > 4 && t.contains(&format!(" {} ", a.0.to_lowercase())) })
        .max_by_key(|a| a.0.len()).map(|a| a.1.as_str())
}

fn sharp(text: &str, size: i32) -> Option<Image> {
    let key = (text.to_string(), size);
    if let Some(i) = SHARP.lock().unwrap().get(&key) { return i.clone() }
    SHARP.lock().unwrap().insert(key.clone(), None);
    std::thread::spawn(move || {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let icon = program(&key.0, &APPS).and_then(|id| win::icon(&format!("shell:AppsFolder\\{id}"), 4 * key.1)); // drawn smaller, from many pixels
        SHARP.lock().unwrap().insert(key, icon);
    });
    None
}

/// How much shade the text needs, so it can still be read on the worst part of what is behind the menu.
fn needed(back: &Image, dark_text: bool) -> f32 {
    let step = 24;
    let mut most = 0f32;
    for y in (0..back.h).step_by(step) {
        for x in (0..back.w).step_by(step) {
            let v = back.crop(x, y, (step as i32).min(back.w - x), (step as i32).min(back.h - y)).brightness();
            most = most.max(if dark_text { (0.6 - v) / (1.0 - v).max(0.01) } else { (v - 0.42) / v.max(0.01) });
        }
    }
    most
}

impl Menu {
    fn ink(&self) -> [u8; 3] {
        glass::ink(self.shade)
    }

    fn column(&self) -> i32 {
        (if self.plain { 8.0 } else { COLUMN } * self.s) as i32
    }

    /// Icons, and entries a program draws itself, come from a picture of the real menu.
    fn look(&mut self) {
        let shot = win::shot(self.real, self.rect.right - self.rect.left, self.rect.bottom - self.rect.top);
        let (column, ink, edge) = (self.column(), self.ink(), (2.0 * self.s) as i32);
        self.icons.resize(self.items.len(), Image::default());
        for (it, icon) in self.items.iter().zip(&mut self.icons) {
            let (x, y, w, h) = it.r;
            if it.sign.is_some() || it.kind & MFT_SEPARATOR.0 != 0 || y < 0 || y + h > shot.h || h <= 2 * edge || w <= column + edge {
                continue;
            }
            let bg = shot.px[((y + h / 2) * shot.w + x + column - edge) as usize]; // always free, between icon and text
            let own = it.text.is_empty();
            if it.state & MFS_HILITE.0 != 0 && icon.px.iter().any(|p| *p != 0) { continue } // the light below the mouse would come along
            if own || !self.plain && it.state & MFS_CHECKED.0 == 0 {
                let wide = if own { w - 2 * edge } else { column - edge - x - edge };
                *icon = cut_out(&shot, (x + edge, y + edge, wide, h - 2 * edge), bg, if own { column - edge } else { i32::MAX }, glass::paint(ink, glass::On::Text));
                if !own && icon.px.iter().any(|p| *p != 0) && let Some(better) = sharp(&it.text, (16.0 * self.s).round() as i32) {
                    let full = |i: &usize| icon.px[*i] != 0;
                    let (n, wide) = (icon.px.len(), icon.w as usize);
                    let xs = (0..n).filter(full).map(|i| i % wide);
                    let (l, r) = (xs.clone().min().unwrap_or(0), xs.max().unwrap_or(0));
                    let mut new = Image::new(icon.w, icon.h);
                    let small = better.shrunk((16.0 * self.s).round() as i32);
                    new.stamp(&small, (l + r + 1) as i32 / 2 - small.w / 2, (new.h - small.h) / 2);
                    *icon = new;
                }
            }
        }
    }

    /// Draws the entries, without what is behind them.
    fn lay_out(&mut self) {
        let (s, pad, ink) = (self.s, (PAD * self.s) as i32, self.ink());
        let other = glass::opposite(ink);
        let mix = |k: f32| -> [u8; 3] { std::array::from_fn(|i| (ink[i] as f32 * k + other[i] as f32 * (1.0 - k)) as u8) };
        let mut c = Image::new(self.glass.w, self.glass.h);
        let mut carved = self.glass.clone();
        let tall = self.rect.bottom - self.rect.top;
        for (it, icon) in self.items.iter().zip(&self.icons) {
            let (x, y, w, h) = it.r;
            if y < 0 || y + h > tall {
                continue; // scrolled out of a very long menu
            }
            let middle = pad + y + h / 2;
            if it.kind & MFT_SEPARATOR.0 != 0 {
                carved.groove(Rect { x: (pad + x) as f32 + 8.0 * s, y: (pad + y) as f32, w: w as f32 - 16.0 * s, h: h as f32 }, s, true);
                continue;
            }
            let edge = (2.0 * s) as i32;
            for (j, row) in icon.px.chunks(icon.w.max(1) as usize).enumerate() {
                let to = ((pad + y + edge + j as i32) * c.w + pad + x + edge) as usize;
                c.px[to..to + row.len()].copy_from_slice(row);
            }
            if it.text.is_empty() {
                continue;
            }
            let off = it.state & MFS_DISABLED.0 != 0;
            let colour = if off { mix(0.5) } else { ink };
            let mut put = |text: &str, face: &str, size: f32, weight: i32, colour, left: Option<i32>| {
                let m = win::text(text, face, size * s, weight);
                let m = crate::pen::cut(m, (w as f32 - 16.0 * s) as i32, size * s);
                let colour = glass::paint(colour, if face == GLYPHS { glass::On::Icon } else { glass::On::Text });
                c.mask(&m, left.unwrap_or(pad + x + w - (12.0 * s) as i32 - m.w), middle - m.h / 2, colour);
            };
            let start = pad + x + self.column() + if self.plain { (4.0 * s) as i32 } else { 0 };
            put(&it.text, FONT, 12.0, if it.state & MFS_DEFAULT.0 != 0 { 600 } else { 400 }, colour, Some(start));
            if it.state & MFS_CHECKED.0 != 0 {
                let mark = if it.kind & MFT_RADIOCHECK.0 != 0 { "\u{E915}" } else { "\u{E73E}" };
                put(mark, GLYPHS, 12.0, 400, colour, Some(pad + x + if self.plain { 0 } else { (10.0 * s) as i32 }));
            } else if let Some(i) = it.sign {
                put(&i.to_string(), GLYPHS, 14.0, 400, colour, Some(pad + x + (10.0 * s) as i32));
            }
            if it.more {
                put("\u{E76C}", GLYPHS, 9.0, 400, mix(0.8), None);
            } else if !it.keys.is_empty() {
                put(&it.keys, FONT, 11.0, 400, mix(if off { 0.45 } else { 0.72 }), None);
            }
        }
        (self.content, self.carved) = (c, carved);
    }

    fn build(&mut self) -> Option<()> {
        self.items = read(self.menu, &self.rect, self.real)?;
        self.lit = vec![0.0; self.items.len()];
        let (c, s, pad) = (Config::load(), self.s, (PAD * self.s) as i32);
        let (w, h) = (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top);
        let (cw, ch) = (w + 2 * pad, h + 2 * pad);
        // more blur and shade than a panel: small text, close together
        // ponytail: a still picture. A menu is open for a moment; lens.rs could keep it moving.
        let back = win::grab(self.rect.left - pad, self.rect.top - pad, cw, ch, SHRINK);
        self.shade = (back.brightness() > 0.6) as u8 as f32;
        let [r, g, b] = glass::opposite(self.ink());
        let all = Rect { x: -2.0, y: -2.0, w: back.w as f32 + 4.0, h: back.h as f32 + 4.0 };
        let look = glass::Look { frost: c.panel_frost as f32 / 10.0 * 2.0 + 2.0, ..c.look() };
        let mut back = back.blur((look.frost * s / 2.0 / SHRINK as f32).round() as i32);
        let shade = (c.panel_shade as f32 / 100.0 + 0.2).max(needed(&back, self.shade > 0.5)).min(0.85);
        back.fill(all, 0.0, [r, g, b, (shade * 255.0) as u8]);
        let rect = Rect { x: pad as f32, y: pad as f32, w: w as f32, h: h as f32 };
        self.glass = glass::sheet(cw, ch, rect, 12.0 * s, &back, SHRINK as f32, s, look);
        self.out = win::Surface::new(cw, ch);
        self.icons = vec![Image::default(); self.items.len()];
        Some(())
    }

    /// One screen refresh. False when this menu is done with.
    fn step(&mut self) -> bool {
        let dt = self.since.elapsed().as_secs_f32().min(0.05);
        self.since = Instant::now();
        let mut rect = RECT::default();
        let there = unsafe { IsWindowVisible(self.real).as_bool() && GetWindowRect(self.real, &mut rect).is_ok() };
        let at = |s: &Menu| (s.rect.left - (PAD * s.s) as i32, s.rect.top - (PAD * s.s) as i32);
        if self.frames == 0 {
            self.waited += 1;
            if !there || rect.right - rect.left < 8 || self.waited < 3 {
                return self.waited < 60; // two frames, so the menu itself is not in the picture behind it
            }
            self.rect = rect;
            if self.build().is_none() {
                return false;
            }
            unsafe { _ = SetWindowPos(self.ours, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
        }
        if !there && !self.closing {
            self.closing = true;
            see_through(self.real, false); // hidden now, so nobody sees it change back
        }
        let alpha = (self.alpha + if self.closing { -dt / 0.09 } else { dt / 0.09 }).clamp(0.0, 1.0);
        if self.closing {
            self.alpha = alpha;
            let (x, y) = at(self);
            self.out.show(self.ours, x, y, (alpha * 255.0) as u8);
            return alpha > 0.0;
        }
        if rect != self.rect {
            return false; // it grew or moved: starts over, see `event`
        }
        let Some(now) = read(self.menu, &self.rect, self.real) else { return false };
        self.frames += 1;
        let hot = |i: &Item| i.state & MFS_HILITE.0 != 0 && i.kind & MFT_SEPARATOR.0 == 0;
        let same = |a: &Item, b: &Item| a.state & !MFS_HILITE.0 == b.state & !MFS_HILITE.0 && a.r == b.r && a.text == b.text && a.keys == b.keys;
        let mut draw = alpha != self.alpha;
        self.alpha = alpha;
        let changed = now.len() != self.items.len() || !now.iter().zip(&self.items).all(|(a, b)| same(a, b));
        self.items = now;
        self.lit.resize(self.items.len(), 0.0);
        if changed || LOOKS.contains(&(self.frames - 1)) {
            self.look();
            self.lay_out();
            draw = true;
        }
        for (lit, it) in self.lit.iter_mut().zip(&self.items) {
            let to = (*lit + if hot(it) { dt / 0.07 } else { -dt / 0.14 }).clamp(0.0, 1.0);
            draw |= to != *lit;
            *lit = to;
        }
        if draw {
            let (s, pad, [r, g, b]) = (self.s, (PAD * self.s) as i32, self.ink());
            let mut base = self.carved.clone();
            for (lit, it) in self.lit.iter().zip(&self.items).filter(|l| *l.0 > 0.0) {
                let r_ = Rect { x: (pad + it.r.0) as f32 + 3.0 * s, y: (pad + it.r.1) as f32 + s, w: it.r.2 as f32 - 6.0 * s, h: it.r.3 as f32 - 2.0 * s };
                base.fill(r_, 8.0 * s, [r, g, b, (lit * 50.0) as u8]);
            }
            let mut img = Image::new(base.w, base.h);
            img.compose(&base, &self.content, (0, 0), 1.0, 0.0, 0.0);
            let (x, y) = at(self);
            self.out.present_at(self.ours, &img, x, y, (self.alpha * 255.0) as u8);
        }
        true
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if !self.closing {
            see_through(self.real, false);
        }
        unsafe { _ = DestroyWindow(self.ours) };
    }
}

fn wanted(h: HWND) -> bool {
    let mut class = [0u16; 16];
    let n = unsafe { GetClassNameW(h, &mut class) } as usize;
    class[..n] == *unsafe { MENU.as_wide() } && Config::load().menus == 1 && win::fullscreen() != Some(true) // nothing of ours over a game
}

fn cover(h: HWND) {
    unsafe {
        OPEN.with_borrow_mut(|o| o.retain(|m| m.real != h)); // the same window, used again
        let mut menu = 0;
        SendMessageTimeoutW(h, GET_MENU, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 200, Some(&mut menu));
        if menu == 0 || !see_through(h, true) {
            see_through(h, false);
            return;
        }
        let menu = HMENU(menu as _);
        let mut info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_STYLE, ..Default::default() };
        _ = GetMenuInfo(menu, &mut info);
        let inst = GetModuleHandleW(None).unwrap().into();
        let Ok(ours) = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("SqueegeeMenu"), None,
            WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None) else {
            see_through(h, false);
            return;
        };
        let m = Menu { real: h, ours, menu, rect: RECT::default(), since: Instant::now(), frames: 0, waited: 0, items: vec![], icons: vec![], lit: vec![],
            glass: Image::default(), carved: Image::default(), content: Image::default(), shade: 0.0, alpha: 0.0, closing: false, plain: info.dwStyle.contains(MNS_NOCHECK),
            s: win::monitor_of(h).scale, out: win::Surface::new(1, 1) };
        OPEN.with_borrow_mut(|o| o.push(m));
        _ = PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0)); // this runs inside GetMessage, which goes on waiting otherwise
    }
}

extern "system" fn event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, _: i32, _: u32, _: u32) {
    if event != EVENT_SYSTEM_MENUPOPUPSTART && object == OBJID_WINDOW.0 { crate::takeover::seen(h, event == EVENT_OBJECT_SHOW) }
    if event == EVENT_OBJECT_SHOW {
        if object == OBJID_WINDOW.0 {
            crate::popup::seen(h);
            win::stray(h);
        }
        return;
    }
    if event == EVENT_OBJECT_CREATE && object != OBJID_WINDOW.0 || !wanted(h) {
        return;
    }
    if event == EVENT_OBJECT_CREATE {
        see_through(h, true); // already now, or the normal menu would flash up
    } else {
        cover(h);
    }
}

extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Watches for menus from now on, on a thread of its own.
pub fn start() {
    std::thread::spawn(|| unsafe {
        restore();
        let Ok(inst) = GetModuleHandleW(None) else { return };
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst.into(), lpszClassName: w!("SqueegeeMenu"), ..Default::default() });
        for e in [EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_MENUPOPUPSTART] {
            SetWinEventHook(e, e, None, Some(event), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        let mut m = MSG::default();
        loop {
            if OPEN.with_borrow(|o| o.is_empty()) {
                if !GetMessageW(&mut m, None, 0, 0).as_bool() {
                    return;
                }
                DispatchMessageW(&m);
                continue;
            }
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            // taken out, because our own windows may call back in
            let mut open = OPEN.take();
            let mut again = vec![];
            open.retain_mut(|m| {
                let keep = m.step();
                if !keep && m.frames > 0 && !m.closing && IsWindowVisible(m.real).as_bool() {
                    again.push(m.real);
                }
                keep
            });
            OPEN.with_borrow_mut(|o| o.splice(0..0, open).for_each(drop));
            again.into_iter().for_each(cover);
            _ = DwmFlush();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_entries_carry_their_icon() {
        unsafe {
            let m = CreatePopupMenu().unwrap();
            add(m, LAST, 7, "Cut & paste", '\u{E718}');
            let mut i = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_ID | MIIM_DATA, ..Default::default() };
            GetMenuItemInfoW(m, 0, true, &mut i).unwrap();
            _ = DestroyMenu(m);
            assert_eq!((i.wID, sign(i.dwItemData)), (7, Some('\u{E718}')));
        }
        assert_eq!((sign(0), sign(0xE718), sign(0x7FF6_1234_E718)), (None, None, None)); // what other programs keep there
    }

    /// A picture of our icons beside their entries: SHOTS=folder.
    #[test]
    #[ignore]
    fn our_menu() {
        let all = [('\u{E8A7}', "Open new"), ('\u{E737}', "A window"), ('\u{EA18}', "Run as administrator"), ('\u{E838}', "Open file location"), ('\u{E718}', "Pin to dock"),
            ('\u{E77A}', "Unpin from dock"), ('\u{E72B}', "Move left"), ('\u{E72A}', "Move right"), ('\u{E8BB}', "Close window"), ('\u{EA39}', "End task"), ('\u{ED1A}', "Hide handle"),
            ('\u{E890}', "Show handle"), ('\u{E9D9}', "Task Manager"), ('\u{E771}', "Squeegee settings"), ('\u{E7E8}', "Quit Squeegee"), ('\u{E756}', "Terminal"), ('\u{E7F4}', "Show desktop"),
            ('\u{E713}', "Settings"), ('\u{E823}', "Next clock face"), ('\u{E90D}', "Arrange down the right side"), ('\u{E70D}', "Show its processes"), ('\u{E8C8}', "Copy path")];
        let (s, tall) = (1.5, 35);
        let (w, h) = (330, tall * all.len() as i32);
        let items: Vec<Item> = all.iter().enumerate().map(|(i, a)| Item { r: (0, i as i32 * tall, w, tall), text: a.1.into(), sign: Some(a.0), ..Default::default() }).collect();
        let mut glass = Image::new(w + 48, h + 48);
        glass.px.fill(0xFF26282B);
        let mut m = Menu { real: HWND::default(), ours: HWND::default(), menu: HMENU::default(), rect: RECT { left: 0, top: 0, right: w, bottom: h }, since: Instant::now(), frames: 0, waited: 0,
            icons: vec![Image::default(); items.len()], lit: vec![], items, glass, carved: Image::default(), content: Image::default(), shade: 0.0, alpha: 0.0, closing: true, plain: false, s,
            out: win::Surface::new(1, 1) };
        m.lay_out();
        let mut img = Image::new(m.carved.w, m.carved.h);
        img.compose(&m.carved, &m.content, (0, 0), 1.0, 0.0, 0.0);
        let mut b: Vec<u8> = [img.w as u32, img.h as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        b.extend(img.px.iter().flat_map(|p| (p | 0xFF000000).to_le_bytes()));
        std::fs::write(format!("{}/page-ourmenu.raw", std::env::var("SHOTS").unwrap()), b).unwrap();
    }

    #[test]
    fn entries_are_read_and_icons_cut_out() {
        assert_eq!(label("&Undo Rename\tCtrl+Z"), ("Undo Rename".into(), "Ctrl+Z".into()));
        assert_eq!(label("Black && &White").0, "Black & White");
        let flat = |c| Image { w: 60, h: 60, px: vec![c; 3600] };
        assert!(needed(&flat(0xFFFFFFFF), true) <= 0.0 && needed(&flat(0xFF000000), true) > 0.55);
        assert!(needed(&flat(0xFF000000), false) <= 0.0 && needed(&flat(0xFFFFFFFF), false) > 0.55);
        // a red icon and white letters on a dark menu
        let mut p = Image { w: 6, h: 1, px: vec![0xFF2B2B2B; 6] };
        p.px[1] = 0xFFFF0000;
        p.px[4] = 0xFFFFFFFF;
        let c = cut_out(&p, (0, 0, 6, 1), 0xFF2B2B2B, 3, glass::DARK);
        assert_eq!(c.px[0], 0);
        // half red, half menu: only the red stays, whatever the menu looks like
        let soft = Image { w: 4, h: 1, px: vec![0xFFFFFFFF, 0xFFFF7F7F, 0xFFFF0000, 0xFFFF0000] };
        let soft = cut_out(&soft, (0, 0, 4, 1), 0xFFFFFFFF, 9, glass::DARK).px[1].to_be_bytes();
        assert!(soft[0].abs_diff(128) < 4 && soft[1].abs_diff(128) < 4 && soft[2] < 4, "{soft:?}");
        let apps: Vec<(String, String)> = ["Visual Studio Code", "WinRAR", "Win", "Paint"].iter().map(|n| (n.to_string(), n.to_uppercase())).collect();
        assert_eq!(["Open with Code", "WinRAR", "Edit with Paint", "Painting", "Copy"].map(|t| program(t, &apps)), [Some("VISUAL STUDIO CODE"), Some("WINRAR"), Some("PAINT"), None, None]);
        // a dark middle belongs to the icon
        let mut ring = Image { w: 5, h: 5, px: vec![0xFF2B2B2B; 25] };
        [6, 7, 8, 11, 13, 16, 17, 18].iter().for_each(|i| ring.px[*i] = 0xFFFF0000);
        let ring = cut_out(&ring, (0, 0, 5, 5), 0xFF2B2B2B, 9, glass::DARK);
        assert_eq!((ring.px[0], ring.px[12]), (0, 0xFF2B2B2B));
        assert_eq!(c.px[1], 0xFFFF0000);
        let [r, g, b] = glass::DARK.map(u32::from);
        assert_eq!(c.px[4], 0xFF000000 | r << 16 | g << 8 | b);
    }

    /// Pictures of a real menu and of what is cut out of it: SHOTS=folder, WHAT=file or folder.
    #[test]
    #[ignore]
    fn icons_of_a_menu() {
        unsafe { _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let (dir, what) = (std::env::var("SHOTS").unwrap(), std::env::var("WHAT").unwrap());
        std::thread::spawn(move || unsafe {
            std::thread::sleep(std::time::Duration::from_millis(1800));
            let mut h = HWND::default();
            while let Ok(n) = FindWindowExW(None, Some(h), MENU, None) { h = n; if IsWindowVisible(h).as_bool() { break } }
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).unwrap();
            let shot = win::shot(h, r.right - r.left, r.bottom - r.top);
            let mut b: Vec<u8> = [shot.w as u32, shot.h as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
            b.extend(shot.px.iter().flat_map(|p| (p | 0xFF000000).to_le_bytes()));
            std::fs::write(format!("{dir}/page-menu.raw"), b).unwrap();
            println!("dpi {} background {:x}", windows::Win32::UI::HiDpi::GetDpiForWindow(h), shot.px[(shot.w * 20 + 6) as usize]);
            std::process::exit(0);
        });
        crate::shell::begin();
        let h = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        crate::shell::run(h, crate::shell::Do::Menu(vec![what], String::new()));
    }
}
