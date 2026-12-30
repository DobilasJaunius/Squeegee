//! Windows as cards of glass with a live picture in each: above an icon of the dock while the mouse is on it, and for Alt+Tab.
//! The glass is an ordinary layered window of ours. A second, clear window above it holds the pictures, which Windows itself
//! draws and keeps moving, so they cost us next to nothing. All of it runs on a thread of its own and is let go when closed.
use crate::config::Config;
use crate::glass::{self, Image, Rect};
use crate::ink::{Ink, PAD, RED, mix, rect, tone, within};
use crate::win::Surface;
use crate::{droplet, win};
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HRESULT, IUnknown, Interface, PCSTR, PCWSTR, Result, w};

const HOVER: u32 = WM_APP + 1; // the dock left a message in WANT
/// Keys while Alt is held, with what to do in wParam.
pub const KEY: u32 = WM_APP + 2;
pub const NEXT: usize = 0;
pub const BACK: usize = 1;
pub const UP: usize = 2;
pub const DOWN: usize = 3;
pub const TAKE: usize = 4; // Alt was let go
pub const CANCEL: usize = 5;

const OPEN: usize = 1; // timers
const SHUT: usize = 2;
const CHECK: usize = 3;
const WAIT: u32 = 300; // ms on an icon before its windows show
const GRACE: u32 = 220; // ms for the way from the dock to the cards
const TAP: u32 = 80; // ms: a quicker Alt+Tab switches without showing anything

const RADIUS: f32 = 26.0;
const EDGE: f32 = 10.0; // between the glass and the cards
const GAP: f32 = 4.0;
const HEAD: f32 = 36.0; // of a card, with icon and title
const IN: f32 = 8.0; // around the picture
const LEAST: f32 = 132.0; // width of a picture's place
const SHRINK: i32 = 2;
const FADE: f32 = 0.11;

/// The dock wants the windows of one app shown above this place, or nothing any more.
pub struct Want { pub windows: Vec<isize>, pub middle: f32, pub bottom: f32 }

static WANT: Mutex<Option<Want>> = Mutex::new(None);
static HOME: AtomicIsize = AtomicIsize::new(0);
/// The icon of every open window, from the dock, which has them anyway.
pub static ICONS: Mutex<Vec<(isize, Image)>> = Mutex::new(vec![]);

pub fn hwnd() -> HWND {
    HWND(HOME.load(Relaxed) as _)
}

pub fn hover(want: Option<Want>) {
    *WANT.lock().unwrap() = want;
    unsafe { _ = PostMessageW(Some(hwnd()), HOVER, WPARAM(0), LPARAM(0)) };
}

