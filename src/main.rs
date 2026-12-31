//! Squeegee: a floating liquid glass dock, and a separate status pill, in place of the Windows 11 taskbar.
//!
//!   squeegee            replace the Windows taskbar until closed
//!   squeegee --preview  sit above the Windows taskbar and leave it alone
//!   squeegee --settings [page] open the settings window
//!   squeegee --quit     close a running copy
//!   squeegee --restore  force the Windows taskbar back
//!   squeegee --uninstall take an installed copy away
#![windows_subsystem = "windows"]
mod apps;
mod bluetooth;
mod cards;
mod config;
mod dates;
mod droplet;
mod field;
mod files;
mod glass;
mod ink;
mod lens;
mod lines;
mod menus;
mod more;
mod pages;
mod pane;
mod panel;
mod parts;
mod pen;
mod popup;
mod quick;
mod settings;
mod setup;
mod shell;
mod takeover;
mod undo;
mod update;
mod sound;
mod system;
mod tasks;
mod tray;
mod usage;
mod widgets;
mod win;

use config::Config;
use glass::{Form, Image, On, Rect, paint};
use std::cell::RefCell;
use std::time::{Instant, SystemTime};
use win::{AppId, Status, Surface};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

// Layout, in DIPs (96 per inch); multiplied by the screen scale.
const PILL: f32 = 56.0; // height of both pills
const GAP: f32 = 8.0; // space under them
const ABOVE: f32 = 4.0; // space between them and maximized windows
const HEAD: f32 = 52.0; // transparent room above the dock for growing icons and labels
const PAD: f32 = 16.0; // room for the shadow at the sides
const ICON: f32 = 36.0;
const SLOT: f32 = 50.0;
const ENDS: f32 = 10.0; // extra glass at the round ends
const STIFF: f32 = 520.0; // spring: higher is faster
const DAMP: f32 = 30.0; // spring: lower is bouncier

const FONT: &str = "Segoe UI Variable Text";
const GLYPHS: &str = "Segoe Fluent Icons";
const DOCK: PCWSTR = w!("SqueegeeDock");
const SIDE_DOCK: PCWSTR = w!("SqueegeeSideDock"); // on a second screen
const STATUS: PCWSTR = w!("SqueegeeStatus");
const EDGE: PCWSTR = w!("SqueegeeEdge"); // the small handle and the bottom edge of the screen, which feel the mouse while the bar is away
const LENS_CHANGED: u32 = WM_APP + 2;
const CONFIG_CHANGED: u32 = WM_APP + 3;
const START_KEY: u32 = WM_APP + 4;
const PEEK: u32 = WM_APP + 5;
const HOLD: usize = 3; // timer: held long enough to come out of the dock
const BACK: usize = 4; // timer: the drop is back in the dock
const LEAVE: usize = 5; // timer: has the mouse left the bar?
const SHY: usize = 6; // timer: has the mouse left what stays in the corner?
const ASIDE: f32 = 0.15; // seconds for that to make way
const RISE: f32 = 1000.0; // spring of the bar growing out of the handle: higher is faster
const BOUNCE: f32 = 50.0; // and its damping: lower is bouncier
const GRACE: u128 = 350; // ms it stays without the mouse
const FADE: f32 = 0.35; // seconds for letters to go from white to black
const SHELL_CREATED: usize = HSHELL_WINDOWCREATED as usize;
const SHELL_FLASH: usize = (HSHELL_REDRAW | HSHELL_HIGHBIT) as usize;

struct Item {
    name: String,
    app: AppId,
    target: String,
    icon: Image,
    pinned: bool,
    windows: Vec<HWND>, // most recently used first
    flash: bool,
    size: f32,
    speed: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Tray,
    Network,
    Sound,
    Battery,
    Clock,
    Desktop,
}

/// Things that make Windows call back into us, so they run after the state is released.
enum Do {
    Launch(String),
    Focus(HWND),
    Minimize(HWND),
    Press(Vec<VIRTUAL_KEY>),
    Menu(usize),
    Panel(panel::Kind),
    Desktop,
    Quit,
}

struct App {
    dock: HWND,
    status: HWND,
    edge: HWND,
    edge_out: Surface,
    handle_glass: (Image, i32), // as wallpaper glass, and where
    handle_catch: Image,
    config: Config,
    lens: lens::State, // as last drawn
    preview: bool,
    peek: bool, // Windows taskbar shown on request
    bar_h: i32, // height of the Windows taskbar
    reserved: RECT, // kept free of maximized windows
    scale: f32,
    screen: win::Monitor,
    sides: Vec<(String, std::process::Child, Instant)>, // the bars on the other screens, with their screen
    desk: Option<(std::process::Child, Instant)>, // the widgets
    wall: Image,
    wall_stamp: Option<SystemTime>,
    pins_stamp: Option<SystemTime>,
    items: Vec<Item>,
    known: Vec<(HWND, AppId)>,
    active: HWND,
    hot: Option<usize>,
    pressed: bool,
    press: Option<(String, (i32, i32))>, // the app the button went down on, and where. It may become `out`
    guest: bool, // `out` came from the Start panel and has no place in the dock
    out: Option<String>, // the app whose icon is out of the dock, as a drop on the mouse or on its way back
    label: Option<(usize, Image)>,
    dock_glass: Image,
    dock_out: Surface,
    dock_pos: (i32, i32),
    slot: f32,
    bright: [bool; 2], // wallpaper behind the dock and the status pill is bright
    shade: [f32; 2], // colour of the letters right now, 0 white to 1 dark
    info: Status,
    status_glass: Image,
    status_out: Surface,
    face: Image, // what stands on the status pill, without the glass
    backs: [Image; 2], // blurred wallpaper behind dock and status pill
    seeds: [Form; 2], // what those two grow out of
    status_pos: (i32, i32),
    parts: Vec<(Part, f32, f32)>,
    rest: Image, // what stays on the status pill while the bar is away, like `face`
    rest_w: f32, // 0 if nothing stays
    rest_dx: i32, // its last part is this far right of where it is on the whole pill
    shy: bool, // the mouse is at it, so it makes way
    aside: f32, // 1 to be seen, 0 out of the way
    part: Option<Part>,
    moving: bool,
    hidden: bool, // there is a game or video over the whole screen
    up: bool, // where the bar is going, see `rise`
    away: f32, // 0 in its place, 1 when it is only the handle. A little below 0 while it swings
    pace: f32, // of `away`
    left: Instant, // when the mouse was last seen at the bar, or the bar was called
    waits: [bool; 2], // for the live glass before coming up
    menu: bool,
    last: Instant,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// The Start icon: a four-leaf clover without a stem, `n` pixels wide. Every leaf is a heart with
/// its point at the middle: a square with a circle on each of its two outer sides.
fn clover(n: f32) -> Image {
    let mut img = Image::new(n as i32, n as i32);
    let (s, gap) = (n * 0.24, n * 0.05);
    for (i, j) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        for (x, y, round) in [(0.5, 0.5, 0.12), (1.0, 0.5, 0.5), (0.5, 1.0, 0.5)] {
            let at = |side: f32, k: f32| n / 2.0 + side * (gap / 2.0 + k * s) - s / 2.0;
            img.fill(Rect { x: at(i, x), y: at(j, y), w: s, h: s }, s * round, [255; 4]);
        }
    }
    img
}

impl App {
    /// Dock is 0, status pill is 1.
    fn live(&self, i: usize) -> bool {
        self.lens.live(i)
    }

    /// The shade the letters should have on what is behind them now.
    fn wanted(&self, i: usize) -> f32 {
        let bright = if self.live(i) { self.lens.dark(i) } else { self.bright[i] };
        bright as u8 as f32
    }

    fn ink(&self, i: usize) -> [u8; 3] {
        glass::ink(self.shade[i])
    }

    fn fade_ink(&mut self) {
        if (0..2).any(|i| self.shade[i] != self.wanted(i)) {
            self.animate();
        }
    }

    /// What everything is drawn on: the cached glass, or almost nothing while live glass shows from below.
    fn base(&self, i: usize) -> Image {
        let glass = [&self.dock_glass, &self.status_glass][i];
        if self.away != 0.0 {
            let f = self.form(i);
            if self.live(i) {
                let mut img = Image::new(glass.w, glass.h);
                img.fill(f.rect, f.radius(), [0, 0, 0, 1]);
                return img;
            }
            let mut img = glass::sheet(glass.w, glass.h, f.rect, f.radius(), &self.backs[i], 1.0, f.scale, f.look);
            let [r, g, b] = f.tone.map(|c| (c * 255.0) as u8);
            img.fill(f.rect, f.radius(), [r, g, b, (f.shade * 255.0) as u8]);
            img.mix(&Image::new(glass.w, glass.h), f.seen);
            return img;
        }
        if !self.live(i) {
            return glass.clone();
        }
        glass.see_through()
    }

    /// Outline and look of the dock or the status pill right now, somewhere between the small handle and itself.
    fn form(&self, i: usize) -> Form {
        let w = [self.dock_glass.w, self.status_glass.w][i];
        let from = self.seeds[i];
        let end = Form { rect: self.pill_rect(w), scale: self.scale, look: self.config.look(), shade: 0.0, tone: from.tone, seen: 1.0 };
        if self.away == 0.0 { end } else { from.toward(&end, 1.0 - self.away) }
    }

