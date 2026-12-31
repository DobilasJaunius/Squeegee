//! The small pop-ups for sound, brightness and airplane mode, in place of those of Windows. Explorer shows all of its own in one
//! window; that one is made see-through, and tells us that there is something to say. One with a slider is always about sound
//! or brightness, and never comes back. If we cannot find out what another one says, it does, so nothing gets lost.
use crate::config::Config;
use crate::glass::{self, Image, Rect};
use crate::pen::{self, Masks, PAD, Pen, Spot, Theme};
use crate::win::{self, Surface};
use crate::{FADE, lens, quick, sound};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, PCWSTR, w};

/// To the bar, with one of the four below.
pub const MESSAGE: u32 = WM_APP + 7;
pub const KEY: usize = 0; // a volume key went down
const SHOWN: usize = 1; // the pop-up of Windows came up
const PLANE: usize = 2; // airplane mode is on (1) or off (0)

const HOST: PCWSTR = w!("XamlExplorerHostIslandWindow"); // also Alt+Tab and others, but those are large
const BRIGHTNESS: GUID = GUID::from_u128(0xaded5e82_b909_4619_9949_f5d71dac0bcb);
const SIZE: (f32, f32) = (272.0, 50.0);
const FROM_EDGE: f32 = 78.0; // above the dock
const QUICK: f32 = 0.13; // seconds to come in or go

#[derive(Clone, Copy, PartialEq, Debug)]
enum What { Sound, Light, Plane }

#[derive(Clone, PartialEq, Debug)]
enum Act { Level, Mute }

struct Popup {
    what: What,
    spot: Spot,
    out: Surface,
    glass: Image,
    live: bool,
    shadow: bool,
    shade: f32, // of the text, 0 white to 1 dark
    level: f32, // as drawn, on its way to `to`
    to: f32,
    on: bool, // not muted, or airplane mode is on
    alpha: f32,
    until: Instant,
    stay: Duration,
    stepped: Instant,
    drag: Option<Rect>,
    zones: Vec<(Rect, Act)>,
    masks: Masks,
}

thread_local! {
    static POPUP: RefCell<Option<Popup>> = const { RefCell::new(None) };
    static GUESS: RefCell<Option<(Instant, bool)>> = const { RefCell::new(None) }; // since when we look for what changed, and whether airplane mode was asked for
    static HEARD: RefCell<Option<(f32, bool)>> = const { RefCell::new(None) }; // the sound when we last looked
    static LIT: RefCell<Option<(f32, Instant)>> = const { RefCell::new(None) }; // brightness, and when it changed
}
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static OWNER: AtomicIsize = AtomicIsize::new(0);
static THEIRS: AtomicIsize = AtomicIsize::new(0); // the window of Windows
static FLYING: AtomicU32 = AtomicU32::new(2); // airplane mode as last seen, 2 = not known
static WANTED: AtomicBool = AtomicBool::new(false); // the user wants ours

fn window() -> HWND {
    HWND(WINDOW.load(Relaxed) as _)
}

// ---- the pop-up of Windows

fn sight(h: HWND, on: bool) {
    unsafe {
        let (style, layered) = (GetWindowLongW(h, GWL_EXSTYLE), WS_EX_LAYERED.0 as i32);
        if on {
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongW(h, GWL_EXSTYLE, style & !layered);
        } else {
            SetWindowLongW(h, GWL_EXSTYLE, style | layered);
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        }
    }
}

/// Brings back what is out of sight because of us.
pub fn restore() {
    unsafe {
        let mut last = None;
        while let Ok(h) = FindWindowExW(None, last, HOST, None) {
            let (mut a, mut how) = (255, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_LAYERED.0 as i32 != 0 && GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut how)).is_ok() && how.contains(LWA_ALPHA) && a == 0 {
                sight(h, true);
            }
            last = Some(h);
        }
    }
}

/// A window came in sight, on the thread that watches for those.
pub fn seen(h: HWND) {
    let mut class = [0u16; 40];
    let n = unsafe { GetClassNameW(h, &mut class) } as usize;
    if !WANTED.load(Relaxed) || class[..n] != *unsafe { HOST.as_wide() } {
        return;
    }
    let (wide, high) = measure(h);
    if wide < 420.0 && high < 120.0 {
        sight(h, false);
        THEIRS.store(h.0 as isize, Relaxed);
        unsafe { _ = PostMessageW(Some(HWND(OWNER.load(Relaxed) as _)), MESSAGE, WPARAM(SHOWN), LPARAM(0)) };
    }
}