/// Puts the cards of the dock away at once.
pub fn close() {
    *WANT.lock().unwrap() = None;
    unsafe { _ = PostMessageW(Some(hwnd()), HOVER, WPARAM(1), LPARAM(0)) };
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit { Card(isize), Close(isize) }

struct Card {
    h: isize,
    title: String,
    icon: Image,
    r: Rect,
    picture: Rect,
}

// ---- the live pictures

type MakeThumbnail = unsafe extern "system" fn(HWND, HWND, u32, *const DWM_THUMBNAIL_PROPERTIES, *mut core::ffi::c_void, *mut *mut core::ffi::c_void, *mut isize) -> HRESULT;

struct Pictures {
    dev: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    root: IDCompositionVisual2,
    all: Vec<isize>,
    make: MakeThumbnail,
}

impl Pictures {
    fn new(h: HWND) -> Result<Self> {
        unsafe {
            // Has no name, only the number 147. It is what makes round corners possible; the taskbar of Windows uses it too.
            let make = GetProcAddress(LoadLibraryW(w!("dwmapi.dll"))?, PCSTR(147 as _)).ok_or_else(Error::from_thread)?;
            let dev: IDCompositionDesktopDevice = DCompositionCreateDevice3(None::<&IUnknown>)?;
            let (target, root) = (dev.CreateTargetForHwnd(h, true)?, dev.CreateVisual()?);
            target.SetRoot(&root)?;
            Ok(Pictures { dev, _target: target, root, all: vec![], make: std::mem::transmute::<unsafe extern "system" fn() -> isize, MakeThumbnail>(make) })
        }
    }

    fn clear(&mut self) {
        unsafe {
            _ = self.root.RemoveAllVisuals();
            self.all.drain(..).for_each(|t| _ = DwmUnregisterThumbnail(t));
        }
    }

    /// `r` in pixels.
    fn add(&mut self, home: HWND, of: isize, r: Rect, radius: f32) -> Result<()> {
        unsafe {
            let (w, h) = (r.w.round(), r.h.round());
            let place = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY, rcDestination: place, opacity: 255, fVisible: true.into(), ..Default::default() };
            let (mut visual, mut t) = (std::ptr::null_mut(), 0);
            (self.make)(home, HWND(of as _), 0, &p, self.dev.as_raw(), &mut visual, &mut t).ok()?;
            self.all.push(t);
            let picture = IDCompositionVisual::from_raw(visual);
            let (frame, clip) = (self.dev.CreateVisual()?, self.dev.CreateRectangleClip()?);
            clip.SetRight2(w)?;
            clip.SetBottom2(h)?;
            clip.SetTopLeftRadiusX2(radius)?;
            clip.SetTopLeftRadiusY2(radius)?;
            clip.SetTopRightRadiusX2(radius)?;
            clip.SetTopRightRadiusY2(radius)?;
            clip.SetBottomLeftRadiusX2(radius)?;
            clip.SetBottomLeftRadiusY2(radius)?;
            clip.SetBottomRightRadiusX2(radius)?;
            clip.SetBottomRightRadiusY2(radius)?;
            frame.SetClip(&clip)?;
            frame.SetOffsetX2(r.x.round())?;
            frame.SetOffsetY2(r.y.round())?;
            frame.AddVisual(&picture, false, None)?;
            self.root.AddVisual(&frame, false, None)
        }
    }

    fn commit(&self) {
        unsafe { _ = self.dev.Commit() };
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.clear();
    }
}

/// How large the picture of a window is. None if Windows has none.
fn size_of_picture(home: HWND, of: isize) -> Option<(f32, f32)> {
    unsafe {
        let t = DwmRegisterThumbnail(home, HWND(of as _)).ok()?;
        let size = DwmQueryThumbnailSourceSize(t).ok();
        _ = DwmUnregisterThumbnail(t);
        size.filter(|s| s.cx > 0 && s.cy > 0).map(|s| (s.cx as f32, s.cy as f32))
    }
}

/// Places cards for windows of these sizes in rows, with pictures at most `high`, and lower ones if they would not fit into
/// `room`. Gives back the card and the picture of each, and how much glass that takes.
fn layout(sizes: &[(f32, f32)], mut high: f32, room: (f32, f32)) -> (Vec<(Rect, Rect)>, (f32, f32)) {
    loop {
        let (mut rows, mut x): (Vec<Vec<(f32, f32, f32)>>, f32) = (vec![vec![]], 0.0);
        for (w, h) in sizes {
            let k = (high / h).min(high * 2.0 / w).min(1.0);
            let (pw, ph) = (w * k, h * k);
            let wide = pw.max(LEAST) + 2.0 * IN;
            if x > 0.0 && x + wide > room.0 - 2.0 * EDGE {
                rows.push(vec![]);
                x = 0.0;
            }
            rows.last_mut().unwrap().push((wide, pw, ph));
            x += wide + GAP;
        }
        let tall = HEAD + high + IN;
        let all = rows.len() as f32 * (tall + GAP) - GAP + 2.0 * EDGE;
        if all > room.1 && high > 60.0 {
            high = (high * 0.93).max(60.0);
            continue;
        }
        let long = |r: &Vec<(f32, f32, f32)>| r.iter().map(|c| c.0 + GAP).sum::<f32>() - GAP;
        let widest = rows.iter().map(long).fold(0.0, f32::max);
        let mut out = vec![];
        for (n, row) in rows.iter().enumerate() {
            let mut x = EDGE + (widest - long(row)) / 2.0;
            let y = EDGE + n as f32 * (tall + GAP);
            for (wide, pw, ph) in row {
                out.push((rect(x, y, *wide, tall), rect(x + (wide - pw) / 2.0, y + HEAD + (high - ph) / 2.0, *pw, *ph)));
                x += wide + GAP;
            }
        }
        return (out, (widest + 2.0 * EDGE, all));
    }
}