    /// The glass in a canvas of this width.
    fn pill_rect(&self, w: i32) -> Rect {
        let pad = self.px(PAD).floor();
        Rect { x: pad, y: self.px(HEAD).floor(), w: w as f32 - 2.0 * pad, h: self.px(PILL) }
    }

    /// Icons and text come in once there is room for them.
    fn on_glass(&self, i: usize, content: &Image) -> Image {
        let mut img = self.base(i);
        if self.away == 0.0 {
            img.stamp(content, 0, 0);
            return img;
        }
        let t = ((0.75 - self.away) / 0.55).clamp(0.0, 1.0);
        let (mut content, mut before) = (content.clone(), Image::new(img.w, img.h));
        if i == 1 && self.rest_w > 0.0 {
            // what stays moves along with the glass, and the others come in beside it
            let (whole, at, r) = (content, (self.rest_dx as f32 * self.away).round() as i32, self.form(1).rect);
            content = before.clone();
            content.stamp(&whole, at, 0);
            before.stamp(&self.rest, at - self.rest_dx, 0);
            for (x, p) in content.px.iter_mut().enumerate() {
                let x = (x as i32 % img.w) as f32;
                if x < r.x || x >= r.x + r.w { *p = 0 }
            }
        }
        content.mix(&before, t * t * (3.0 - 2.0 * t));
        img.stamp(&content, 0, 0);
        img
    }

    fn grow(&self) -> f32 {
        1.0 + self.config.zoom as f32 / 100.0
    }

    fn px(&self, dip: f32) -> f32 {
        dip * self.scale
    }

    /// Bottom edge of our strip: the screen, or the top of the Windows taskbar while that is showing.
    fn floor(&self) -> i32 {
        self.screen.area.bottom - if self.preview || self.peek { self.bar_h } else { 0 }
    }

    fn claim_taskbar(&mut self) {
        // a side bar ends with the first one, and must not take back what `restore` has just given to Windows
        if self.preview || (win::SIDE.get().is_some() && unsafe { FindWindowW(DOCK, None) }.is_err()) {
            return;
        }
        if win::SIDE.get().is_none() {
            win::show_taskbar(self.peek); // those of all screens
        }
        if self.auto() {
            if self.reserved != RECT::default() {
                self.reserved = RECT::default();
                win::unreserve(self.dock);
            }
            return win::set_bottom(&win::ours(), self.screen.area.bottom - win::RIM);
        }
        let area = self.screen.area;
        let rows = RECT { top: self.floor() - self.px(PILL + GAP + ABOVE) as i32, bottom: area.bottom - self.bar_h, ..area };
        if rows != self.reserved {
            self.reserved = rows;
            win::reserve(self.dock, rows);
        }
        let now = win::ours();
        if now.work.bottom > rows.top { win::set_bottom(&now, rows.top) } // Explorer does not always do it, once `tray` stands before it
    }

    /// The bar goes away when nobody needs it.
    fn auto(&self) -> bool {
        self.config.autohide == 1 && !self.preview && !self.peek
    }