fn measure(h: HWND) -> (f32, f32) {
    let (mut r, s) = (RECT::default(), win::monitor_of(h).scale);
    unsafe { _ = GetWindowRect(h, &mut r) };
    ((r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s)
}

/// Those with a slider are all 234 wide, though not yet in the moment they come up.
fn slider() -> bool {
    (measure(HWND(THEIRS.load(Relaxed) as _)).0 - 234.0).abs() < 8.0
}

/// Theirs would be there now if we let it.
fn called() -> bool {
    let h = HWND(THEIRS.load(Relaxed) as _);
    !h.is_invalid() && unsafe { IsWindowVisible(h) }.as_bool()
}

// ---- when to come up

/// `owner` hears about everything, see `heard` and `power`.
pub fn start(owner: HWND, c: &Config) {
    OWNER.store(owner.0 as isize, Relaxed);
    unsafe { _ = RegisterPowerSettingNotification(owner.into(), &BRIGHTNESS, DEVICE_NOTIFY_WINDOW_HANDLE) };
    HEARD.set(win::loudness());
    ask_plane();
    configure(c);
}

pub fn configure(c: &Config) {
    if WANTED.swap(c.popups == 1, Relaxed) && c.popups == 0 {
        restore();
    }
}

fn ask_plane() {
    std::thread::spawn(|| {
        if let Some(on) = quick::flying() {
            unsafe { _ = PostMessageW(Some(HWND(OWNER.load(Relaxed) as _)), MESSAGE, WPARAM(PLANE), LPARAM(on as isize)) };
        }
    });
}

pub fn heard(what: usize, v: isize) {
    if !WANTED.load(Relaxed) {
        return;
    }
    match what {
        KEY => open(What::Sound),
        SHOWN => {
            GUESS.set(Some((Instant::now(), false)));
            unsafe { SetTimer(Some(make()), 1, 30, None) };
            guess();
        }
        PLANE => if FLYING.swap(v as u32, Relaxed) != v as u32 && GUESS.take().is_some() { open(What::Plane) },
        _ => {}
    }
}

/// WM_POWERBROADCAST. Also comes once at the start.
pub fn power(wp: WPARAM, lp: LPARAM) {
    if wp.0 as u32 != PBT_POWERSETTINGCHANGE || lp.0 == 0 {
        return;
    }
    let p = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
    if p.PowerSetting != BRIGHTNESS || !WANTED.load(Relaxed) {
        return;
    }
    LIT.set(Some((p.Data[0] as f32 / 100.0, Instant::now())));
    // it also changes by itself, and with our own slider: then Windows stays quiet, and so do we
    if called() || POPUP.with_borrow(|p| p.as_ref().is_some_and(|p| p.what == What::Light && p.drag.is_none())) {
        open(What::Light);
    }
}

/// Windows showed its pop-up. What is there to tell?
fn guess() {
    let Some((since, asked)) = GUESS.with_borrow(|g| *g) else { return };
    let sound = win::loudness();
    let what = if POPUP.with_borrow(|p| p.as_ref().is_some_and(|p| p.until > Instant::now())) {
        None // a key has told us already
    } else if sound != HEARD.with_borrow(|h| *h) {
        Some(What::Sound)
    } else if LIT.with_borrow(|l| l.is_some_and(|l| l.1.elapsed().as_millis() < 1000)) {
        Some(What::Light)
    } else if slider() && since.elapsed().as_millis() > 90 {
        Some(What::Light) // no volume key, no other volume: brightness that is on its way, or cannot go any further
    } else {
        if since.elapsed().as_millis() > 150 && !asked {
            GUESS.set(Some((since, true)));
            ask_plane();
        }
        if since.elapsed().as_millis() > 600 {
            GUESS.set(None);
            sight(HWND(THEIRS.load(Relaxed) as _), true);
        }
        return;
    };
    GUESS.set(None);
    if let Some(what) = what {
        open(what);
    }
}

// ---- ours

fn make() -> HWND {
    if WINDOW.load(Relaxed) == 0 {
        unsafe {
            let inst = GetModuleHandleW(None).unwrap().into();
            let class = w!("SqueegeePopup");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() });
            let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("Squeegee"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).unwrap_or_default();
            WINDOW.store(h.0 as isize, Relaxed);
        }
    }
    window()
}

/// Where it goes on this screen: 0 = above the dock, 1 = top middle, 2 = top left, 3 = top right.
fn place(area: RECT, scale: f32, place: i32) -> Spot {
    let (w, h, pad, gap) = (SIZE.0 * scale, SIZE.1 * scale, PAD * scale, 18.0 * scale);
    let x = match place { 2 => area.left as f32 + gap, 3 => area.right as f32 - gap - w, _ => (area.left + area.right) as f32 / 2.0 - w / 2.0 };
    let y = if place == 0 { area.bottom as f32 - FROM_EDGE * scale - h } else { area.top as f32 + gap };
    Spot { at: ((x - pad) as i32, (y - pad) as i32), size: SIZE, radius: SIZE.1 / 2.0, scale }
}