/// The card above or below: the one in the next row whose middle is closest.
fn beside(all: &[Rect], from: usize, down: bool) -> usize {
    let Some(f) = all.get(from) else { return from };
    let ys = all.iter().map(|r| r.y).filter(|y| if down { *y > f.y + 1.0 } else { *y < f.y - 1.0 });
    let Some(y) = (if down { ys.min_by(f32::total_cmp) } else { ys.max_by(f32::total_cmp) }) else { return from };
    let mid = |r: &Rect| r.x + r.w / 2.0;
    (0..all.len()).filter(|i| all[*i].y == y).min_by(|a, b| (mid(&all[*a]) - mid(f)).abs().total_cmp(&(mid(&all[*b]) - mid(f)).abs())).unwrap_or(from)
}

struct Cards {
    ink: Ink<Hit>,
    screen: win::Monitor,
    above: HWND, // the window with the pictures
    pictures: Option<Pictures>,
    list: Vec<Card>,
    switch: bool, // Alt+Tab, else the dock
    shown: bool,
    pick: usize,
    mark: Rect,       // the glass around the picked card, on its way there
    behind: Image,    // the screen as it was before we came
    from: (i32, i32), // its corner
    place: (f32, f32), // middle and bottom in pixels, for the dock
    glass: Image,
    out: Surface,
    pos: (i32, i32),
    alpha: f32,
    last: Instant,
    moving: bool,
    stale: bool,
}

thread_local!(static CARDS: RefCell<Option<Cards>> = const { RefCell::new(None) });

fn title(h: isize) -> String {
    let mut t = [0u16; 200];
    let n = unsafe { GetWindowTextW(HWND(h as _), &mut t) } as usize;
    String::from_utf16_lossy(&t[..n])
}

fn icon(h: isize, size: i32) -> Image {
    if let Some(i) = ICONS.lock().unwrap().iter().find(|i| i.0 == h) {
        return i.1.clone();
    }
    let app = win::app_of(HWND(h as _));
    win::icon(&app.target(), size).or_else(|| win::icon(&app.exe, size)).unwrap_or_default()
}

impl Cards {
    fn new(hwnd: HWND, above: HWND) -> Self {
        Cards { ink: Ink::new(hwnd, 1.0), screen: win::ours(), above, pictures: None, list: vec![], switch: false, shown: false, pick: 0, mark: rect(0.0, 0.0, 0.0, 0.0), behind: Image::default(), from: (0, 0),
            place: (0.0, 0.0), glass: Image::default(), out: Surface::new(1, 1), pos: (0, 0), alpha: 0.0, last: Instant::now(), moving: false, stale: false }
    }

    fn load(&mut self, windows: &[isize]) {
        self.screen = if self.switch { win::monitor_of(unsafe { GetForegroundWindow() }) } else { win::ours() }; // Alt+Tab comes where you work
        self.ink.scale = self.screen.scale * Config::load().size as f32 / 100.0;
        let size = (48.0 * self.ink.scale) as i32;
        self.list = windows.iter().map(|h| Card { h: *h, title: title(*h), icon: icon(*h, size), r: rect(0.0, 0.0, 0.0, 0.0), picture: rect(0.0, 0.0, 0.0, 0.0) }).collect();
        (self.ink.over, self.ink.down) = (None, None);
        self.ink.glow.clear();
    }