    /// Puts our windows on the screen or takes them off.
    fn sight(&self) {
        let on = !self.hidden && self.away < 1.0;
        for (h, on) in [(self.dock, on), (self.status, on || !self.hidden && self.rest_w > 0.0), (self.edge, !self.hidden && self.auto())] {
            unsafe {
                _ = if !on { ShowWindow(h, SW_HIDE).ok() } else {
                    // above a fullscreen window that is itself always on top
                    SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)
                };
            }
        }
    }

    /// The handle grows into the bar. It goes back again by itself, unless it is meant to stay.
    fn rise(&mut self) {
        self.left = Instant::now();
        if self.shy {
            self.shy = false;
            self.animate();
        }
        unsafe { _ = if self.auto() { SetTimer(Some(self.dock), LEAVE, 100, None) } else { KillTimer(Some(self.dock), LEAVE).is_ok() as usize } };
        if self.up || self.hidden {
            return;
        }
        let (pad, y) = (self.px(PAD) as i32, self.floor() - self.px(PILL + GAP) as i32);
        let behind = |x: i32, w: i32| !lens::behind(self.dock, RECT { left: x + pad, top: y, right: x + w - pad, bottom: y + self.px(PILL) as i32 }, false).is_empty(); // icons may come a moment later
        self.waits = if self.config.live == 1 { [behind(self.dock_pos.0, self.dock_glass.w), behind(self.status_pos.0, self.status_glass.w)] } else { [false; 2] };
        self.up = true;
        lens::hide(false);
        self.animate();
    }

    /// How much of the handle itself is there. The dock starts out looking just like it, so it can go at once.
    fn handle_seen(&self) -> f32 {
        ((self.away - 0.8) / 0.2).clamp(0.0, 1.0)
    }

    fn slide_to(&mut self, away: f32) {
        self.away = away;
        lens::grow(1.0 - away);
        let seen = self.handle_seen();
        self.edge_out.show(self.edge, self.screen.area.left, self.screen.area.bottom - self.edge_out.h, (seen * 255.0) as u8);
        lens::fade(lens::OVAL, (seen * 2.55 * (100 - self.config.handle_clear) as f32) as u8);
    }

    fn slide(&mut self, dt: f32) {
        let goal = if self.up { 0.0 } else { 1.0 };
        if self.away == goal && self.pace == 0.0 {
            return;
        }
        self.moving = true;
        let glass = (0..2).all(|i| !self.waits[i] || self.live(i));
        if self.up && self.away == 1.0 && !glass && self.left.elapsed().as_millis() < 300 {
            return; // or the glass would change on the way
        }
        let from = self.away;
        let (mut to, damp) = (from, if self.up { BOUNCE } else { 2.0 * RISE.sqrt() }); // it swings a little only on its way up
        for _ in 0..4 {
            self.pace += ((goal - to) * RISE - self.pace * damp) * dt / 4.0;
            to += self.pace * dt / 4.0;
        }
        if (goal - to).abs() < 0.002 && self.pace.abs() < 0.05 || !self.up && to > 0.995 {
            (to, self.pace) = (goal, 0.0);
        }
        self.slide_to(to);
        self.left = Instant::now();
        self.show_status();
        if from == 1.0 || self.away == 1.0 {
            self.sight();
            lens::hide(!self.up);
        }
    }

    /// The mouse was at what stays in the corner. Is it still?
    fn come_back(&mut self) {
        let (mut p, r, far) = (POINT::default(), self.form(1).rect, self.px(24.0));
        unsafe { _ = GetCursorPos(&mut p) };
        let (x, y) = ((p.x - self.status_pos.0) as f32 - r.x, (p.y - self.status_pos.1) as f32 - r.y);
        if !self.shy || x < -far || y < -far || x > r.w + far || y > r.h + far {
            unsafe { _ = KillTimer(Some(self.dock), SHY) };
            self.shy = false;
            self.animate();
        }
    }

    /// While the bar is up: does it have to stay?
    fn look_away(&mut self) {
        let mut p = POINT::default();
        unsafe { _ = GetCursorPos(&mut p) };
        let a = self.screen.area;
        let high = (self.px(PILL + GAP + ABOVE) as i32).max(self.edge_out.h); // over a high handle it would go up and down
        let near = (a.left..a.right).contains(&p.x) && (a.bottom - high..a.bottom).contains(&p.y);
        if self.up && self.away > 0.0 {
            // still on its way up
        } else if near || unsafe { IsWindowVisible(cards::hwnd()) }.as_bool() || self.menu || self.pressed || self.out.is_some() || panel::is_open() {
            self.left = Instant::now();
        } else if self.left.elapsed().as_millis() > GRACE {
            unsafe { _ = KillTimer(Some(self.dock), LEAVE) };
            self.up = !self.auto();
            self.animate();
        }
    }

    fn load_screen(&mut self) {
        (self.screen, self.bar_h) = (win::ours(), win::taskbar_height());
        self.scale = self.screen.scale * self.config.size as f32 / 100.0;
        apps::ICON.store((36.0 * self.scale) as i32, std::sync::atomic::Ordering::Relaxed);
        let strip = (self.px(HEAD + PILL + GAP) as i32 + self.bar_h + 8).min(self.screen.size().1);
        self.wall = win::wallpaper(self.screen.area, 1, strip);
        *config::WALLPAPER.lock().unwrap() = glass::main_colour(&self.wall);
        self.config.paint();
        self.wall_stamp = win::wallpaper_stamp();
    }

    fn load_pins(&mut self) {
        self.pins_stamp = win::pins_stamp();
        let mut items = vec![self.item("Start".into(), AppId::default(), String::new(), true)];
        items[0].icon = self.start_icon();
        for (name, path, app) in win::pins() {
            items.push(self.item(name, app, path, true));
        }
        self.items = items;
        self.label = None;
    }

    fn item(&self, name: String, app: AppId, target: String, pinned: bool) -> Item {
        let size = self.px(ICON * self.grow()).ceil() as i32;
        let icon = win::icon(&target, size).or_else(|| win::icon(&app.exe, size)).unwrap_or_default();
        Item { name, app, target, icon, pinned, windows: vec![], flash: false, size: 1.0, speed: 0.0 }
    }

    fn start_icon(&self) -> Image {
        let n = self.px(ICON * self.grow()).ceil();
        let mut img = Image::new(n as i32, n as i32);
        img.readable(&clover(n), 0, 0, self.ink(0), paint(self.ink(0), On::Icon), self.scale);
        img
    }

    /// Matches open windows to dock items. Returns true if something visible changed.
    fn load_windows(&mut self) -> bool {
        let open: Vec<HWND> = win::open_windows().into_iter().filter(|h| *h != self.dock && *h != self.status).collect();
        self.known.retain(|k| open.contains(&k.0));
        let before: Vec<Vec<HWND>> = self.items.iter().map(|i| i.windows.clone()).collect();
        self.items.iter_mut().for_each(|i| i.windows.clear());
        for h in open {
            let app = match self.known.iter().find(|k| k.0 == h) {
                Some(k) => k.1.clone(),
                None => {
                    let a = win::app_of(h);
                    self.known.push((h, a.clone()));
                    a
                }
            };
            let at = match self.items.iter().position(|i| i.app.same(&app)) {
                Some(at) => at,
                None => {
                    let new = self.item(app.name(), app.clone(), app.target(), false);
                    self.items.push(new);
                    self.items.len() - 1
                }
            };
            self.items[at].windows.push(h);
        }
        let count = self.items.len();
        self.items.retain(|i| i.pinned || !i.windows.is_empty());
        let front = unsafe { GetForegroundWindow() };
        let mut changed = count != self.items.len() || before.len() != self.items.len()
            || before.iter().zip(&self.items).any(|(b, i)| *b != i.windows);
        if front != self.active && front != self.dock && front != self.status && !panel::is_panel(front) {
            self.active = front;
            changed = true;
        }
        for i in &mut self.items {
            i.flash &= !i.windows.contains(&front);
        }
        if changed {
            *cards::ICONS.lock().unwrap() = self.items.iter().flat_map(|i| i.windows.iter().map(|h| (h.0 as isize, i.icon.clone()))).collect();
            self.label = None; // the hovered place may hold another app now
        }
        if before.len() != self.items.len() || count != self.items.len() {
            self.layout();
        }
        changed
    }

    fn backdrop(&self, x: i32, y: i32, w: i32, h: i32) -> Image {
        self.wall.crop(x - self.screen.area.left, y - (self.screen.area.bottom - self.wall.h), w, h)
    }

    /// Positions both pills and redraws their glass. Only needed when a size or the wallpaper changes.
    fn layout(&mut self) {
        self.hot = self.hot.filter(|h| *h < self.items.len()); // the last app may have closed under the pointer
        let s = self.scale;
        let (pad, head) = ((PAD * s) as i32, (HEAD * s) as i32);
        let h = head + ((PILL + GAP) * s) as i32;
        let y = self.floor() - h;

        // status pill first: the dock must not run into it
        let status_w = self.layout_status() + 2 * pad;
        let area = self.screen.area;
        let sx = area.right - status_w + pad - (12.0 * s) as i32;
        let back = self.backdrop(sx, y, status_w, h);
        let look = self.config.look();
        self.bright[1] = back.brightness() > 0.62;
        let blur = (look.frost * s / 2.0).round() as i32;
        self.backs[1] = back.blur(blur);
        let whole = |w: i32, back: &Image, r: Rect| glass::sheet(w, h, r, r.h.min(r.w) / 2.0, back, 1.0, s, look);
        self.status_glass = whole(status_w, &self.backs[1], self.pill_rect(status_w));
        self.status_out = Surface::new(status_w, h);
        self.status_pos = (sx, y);

        let room = (sx - area.left - pad) as f32;
        let n = self.items.len() as f32;
        self.slot = (SLOT * s).min((room - 2.0 * ENDS * s) / n);
        let dock_w = (self.slot * n + 2.0 * ENDS * s) as i32 + 2 * pad;
        let dx = ((area.left + area.right - dock_w) / 2).min(sx - dock_w + pad).max(area.left - pad);
        let dock_back = self.backdrop(dx, y, dock_w, h);
        self.bright[0] = dock_back.brightness() > 0.62;
        self.backs[0] = dock_back.blur(blur);
        self.dock_glass = whole(dock_w, &self.backs[0], self.pill_rect(dock_w));
        self.dock_out = Surface::new(dock_w, h);
        self.dock_pos = (dx, y);
        let handle = self.layout_handle();
        let whole = self.pill_rect(status_w);
        let rest = Form { rect: Rect { x: whole.x + whole.w - self.rest_w, w: self.rest_w, ..whole }, scale: s, look, shade: 0.0, tone: [0.0; 3], seen: 1.0 };
        self.seeds = [self.seed(dx, dock_w, h, true), if self.rest_w > 0.0 { rest } else { self.seed(sx, status_w, h, false) }];
        self.slide_to(self.away);
        self.items[0].icon = self.start_icon();
        self.label = None;
        let pill = |i: usize, owner: HWND, x, w, back| lens::Pill { owner: owner.0 as isize, x, y, rect: self.pill_rect(w), radius: PILL * s / 2.0, back, scale: s,
            look, sigma: lens::sigma(look.frost * s / 2.0), shade: 0.0, tone: None, dark: false, from: self.auto().then_some(self.seeds[i]),
            stays: i == 1 && self.rest_w > 0.0 && !self.hidden };
        let pills = if self.config.live == 1 { [Some(pill(0, self.dock, dx, dock_w, dock_back)), Some(pill(1, self.status, sx, status_w, back)), handle] } else { [None, None, None] };
        lens::show(self.dock, pills, self.hidden || (self.away == 1.0 && !self.up));
        self.fade_ink();
    }

    /// What a pill `w` wide in a canvas `h` high at `x` grows out of: the handle, or a drop of nothing at the edge of the screen.
    /// ponytail: a handle wider than the dock starts out as wide as the dock, or it would leave its canvas; the fade hides the step.
    fn seed(&self, x: i32, w: i32, h: i32, dock: bool) -> Form {
        let (end, area, s) = (self.pill_rect(w), self.screen.area, self.screen.scale);
        let (left, _, high, r) = handle(&self.config, area.right - area.left, s);
        let (look, tone, shade) = self.config.handle_look();
        let shown = dock && self.config.handle == 1;
        let wide = if shown { r.w.min(end.w) } else { end.w * 0.35 };
        let middle = if shown { (area.left + left - x) as f32 + r.x + r.w / 2.0 } else { end.x + end.w / 2.0 };
        Form { rect: Rect { x: middle - wide / 2.0, y: (h - high) as f32 + r.y, w: wide, h: r.h }, scale: s * thin(&self.config), look, shade, tone,
            seen: if shown { 1.0 - self.config.handle_clear as f32 / 100.0 } else { 0.0 } }
    }

    /// The small handle that shows while the bar is away. Returns it for the live glass, if it is on the screen.
    fn layout_handle(&mut self) -> Option<lens::Pill> {
        let (area, s) = (self.screen.area, self.screen.scale); // has its own size
        let (x, w, h, rect) = handle(&self.config, area.right - area.left, s);
        let shown = self.config.handle == 1;
        self.handle_catch = catch(area.right - area.left, h, shown.then_some(Rect { x: rect.x + x as f32, ..rect }), s);
        let (look, rgb, fill) = self.config.handle_look();
        let s = s * thin(&self.config);
        let back = self.backdrop(area.left + x, area.bottom - h, w, h);
        let mut glass = Image::new(w, h);
        if shown {
            let [r, g, b] = rgb.map(|c| (c * 255.0) as u8);
            let mut toned = back.clone();
            toned.fill(Rect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 }, 0.0, [r, g, b, (fill * 255.0) as u8]);
            glass = glass::pill(w, h, rect, &toned, s, look);
            glass.mix(&Image::new(w, h), 1.0 - self.config.handle_clear as f32 / 100.0);
        }
        self.handle_glass = (glass, x);
        self.edge_out = Surface::new(self.handle_catch.w, h);
        self.draw_handle();
        (shown && self.auto() && !self.hidden).then(|| lens::Pill { owner: self.edge.0 as isize, x: area.left + x, y: area.bottom - h, rect, radius: rect.h / 2.0,
            back, scale: s, look, sigma: lens::sigma(look.frost * s / 2.0), shade: fill, tone: Some(rgb), dark: false, from: None, stays: false })
    }

    fn draw_handle(&mut self) {
        let mut img = self.handle_catch.clone();
        if !self.live(lens::OVAL) {
            img.stamp(&self.handle_glass.0, self.handle_glass.1, 0);
        }
        self.edge_out.present_at(self.edge, &img, self.screen.area.left, self.screen.area.bottom - img.h, (self.handle_seen() * 255.0) as u8);
    }

    /// The live glass started or stopped, or what is behind it became bright or dark.
    fn lens_changed(&mut self) {
        let state = lens::State::now();
        panel::lens_changed(state);
        popup::lens_changed(state);
        if state != self.lens {
            self.lens = state;
            self.fade_ink();
            self.draw_dock();
            self.draw_status();
            self.draw_handle();
        }
    }

    fn config_changed(&mut self) {
        let old = std::mem::replace(&mut self.config, Config::load());
        win::own_keys(self.config.keys());
        if win::SIDE.get().is_none() && !self.preview {
            takeover::by_default(self.config.folders == 1);
            popup::configure(&self.config);
        }
        if win::SIDE.get().is_none() && self.config.hover > 0 && (old.hover, old.hover_volume) != (self.config.hover, self.config.hover_volume) {
            sound::play(sound::When::Hover, self.config.hover_volume); // so you hear what you picked
        }
        if win::SIDE.get().is_none() && self.config.popup_sound == 1 && (old.popup_sound, old.popup_volume) != (1, self.config.popup_volume) {
            sound::play(sound::When::Popup, self.config.popup_volume);
        }
        if old.autohide != self.config.autohide {
            self.claim_taskbar();
            self.sight();
            self.rise();
        }
        if (old.size, old.zoom) != (self.config.size, self.config.zoom) {
            self.reload();
            self.claim_taskbar();
        } else if old != self.config {
            self.items[0].icon = self.start_icon();
            self.layout();
            self.draw_dock();
            self.draw_status();
            self.sight(); // something may stay in the corner now, or nothing any more
        }
    }

    fn center(&self, i: usize) -> f32 {
        self.px(PAD + ENDS) + self.slot * (i as f32 + 0.5)
    }

    fn draw_dock(&mut self) {
        let s = self.scale;
        let mut img = Image::new(self.dock_glass.w, self.dock_glass.h);
        // while the dock grows, everything on it grows along
        let (f, end) = (self.form(0).rect, self.pill_rect(img.w));
        let (kx, k) = (f.w / end.w, f.h / end.h);
        let (mid, foot) = (f.y + f.h / 2.0 - 2.0 * s * k, f.y + f.h - 8.0 * s * k);
        let small = (self.slot / (SLOT * s)).min(1.0) * k;
        let ink = self.ink(0);
        for (i, item) in self.items.iter().enumerate() {
            let cx = f.x + f.w / 2.0 + (self.center(i) - end.x - end.w / 2.0) * kx;
            let lift = (item.size - 1.0) * ICON * s * 0.8;
            if self.out.as_ref() != Some(&item.target) {
                img.draw(&item.icon, cx, mid - lift, ICON * s * item.size * small);
            }
            if !item.windows.is_empty() {
                let on = item.windows.contains(&self.active);
                let (w, s) = (if on { 14.0 } else { 4.0 } * s * k, s * k);
                let [r, g, b] = paint(ink, On::Icon);
                let c = if item.flash { [255, 150, 40, 255] } else { [r, g, b, if on { 240 } else { 150 }] };
                let (y, h) = (foot, 3.5 * s);
                let [r, g, b] = glass::against(ink, On::Icon);
                img.fill(Rect { x: cx - w / 2.0 - s, y: y - s, w: w + 2.0 * s, h: h + 2.0 * s }, 3.0 * s, [r, g, b, 110]);
                img.fill(Rect { x: cx - w / 2.0, y, w, h }, 2.0 * s, c);
            }
        }
        if let Some(i) = self.hot.filter(|i| self.config.previews == 0 || self.items[*i].windows.is_empty()) {
            if self.label.as_ref().is_none_or(|l| l.0 != i) {
                self.label = Some((i, win::text(&self.items[i].name, FONT, 13.0 * s, 500)));
            }
            let t = &self.label.as_ref().unwrap().1;
            let (w, h) = (t.w as f32 + 22.0 * s, 26.0 * s);
            let x = (self.center(i) - w / 2.0).min(img.w as f32 - w - 2.0).max(2.0);
            img.fill(Rect { x, y: 2.0 * s, w, h }, h / 2.0, [18, 21, 28, 225]);
            let c = paint(glass::LIGHT, On::Text);
            let c = if c == glass::DARK { glass::LIGHT } else { c }; // this box is always dark
            img.mask(t, (x + 11.0 * s) as i32, (2.0 * s + (h - t.h as f32) / 2.0) as i32, c);
        }
        let img = self.on_glass(0, &img);
        self.dock_out.present(self.dock, &img, self.dock_pos.0, self.dock_pos.1);
    }

    /// Text and glyphs of the status pill as (mask, x, y offset from the middle), or only of what stays while the bar is away.
    fn status_content(&self, rest: bool) -> (Vec<(Image, f32, f32, On)>, Vec<(Part, f32, f32)>, f32) {
        let s = self.scale;
        let (mut out, mut parts) = (vec![], vec![]);
        let mut x = if rest { 5.0 } else { 10.0 } * s;
        let glyph = |c: char, px: f32| win::text(&c.to_string(), GLYPHS, px * s, 400);
        let mut put = |m: Image, x: &mut f32, on: On| {
            let w = m.w as f32;
            out.push((m, *x, 0.0, on));
            *x += w;
        };
        if win::SIDE.get().is_none() && !rest { // programs hand their icons to the first bar only
            let from = x;
            x += 9.0 * s;
            put(glyph('\u{E70E}', 12.0), &mut x, On::Icon);
            x += 9.0 * s;
            parts.push((Part::Tray, from, x));
        }

        let mut groups = vec![(Part::Network, vec![glyph(self.info.net, 17.0)]), (Part::Sound, vec![glyph(self.info.volume, 17.0)])];
        if let Some((c, percent)) = self.info.battery {
            groups.push((Part::Battery, vec![glyph(c, 18.0), win::text(&format!("{percent}%"), FONT, 13.0 * s, 500)]));
        }
        let c = &self.config;
        let stays = |p: Part| match p { Part::Network => c.stay_network, Part::Sound => c.stay_sound, Part::Battery => c.stay_battery, Part::Clock => c.stay_clock, _ => 0 } == 1;
        for (part, marks) in groups.into_iter().filter(|g| !rest || stays(g.0)) {
            let from = x;
            x += 7.0 * s;
            for (i, m) in marks.into_iter().enumerate() {
                put(m, &mut x, if i == 0 { On::Icon } else { On::Text });
                x += 5.0 * s;
            }
            x += 2.0 * s;
            parts.push((part, from, x));
        }

        if rest && !stays(Part::Clock) {
            return (out, parts, x + 5.0 * s);
        }
        let from = x;
        x += 10.0 * s;
        let time = win::text(&self.info.time, FONT, 15.0 * s, 600);
        let date = win::text(&self.info.date, FONT, 12.0 * s, 400);
        let w = time.w.max(date.w) as f32;
        let (tx, dx) = (x + (w - time.w as f32) / 2.0, x + (w - date.w as f32) / 2.0);
        out.push((time, tx, -8.5 * s, On::Text));
        out.push((date, dx, 8.5 * s, On::Text));
        x += w + 12.0 * s;
        parts.push((Part::Clock, from, x));
        if rest {
            return (out, parts, x + 4.0 * s);
        }

        // a thin line at the very end, like the show desktop button of Windows
        let from = x;
        x += 9.0 * s;
        let mut line = Image::new((2.0 * s).round() as i32, (22.0 * s).round() as i32);
        line.fill(Rect { x: 0.0, y: 0.0, w: line.w as f32, h: line.h as f32 }, s, [255; 4]);
        out.push((line, x, 0.0, On::Icon));
        x += 13.0 * s;
        parts.push((Part::Desktop, from, x));
        (out, parts, x + 4.0 * s)
    }

    fn layout_status(&mut self) -> i32 {
        let (_, parts, w) = self.status_content(false);
        self.parts = parts;
        let (_, stay, rest_w) = self.status_content(true);
        self.rest_w = if self.auto() && self.config.stay == 1 && !stay.is_empty() { rest_w.ceil() } else { 0.0 };
        self.rest_dx = self.rest_shift(&stay).map_or(0, |d| (w.ceil() - self.rest_w + d).round() as i32);
        w.ceil() as i32
    }

    /// How much further right its last part is on the small pill than on the whole one, both measured from their left ends.
    fn rest_shift(&self, stay: &[(Part, f32, f32)]) -> Option<f32> {
        let last = stay.last()?;
        Some(last.1 - self.parts.iter().find(|p| p.0 == last.0)?.1)
    }

    fn draw_status(&mut self) {
        let s = self.scale;
        let mut img = Image::new(self.status_glass.w, self.status_glass.h);
        self.rest = img.clone();
        let (pad, top) = ((PAD * s).floor(), (HEAD * s).floor());
        let ink = self.ink(1);
        if let Some((_, a, b)) = self.part.and_then(|p| self.parts.iter().find(|q| q.0 == p)) {
            img.fill(Rect { x: pad + a, y: top + 8.0 * s, w: b - a, h: (PILL - 16.0) * s }, 99.0 * s, [ink[0], ink[1], ink[2], 38]);
        }
        let put = |img: &mut Image, marks: Vec<(Image, f32, f32, On)>, left: f32, by: i32| for (m, x, dy, on) in marks {
            img.readable(&m, (left + x) as i32 + by, (top + PILL * s / 2.0 + dy - m.h as f32 / 2.0) as i32, ink, paint(ink, on), s);
        };
        put(&mut img, self.status_content(false).0, pad, 0);
        if self.rest_w > 0.0 {
            let (marks, stay, _) = self.status_content(true);
            let mut rest = std::mem::take(&mut self.rest);
            put(&mut rest, marks, pad - self.rest_shift(&stay).unwrap_or(0.0), self.rest_dx); // on the same pixels as on the whole pill, but for `rest_dx`
            self.rest = rest;
        }
        self.face = img;
        self.show_status();
    }

    fn show_status(&mut self) {
        let mut img = self.on_glass(1, &self.face);
        if img.px.len() != self.face.px.len() { img = self.base(1) } // it has just got another size and is drawn anew right after this
        if self.aside < 1.0 {
            let none = Image::new(img.w, img.h);
            img.mix(&none, self.aside); // clicks go through where nothing is left
        }
        self.status_out.present(self.status, &img, self.status_pos.0, self.status_pos.1);
    }

    fn follow_fullscreen(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
        // with Start open over a game the dock stays, and until the app picked there has come up. After that the focus may be left with us
        if panel::is_open() || self.menu || (pid == std::process::id() && win::just_launched()) {
            return;
        }
        let held = self.pressed && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
        if let Some(full) = win::fullscreen() {
            self.hide(full && !held); // never away from under a click
        }
    }

    fn hide(&mut self, hide: bool) {
        if hide == self.hidden {
            return;
        }
        self.hidden = hide;
        if self.auto() {
            self.up = false;
            (self.away, self.pace) = (1.0, 0.0);
        }
        self.sight();
        win::own_keys(self.config.keys());
        self.layout(); // also tells the live glass
        self.draw_dock();
        self.draw_status();
    }

    /// Once a second: clock, battery, network, volume, and anything Windows did not tell us about.
    /// ponytail: polling; switch volume to IAudioEndpointVolumeCallback if a second of lag annoys.
    fn tick(&mut self) {
        self.look_at_screens();
        self.follow_fullscreen();
        if self.hidden {
            return; // leave games alone
        }
        self.lens_changed();
        self.claim_taskbar();
        let info = win::status();
        if info != self.info {
            self.info = info;
            let old = self.status_glass.w;
            if self.layout_status() + 2 * (PAD * self.scale) as i32 != old {
                self.layout();
                self.draw_dock();
            }
            self.draw_status();
        }
        let pins = win::pins_stamp();
        if self.wall_stamp != win::wallpaper_stamp() || pins != self.pins_stamp {
            self.reload();
        } else if self.load_windows() {
            self.draw_dock();
        }
    }

    /// A screen came, went or changed. Windows tells about that before its own taskbars have moved, so this is looked at again.
    fn look_at_screens(&mut self) {
        let all = win::monitors();
        if let Some(side) = win::SIDE.get() {
            // ends with its screen and with the first bar
            if unsafe { FindWindowW(DOCK, None) }.is_err() || !all.iter().any(|m| m.name == *side && !m.main) {
                win::unreserve(self.dock);
                return unsafe { PostQuitMessage(0) };
            }
        } else if !self.preview {
            self.sides.retain_mut(|(name, child, since)| {
                let gone = child.try_wait().is_ok_and(|s| s.is_some());
                !gone || (since.elapsed().as_secs() < 5 && all.iter().any(|m| m.name == *name)) // not again and again, should it crash
            });
            for m in all.iter().filter(|m| !m.main) {
                if !self.sides.iter().any(|s| s.0 == m.name)
                    && let Ok(c) = std::env::current_exe().and_then(|me| std::process::Command::new(me).args(["--bar", &m.name]).spawn()) {
                    self.sides.push((m.name.clone(), c, Instant::now()));
                }
            }
        }
        if win::SIDE.get().is_none() && !self.preview {
            let gone = self.desk.as_mut().is_none_or(|(child, since)| child.try_wait().is_ok_and(|s| s.is_some()) && since.elapsed().as_secs() > 4);
            if gone && self.config.widgets == 1 {
                self.desk = std::env::current_exe().and_then(|me| std::process::Command::new(me).arg("--widgets").spawn()).ok().map(|c| (c, Instant::now()));
            }
        }
        let (now, high) = (win::ours(), win::taskbar_height());
        if (now.area, now.scale) != (self.screen.area, self.screen.scale) || (high != self.bar_h && high > 0) {
            self.reload();
            self.claim_taskbar();
        }
    }

    fn reload(&mut self) {
        self.load_screen();
        self.load_pins();
        self.load_windows();
        self.layout();
        self.draw_dock();
        self.draw_status();
    }

    /// Moves the icon springs. Each icon has weight, so it overshoots a little like a drop.
    fn step(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.033);
        let zoom = self.grow() - 1.0;
        self.last = Instant::now();
        self.moving = false;
        for (i, item) in self.items.iter_mut().enumerate() {
            let goal = match self.hot {
                Some(h) if h == i => 1.0 + zoom * if self.pressed { 0.3 } else { 1.0 },
                Some(h) if h.abs_diff(i) == 1 => 1.0 + zoom * 0.36,
                _ => 1.0,
            };
            for _ in 0..4 {
                item.speed += ((goal - item.size) * STIFF - item.speed * DAMP) * dt / 4.0;
                item.size += item.speed * dt / 4.0;
            }
            if (goal - item.size).abs() < 0.002 && item.speed.abs() < 0.02 {
                (item.size, item.speed) = (goal, 0.0);
            } else {
                self.moving = true;
            }
        }
        self.slide(dt);
        let goal = !self.shy as u8 as f32;
        if self.aside != goal {
            self.aside += (goal - self.aside).clamp(-dt / ASIDE, dt / ASIDE);
            self.moving |= self.aside != goal;
            lens::fade(lens::STATUS, (self.aside * 255.0) as u8);
            self.show_status();
        }
        let old = self.shade;
        for i in 0..2 {
            let left = self.wanted(i) - self.shade[i];
            self.shade[i] += left.clamp(-dt / FADE, dt / FADE);
            self.moving |= self.shade[i] != self.wanted(i);
        }
        if old[0] != self.shade[0] {
            self.items[0].icon = self.start_icon();
        }
        if old[1] != self.shade[1] {
            self.draw_status();
        }
        self.draw_dock();
    }

    fn animate(&mut self) {
        if !self.moving {
            self.moving = true;
            self.last = Instant::now();
        }
    }

    fn item_at(&self, x: i32) -> Option<usize> {
        let i = (x as f32 - self.px(PAD + ENDS)) / self.slot;
        (i >= 0.0 && (i as usize) < self.items.len()).then_some(i as usize)
    }

    fn open_item(&mut self, i: usize, new: bool) -> Option<Do> {
        let action = self.click_item(i, new);
        // only when the app starts: at every switch it gets annoying
        if self.config.droplet == 1 && self.items[i].windows.is_empty() && matches!(action, Some(Do::Launch(_))) {
            self.pour(i, false);
        }
        action
    }

    /// The windows of the app under the mouse, above its icon.
    fn show_windows(&self) {
        if self.config.previews == 0 {
            return;
        }
        let it = self.hot.map(|i| (i, &self.items[i])).filter(|(_, it)| !it.windows.is_empty() && !self.pressed && !panel::is_open());
        cards::hover(it.map(|(i, it)| cards::Want { windows: it.windows.iter().map(|h| h.0 as isize).collect(), middle: self.dock_pos.0 as f32 + self.center(i),
            bottom: self.floor() as f32 - self.px(PILL + GAP + 20.0) }));
    }

    /// Where draw_dock puts an icon, on the screen.
    fn spot(&self, i: usize) -> (f32, f32) {
        let y = (HEAD + PILL / 2.0 - 2.0 - (self.items[i].size - 1.0) * ICON * 0.8) * self.scale;
        (self.dock_pos.0 as f32 + self.center(i), self.dock_pos.1 as f32 + y)
    }

    fn pour(&self, i: usize, held: bool) {
        let (it, s) = (&self.items[i], self.scale);
        droplet::play(droplet::Job { icon: it.icon.clone(), from: self.spot(i), half: ICON * s * it.size * (self.slot / (SLOT * s)).min(1.0) / 2.0, scale: s, held, tap: false });
    }

    /// The icon under the held button comes out and follows the mouse.
    fn take_out(&mut self) {
        unsafe { _ = KillTimer(Some(self.dock), HOLD) };
        let Some((target, _)) = self.press.take() else { return };
        if let Some(i) = self.items.iter().position(|i| i.target == target) {
            self.pour(i, true);
            (self.out, self.guest, self.hot) = (Some(target), false, None);
            self.animate();
        }
    }

    /// `at` counts from the corner of the dock's window.
    fn off_dock(&self, (x, y): (i32, i32)) -> bool {
        let pad = self.px(PAD) as i32;
        x < pad || x > self.dock_glass.w - pad || (y as f32) < self.px(HEAD - 12.0)
    }

    fn spot_for(&self, at: (i32, i32)) -> win::Spot {
        win::spot((self.dock_pos.0 + at.0, self.dock_pos.1 + at.1))
    }

    /// The button went up while an icon was out, at this place in the dock's window. None: the mouse was taken away from us.
    fn put_down(&mut self, at: Option<(i32, i32)>) -> Option<Do> {
        let i = self.items.iter().position(|i| !self.guest && Some(&i.target) == self.out.as_ref()).or(self.guest.then_some(0)); // guests go back to Start
        let w = self.dock_glass.w;
        let away = at.filter(|at| self.off_dock(*at));
        self.animate();
        let Some(i) = i.filter(|_| away.is_some()) else {
            // back into the dock; an app that closed in the meantime has no place there any more
            let home = i.map_or((self.dock_pos.0 as f32 + w as f32 / 2.0, self.screen.area.bottom as f32), |i| self.spot(i));
            droplet::release(droplet::End::Home(home));
            unsafe { SetTimer(Some(self.dock), BACK, (droplet::HOME * 1000.0) as u32, None) };
            return None;
        };
        droplet::release(droplet::End::Fall);
        if let Some(at) = away {
            let there = (self.dock_pos.0 + at.0, self.dock_pos.1 + at.1);
            win::drop_at(if win::shift() { self.spot_for(at) } else { win::Spot::At(there) });
        }
        let out = self.out.take();
        if self.guest {
            return out.map(Do::Launch);
        }
        let it = &mut self.items[i];
        (it.size, it.speed) = (0.2, 0.0); // grows back in its place
        let cover = win::cover();
        Some(match it.windows.iter().find(|h| Some(**h) != cover).or(it.windows.first()) {
            Some(h) => Do::Focus(*h),
            None => Do::Launch(it.target.clone()),
        })
    }

    fn click_item(&mut self, i: usize, new: bool) -> Option<Do> {
        let it = &self.items[i];
        if i == 0 {
            return Some(Do::Panel(panel::Kind::Start));
        }
        let Some(first) = it.windows.first().filter(|_| !new) else {
            return Some(Do::Launch(if new && !it.app.exe.is_empty() && !it.pinned { it.app.target() } else { it.target.clone() }));
        };
        // with a panel open, a click means going there and never away from there
        if !it.windows.contains(&self.active) || panel::is_open() {
            // from a fullscreen window, that means another window of the same app if there is one
            let cover = win::cover();
            Some(Do::Focus(*it.windows.iter().find(|h| Some(**h) != cover).unwrap_or(first)))
        } else if it.windows.len() == 1 {
            Some(Do::Minimize(*first))
        } else {
            it.windows.last().map(|h| Do::Focus(*h)) // walk through all of them
        }
    }

    fn click_status(&mut self, x: i32) -> Option<Do> {
        let x = x as f32 - self.px(PAD).floor();
        match self.parts.iter().find(|p| x >= p.1 && x < p.2)?.0 {
            Part::Network => Some(Do::Panel(panel::Kind::Network)),
            Part::Sound => Some(Do::Panel(panel::Kind::Sound)),
            Part::Battery => Some(Do::Panel(panel::Kind::Battery)),
            Part::Clock => Some(Do::Panel(panel::Kind::Calendar)),
            Part::Desktop => Some(Do::Desktop),
            Part::Tray if self.peek => {
                self.toggle_peek();
                None
            }
            Part::Tray => Some(Do::Panel(panel::Kind::Tray)),
        }
    }

    /// Shows the Windows taskbar underneath, until asked again.
    fn toggle_peek(&mut self) {
        self.peek = !self.peek;
        if win::SIDE.get().is_none() {
            win::tell_bars(PEEK, self.peek as usize + 1); // the others follow; ours has it already
        }
        self.claim_taskbar();
        self.layout();
        self.draw_dock();
        self.draw_status();
        self.sight();
        self.rise();
    }

    fn panel_place(&self, kind: panel::Kind) -> panel::Place {
        let status = self.status_pos.0 as f32 + self.px(PAD).floor();
        let part = match kind {
            panel::Kind::Start => None,
            panel::Kind::Network => Some(Part::Network),
            panel::Kind::Sound => Some(Part::Sound),
            panel::Kind::Battery => Some(Part::Battery),
            panel::Kind::Calendar => Some(Part::Clock),
            panel::Kind::Tray => Some(Part::Tray),
        };
        // above what was clicked; panels at the edge of the screen get pushed back in
        let middle = part.and_then(|k| self.parts.iter().find(|p| p.0 == k)).map_or((self.screen.area.left + self.screen.area.right) as f32 / 2.0, |p| status + (p.1 + p.2) / 2.0);
        panel::Place { middle, bottom: self.floor() as f32 - self.px(PILL + GAP + 10.0), screen: self.screen.area, scale: self.scale, theme: pen::Theme::of(&self.config), owner: self.dock }
    }

    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<Do> {
        let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        let dock = hwnd == self.dock;
        if hwnd == self.edge {
            if msg == WM_MOUSEMOVE { self.rise() }
            return None;
        }
        if !dock && self.away == 1.0 && !self.up && (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg) {
            if msg == WM_MOUSEMOVE && !self.shy {
                self.shy = true;
                unsafe { SetTimer(Some(self.dock), SHY, 100, None) };
                self.animate();
            }
            return None;
        }
        match msg {
            WM_TIMER if wp.0 == SHY => self.come_back(),
            WM_TIMER if wp.0 == HOLD => self.take_out(),
            WM_TIMER if wp.0 == BACK => {
                unsafe { _ = KillTimer(Some(self.dock), BACK) };
                self.out = None;
                self.draw_dock();
            }
            WM_TIMER if wp.0 == LEAVE => self.look_away(),
            WM_TIMER => self.tick(),
            WM_DISPLAYCHANGE => self.look_at_screens(),
            LENS_CHANGED => self.lens_changed(),
            PEEK if wp.0 == 0 || (wp.0 == 2) != self.peek => self.toggle_peek(),
            START_KEY if wp.0 == 1 => win::launch("ms-settings:"), // Windows key + I
            START_KEY if wp.0 == 2 => win::tasks(), // Ctrl+Shift+Esc
            START_KEY if wp.0 == 3 => win::launch("explorer.exe"), // Windows key + E
            START_KEY => {
                self.hide(false); // over a fullscreen app the dock comes along
                self.rise();
                return Some(Do::Panel(panel::Kind::Start));
            }
            CONFIG_CHANGED => {
                // a dragged slider sends many of these; only the last one matters
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, Some(hwnd), CONFIG_CHANGED, CONFIG_CHANGED, PM_REMOVE) }.as_bool() {}
                self.config_changed();
            }
            WM_SETTINGCHANGE if wp.0 == SPI_SETDESKWALLPAPER.0 as usize => self.reload(),
            WM_MOUSEMOVE => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                unsafe { _ = TrackMouseEvent(&mut t) };
                if dock {
                    if self.out.is_some() && self.pressed {
                        droplet::aim(match self.off_dock((x, y)).then(|| self.spot_for((x, y))) {
                            Some(win::Spot::Zone(r, _)) => Some(r),
                            _ => None,
                        });
                    }
                    if self.press.as_ref().is_some_and(|(_, p)| ((x - p.0) as f32).hypot((y - p.1) as f32) > self.px(12.0)) {
                        self.take_out(); // pulled out, no need to wait
                    }
                    let hot = self.item_at(x).filter(|_| self.out.is_none());
                    if hot != self.hot {
                        self.hot = hot;
                        self.show_windows();
                        if hot.is_some() && self.config.hover > 0 {
                            sound::play(sound::When::Hover, self.config.hover_volume);
                        }
                        if hot.is_some() && self.config.droplet == 1 {
                            droplet::warm();
                        }
                        self.animate();
                    }
                } else {
                    let at = x as f32 - self.px(PAD).floor();
                    let part = self.parts.iter().find(|p| at >= p.1 && at < p.2).map(|p| p.0);
                    if part != self.part {
                        self.part = part;
                        if part.is_some() && self.config.hover > 1 {
                            sound::play(sound::When::Hover, self.config.hover_volume);
                        }
                        self.draw_status();
                    }
                }
            }
            WM_MOUSELEAVE if dock => {
                (self.hot, self.pressed) = (None, self.pressed && self.out.is_some());
                cards::hover(None);
                self.animate();
            }
            WM_MOUSELEAVE => {
                self.part = None;
                self.draw_status();
            }
            WM_LBUTTONDOWN if dock => {
                cards::close();
                self.pressed = true;
                self.animate();
                if let Some(i) = self.item_at(x).filter(|i| *i > 0 && self.config.droplet == 1 && self.out.is_none()) {
                    self.press = Some((self.items[i].target.clone(), (x, y)));
                    unsafe {
                        SetCapture(hwnd);
                        SetTimer(Some(hwnd), HOLD, 240, None);
                    }
                }
            }
            WM_CAPTURECHANGED if dock && (self.press.is_some() || self.pressed && self.out.is_some()) => {
                (self.press, self.pressed) = (None, false);
                if self.out.is_some() {
                    return self.put_down(None);
                }
            }
            WM_LBUTTONUP if dock => {
                let held = self.pressed && self.out.is_some();
                (self.press, self.pressed) = (None, false);
                unsafe { _ = (KillTimer(Some(hwnd), HOLD), ReleaseCapture()) };
                if held {
                    return self.put_down(Some((x, y)));
                }
                self.animate();
                return self.item_at(x).and_then(|i| self.open_item(i, false));
            }
            WM_MBUTTONUP if dock => return self.item_at(x).filter(|i| *i > 0).and_then(|i| self.open_item(i, true)),
            WM_RBUTTONDOWN => cards::close(),
            WM_RBUTTONUP => return Some(Do::Menu(if dock { self.item_at(x).unwrap_or(0) } else { 0 })),
            WM_LBUTTONUP => return self.click_status(x),
            WM_MOUSEWHEEL if !dock => {
                return Some(Do::Press(vec![if (wp.0 >> 16) as i16 > 0 { VK_VOLUME_UP } else { VK_VOLUME_DOWN }]));
            }
            _ => {}
        }
        None
    }

    fn shell(&mut self, code: usize, h: HWND) {
        if code & 0x7FFF == HSHELL_WINDOWACTIVATED as usize {
            self.follow_fullscreen(); // at once, and not at the next tick
        }
        if code == SHELL_FLASH && win::just_launched() {
            win::focus(h);
        } else if code == SHELL_FLASH {
            for i in &mut self.items {
                i.flash |= i.windows.contains(&h);
            }
            self.draw_dock();
        } else if (SHELL_CREATED..=HSHELL_WINDOWACTIVATED as usize).contains(&(code & 0x7FFF)) && self.load_windows() {
            self.draw_dock();
        }
    }
}