fn open(what: What) {
    if called() {
        sight(HWND(THEIRS.load(Relaxed) as _), false);
    }
    let heard = win::loudness();
    HEARD.set(heard);
    let (level, on) = match what {
        What::Sound => { let Some((l, mute)) = heard else { return }; (l, !mute) }
        What::Light => (LIT.with_borrow(|l| l.map(|l| l.0)).or_else(win::brightness).unwrap_or(0.0), true),
        What::Plane => (0.0, FLYING.load(Relaxed) == 1),
    };
    let h = make();
    let new = POPUP.with_borrow_mut(|p| match p {
        Some(p) => {
            if p.what != what { p.level = level }
            (p.what, p.to, p.on, p.until) = (what, level, on, Instant::now() + p.stay);
            p.draw();
            false
        }
        None => true,
    });
    if !new {
        return;
    }
    let (c, m) = (Config::load(), win::monitor_here());
    if c.popup_sound == 1 { sound::play(sound::When::Popup, c.popup_volume) } // only as it comes up, not for every step of the volume
    let (theme, spot) = (Theme::of(&c), place(m.area, m.scale * c.size as f32 / 100.0, c.popup_place));
    let (glass, shade) = pen::plate(spot, pen::behind(spot), &theme);
    let stay = Duration::from_millis(c.popup_time as u64 * 100);
    let mut p = Popup { what, spot, out: Surface::new(glass.w, glass.h), glass, live: false, shadow: theme.shadow, shade, level, to: level, on, alpha: 0.0,
        until: Instant::now() + stay, stay, stepped: Instant::now(), drag: None, zones: vec![], masks: Masks::new() };
    p.draw();
    POPUP.set(Some(p));
    lens::fade(lens::POPUP, 0);
    pen::go_live(lens::POPUP, h, spot, theme, shade > 0.5);
    unsafe {
        _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        SetTimer(Some(h), 1, 30, None);
    }
}

impl Popup {
    fn draw(&mut self) {
        let mut masks = std::mem::take(&mut self.masks);
        let img = if self.live { self.glass.see_through() } else { self.glass.clone() };
        let pad = PAD * self.spot.scale;
        let clip = Rect { x: 0.0, y: 0.0, w: img.w as f32, h: img.h as f32 };
        let mut p = Pen { img, at: (pad, pad), win: (0.0, 0.0), s: self.spot.scale, ink: glass::ink(self.shade), plate: false, hot: &None, masks: &mut masks, zones: vec![], clip, pieces: vec![], skip: false, shadow: self.shadow };
        let ((w, h), mid) = (SIZE, SIZE.1 / 2.0);
        if self.what == What::Plane {
            p.glyph(32.0, mid, '\u{E709}', 18.0);
            p.text(58.0, mid, if self.on { "Airplane mode on" } else { "Airplane mode off" }, 14.0, 500, w - 76.0, false);
        } else {
            p.glyph(32.0, mid, if self.what == What::Light { '\u{E706}' } else { win::volume() }, 18.0);
            p.slider(mid, w - 34.0, self.level, Act::Level);
            if self.what == What::Sound { p.place(Rect { x: 0.0, y: 0.0, w: 50.0, h }, Act::Mute) }
            p.right(w - 20.0, mid, &format!("{:.0}", self.to * 100.0), 14.0, 600, !self.on);
        }
        let Pen { img, zones, .. } = p;
        (self.zones, self.masks) = (zones, masks);
        self.out.present_at(window(), &img, self.spot.at.0, self.spot.at.1, (self.alpha * 255.0) as u8);
    }

    fn follow(&mut self, state: lens::State) {
        if state.live(lens::POPUP) != self.live {
            self.live = !self.live;
            self.draw();
        }
    }

    /// The shade the text should have.
    fn wanted(&self) -> f32 {
        let state = lens::State::now();
        if self.live && state.live(lens::POPUP) { state.dark(lens::POPUP) as u8 as f32 } else { self.shade.round() }
    }

    fn goal(&self) -> f32 {
        (self.until > Instant::now() || self.drag.is_some()) as u8 as f32
    }

    fn moving(&self) -> bool {
        self.alpha != self.goal() || self.level != self.to || self.shade != self.wanted()
    }