    /// Finds a place for every card and makes the glass for that. `again` takes the picture of the screen from before.
    fn arrange(&mut self, again: bool) {
        let (c, s, screen, area) = (Config::load(), self.ink.scale, self.screen.size(), self.screen.area);
        let sizes: Vec<_> = self.list.iter().map(|c| size_of_picture(self.above, c.h).unwrap_or((1600.0, 1000.0))).map(|(w, h)| (w / s, h / s)).collect();
        let (sw, sh) = (screen.0 as f32 / s, screen.1 as f32 / s);
        let (places, (w, h)) = if self.switch { layout(&sizes, 176.0, (sw * 0.88, sh * 0.8)) } else { layout(&sizes, 138.0, (sw - 24.0, sh * 0.5)) };
        for (c, (r, p)) in self.list.iter_mut().zip(places) {
            (c.r, c.picture) = (r, p);
        }
        let pad = (PAD * s).round();
        let (cw, ch) = ((w * s + 2.0 * pad).ceil() as i32, (h * s + 2.0 * pad).ceil() as i32);
        self.pos = if self.switch {
            (area.left + (screen.0 - cw) / 2, area.top + (screen.1 - ch) / 2)
        } else {
            let edge = 12.0 * s - pad;
            ((self.place.0 - cw as f32 / 2.0).min(area.right as f32 - edge - cw as f32).max(area.left as f32 + edge) as i32, (self.place.1 + pad) as i32 - ch)
        };
        if !again {
            // for the dock as wide as the screen, so that going to the next icon needs no new one, which would have us in it
            let (top, bottom) = if self.switch { (area.top, area.bottom) } else { ((self.place.1 - 330.0 * s).max(area.top as f32) as i32, (self.place.1 + 2.0 * pad) as i32) };
            self.from = (area.left, top);
            self.behind = win::grab(area.left, top, screen.0, bottom - top, SHRINK);
        }
        let mut back = self.behind.crop((self.pos.0 - self.from.0) / SHRINK, (self.pos.1 - self.from.1) / SHRINK, cw / SHRINK + 1, ch / SHRINK + 1);
        self.ink.tone = tone(back.brightness() > 0.6);
        let [r, g, b] = glass::opposite(self.ink.tone.ink);
        let all = rect(-2.0, -2.0, back.w as f32 + 4.0, back.h as f32 + 4.0);
        back.fill(all, 0.0, [r, g, b, ((c.window_shade as f32 / 100.0 + 0.15).min(1.0) * 255.0) as u8]);
        let look = glass::Look { frost: c.window_blur as f32 / 10.0, ..c.look() };
        let blur = (look.frost * s / 2.0 / SHRINK as f32).round() as i32;
        self.glass = glass::sheet(cw, ch, rect(pad, pad, w * s, h * s), RADIUS * s, &back.blur(blur), SHRINK as f32, s, look);
        self.out = Surface::new(cw, ch);
        self.ink.kept.clear();
        self.mark = self.goal();
        self.stale = true;
    }

    /// Hands the live pictures to Windows. Without them the cards show icons.
    fn show_pictures(&mut self) {
        let s = self.ink.scale;
        if self.pictures.is_none() {
            self.pictures = Pictures::new(self.above).map_err(|e| win::note(&format!("live pictures: {e}"))).ok();
        }
        let Some(p) = &mut self.pictures else { return };
        p.clear();
        for c in &self.list {
            let r = c.picture;
            if size_of_picture(self.above, c.h).is_some() {
                _ = p.add(self.above, c.h, rect((r.x + PAD) * s, (r.y + PAD) * s, r.w * s, r.h * s), 9.0 * s);
            }
        }
        p.commit();
        unsafe { _ = SetWindowPos(self.above, Some(HWND_TOPMOST), self.pos.0, self.pos.1, self.glass.w, self.glass.h, SWP_NOACTIVATE | SWP_NOREDRAW) };
    }

    fn goal(&self) -> Rect {
        self.list.get(self.pick).map_or(rect(0.0, 0.0, 0.0, 0.0), |c| c.r)
    }