/// Something was pulled out of the Start panel. It hangs on the mouse as a drop until the button goes up.
pub fn take_guest(target: String, icon: Image, at: (i32, i32)) {
    APP.with(|a| if let Some(a) = a.try_borrow_mut().ok().as_mut().and_then(|a| a.as_mut()) {
        droplet::play(droplet::Job { icon, from: (at.0 as f32, at.1 as f32), half: a.px(ICON / 2.0), scale: a.scale, held: true, tap: false });
        (a.out, a.guest, a.pressed, a.press, a.hot) = (Some(target), true, true, None, None);
        unsafe { SetCapture(a.dock) };
    });
}

fn run(action: Do) {
    match action {
        Do::Panel(_) | Do::Press(_) => {}
        // straight to the other app, like Alt+Tab. Closing first would wake a fullscreen game up again, and those cling to the focus
        Do::Focus(h) => {
            win::focus(h);
            panel::close();
            return;
        }
        Do::Launch(_) => panel::close_for_app(),
        _ => panel::close(),
    }
    unsafe {
        match action {
            Do::Panel(kind) => if let Some(place) = APP.with_borrow(|a| a.as_ref().map(|a| a.panel_place(kind))) {
                panel::toggle(kind, place);
            },
            Do::Launch(t) => win::launch(&t),
            Do::Desktop => win::toggle_desktop(),
            Do::Press(k) => win::press(&k),
            Do::Minimize(h) => _ = ShowWindowAsync(h, SW_MINIMIZE),
            Do::Focus(_) => {}
            Do::Quit => {
                APP.with_borrow(|a| a.iter().for_each(|a| win::unreserve(a.dock)));
                if win::SIDE.get().is_none() {
                    win::tell_bars(WM_TIMER, 1); // the others notice at once that we are gone
                }
                PostQuitMessage(0)
            }
            Do::Menu(i) => menu(i),
        }
    }
}