    /// Draws the next frame. False once it is gone.
    fn step(&mut self) -> bool {
        let dt = std::mem::replace(&mut self.stepped, Instant::now()).elapsed().as_secs_f32().min(0.033);
        let (goal, shade) = (self.goal(), self.wanted());
        self.alpha += (goal - self.alpha).clamp(-dt / QUICK, dt / QUICK);
        self.level += (self.to - self.level) * (1.0 - (-dt / 0.045).exp());
        if (self.to - self.level).abs() < 0.002 { self.level = self.to }
        self.shade += (shade - self.shade).clamp(-dt / FADE, dt / FADE);
        lens::fade(lens::POPUP, (self.alpha * 255.0) as u8);
        self.draw();
        goal > 0.0 || self.alpha > 0.0
    }

    fn set(&mut self, level: f32) {
        self.until = Instant::now() + self.stay;
        (self.to, self.level, self.on) = (level.clamp(0.0, 1.0), level.clamp(0.0, 1.0), true);
        match self.what {
            What::Sound => win::set_loudness(self.to, false),
            What::Light => win::set_brightness(self.to),
            What::Plane => {}
        }
        self.draw();
    }

    fn mouse(&mut self, msg: u32, wp: WPARAM, x: f32, y: f32) {
        self.until = Instant::now() + self.stay; // not away from under the mouse
        match msg {
            WM_LBUTTONDOWN => match self.zones.iter().rev().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).cloned() {
                Some((r, Act::Level)) => {
                    unsafe { SetCapture(window()) };
                    self.drag = Some(r);
                    self.set((x - r.x) / r.w);
                }
                Some((_, Act::Mute)) => win::set_loudness(self.to, self.on),
                None => {}
            },
            WM_MOUSEMOVE => if let Some(r) = self.drag { self.set((x - r.x) / r.w) },
            WM_LBUTTONUP | WM_CAPTURECHANGED => self.drag = None,
            WM_MOUSEWHEEL if self.what != What::Plane => self.set(self.to + if (wp.0 >> 16) as i16 > 0 { 0.02 } else { -0.02 }),
            _ => {}
        }
    }
}

pub fn lens_changed(state: lens::State) {
    POPUP.with(|p| if let Ok(mut p) = p.try_borrow_mut() { p.iter_mut().for_each(|p| p.follow(state)) });
}

pub fn moving() -> bool {
    POPUP.with_borrow(|p| p.as_ref().is_some_and(|p| p.moving()))
}

/// Once per screen refresh while something moves.
pub fn step() {
    if !moving() {
        return;
    }
    if POPUP.with_borrow_mut(|p| p.as_mut().is_some_and(|p| !p.step())) {
        POPUP.set(None);
        lens::next(lens::POPUP);
        unsafe { _ = (ShowWindow(window(), SW_HIDE), KillTimer(Some(window()), 1)) };
    }
}

/// Looks for a change while it is there: held keys come faster than messages about them.
fn tick() {
    guess();
    let sound = win::loudness();
    let open = POPUP.with_borrow_mut(|p| {
        let Some(p) = p else { return false };
        if let Some((l, mute)) = sound.filter(|_| p.what == What::Sound && p.drag.is_none()) && (l, !mute) != (p.to, p.on) {
            (p.to, p.on, p.until) = (l, !mute, Instant::now() + p.stay);
            p.draw();
        }
        true
    });
    if open {
        HEARD.set(sound);
    } else if GUESS.with_borrow(|g| g.is_none()) {
        unsafe { _ = KillTimer(Some(window()), 1) };
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => tick(),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_CAPTURECHANGED | WM_MOUSEWHEEL => {
            if msg == WM_LBUTTONUP { unsafe { _ = ReleaseCapture() } }
            let (x, y) = (lp.0 as i16 as f32, (lp.0 >> 16) as i16 as f32);
            POPUP.with(|p| if let Ok(mut p) = p.try_borrow_mut() { p.iter_mut().for_each(|p| p.mouse(msg, wp, x, y)) });
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_on_its_screen() {
        for (a, s) in [(RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, 1.0), (RECT { left: -445, top: 1080, right: 2115, bottom: 2680 }, 1.5)] {
            for i in 0..4 {
                let p = place(a, s, i);
                let (r, (w, h)) = (p.rect(), p.canvas());
                let (x, y) = (p.at.0 as f32 + r.x, p.at.1 as f32 + r.y);
                assert!(x >= a.left as f32 && x + r.w <= a.right as f32 && y >= a.top as f32 && y + r.h <= a.bottom as f32, "{i}");
                assert!(r.x + r.w <= w as f32 && r.y + r.h <= h as f32);
            }
        }
    }
}