    fn open(&mut self, again: bool) {
        self.arrange(again);
        self.show_pictures();
        self.shown = true;
        self.draw();
        self.present();
        unsafe {
            // the glass first, then the pictures on it
            _ = SetWindowPos(self.ink.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            _ = SetWindowPos(self.above, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            SetTimer(Some(self.ink.hwnd), CHECK, if self.switch { 60 } else { 300 }, None);
        }
        self.animate();
    }

    fn animate(&mut self) {
        if !self.moving {
            (self.moving, self.last) = (true, Instant::now());
        }
    }

    /// Fades out; `step` lets go of everything at the end.
    fn shut(&mut self) {
        unsafe { [OPEN, SHUT, CHECK].iter().for_each(|t| _ = KillTimer(Some(self.ink.hwnd), *t)) };
        self.switch = false;
        if self.shown {
            self.shown = false;
            self.animate();
        }
    }

    fn draw(&mut self) {
        let (s, pad) = (self.ink.scale, PAD);
        let k = self.ink.tone;
        self.ink.hits.clear();
        self.ink.pieces.clear();
        self.ink.img.clone_from(&self.glass);
        let at = |r: Rect| rect(r.x + pad, r.y + pad, r.w, r.h);
        if self.switch {
            let m = at(self.mark);
            self.ink.tile(m, 17.0, 62.0);
            self.ink.ring(m, 17.0, k.accent);
        }
        let list = std::mem::take(&mut self.list);
        for c in &list {
            let (r, p) = (at(c.r), at(c.picture));
            self.ink.hit(r, Hit::Card(c.h));
            let lit = self.ink.lit(Hit::Card(c.h)).max(self.ink.lit(Hit::Close(c.h)));
            self.ink.fill(r, 17.0, k.ink, 34.0 * lit);
            let y = r.y + HEAD / 2.0;
            self.ink.img.draw(&c.icon, (r.x + 19.0) * s, y * s, 18.0 * s);
            self.ink.say(&c.title, r.x + 34.0, y - 0.5, 12.5, 500, k.text, r.w - 44.0 - 22.0 * lit);
            if lit > 0.02 {
                let x = r.x + r.w - 18.0;
                self.ink.hit(rect(x - 14.0, r.y, 28.0, HEAD), Hit::Close(c.h));
                let red = self.ink.lit(Hit::Close(c.h));
                self.ink.fill(rect(x - 10.0, y - 10.0, 20.0, 20.0), 10.0, RED, 230.0 * red);
                // comes in with the light: drawn in a colour between the ground and the text
                self.ink.glyph('\u{E711}', x, y, 9.0, mix(mix(glass::opposite(k.ink), k.text, lit), [255; 3], red));
            }
            if self.pictures.is_none() {
                self.ink.fill(p, 9.0, k.ink, 16.0);
                self.ink.img.draw(&c.icon, (p.x + p.w / 2.0) * s, (p.y + p.h / 2.0) * s, 44.0 * s);
            }
        }
        self.list = list;
        self.stale = false;
    }

    fn present(&mut self) {
        let a = (self.alpha.clamp(0.0, 1.0) * 255.0) as u8;
        self.out.present_at(self.ink.hwnd, &self.ink.img, self.pos.0, self.pos.1, a);
        unsafe { _ = SetLayeredWindowAttributes(self.above, COLORREF(0), a, LWA_ALPHA) };
    }

    fn step(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.033);
        self.last = Instant::now();
        let to = self.shown as u8 as f32;
        self.alpha += (to - self.alpha).clamp(-dt / FADE, dt / FADE);
        let goal = self.goal();
        let k = 1.0 - (-dt * 26.0).exp();
        let mut slides = false;
        if self.switch {
            for (v, g) in [(&mut self.mark.x, goal.x), (&mut self.mark.y, goal.y), (&mut self.mark.w, goal.w), (&mut self.mark.h, goal.h)] {
                let d = g - *v;
                slides |= d != 0.0;
                *v = if d.abs() < 0.4 { g } else { *v + d * k };
            }
        }
        let lights = self.ink.light(false);
        self.moving = slides || lights || self.alpha != to;
        if slides || lights || self.stale {
            self.draw();
        }
        if self.alpha == 0.0 && !self.shown {
            unsafe { _ = (ShowWindow(self.above, SW_HIDE), ShowWindow(self.ink.hwnd, SW_HIDE)) };
            // nothing is kept for next time but the two empty windows
            (self.pictures, self.glass, self.behind, self.ink.img, self.out) = (None, Image::default(), Image::default(), Image::default(), Surface::new(1, 1));
            self.ink.masks.clear();
            self.ink.kept.clear();
            self.list.clear();
            return;
        }
        self.present();
    }

    /// Windows that were closed or renamed meanwhile.
    fn check(&mut self) {
        let there = |h: isize| unsafe { IsWindow(Some(HWND(h as _))).as_bool() && IsWindowVisible(HWND(h as _)).as_bool() };
        let picked = self.list.get(self.pick).map(|c| c.h);
        let count = self.list.len();
        self.list.retain(|c| there(c.h));
        if self.list.is_empty() {
            return self.shut();
        }
        self.pick = self.list.iter().position(|c| Some(c.h) == picked).unwrap_or(self.pick.min(self.list.len() - 1));
        let mut renamed = false;
        for c in &mut self.list {
            let t = title(c.h);
            renamed |= t != c.title;
            c.title = t;
        }
        if count != self.list.len() {
            self.arrange(true);
            self.show_pictures();
        }
        if renamed || self.stale {
            self.stale = true;
            self.animate();
        }
    }

    // ---- use

    fn hover(&mut self, at_once: bool) {
        let h = Some(self.ink.hwnd);
        if self.switch {
            return;
        }
        let want = WANT.lock().unwrap().take();
        unsafe {
            _ = KillTimer(h, OPEN);
            match want {
                None if at_once => self.shut(),
                None if self.shown => _ = SetTimer(h, SHUT, GRACE, None),
                None => {}
                Some(w) => {
                    _ = KillTimer(h, SHUT);
                    let same = self.shown && self.list.iter().map(|c| c.h).eq(w.windows.iter().copied());
                    self.place = (w.middle, w.bottom);
                    if same {
                        return;
                    }
                    if self.shown {
                        self.load(&w.windows);
                        return self.open(true);
                    }
                    *WANT.lock().unwrap() = Some(w);
                    SetTimer(h, OPEN, WAIT, None);
                }
            }
        }
    }

    /// Gives back the window to go to.
    fn key(&mut self, key: usize) -> Option<HWND> {
        let h = Some(self.ink.hwnd);
        if !self.switch {
            if key != NEXT && key != BACK {
                return None;
            }
            let mut all: Vec<isize> = win::open_windows().iter().map(|h| h.0 as isize).collect();
            let front = unsafe { GetForegroundWindow() }.0 as isize;
            // windows that stay on top come first in the list of Windows, whatever was used last
            let at = all.iter().position(|h| *h == front);
            if let Some(at) = at {
                all[..=at].rotate_right(1);
            }
            if all.is_empty() {
                return None;
            }
            if self.shown || self.alpha > 0.0 {
                (self.shown, self.alpha) = (false, 0.0);
                self.step(); // the cards of the dock make way
            }
            self.switch = true;
            self.load(&all);
            self.pick = if key == BACK { all.len() - 1 } else { (at.is_some() as usize).min(all.len() - 1) };
            unsafe {
                [OPEN, SHUT].iter().for_each(|t| _ = KillTimer(h, *t));
                SetTimer(h, OPEN, TAP, None);
            }
            return None;
        }
        let n = self.list.len();
        match key {
            NEXT => self.pick = (self.pick + 1) % n,
            BACK => self.pick = (self.pick + n - 1) % n,
            UP | DOWN => self.pick = beside(&self.list.iter().map(|c| c.r).collect::<Vec<_>>(), self.pick, key == DOWN),
            CANCEL => self.shut(),
            _ => {
                let to = self.list.get(self.pick).map(|c| HWND(c.h as _));
                self.shut();
                return to;
            }
        }
        if self.shown {
            self.animate();
        }
        None
    }

    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<HWND> {
        let h = Some(self.ink.hwnd);
        match msg {
            HOVER => self.hover(wp.0 == 1),
            KEY => return self.key(wp.0),
            WM_TIMER if wp.0 == OPEN => {
                unsafe { _ = KillTimer(h, OPEN) };
                if self.switch {
                    self.open(false);
                } else if let Some(w) = WANT.lock().unwrap().take() {
                    self.load(&w.windows);
                    self.open(false);
                }
            }
            WM_TIMER if wp.0 == SHUT => self.shut(),
            WM_TIMER if wp.0 == CHECK => {
                // should the hook have missed it, for instance over a program with administrator rights
                if self.switch && unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } >= 0 && !cfg!(test) {
                    return self.key(TAKE);
                }
                self.check();
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP if self.shown => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.ink.hwnd, ..Default::default() };
                unsafe { _ = (TrackMouseEvent(&mut t), KillTimer(h, SHUT)) };
                let s = self.ink.scale;
                let (x, y) = (lp.0 as i16 as f32 / s, (lp.0 >> 16) as i16 as f32 / s);
                let over = self.ink.hits.iter().rev().find(|(r, _)| within(r, x, y)).map(|h| h.1);
                if over != self.ink.over {
                    self.ink.over = over;
                    self.animate();
                }
                match (msg, over) {
                    (WM_LBUTTONUP, Some(Hit::Card(c))) => {
                        self.shut();
                        return Some(HWND(c as _));
                    }
                    (WM_LBUTTONUP, Some(Hit::Close(c))) | (WM_MBUTTONUP, Some(Hit::Card(c) | Hit::Close(c))) => unsafe { _ = PostMessageW(Some(HWND(c as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) },
                    _ => {}
                }
            }
            WM_MOUSELEAVE => {
                self.ink.over = None;
                if self.shown {
                    self.animate();
                    if !self.switch {
                        unsafe { SetTimer(h, SHUT, GRACE, None) };
                    }
                }
            }
            _ => {}
        }
        None
    }
}

/// Goes to a window, with a small wave from its middle if wanted.
fn go(to: HWND, wave: bool) {
    let mut r = RECT::default();
    let m = win::monitor_of(to);
    if unsafe { IsIconic(to).as_bool() || GetWindowRect(to, &mut r).is_err() } {
        r = m.area;
    }
    let at = (((r.left + r.right) / 2).clamp(m.area.left, m.area.right - 1), ((r.top + r.bottom) / 2).clamp(m.area.top, m.area.bottom - 1));
    let same = unsafe { GetForegroundWindow() } == to;
    win::focus(to);
    if wave && !same && Config::load().tabs == 2 {
        droplet::ripple((at.0 as f32, at.1 as f32), m.scale);
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let (switch, to) = CARDS.with(|c| c.try_borrow_mut().ok().as_mut().and_then(|c| c.as_mut()).map_or((false, None), |c| (c.switch, c.message(msg, wp, lp))));
    if msg == KEY && matches!(wp.0, NEXT | BACK) && !switch && Config::load().tabs == 2 {
        droplet::warm(); // the wave may be wanted in a moment
    }
    if let Some(to) = to {
        win::done_switching();
        go(to, switch);
    }
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

unsafe fn create() -> Result<(HWND, HWND)> {
    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let make = |class: PCWSTR, wndproc: WNDPROC, ex: WINDOW_EX_STYLE| {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: wndproc, hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() });
            CreateWindowExW(ex | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
        };
        Ok((make(w!("SqueegeeCards"), Some(wndproc), Default::default())?, make(w!("SqueegeePictures"), Some(plain), WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP)?))
    }
}

/// Makes the two windows and waits for what the dock and the keys send.
pub fn start() {
    std::thread::spawn(|| unsafe {
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok((h, above)) = create() else { return };
        CARDS.set(Some(Cards::new(h, above)));
        HOME.store(h.0 as isize, Relaxed);
        run(None);
    });
}

/// Handles messages, forever or for some seconds.
fn run(seconds: Option<f32>) {
    let (mut m, from) = (MSG::default(), Instant::now());
    let turn = |m: &MSG| unsafe { DispatchMessageW(m) };
    while seconds.is_none_or(|s| from.elapsed().as_secs_f32() < s) {
        let moving = CARDS.with_borrow(|c| c.as_ref().is_some_and(|c| c.moving));
        if moving || seconds.is_some() {
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                turn(&m);
            }
            CARDS.with_borrow_mut(|c| c.iter_mut().filter(|c| c.moving).for_each(|c| c.step()));
            _ = unsafe { DwmFlush() };
        } else if unsafe { GetMessageW(&mut m, None, 0, 0) }.as_bool() {
            turn(&m);
        } else {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_fit_and_arrows_find_the_next_row() {
        let wide = (1700.0, 1000.0);
        let (one, size) = layout(&[wide], 176.0, (1500.0, 850.0));
        assert!((one[0].1.h - 176.0).abs() < 0.1 && size.0 < 340.0 && one[0].0.x == EDGE);
        for n in [2, 7, 19, 40] {
            let sizes: Vec<_> = (0..n).map(|i| if i % 3 == 0 { (300.0, 900.0) } else { wide }).collect();
            let (all, (w, h)) = layout(&sizes, 176.0, (1500.0, 850.0));
            assert!(all.len() == n && w <= 1500.0 && h <= 850.0, "{n}: {w} {h}");
            for (i, (c, p)) in all.iter().enumerate() {
                assert!(c.x >= EDGE - 0.1 && c.x + c.w <= w - EDGE + 0.1 && c.y + c.h <= h - EDGE + 0.1);
                assert!(p.x >= c.x && p.x + p.w <= c.x + c.w && p.y >= c.y + HEAD - 0.1 && p.y + p.h <= c.y + c.h);
                assert!(all[..i].iter().all(|(o, _)| o.x + o.w <= c.x || o.y + o.h <= c.y)); // none over another
            }
            let cards: Vec<Rect> = all.iter().map(|c| c.0).collect();
            let down = beside(&cards, 0, true);
            assert!(if cards[n - 1].y > cards[0].y { cards[down].y > cards[0].y && cards[beside(&cards, down, false)].y == cards[0].y } else { down == 0 });
        }
    }

    /// Shows both kinds on the screen with the windows that are open, and saves what that looks like: SHOTS=folder.
    #[test]
    #[ignore]
    fn on_screen() {
        unsafe {
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("SHOTS").unwrap();
        let (h, above) = unsafe { create() }.unwrap();
        CARDS.set(Some(Cards::new(h, above)));
        let with = |f: &mut dyn FnMut(&mut Cards)| CARDS.with_borrow_mut(|c| f(c.as_mut().unwrap()));
        let save = |name: &str| {
            let a = win::ours().area;
            let (w, h) = (a.right, a.bottom);
            let i = win::grab(0, 0, w, h, 1);
            let mut b: Vec<u8> = [w as u32, h as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
            b.extend(i.px.iter().flat_map(|p| (p | 0xFF000000).to_le_bytes()));
            std::fs::write(format!("{dir}/page-{name}.raw"), b).unwrap();
        };
        let all: Vec<isize> = win::open_windows().iter().map(|h| h.0 as isize).collect();
        for h in &all {
            println!("{:?} minimized {} {}", size_of_picture(above, *h), unsafe { IsIconic(HWND(*h as _)) }.as_bool(), win::app_of(HWND(*h as _)).name());
        }
        with(&mut |c| { c.key(NEXT); });
        let t = Instant::now();
        with(&mut |c| c.open(false));
        println!("Alt+Tab opened in {:?}, live pictures: {}", t.elapsed(), CARDS.with_borrow(|c| c.as_ref().unwrap().pictures.is_some()));
        run(Some(0.7));
        save("switch");
        with(&mut |c| { c.key(NEXT); });
        let t = Instant::now();
        with(&mut |c| c.draw());
        println!("one frame {:?}", t.elapsed());
        run(Some(0.4));
        save("next");
        with(&mut |c| { c.key(CANCEL); });
        run(Some(0.4));
        let t = Instant::now();
        with(&mut |c| { let m = win::ours(); c.place = (m.size().0 as f32 / 2.0, m.area.bottom as f32 - 86.0 * m.scale); c.load(&all[..all.len().min(3)]); c.open(false); c.ink.over = Some(Hit::Card(all[0])); });
        println!("above the dock in {:?}", t.elapsed());
        run(Some(0.7));
        save("hover");
        with(&mut |c| c.shut());
        run(Some(0.4));
        assert!(!unsafe { IsWindowVisible(h) }.as_bool());
    }
}