/// Whether something stays in the corner while the bar is away.
fn corner(c: &Config) -> bool {
    c.stay == 1 && c.stay_clock + c.stay_battery + c.stay_network + c.stay_sound > 0
}

/// A file from some window is held over `h`, one of ours, or with None no longer. Windows sends no mouse messages meanwhile.
/// Returns the place of the app below it, its program if that opens files, and its window.
pub fn held(h: HWND, at: Option<i32>) -> Option<(usize, Option<String>, Option<HWND>)> {
    APP.with(|a| {
        let mut a = a.try_borrow_mut().ok()?;
        let a = a.as_mut()?;
        if h == a.edge && at.is_some() { a.rise() }
        let hot = at.filter(|_| h == a.dock).and_then(|x| a.item_at(x - a.dock_pos.0)).filter(|i| *i > 0);
        if hot != a.hot {
            a.hot = hot;
            a.animate();
        }
        let it = &a.items[hot?];
        let exe = Some(it.app.exe.clone()).filter(|e| opens_files(e));
        Some((hot?, exe, it.windows.first().copied()))
    })
}

/// Explorer and we ourselves have nothing to open them with, and Store apps cannot be started like this.
fn opens_files(exe: &str) -> bool {
    let e = exe.to_ascii_lowercase();
    e.ends_with(".exe") && !["\\explorer.exe", "\\applicationframehost.exe", "\\squeegee.exe"].iter().any(|n| e.ends_with(n)) && !e.contains("\\windowsapps\\")
}

/// The menu of an app in the dock, or with 0 the one of everything else down there.
fn menu(i: usize) {
    let Some((dock, windows, target, app, pinned, count)) = APP.with_borrow(|a| {
        let a = a.as_ref()?;
        let it = a.items.get(i)?;
        Some((a.dock, it.windows.clone(), it.target.clone(), it.app.clone(), it.pinned, a.items.iter().filter(|i| i.pinned).count() - 1))
    }) else { return };
    let pid = |h: HWND| { let mut p = 0; unsafe { GetWindowThreadProcessId(h, Some(&mut p)) }; p };
    let exe = app.exe.to_ascii_lowercase();
    // Explorer is the desktop too, and Store apps all share one window host
    let own = !exe.is_empty() && !exe.ends_with("\\explorer.exe") && !exe.ends_with("\\applicationframehost.exe");
    let place = APP.with_borrow(|a| a.as_ref().map_or(0, |a| a.items[..i].iter().filter(|i| i.pinned).count()));
    const OPEN: usize = 100; // and the windows from here on
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, t: &str, icon| menus::add(m, menus::LAST, id, t, icon);
        let line = || _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        if i > 0 {
            if windows.len() > 1 {
                for (n, h) in windows.iter().take(10).enumerate() {
                    let mut t = [0u16; 200];
                    let len = GetWindowTextW(*h, &mut t) as usize;
                    let t: Vec<char> = String::from_utf16_lossy(&t[..len]).chars().collect();
                    add(OPEN + n, &if t.len() > 44 { t[..42].iter().collect::<String>() + "\u{2026}" } else { t.iter().collect() }, '\u{E737}');
                }
                line();
            }
            add(1, "Open new", '\u{E8A7}');
            if own {
                add(5, "Run as administrator", '\u{EA18}');
            }
            if !exe.is_empty() && !exe.ends_with("\\applicationframehost.exe") {
                add(6, "Open file location", '\u{E838}');
            }
            line();
            if pinned { add(7, "Unpin from dock", '\u{E77A}') } else { add(7, "Pin to dock", '\u{E718}') };
            if pinned && place > 1 { add(8, "Move left", '\u{E72B}') }
            if pinned && place < count { add(9, "Move right", '\u{E72A}') }
            line();
            if !windows.is_empty() {
                add(2, &if windows.len() == 1 { "Close window".into() } else { format!("Close {} windows", windows.len()) }, '\u{E8BB}');
                if own { add(10, "End task", '\u{EA39}') }
                line();
            }
        } else {
            add(12, "Terminal", '\u{E756}');
            add(13, "Show desktop", '\u{E7F4}');
            add(14, "Settings", '\u{E713}');
            line();
        }
        let c = config::Config::load();
        if c.autohide == 1 {
            if c.handle == 1 { add(15, "Hide handle", '\u{ED1A}') } else { add(15, "Show handle", '\u{E890}') }
            if corner(&c) { add(16, "Hide corner bar", '\u{ED1A}') } else { add(16, "Show corner bar", '\u{E890}') }
        }
        add(11, "Task Manager", '\u{E9D9}');
        add(4, "Squeegee settings", '\u{E771}');
        add(3, "Quit Squeegee", '\u{E7E8}');
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        _ = SetForegroundWindow(dock); // or the menu will not close when clicking elsewhere
        let open = |on| APP.with_borrow_mut(|a| a.iter_mut().for_each(|a| a.menu = on)); // the bar stays for it
        open(true);
        let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_CENTERALIGN, p.x, p.y, None, dock, None);
        _ = DestroyMenu(m);
        open(false);
        match pick.0 as usize {
            1 => win::launch(&target),
            2 => windows.iter().for_each(|h| _ = PostMessageW(Some(*h), WM_CLOSE, WPARAM(0), LPARAM(0))),
            3 => if win::SIDE.get().is_some() { _ = FindWindowW(DOCK, None).and_then(|d| PostMessageW(Some(d), WM_CLOSE, WPARAM(0), LPARAM(0))) } else { run(Do::Quit) },
            4 => win::launch("ms-settings:squeegee"),
            5 => win::launch_as_admin(&target),
            6 => win::show_in_folder(&app.exe),
            7 => win::pin(&target, 0),
            8 => win::pin(&target, -1),
            9 => win::pin(&target, 1),
            10 => {
                let mut all: Vec<u32> = windows.iter().map(|h| pid(*h)).collect();
                all.sort();
                all.dedup();
                all.into_iter().filter_map(|p| win::end(p).err()).for_each(|e| win::note(&format!("could not end a task: {e}")));
            }
            11 => win::tasks(),
            12 => win::launch("wt.exe"),
            13 => win::toggle_desktop(),
            14 => win::launch("ms-settings:"),
            15 => widgets::change(|c| c.handle = 1 - c.handle),
            16 => widgets::change(|c| {
                c.stay = !corner(c) as i32;
                if c.stay == 1 && !corner(c) { c.stay_clock = 1 } // nothing was chosen for it
            }),
            n if n >= OPEN => if let Some(h) = windows.get(n - OPEN) { win::focus(*h) },
            _ => {}
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    thread_local! {
        static SHELL: u32 = unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) };
        static EXPLORER_RESTARTED: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    }
    match msg {
        popup::MESSAGE => popup::heard(wp.0, lp.0),
        WM_POWERBROADCAST => popup::power(wp, lp),
        _ => {}
    }
    // Windows can call back in while we are busy; those messages are skipped and the next tick catches up.
    let action = APP.with(|a| {
        let mut a = a.try_borrow_mut().ok()?;
        let app = a.as_mut()?;
        if msg == SHELL.with(|s| *s) {
            app.shell(wp.0, HWND(lp.0 as _));
            return None;
        }
        if msg == EXPLORER_RESTARTED.with(|s| *s) {
            app.reserved = RECT::default(); // the new Explorer has forgotten us; the next tick registers again
        }
        app.message(hwnd, msg, wp, lp)
    });
    if let Some(action) = action {
        run(action);
    }
    if msg == WM_MOUSEACTIVATE {
        // or pressing the button closes an open panel, a fullscreen app behind it gets the focus, and we hide before the click is complete
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if msg == WM_CLOSE {
        run(Do::Quit);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Where the handle lies on a screen this wide: the left end, width and height of its canvas, which stands on the bottom edge
/// and has room for the shadow, and the oval in that canvas.
fn handle(c: &Config, w: i32, s: f32) -> (i32, i32, i32, Rect) {
    let [long, high, gap, room] = [c.handle_width, c.handle_height, c.handle_gap, 20].map(|v| (v as f32 * s).round());
    let wide = (long + 2.0 * room) as i32;
    ((w - wide) / 2, wide, (room + high + gap) as i32, Rect { x: room, y: room, w: long, h: high })
}

/// A thin handle gets a thinner bright rim and a smaller shadow than the dock.
fn thin(c: &Config) -> f32 {
    (c.handle_height as f32 / 12.0).clamp(0.5, 1.0)
}

/// Where the mouse is felt: the last two rows of the screen, and the oval with a little room around it. Everything else is
/// fully see-through, so clicks go to the window below.
fn catch(w: i32, h: i32, oval: Option<Rect>, s: f32) -> Image {
    let mut img = Image::new(w, h);
    let from = (h - 2) * w;
    img.px[from as usize..].fill(1 << 24);
    if let Some(r) = oval {
        let more = 6.0 * s;
        img.fill(Rect { x: r.x - more, y: r.y - more, w: r.w + 2.0 * more, h: r.h + 2.0 * more }, 0.0, [0, 0, 0, 1]);
    }
    img
}

#[test]
fn the_handle_lets_clicks_through_around_it() {
    let small = Config { handle_width: 40, handle_height: 3, handle_gap: 0, ..Default::default() };
    let large = Config { handle_width: 600, handle_height: 24, handle_gap: 30, ..Default::default() };
    for c in [Config::default(), small, large] {
        for (w, s) in [(1920, 1.0), (2560, 1.5)] {
            let (x, wide, h, r) = handle(&c, w, s);
            assert!(x > 0 && x + wide < w && r.y + r.h <= h as f32);
            let img = catch(w, h, Some(Rect { x: r.x + x as f32, ..r }), s);
            let alpha = |x: i32, y: i32| img.px[(y * w + x) as usize] >> 24;
            assert!((0..w).all(|x| alpha(x, h - 1) > 0 && alpha(x, h - 2) > 0), "the edge has a hole");
            assert!((r.y as i32..(r.y + r.h) as i32).all(|y| alpha(w / 2, y) > 0), "the mouse slips past the oval");
            assert!((0..h - 2).all(|y| alpha(w / 8, y) == 0) && alpha(w / 2, 0) == 0, "clicks are lost beside it");
        }
    }
}

fn window(class: PCWSTR) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!("Squeegee"),
            WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).expect("window")
    }
}

fn bar(preview: bool) {
    win::refuse_overlays();
    unsafe {
        _ = windows::Win32::System::Ole::OleInitialize(None); // for what is dropped on us
        let (dock, status) = (window(if win::SIDE.get().is_some() { SIDE_DOCK } else { DOCK }), window(STATUS));
        let edge = window(EDGE);
        let mut app = App {
            dock, status, edge, edge_out: Surface::new(1, 1), handle_glass: Default::default(), handle_catch: Image::default(), config: Config::load(), lens: Default::default(), preview, peek: false, bar_h: 0, reserved: RECT::default(), scale: 1.0, screen: Default::default(), sides: vec![], desk: None,
            wall: Image::default(), wall_stamp: None, pins_stamp: None, items: vec![], known: vec![], active: HWND::default(),
            hot: None, pressed: false, press: None, guest: false, out: None, label: None, dock_glass: Image::default(), dock_out: Surface::new(1, 1), dock_pos: (0, 0),
            slot: 1.0, bright: [false; 2], shade: [0.0; 2], info: win::status(), status_glass: Image::default(), status_out: Surface::new(1, 1), face: Image::default(), backs: Default::default(), seeds: Default::default(),
            status_pos: (0, 0), parts: vec![], rest: Image::default(), rest_w: 0.0, rest_dx: 0, shy: false, aside: 1.0, part: None, moving: false, hidden: false, up: true, away: 0.0, pace: 0.0, left: Instant::now(), waits: [false; 2], menu: false, last: Instant::now(),
        };
        app.reload();
        app.claim_taskbar();
        let keys = app.config.keys();
        APP.set(Some(app));
        APP.with_borrow_mut(|a| a.iter_mut().for_each(|a| {
            a.sight();
            a.rise();
        }));
        [dock, status, edge].into_iter().for_each(shell::accept_on_bar);
        win::watch_network();
        apps::refresh(); // so the first opening is quick too
        if !preview {
            cards::start();
            if win::SIDE.get().is_none() {
                tray::start();
                menus::start();
                takeover::by_default(Config::load().folders == 1);
                win::watch_keys(dock, START_KEY, keys);
                popup::start(dock, &Config::load());
            }
        }
        _ = RegisterShellHookWindow(dock);
        SetTimer(Some(dock), 1, 1000, None);
        let mut m = MSG::default();
        loop {
            if APP.with_borrow(|a| a.as_ref().unwrap().moving) || panel::moving() || popup::moving() {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == WM_QUIT {
                        return;
                    }
                    _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                APP.with_borrow_mut(|a| a.iter_mut().filter(|a| a.moving).for_each(|a| a.step()));
                panel::step();
                popup::step();
                _ = DwmFlush(); // one step per screen refresh
            } else {
                if !GetMessageW(&mut m, None, 0, 0).as_bool() {
                    return;
                }
                _ = TranslateMessage(&m); // key presses become letters for the search box
                DispatchMessageW(&m);
            }
        }
    }
}

fn restore() {
    menus::restore();
    popup::restore();
    takeover::restore();
    takeover::by_default(false);
    win::show_taskbar(true);
    win::restore_bottom();
}

fn main() {
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    std::panic::set_hook(Box::new(|p| {
        let log = std::env::current_exe().unwrap_or_default().with_extension("log");
        _ = std::fs::write(log, p.to_string());
    }));
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "--quit" => setup::quit(),
        "--restore" => restore(),
        "--uninstall" => setup::uninstall(),
        "--bar" => {
            if let Some(screen) = std::env::args().nth(2) {
                _ = win::SIDE.set(screen);
            }
            bar(false)
        }
        "--preview" => bar(true),
        "--admin" => more::as_admin(&std::env::args().skip(2).collect::<Vec<_>>()),
        "--files" => {
            win::refuse_overlays();
            files::run(&std::env::args().nth(2).unwrap_or_default())
        }
        "--tasks" => {
            win::refuse_overlays();
            tasks::run()
        }
        "--widgets" => {
            win::refuse_overlays();
            widgets::run()
        }
        "--settings" => {
            win::refuse_overlays();
            settings::run(&std::env::args().nth(2).unwrap_or_default())
        }
        _ if !setup::fits() => {}
        _ if setup::needed() => {
            win::refuse_overlays();
            setup::run()
        }
        _ => {
            // This copy only waits: however the bar ends, even by crashing, the Windows taskbar comes back.
            let _one = unsafe { CreateMutexW(None, true, w!("Local\\Squeegee")) };
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                return;
            }
            update::sweep();
            if let Ok(me) = std::env::current_exe() {
                _ = std::process::Command::new(me).arg("--bar").status();
            }
            restore();
        }
    }
}
