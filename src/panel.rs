//! The glass panels that open above the pills: Start with search, network, sound, battery, calendar and tray icons.
//! One window, made once. Everything else exists only while a panel is open.
use crate::glass::{self, Image, Rect, On};
use crate::pen::{Layer, Masks, PAD, SPIN, Spot, Theme};
use crate::win::{self, Surface};
use crate::bluetooth::{self, Doing};
use crate::field::Field;
use crate::{FADE, FONT, apps, dates, lens, pen, quick, sound, tray};

type Pen<'a> = pen::Pen<'a, Act>;
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

pub const DATA: u32 = WM_APP + 6; // something a background thread was asked for has arrived
const RADIUS: f32 = 28.0;
const HOLD: usize = 3; // timer: an app was held long enough to come out
const SOUND_TOP: f32 = 218.0; // where the list in the sound panel starts
const M: f32 = 24.0; // margin inside the Start panel
const ROW: f32 = 46.0;
const POWER: [(char, &str); 4] = [('\u{E72E}', "Lock"), ('\u{E708}', "Sleep"), ('\u{E777}', "Restart"), ('\u{E7E8}', "Shut down")];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Start,
    Network,
    Sound,
    Battery,
    Calendar,
    Tray,
}

/// Where a panel goes, in screen pixels.
#[derive(Clone, Copy)]
pub struct Place {
    pub middle: f32,
    pub bottom: f32,
    pub screen: RECT,
    pub scale: f32,
    pub theme: Theme,
    pub owner: HWND, // the dock
}

#[derive(Clone, PartialEq, Debug)]
enum Act {
    Open(String),
    Out(String, (i32, i32)), // pulled out as a drop, from this place on the screen
    Job(quick::Job),
    Network(String), // a click on its row
    Connect,
    Reveal, // show the password
    Search, // the box on top of Start
    Devices(bool), // list Bluetooth devices, or Wi-Fi networks
    Device(String), // a click on its row
    Bluetooth(bluetooth::Job),
    Pin, // send what was typed
    Captions,
    Brightness,
    Volume,
    Voice(String), // loudness of one app
    Output(String),
    PowerMode(usize),
    Month(i32), // later or earlier, 0 is back to today
    Notifications,
    Mute,
    PowerMenu,
    Power(usize),
    Tray(isize, u32),
    Taskbar,
}

impl Act {
    fn slides(&self) -> bool {
        matches!(self, Act::Volume | Act::Brightness | Act::Voice(_) | Act::Search)
    }
}

fn page_of(page: &str) -> Act {
    Act::Open(format!("ms-settings:{page}"))
}

struct Panel {
    kind: Kind,
    owner: HWND,
    before: HWND, // had the focus before the panel, and gets it back
    w: f32, // size of the glass in DIPs
    h: f32,
    s: f32,
    pos: (i32, i32),
    shade: f32, // of the text, 0 white to 1 dark
    glass: Image,
    empty: Option<Image>, // stands in for the glass while live glass shows from below
    layer: Layer,
    out: Surface,
    spare: Image, // the last frame, to draw the next one in
    zones: Vec<(Rect, Act)>, // in window pixels
    hot: Option<Act>,
    drag: Option<(Act, Rect)>,
    press: Option<(String, (i32, i32))>, // an app the button went down on. Held or pulled, it comes out as a drop
    masks: Masks,
    query: Field,
    found: Vec<(&'static str, Vec<apps::Entry>)>,
    pick: usize,
    pick_y: f32,
    scroll: f32,
    goal: f32,
    room: f32, // how far the list can scroll
    power: bool,
    fading: bool,
    stepped: Option<Instant>, // when the last frame of a movement was drawn
    mouse: (i32, i32),
    shadow: bool,
    asking: Option<String>, // the network or device whose row is unfolded
    secret: Field,
    reveal: bool,
    devices: bool, // the list in the network panel shows Bluetooth
    late: bool, // something arrived while the list was moving
    bring: bool, // scroll the unfolded row into view
    month: i32, // months away from today
    outputs: Vec<sound::Output>,
    voices: Vec<sound::Voice>,
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static OPEN: AtomicIsize = AtomicIsize::new(0);
thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

impl Panel {
    fn new(kind: Kind, p: Place, back: Option<Image>) -> Panel {
        let (outputs, voices) = if kind == Kind::Sound { (sound::outputs(), sound::voices()) } else { Default::default() };
        let s = p.scale;
        let most = p.bottom / s - 12.0;
        let (w, h) = match kind {
            Kind::Start => (640.0, 700f32.min(most)),
            Kind::Network => (348.0, 450f32.min(most)),
            Kind::Sound => {
                let apps = if voices.is_empty() { 0.0 } else { 34.0 + voices.len() as f32 * 50.0 };
                (348.0, (SOUND_TOP + 26.0 + outputs.len() as f32 * 43.0 + apps + 16.0).min(620.0).min(most))
            }
            Kind::Battery => (348.0, 316.0),
            Kind::Calendar => (330.0, 442.0),
            Kind::Tray => (5.0 * 44.0 + 24.0, 38.0 + tray::icons().len().div_ceil(5).max(1) as f32 * 44.0 + 46.0),
        };
        let pad = PAD * s;
        let (cw, ch) = ((w * s + 2.0 * pad) as i32, (h * s + 2.0 * pad) as i32);
        let left = (p.middle - w * s / 2.0).min(p.screen.right as f32 - 12.0 * s - w * s).max(p.screen.left as f32 + 12.0 * s);
        let pos = ((left - pad) as i32, (p.bottom - h * s - pad) as i32);

        let spot = Spot { at: pos, size: (w, h), radius: RADIUS, scale: s };
        let (glass, shade) = pen::plate(spot, back.unwrap_or_else(|| pen::behind(spot)), &p.theme);
        Panel {
            kind, owner: p.owner, before: HWND::default(), w, h, s, pos, shade, glass, empty: None, month: 0, outputs, voices, out: Surface::new(cw, ch), spare: Image::default(), zones: vec![], hot: None, drag: None, press: None, masks: Masks::new(),
            query: Field::default(), found: vec![], pick: 0, pick_y: 0.0, scroll: 0.0, goal: 0.0, room: 0.0, power: false, fading: false, stepped: None, mouse: (-1, -1), shadow: p.theme.shadow, asking: None, secret: Field::default(), reveal: false, devices: false, late: false, bring: false, layer: Layer::default(),
        }
    }

    /// With `scrolling`, everything but the list is taken over from the last frame.
    fn draw(&mut self, scrolling: bool) -> Image {
        let (mut masks, hot) = (std::mem::take(&mut self.masks), self.hot.clone());
        let pad = PAD * self.s;
        let (base, mut img) = (self.empty.as_ref().unwrap_or(&self.glass), std::mem::take(&mut self.spare));
        let skip = scrolling && img.px.len() == base.px.len();
        self.layer.good &= skip;
        if !skip {
            img.px.clone_from(&base.px); // no new memory, which costs more than the copying
            (img.w, img.h) = (base.w, base.h);
        }
        let clip = Rect { x: 0.0, y: 0.0, w: img.w as f32, h: img.h as f32 };
        let mut p = Pen { img, at: (pad, pad), win: (0.0, 0.0), s: self.s, ink: glass::ink(self.shade), plate: false, hot: &hot, masks: &mut masks, zones: vec![],
            clip, pieces: vec![], skip, shadow: self.shadow };
        match self.kind {
            Kind::Start => self.start(&mut p),
            Kind::Network => self.network(&mut p),
            Kind::Sound => self.sound(&mut p),
            Kind::Battery => self.battery(&mut p),
            Kind::Calendar => self.calendar(&mut p),
            Kind::Tray => self.tray(&mut p),
        }
        let Pen { img, zones, pieces, .. } = p;
        (self.zones, self.masks) = (zones, masks);
        lens::show_pieces(if self.empty.is_some() { pieces } else { vec![] });
        img
    }

    fn redraw(&mut self) {
        self.frame(false);
    }

    fn frame(&mut self, scrolling: bool) {
        let img = self.draw(scrolling);
        self.out.present(window(), &img, self.pos.0, self.pos.1);
        self.spare = img;
    }

    fn moving(&self) -> bool {
        self.scroll != self.goal || self.fading
    }

    /// The next frame of scrolling, or of the text turning dark or white. Called once per screen refresh.
    fn step(&mut self) {
        let dt = self.stepped.replace(Instant::now()).map_or(0.007, |t| t.elapsed().as_secs_f32().min(0.05));
        let scrolling = !self.fading;
        if self.fading {
            let state = lens::State::now();
            let left = if state.live(lens::PANEL) { state.dark(lens::PANEL) as u8 as f32 - self.shade } else { 0.0 };
            self.shade += left.clamp(-dt / FADE, dt / FADE);
            self.fading = left != 0.0;
        }
        self.scroll += (self.goal - self.scroll) * (1.0 - (-dt / 0.06).exp());
        if (self.goal - self.scroll).abs() < 0.4 {
            self.scroll = self.goal;
        }
        if !self.moving() {
            self.stepped = None;
            self.frame(scrolling);
            let hot = self.at(self.mouse.0, self.mouse.1).map(|z| z.1.clone()); // something else may be under the pointer now
            if hot != self.hot || std::mem::take(&mut self.late) {
                self.hot = hot;
                self.redraw();
            }
            return;
        }
        self.frame(scrolling);
    }

    /// Switches between the still picture and live glass below, and turns the text dark or white when that changes.
    fn follow_lens(&mut self, state: lens::State) {
        let live = state.live(lens::PANEL);
        if live != self.empty.is_some() {
            self.empty = live.then(|| self.glass.see_through());
            self.redraw();
        }
        if live && state.dark(lens::PANEL) as u8 as f32 != self.shade {
            self.fading = true;
        }
    }

    fn start(&mut self, p: &mut Pen) {
        let (w, h) = (self.w, self.h);
        p.tile(Rect { x: M - 6.0, y: 16.0, w: w - 2.0 * M + 12.0, h: 40.0 }, 20.0, 30);
        p.glyph(M + 14.0, 36.0, '\u{E721}', 15.0);
        p.place(Rect { x: M + 26.0, y: 16.0, w: w - 2.0 * M - 26.0, h: 40.0 }, Act::Search);
        p.field(M + 34.0, 36.0, &self.query, false, "Search apps, settings and files", 14.0, 60);

        let view = Rect { x: 8.0, y: 66.0, w: w - 16.0, h: h - 66.0 - 56.0 };
        if self.query.is_empty() {
            let inner = w - 2.0 * M;
            self.scrolled(p, view, |p, y| home(p, y, inner));
        } else {
            let (targets, found, query, pick) = (self.targets(), std::mem::take(&mut self.found), self.query.text.trim().to_string(), self.pick);
            let mut pick_y = 0.0;
            self.scrolled(p, view, |p, y| results(p, y, w - 2.0 * M, &found, &query, targets.last().unwrap(), pick, &mut pick_y));
            (self.found, self.pick_y) = (found, pick_y);
        }

        let y = h - 28.0;
        if self.power {
            let cell = (w - 2.0 * M + 12.0 + 8.0) / 4.0;
            for (i, (glyph, name)) in POWER.iter().enumerate() {
                let x = M - 6.0 + i as f32 * cell;
                p.button(Rect { x, y: y - 18.0, w: cell - 8.0, h: 36.0 }, 18.0, Act::Power(i));
                p.glyph(x + 30.0, y, *glyph, 15.0);
                p.text(x + 46.0, y, name, 13.0, 500, cell - 58.0, false);
            }
        } else {
            p.button(Rect { x: M - 6.0, y: y - 18.0, w: 108.0, h: 36.0 }, 18.0, Act::Open("ms-settings:".into()));
            p.glyph(M + 14.0, y, '\u{E713}', 16.0);
            p.text(M + 30.0, y, "Settings", 13.0, 500, 70.0, false);
            p.button(Rect { x: w - M - 30.0, y: y - 18.0, w: 36.0, h: 36.0 }, 18.0, Act::PowerMenu);
            p.glyph(w - M - 12.0, y, '\u{E7E8}', 16.0);
        }
    }

    /// Everything the arrow keys can reach, in order.
    fn targets(&self) -> Vec<String> {
        let mut v: Vec<String> = self.found.iter().flat_map(|f| f.1.iter().map(|e| e.target.clone())).collect();
        let plain: String = self.query.text.trim().bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        v.push(format!("search-ms:query={plain}"));
        v
    }

    /// Title in the corner, and a gear that opens the matching page of Windows Settings.
    fn title(&self, p: &mut Pen, title: &str, page: &str) {
        p.text(22.0, 31.0, title, 16.0, 600, self.w - 80.0, false);
        p.button(Rect { x: self.w - 50.0, y: 14.0, w: 34.0, h: 34.0 }, 17.0, page_of(page));
        p.glyph(self.w - 33.0, 31.0, '\u{E713}', 16.0);
    }

    fn network(&mut self, p: &mut Pen) {
        let (w, q) = (self.w, quick::state());
        self.title(p, "Network", if self.devices { "bluetooth" } else { "network-status" });
        let line = q.online.as_ref().map_or("Not connected".into(), |n| format!("Connected to {n}"));
        p.text(22.0, 55.0, &line, 12.0, 400, w - 44.0, true);

        let on = |r: Option<bool>| r == Some(true);
        p.tiles(74.0, w, [
            ('\u{E701}', "Wi-Fi", on(q.wifi), Act::Job(quick::Job::Wifi(!on(q.wifi))), Some((Act::Devices(false), !self.devices))),
            ('\u{E702}', "Bluetooth", on(q.bluetooth), Act::Job(quick::Job::Bluetooth(!on(q.bluetooth))), Some((Act::Devices(true), self.devices))),
            ('\u{E709}', "Airplane mode", on(q.airplane), Act::Job(quick::Job::Airplane(!on(q.airplane))), None),
        ]);

        p.text(22.0, 164.0, if self.devices { "Bluetooth devices" } else { "Wi-Fi networks" }, 12.0, 600, w, true);
        let view = Rect { x: 8.0, y: 178.0, w: w - 16.0, h: self.h - 178.0 - 14.0 };
        let middle = view.y + view.h / 2.0;
        let mut spin = false;
        match &q.networks {
            _ if self.devices && !on(q.bluetooth) => p.center(w / 2.0, middle, "Bluetooth is off", 13.0, 400, w),
            _ if self.devices => spin = self.bluetooth(p, view),
            _ if !on(q.wifi) => p.center(w / 2.0, middle, "Wi-Fi is off", 13.0, 400, w),
            None => {
                p.center(w / 2.0, middle - 30.0, "Windows only lists networks while", 12.5, 400, w - 30.0);
                p.center(w / 2.0, middle - 12.0, "location access is on", 12.5, 400, w - 30.0);
                p.button(Rect { x: w / 2.0 - 90.0, y: middle + 6.0, w: 180.0, h: 32.0 }, 16.0, page_of("privacy-location"));
                p.center(w / 2.0, middle + 22.0, "Open location settings", 12.5, 600, w);
            }
            Some(list) if list.is_empty() => {
                p.spinner(w / 2.0, middle - 14.0, 9.0);
                p.center(w / 2.0, middle + 14.0, "Looking for networks\u{2026}", 13.0, 400, w);
                spin = true;
            }
            Some(list) => {
                let (asking, reveal) = (self.asking.clone(), self.reveal);
                let secret = self.secret.clone();
                let ready = secret.len() >= 8; // no Wi-Fi password is shorter
                spin = q.join.as_ref().is_some_and(|j| j.1 == quick::Joining::Busy);
                let mut unfolded = None;
                self.scrolled(p, view, |p, mut y| {
                    for n in list {
                        let state = q.join.as_ref().filter(|j| j.0 == n.name).map(|j| j.1);
                        let (busy, failed) = (state == Some(quick::Joining::Busy), state == Some(quick::Joining::Failed));
                        let open = asking.as_ref() == Some(&n.name) && !busy;
                        let r = Rect { x: 16.0, y: y + 3.0, w: w - 32.0, h: 42.0 + if open { 46.0 } else { 0.0 } + if failed { 18.0 } else { 0.0 } };
                        let act = Act::Network(n.name.clone());
                        p.tile(r, 20.0, if p.hot.as_ref() == Some(&act) { 58 } else if n.connected || open { 44 } else { 20 });
                        p.place(Rect { h: 42.0, ..r }, act);
                        let mid = r.y + 21.0;
                        let bars = match n.quality { 0..=25 => '\u{E872}', 26..=50 => '\u{E873}', 51..=75 => '\u{E874}', _ => '\u{E701}' };
                        p.glyph(r.x + 22.0, mid, bars, 17.0);
                        let note = if busy { "Connecting\u{2026}" } else if n.connected { "Connected" } else if n.profile.is_some() { "Saved" } else { "" };
                        p.text(r.x + 44.0, mid, &n.name, 13.5, if n.connected || busy { 600 } else { 400 }, r.w - 160.0, false);
                        p.text(r.x + r.w - 108.0, mid, note, 11.5, 400, 76.0, true);
                        if busy {
                            p.spinner(r.x + r.w - 20.0, mid, 6.5);
                        } else if n.secure {
                            p.glyph(r.x + r.w - 20.0, mid, '\u{E72E}', 11.0);
                        }
                        if failed {
                            let why = if n.secure { "Couldn\u{2019}t connect. Is the password right?" } else { "Couldn\u{2019}t connect" };
                            p.text(r.x + 22.0, mid + 24.0, why, 11.5, 500, r.w - 40.0, false);
                        }
                        let low = r.y + r.h - 25.0;
                        if open {
                            unfolded = Some((r.y - 8.0, r.y + r.h + 8.0));
                        }
                        if open && n.connected {
                            p.button(Rect { x: r.x + 10.0, y: low - 16.0, w: r.w - 20.0, h: 32.0 }, 16.0, Act::Job(quick::Job::Leave));
                            p.center(r.x + r.w / 2.0, low, "Disconnect", 12.5, 600, r.w);
                        } else if open {
                            let field = r.w - 20.0 - 88.0;
                            p.tile(Rect { x: r.x + 10.0, y: low - 16.0, w: field, h: 32.0 }, 16.0, 14);
                            p.field(r.x + 24.0, low, &secret, !reveal, "Password", 13.0, if reveal { 13 } else { 20 });
                            p.zone(Rect { x: r.x + field - 20.0, y: low - 13.0, w: 26.0, h: 26.0 }, 13.0, Act::Reveal);
                            p.glyph(r.x + field - 7.0, low, if reveal { '\u{ED1A}' } else { '\u{E7B3}' }, 13.0);
                            let go = Rect { x: r.x + r.w - 92.0, y: low - 16.0, w: 82.0, h: 32.0 };
                            let ink = p.ink;
                            if ready {
                                p.tile(go, 16.0, 215);
                                p.place(go, Act::Connect);
                                (p.ink, p.plate) = (glass::against(ink, On::Icon), true);
                            } else {
                                p.tile(go, 16.0, 20);
                            }
                            p.center(go.x + go.w / 2.0, low, "Connect", 12.5, 600, go.w);
                            (p.ink, p.plate) = (ink, false);
                        }
                        y += r.h + 7.0;
                    }
                    y
                });
                self.bring_up(view, unfolded);
            }
        }
        unsafe { if spin { SetTimer(Some(window()), 1, SPIN, None); } else { _ = KillTimer(Some(window()), 1); } }
    }

    /// A click on a network: joins it, or unfolds what it needs first. False if only Windows can do it.
    fn choose(&mut self, name: &str) -> bool {
        let q = quick::state();
        let Some(n) = q.networks.iter().flatten().find(|n| n.name == name) else { return true };
        let failed = q.join.as_ref().is_some_and(|j| j.0 == name && j.1 == quick::Joining::Failed);
        (self.secret, self.reveal) = (Field::default(), false);
        if self.asking.take().as_deref() == Some(name) || q.join.is_some_and(|j| j.0 == name && j.1 == quick::Joining::Busy) {
            return true; // folds it again
        }
        if !n.connected && !n.can_join() && n.profile.is_none() {
            return false;
        }
        if n.connected || (n.secure && (n.profile.is_none() || failed)) {
            self.asking = Some(name.into());
            self.bring = true;
        } else {
            quick::ask(quick::Job::Join(n.clone(), None));
        }
        true
    }

    fn connect(&mut self) {
        let q = quick::state();
        let n = q.networks.iter().flatten().find(|n| Some(&n.name) == self.asking.as_ref());
        if let Some(n) = n.filter(|n| !n.connected && self.secret.len() >= 8) {
            quick::ask(quick::Job::Join(n.clone(), Some(std::mem::take(&mut self.secret).text)));
            self.asking = None;
        }
    }

    /// The list of Bluetooth devices. True if something in it turns.
    fn bluetooth(&mut self, p: &mut Pen, view: Rect) -> bool {
        let (w, list, doing) = (self.w, bluetooth::list(), bluetooth::doing());
        let looking = bluetooth::looking();
        if looking {
            p.spinner(w - 34.0, 164.0, 6.0);
        }
        if list.is_empty() {
            p.center(w / 2.0, view.y + view.h / 2.0, if looking { "Looking for devices\u{2026}" } else { "Nothing found" }, 13.0, 400, w);
            return looking;
        }
        let (asking, secret) = (self.asking.clone(), self.secret.clone());
        let mut unfolded = None;
        self.scrolled(p, view, |p, mut y| {
            let (own, near) = list.split_at(list.iter().position(|d| !d.paired && !d.connected).unwrap_or(list.len()));
            for (title, part) in [("Your devices", own), ("Nearby", near)] {
                if part.is_empty() {
                    continue;
                }
                p.text(22.0, y + 11.0, title, 11.5, 600, w, true);
                y += 22.0;
                for d in part {
                    let doing = doing.as_ref().filter(|j| j.0 == d.address).map(|j| &j.1);
                    let busy = doing.is_some_and(|j| j.busy());
                    let line = match doing {
                        Some(Doing::Failed(why)) => why.to_string(),
                        Some(Doing::Compare(n)) => format!("Does it also show {n}?"),
                        Some(Doing::Type(n)) => format!("Type {n} on it, then Enter"),
                        _ => String::new(),
                    };
                    let asks = matches!(doing, Some(Doing::Compare(_) | Doing::WantsPin));
                    let failed = matches!(doing, Some(Doing::Failed(_)));
                    let open = asks || (d.paired && !busy && (failed || asking.as_ref() == Some(&d.address)));
                    let r = Rect { x: 16.0, y: y + 3.0, w: w - 32.0, h: 42.0 + if open { 46.0 } else { 0.0 } + if line.is_empty() { 0.0 } else { 18.0 } };
                    let act = Act::Device(d.address.clone());
                    p.tile(r, 20.0, if p.hot.as_ref() == Some(&act) { 58 } else if d.connected || open { 44 } else { 20 });
                    p.place(Rect { h: 42.0, ..r }, act);
                    let mid = r.y + 21.0;
                    p.glyph(r.x + 22.0, mid, d.glyph, 17.0);
                    let note = match doing {
                        Some(Doing::Connecting) => "Connecting\u{2026}".into(),
                        Some(Doing::Disconnecting) => "Disconnecting\u{2026}".into(),
                        Some(Doing::Removing) => "Removing\u{2026}".into(),
                        Some(j) if j.busy() => "Pairing\u{2026}".into(),
                        _ if d.connected => d.battery.map_or("Connected".into(), |b| format!("Connected, {b}%")),
                        _ => String::new(),
                    };
                    p.text(r.x + 44.0, mid, &d.name, 13.5, if d.connected || busy { 600 } else { 400 }, r.w - if note.is_empty() { 64.0 } else { 164.0 }, false);
                    let wide = p.mask(&note, 11.5, 400, 110.0).0.w as f32 / p.s;
                    p.text(r.x + r.w - 14.0 - wide - if busy { 22.0 } else { 0.0 }, mid, &note, 11.5, 400, 110.0, true);
                    if busy {
                        p.spinner(r.x + r.w - 20.0, mid, 6.5);
                    }
                    if !line.is_empty() {
                        p.text(r.x + 22.0, mid + 24.0, &line, 11.5, 500, r.w - 40.0, false);
                    }
                    if open {
                        unfolded = Some((r.y - 8.0, r.y + r.h + 8.0));
                        let (low, half) = (r.y + r.h - 25.0, (r.w - 28.0) / 2.0);
                        let job = |j: bluetooth::Job| Act::Bluetooth(j);
                        let (left, right) = match doing {
                            Some(Doing::WantsPin) => (None, ("Pair", Act::Pin)),
                            Some(Doing::Compare(_)) => (Some(("Yes, pair", job(bluetooth::Job::Answer(Some(String::new()))))), ("No", job(bluetooth::Job::Answer(None)))),
                            _ if d.connected => (Some(("Disconnect", job(bluetooth::Job::Disconnect(d.address.clone())))), ("Remove", job(bluetooth::Job::Remove(d.address.clone())))),
                            _ => (Some((if failed { "Try again" } else { "Connect" }, job(bluetooth::Job::Connect(d.address.clone())))), ("Remove", job(bluetooth::Job::Remove(d.address.clone())))),
                        };
                        match left {
                            Some((name, act)) => {
                                p.button(Rect { x: r.x + 10.0, y: low - 16.0, w: half, h: 32.0 }, 16.0, act);
                                p.center(r.x + 10.0 + half / 2.0, low, name, 12.5, 600, half);
                            }
                            None => {
                                p.tile(Rect { x: r.x + 10.0, y: low - 16.0, w: half, h: 32.0 }, 16.0, 14);
                                p.field(r.x + 24.0, low, &secret, false, "PIN", 13.0, 12);
                            }
                        }
                        p.button(Rect { x: r.x + 18.0 + half, y: low - 16.0, w: half, h: 32.0 }, 16.0, right.1);
                        p.center(r.x + 18.0 + half * 1.5, low, right.0, 12.5, 600, half);
                    }
                    y += r.h + 7.0;
                }
                y += 6.0;
            }
            y
        });
        self.bring_up(view, unfolded);
        looking || doing.is_some_and(|d| d.1.busy())
    }

    /// Scrolls so that the row that was just unfolded can be seen.
    fn bring_up(&mut self, view: Rect, row: Option<(f32, f32)>) {
        if let Some((top, bottom)) = row && std::mem::take(&mut self.bring) {
            self.goal = self.goal.max(bottom - view.y - view.h).min(top - view.y).clamp(0.0, self.room);
        }
    }

    /// A click on a device: connects or pairs it, or unfolds what else there is.
    fn choose_device(&mut self, address: &str, more: bool) {
        self.secret.clear();
        let unfolded = self.asking.take();
        let Some(d) = bluetooth::list().into_iter().find(|d| d.address == address) else { return };
        if bluetooth::doing().is_some_and(|j| j.0 == address && j.1.busy()) || unfolded.as_deref() == Some(address) {
            return;
        }
        if d.connected || (d.paired && more) {
            (self.asking, self.bring) = (Some(address.into()), true);
        } else {
            self.bring = true; // if it asks something
            bluetooth::ask(bluetooth::Job::Connect(address.into()));
        }
    }

    /// What the keys go to.
    fn typing(&mut self) -> Option<&mut Field> {
        match self.kind {
            Kind::Start => Some(&mut self.query),
            Kind::Network if self.devices => bluetooth::doing().is_some_and(|d| d.1 == Doing::WantsPin).then_some(&mut self.secret),
            Kind::Network if self.asking.is_some() => Some(&mut self.secret),
            _ => None,
        }
    }

    fn sound(&mut self, p: &mut Pen) {
        let (w, q) = (self.w, quick::state());
        self.title(p, "Sound", "sound");
        p.tile(Rect { x: 16.0, y: 54.0, w: w - 32.0, h: 112.0 }, 24.0, 22);
        if let Some(m) = &q.media {
            let x = if let Some(c) = &m.cover { p.image(54.0, 92.0, c, 52.0); 92.0 } else { 32.0 };
            p.text(x, 82.0, &m.title, 14.0, 600, w - x - 30.0, false);
            p.text(x, 103.0, &m.artist, 12.0, 400, w - x - 30.0, true);
            let play = if m.playing { '\u{E769}' } else { '\u{E768}' };
            for (i, (c, job)) in [('\u{E892}', quick::Job::Previous), (play, quick::Job::PlayPause), ('\u{E893}', quick::Job::Next)].into_iter().enumerate() {
                let x = w / 2.0 + (i as f32 - 1.0) * 56.0;
                p.button(Rect { x: x - 17.0, y: 124.0, w: 34.0, h: 34.0 }, 17.0, Act::Job(job));
                p.glyph(x, 141.0, c, 15.0);
            }
        } else {
            p.center(w / 2.0, 110.0, "Nothing is playing", 13.0, 400, w);
        }
        if let Some((level, _)) = win::loudness() {
            p.zone(Rect { x: 17.0, y: 177.0, w: 34.0, h: 34.0 }, 17.0, Act::Mute);
            p.glyph(34.0, 194.0, win::volume(), 18.0);
            p.slider(194.0, w, level, Act::Volume);
        }
        let view = Rect { x: 8.0, y: SOUND_TOP, w: w - 16.0, h: self.h - SOUND_TOP - 12.0 };
        let (outputs, voices) = (std::mem::take(&mut self.outputs), std::mem::take(&mut self.voices));
        self.scrolled(p, view, |p, mut y| {
            p.text(22.0, y + 12.0, "Play through", 12.0, 600, w, true);
            y += 26.0;
            for o in &outputs {
                let act = Act::Output(o.id.clone());
                let r = Rect { x: 16.0, y: y + 2.0, w: w - 32.0, h: 36.0 };
                p.tile(r, 18.0, if p.hot.as_ref() == Some(&act) { 58 } else if o.current { 48 } else { 18 });
                p.place(r, act);
                if o.current {
                    p.glyph(36.0, y + 20.0, '\u{E73E}', 13.0);
                }
                p.text(54.0, y + 20.0, &o.name, 13.0, if o.current { 600 } else { 400 }, w - 90.0, false);
                y += 43.0;
            }
            if !voices.is_empty() {
                y += 8.0;
                p.text(22.0, y + 12.0, "Apps", 12.0, 600, w, true);
                y += 26.0;
            }
            for v in &voices {
                p.icon(34.0, y + 24.0, &v.exe, 24.0);
                p.text(58.0, y + 12.0, &v.name, 12.0, 400, w - 84.0, false);
                p.slider(y + 32.0, w, v.level, Act::Voice(v.exe.clone()));
                y += 50.0;
            }
            y
        });
        (self.outputs, self.voices) = (outputs, voices);
    }

    fn battery(&mut self, p: &mut Pen) {
        let w = self.w;
        self.title(p, "Battery and screen", "powersleep");
        if let Some((c, percent)) = win::status().battery {
            p.glyph(44.0, 80.0, c, 34.0);
            let x = 76.0 + p.text(76.0, 80.0, &format!("{percent}%"), 30.0, 600, 100.0, false);
            p.text(x + 14.0, 83.0, &win::battery_text(), 12.5, 400, w - x - 34.0, true);
        } else {
            p.text(22.0, 80.0, "No battery", 14.0, 400, w, true);
        }
        if let Some(b) = win::brightness() {
            p.glyph(34.0, 130.0, '\u{E706}', 18.0);
            p.slider(130.0, w, b, Act::Brightness);
        }
        p.text(22.0, 166.0, "Power mode", 12.0, 600, w, true);
        let (now, cell) = (win::power_mode(), (w - 32.0) / 3.0);
        p.tile(Rect { x: 16.0, y: 180.0, w: w - 32.0, h: 38.0 }, 19.0, 20);
        for (i, name) in ["Efficiency", "Balanced", "Performance"].into_iter().enumerate() {
            let r = Rect { x: 16.0 + i as f32 * cell, y: 180.0, w: cell, h: 38.0 };
            let (ink, on) = (p.ink, now == Some(i));
            if on {
                p.tile(Rect { x: r.x + 3.0, y: r.y + 3.0, w: r.w - 6.0, h: r.h - 6.0 }, 16.0, 215);
            }
            p.zone(r, 19.0, Act::PowerMode(i));
            if on {
                (p.ink, p.plate) = (glass::against(ink, On::Icon), true);
            }
            p.center(r.x + cell / 2.0, r.y + 19.0, name, 12.5, 500, cell);
            (p.ink, p.plate) = (ink, false);
        }
        p.tiles(234.0, w, [
            ('\u{E708}', "Night light", false, page_of("nightlight"), None),
            ('\u{E7F0}', "Live captions", false, Act::Captions, None),
            ('\u{E776}', "Accessibility", false, page_of("easeofaccess"), None),
        ]);
    }

    fn calendar(&mut self, p: &mut Pen) {
        let (w, t) = (self.w, dates::now());
        let today = (t.wYear as i32, t.wMonth as i32, t.wDay as i32);
        self.title(p, "", "dateandtime");
        p.text(22.0, 38.0, &win::status().time, 30.0, 600, w - 90.0, false);
        p.text(22.0, 68.0, &dates::format(today.0, today.1, today.2, "dddd, d MMMM yyyy"), 13.0, 400, w - 44.0, true);
        p.groove(Rect { x: 20.0, y: 88.0, w: w - 40.0, h: 1.0 });

        let (year, month) = dates::add_months(today.0, today.1, self.month);
        p.zone(Rect { x: 14.0, y: 98.0, w: w - 110.0, h: 32.0 }, 16.0, Act::Month(0));
        p.text(22.0, 114.0, &dates::format(year, month, 1, "MMMM yyyy"), 14.0, 600, w - 130.0, false);
        for (x, c, by) in [(w - 68.0, '\u{E70E}', -1), (w - 34.0, '\u{E70D}', 1)] {
            p.button(Rect { x: x - 14.0, y: 100.0, w: 28.0, h: 28.0 }, 14.0, Act::Month(by));
            p.glyph(x, 114.0, c, 12.0);
        }
        p.month((16.0, 146.0), w - 32.0, 38.0, (year, month));
        let y = self.h - 46.0;
        p.button(Rect { x: 16.0, y, w: w - 32.0, h: 32.0 }, 16.0, Act::Notifications);
        p.center(w / 2.0, y + 16.0, "Notifications", 12.5, 600, w);
    }

    /// A list that scrolls inside `view`. `draw` gets where to start and returns where it ended.
    fn scrolled(&mut self, p: &mut Pen, view: Rect, draw: impl FnOnce(&mut Pen, f32) -> f32) {
        self.scroll = self.scroll.min(self.room);
        let end = p.inside(view, self.scroll, self.empty.as_ref().unwrap_or(&self.glass), &mut self.layer, |p| draw(p, view.y));
        self.room = (end - view.y - view.h).max(0.0);
        self.goal = self.goal.min(self.room);
        if self.room > 0.0 {
            let long = (view.h * view.h / (view.h + self.room)).max(30.0);
            let skip = std::mem::replace(&mut p.skip, false); // it moves along, on the part that was just made new
            p.fill(Rect { x: view.x + view.w - 5.0, y: view.y + (view.h - long) * self.scroll / self.room, w: 3.0, h: long }, 1.5, 90);
            p.skip = skip;
        }
    }

    fn tray(&mut self, p: &mut Pen) {
        let icons = tray::icons();
        let named = icons.iter().find(|i| Some(Act::Tray(i.hwnd, i.id)) == self.hot).map(|i| i.tip.as_str()).filter(|t| !t.is_empty());
        p.text(18.0, 22.0, named.unwrap_or("Running in the background"), 12.0, if named.is_some() { 500 } else { 400 }, self.w - 36.0, named.is_none());
        for (n, i) in icons.iter().enumerate() {
            let r = Rect { x: 12.0 + (n % 5) as f32 * 44.0, y: 38.0 + (n / 5) as f32 * 44.0, w: 44.0, h: 44.0 };
            p.button(Rect { x: r.x + 3.0, y: r.y + 3.0, w: 38.0, h: 38.0 }, 13.0, Act::Tray(i.hwnd, i.id));
            p.image(r.x + 22.0, r.y + 22.0, i.image.as_ref().unwrap(), 20.0);
        }
        let y = self.h - 40.0;
        p.button(Rect { x: 14.0, y, w: self.w - 28.0, h: 30.0 }, 15.0, Act::Taskbar);
        p.center(self.w / 2.0, y + 15.0, "Show Windows taskbar", 12.0, 500, self.w - 40.0);
    }

    fn at(&self, x: i32, y: i32) -> Option<&(Rect, Act)> {
        let (x, y) = (x as f32, y as f32);
        self.zones.iter().rev().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
    }

    fn slide(&mut self, x: i32) {
        let Some((act, r)) = &self.drag else { return };
        let level = ((x as f32 - r.x) / r.w).clamp(0.0, 1.0);
        match act {
            Act::Volume => win::set_loudness(level, false),
            Act::Search => {
                // the letter boundary closest to the pointer
                let left = PAD * self.s + (M + 34.0) * self.s;
                let near = |i: &usize| {
                    let t: String = self.query.text.chars().take(*i).collect();
                    let w = if t.is_empty() { 0 } else { win::text(&t, FONT, 14.0 * self.s, 400).w };
                    (left as i32 + w - x).abs()
                };
                self.query.caret = (0..=self.query.len()).min_by_key(near).unwrap();
            }
            Act::Voice(exe) => self.voices.iter_mut().filter(|v| v.exe == *exe).for_each(|v| v.set(level)),
            _ => win::set_brightness(level),
        }
        self.redraw();
    }

    fn typed(&mut self) {
        self.found = if self.query.text.trim().is_empty() { vec![] } else { apps::search(&self.query.text) };
        (self.pick, self.scroll, self.goal) = (0, 0.0, 0.0);
        self.redraw();
    }

    fn move_pick(&mut self, by: isize) {
        let n = if self.query.is_empty() { 0 } else { self.targets().len() };
        if n == 0 {
            self.scroll_by(by as f32 * 84.0);
            return;
        }
        self.pick = (self.pick as isize + by).rem_euclid(n as isize) as usize;
        self.redraw(); // finds out where the picked row is
        let view = self.h - 66.0 - 56.0;
        self.goal = self.goal.clamp((self.pick_y + ROW - view).max(0.0), self.pick_y.max(0.0)).min(self.room);
        self.scroll_by(0.0);
    }

    fn scroll_by(&mut self, by: f32) {
        self.goal = (self.goal + by).clamp(0.0, self.room);
    }

    fn take_out(&mut self) -> Option<(Act, tray::Button)> {
        unsafe { _ = KillTimer(Some(window()), HOLD) };
        let (target, at) = self.press.take()?;
        Some((Act::Out(target, (self.pos.0 + at.0, self.pos.1 + at.1)), tray::Button::Left))
    }

    /// Handles a message. What it returns runs after the panel is released, because it can call back into us.
    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<(Act, tray::Button)> {
        let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        match msg {
            WM_MOUSEMOVE if self.drag.is_some() => self.slide(x),
            WM_MOUSEMOVE if self.press.as_ref().is_some_and(|(_, p)| ((x - p.0) as f32).hypot((y - p.1) as f32) > 12.0 * self.s) => return self.take_out(),
            WM_TIMER if wp.0 == HOLD => return self.take_out(),
            WM_CAPTURECHANGED => self.press = None,
            WM_MOUSEMOVE => {
                self.mouse = (x, y);
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window(), dwHoverTime: 0 };
                unsafe { _ = TrackMouseEvent(&mut t) };
                let hot = self.at(x, y).map(|z| z.1.clone());
                if self.kind == Kind::Start && hot != self.hot && matches!(hot, Some(Act::Open(_))) {
                    crate::droplet::warm(); // it may be pulled out
                }
                if hot != self.hot && !self.moving() { // else that is seen to when the list has come to rest
                    self.hot = hot;
                    self.redraw();
                }
            }
            WM_MOUSELEAVE => {
                self.mouse = (-1, -1);
                self.hot = None;
                self.redraw();
            }
            WM_LBUTTONDBLCLK if self.at(x, y).is_some_and(|z| z.1 == Act::Search) => {
                self.query.select_all();
                self.redraw();
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => match self.at(x, y).cloned() {
                Some((r, act)) if act.slides() => {
                    let text = act == Act::Search;
                    self.drag = Some((act, r));
                    unsafe { SetCapture(window()) };
                    self.slide(x);
                    if text && unsafe { GetKeyState(VK_SHIFT.0 as i32) } >= 0 {
                        self.query.mark = self.query.caret;
                        self.redraw();
                    }
                }
                Some((_, Act::Open(t))) if self.kind == Kind::Start && t != "ms-settings:" && crate::config::Config::load().droplet == 1 => {
                    self.press = Some((t, (x, y)));
                    unsafe {
                        SetCapture(window());
                        SetTimer(Some(window()), HOLD, 240, None);
                    }
                }
                Some((_, act @ Act::Tray(..))) if msg == WM_LBUTTONDBLCLK => return Some((act, tray::Button::Double)),
                _ => {}
            },
            WM_LBUTTONUP if self.drag.is_some() => {
                self.drag = None;
                unsafe { _ = ReleaseCapture() };
            }
            WM_LBUTTONUP => {
                if self.press.take().is_some() {
                    unsafe { _ = (KillTimer(Some(window()), HOLD), ReleaseCapture()) };
                }
                return self.at(x, y).map(|z| (z.1.clone(), tray::Button::Left));
            }
            WM_RBUTTONUP => return self.at(x, y).map(|z| (z.1.clone(), tray::Button::Right)),
            WM_MOUSEWHEEL if self.kind == Kind::Calendar => {
                self.month += if (wp.0 >> 16) as i16 > 0 { -1 } else { 1 };
                self.redraw();
            }
            WM_MOUSEWHEEL => self.scroll_by((wp.0 >> 16) as i16 as f32 / -120.0 * 126.0),
            WM_TIMER if wp.0 == 1 => if self.moving() { self.late = true } else { self.redraw() }, // the spinner turns
            WM_TIMER if self.drag.is_none() && !self.moving() => {
                // volume keys, battery, clock, apps that start playing
                if self.kind == Kind::Sound {
                    (self.outputs, self.voices) = (sound::outputs(), sound::voices());
                }
                self.redraw();
            }
            DATA => {
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, Some(window()), DATA, DATA, PM_REMOVE) }.as_bool() {}
                if !self.query.text.trim().is_empty() {
                    self.found = apps::search(&self.query.text);
                }
                if self.moving() { self.late = true } else { self.redraw() } // drawing all of it now would make the movement stutter
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
                VK_DOWN => self.move_pick(1),
                VK_UP => self.move_pick(-1),
                VK_NEXT => self.scroll_by(400.0),
                VK_PRIOR => self.scroll_by(-400.0),
                key => {
                    let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
                    match self.typing().and_then(|f| f.key(key, held(VK_CONTROL), held(VK_SHIFT))) {
                        Some(true) if self.kind == Kind::Start => self.typed(),
                        Some(_) => self.redraw(),
                        None => {}
                    }
                }
            },
            WM_CHAR => match char::from_u32(wp.0 as u32) {
                Some('\r') => match self.kind {
                    Kind::Start if !self.query.text.trim().is_empty() => return self.targets().get(self.pick).map(|t| (Act::Open(t.clone()), tray::Button::Left)),
                    Kind::Network => return Some((if self.devices { Act::Pin } else { Act::Connect }, tray::Button::Left)),
                    _ => {}
                },
                Some(c) => {
                    let start = self.kind == Kind::Start;
                    if self.typing().map(|f| f.typed(c, if start { 60 } else { 63 }, !start)) == Some(true) && start {
                        self.typed(); // searches again
                    } else {
                        self.redraw();
                    }
                }
                None => {}
            },
            _ => {}
        }
        None
    }
}


/// Pinned, recent and all apps. Returns where it ends.
fn home(p: &mut Pen, mut y: f32, inner: f32) -> f32 {
    let head = |p: &mut Pen, y: &mut f32, title: &str| {
        p.text(M + 2.0, *y + 16.0, title, 13.0, 600, inner, false);
        *y += 32.0;
    };
    // every icon sits on the same piece of glass, whatever shape it has itself
    let grid = |p: &mut Pen, y: &mut f32, list: &[apps::Entry]| {
        const PITCH: f32 = 104.0;
        let cell = inner / 6.0;
        for (i, e) in list.iter().enumerate() {
            let r = Rect { x: M + (i % 6) as f32 * cell, y: *y + (i / 6) as f32 * PITCH, w: cell, h: PITCH };
            if !p.sees(r) {
                continue;
            }
            let (mid, act) = (r.x + cell / 2.0, Act::Open(e.target.clone()));
            let hot = p.hot.as_ref() == Some(&act);
            p.tile(Rect { x: mid - 28.0, y: r.y + 4.0, w: 56.0, h: 56.0 }, 18.0, if hot { 62 } else { 26 });
            p.icon(mid, r.y + 32.0, &e.target, 34.0);
            p.label(mid, r.y + 65.0, &e.name, 12.0, cell - 8.0);
            p.place(r, act);
        }
        *y += list.len().div_ceil(6) as f32 * PITCH + 4.0;
    };
    let pins = apps::pinned();
    if !pins.is_empty() {
        head(p, &mut y, "Pinned");
        grid(p, &mut y, &pins);
    }
    let recent = apps::recent();
    if !recent.is_empty() {
        head(p, &mut y, "Recent");
        let cell = (inner + 12.0 + 10.0) / 2.0;
        for (i, e) in recent.iter().enumerate() {
            let r = Rect { x: M - 6.0 + (i % 2) as f32 * cell, y: y + 2.0 + (i / 2) as f32 * 48.0, w: cell - 10.0, h: 40.0 };
            p.button(r, 20.0, Act::Open(e.target.clone()));
            p.icon(r.x + 25.0, r.y + 20.0, &e.target, 22.0);
            p.text(r.x + 46.0, r.y + 20.0, &e.name, 13.0, 400, r.w - 64.0, false);
        }
        y += recent.len().div_ceil(2) as f32 * 48.0 + 6.0;
    }
    head(p, &mut y, "All apps");
    grid(p, &mut y, &apps::all());
    y
}

/// What was found, one glass card for each kind, then a button that hands the search to Windows.
/// `pick_y` becomes the place of the picked row.
fn results(p: &mut Pen, mut y: f32, inner: f32, found: &[(&'static str, Vec<apps::Entry>)], query: &str, everywhere: &str, pick: usize, pick_y: &mut f32) -> f32 {
    let (top, mut n) = (y, 0);
    for (title, list) in found {
        p.text(M + 2.0, y + 14.0, title, 13.0, 600, inner, false);
        y += 30.0;
        p.tile(Rect { x: M - 6.0, y, w: inner + 12.0, h: list.len() as f32 * ROW + 8.0 }, 20.0, 24);
        y += 4.0;
        for (i, e) in list.iter().enumerate() {
            let r = Rect { x: M - 2.0, y, w: inner + 4.0, h: ROW };
            if i > 0 {
                p.groove(Rect { x: r.x + 48.0, y, w: r.w - 60.0, h: 1.0 });
            }
            if n == pick {
                p.fill(r, 16.0, 42);
                *pick_y = y - top;
            }
            p.zone(r, 16.0, Act::Open(e.target.clone()));
            let folder = if *title == "Files" { std::path::Path::new(&e.target).parent().map(|f| f.to_string_lossy().into_owned()) } else { None };
            let mid = y + ROW / 2.0;
            p.icon(r.x + 24.0, mid, &e.target, 28.0);
            p.text(r.x + 48.0, mid - if folder.is_some() { 8.0 } else { 0.0 }, &e.name, 14.0, 500, r.w - 60.0, false);
            if let Some(f) = folder {
                p.text(r.x + 48.0, mid + 10.0, &f, 11.0, 400, r.w - 60.0, true);
            }
            y += ROW;
            n += 1;
        }
        y += 12.0;
    }
    let r = Rect { x: M - 6.0, y: y + 2.0, w: inner + 12.0, h: 40.0 };
    if n == pick {
        p.fill(r, 20.0, 42);
        *pick_y = y - top;
    }
    p.button(r, 20.0, Act::Open(everywhere.into()));
    p.glyph(r.x + 25.0, r.y + 20.0, '\u{E721}', 15.0);
    p.text(r.x + 46.0, r.y + 20.0, &format!("Search all of Windows for \u{201C}{query}\u{201D}"), 13.0, 500, r.w - 64.0, false);
    y + 48.0
}

/// The live glass started, stopped, or has something brighter or darker behind it.
pub fn lens_changed(state: lens::State) {
    PANEL.with(|p| if let Ok(mut p) = p.try_borrow_mut() { p.iter_mut().for_each(|p| p.follow_lens(state)) });
}

pub fn moving() -> bool {
    PANEL.with(|p| p.try_borrow().is_ok_and(|p| p.as_ref().is_some_and(|p| p.moving())))
}

pub fn step() {
    PANEL.with(|p| if let Ok(mut p) = p.try_borrow_mut() { p.iter_mut().filter(|p| p.moving()).for_each(|p| p.step()) });
}

fn window() -> HWND {
    HWND(WINDOW.load(Relaxed) as _)
}

pub fn is_panel(h: HWND) -> bool {
    !h.is_invalid() && h == window()
}

/// Tells an open panel that there is something new to show. Works from any thread.
pub fn poke() {
    let h = OPEN.load(Relaxed);
    if h != 0 {
        unsafe { _ = PostMessageW(Some(HWND(h as _)), DATA, WPARAM(0), LPARAM(0)) };
    }
}

/// The settings window has no panels; it wants to hear the news itself.
pub fn listen(h: HWND) {
    OPEN.store(h.0 as isize, Relaxed);
}

pub fn is_open() -> bool {
    OPEN.load(Relaxed) != 0
}

/// Closes because an app was started. Over a fullscreen window the dock keeps the focus until that app is there:
/// a game that gets it in between holds on to it.
pub fn close_for_app() {
    let owner = PANEL.with(|p| p.try_borrow().ok()?.as_ref().map(|p| p.owner));
    if let Some(owner) = owner.filter(|_| win::cover().is_some() && unsafe { GetForegroundWindow() } == window()) {
        unsafe { _ = SetForegroundWindow(owner) };
    }
    close();
}

pub fn close() {
    shut(false);
}

/// Hides the panel. `back` returns the focus to where it was, unless the user has gone elsewhere already.
fn shut(back: bool) {
    // taken out first: hiding the window calls back into us
    if let Some(p) = PANEL.with(|p| p.try_borrow_mut().ok()?.take()) {
        OPEN.store(0, Relaxed);
        quick::watch(false, false);
        bluetooth::watch(false);
        lens::next(lens::PANEL);
        unsafe {
            if back && GetForegroundWindow() == window() && IsWindowVisible(p.before).as_bool() && !IsIconic(p.before).as_bool() {
                _ = SetForegroundWindow(p.before);
            }
            _ = KillTimer(Some(window()), 1);
            _ = KillTimer(Some(window()), 2);
            _ = KillTimer(Some(window()), HOLD);
            _ = ShowWindow(window(), SW_HIDE);
        }
        drop(p);
    }
}

/// Opens a panel, or closes it if it is the one already open.
pub fn toggle(kind: Kind, place: Place) {
    let open = PANEL.with_borrow(|p| p.as_ref().map(|p| (p.kind, p.before)));
    let old = open.map(|o| o.0);
    let before = open.map_or_else(|| unsafe { GetForegroundWindow() }, |o| o.1);
    shut(old == Some(kind));
    if old == Some(kind) {
        return;
    }
    if WINDOW.load(Relaxed) == 0 {
        WINDOW.store(create().0 as isize, Relaxed);
    }
    if kind == Kind::Start {
        apps::refresh();
    }
    if old.is_some() {
        let from = Instant::now();
        while lens::State::now().live(lens::PANEL) && from.elapsed().as_millis() < 100 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        unsafe { _ = (DwmFlush(), DwmFlush()) }; // or the closing panel would be seen through the new one
    }
    let h = window();
    let mut p = Panel::new(kind, place, None);
    p.before = before;
    let img = p.draw(false);
    let (x, y) = p.pos;
    p.out.present(h, &img, x, y);
    p.out.show(h, x, y, 0);
    pen::go_live(lens::PANEL, h, Spot { at: p.pos, size: (p.w, p.h), radius: RADIUS, scale: p.s }, place.theme, p.shade > 0.5);
    PANEL.set(Some(p));
    OPEN.store(h.0 as isize, Relaxed);
    quick::watch(kind == Kind::Network, kind == Kind::Sound);
    if !matches!(kind, Kind::Start | Kind::Tray) {
        unsafe { SetTimer(Some(h), 2, 1000, None) };
    }
    unsafe { _ = ShowWindow(h, SW_SHOWNA) };
    win::come_forward(h);
    // fade in and rise a little
    let from = Instant::now();
    loop {
        let t = (from.elapsed().as_secs_f32() / 0.12).min(1.0);
        let ease = 1.0 - (1.0 - t) * (1.0 - t);
        PANEL.with_borrow(|p| p.iter().for_each(|p| p.out.show(h, x, y + ((1.0 - ease) * 14.0 * p.s) as i32, (ease * 255.0) as u8)));
        if t >= 1.0 {
            break;
        }
        unsafe { _ = DwmFlush() };
    }
}

fn run(act: Act, button: tray::Button) {
    if button == tray::Button::Right {
        match act {
            Act::Tray(h, id) => tray::click(h, id, button),
            Act::Device(a) => PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| {
                p.choose_device(&a, true);
                p.redraw();
            })),
            Act::Open(t) if t.starts_with("shell:AppsFolder") => app_menu(&t),
            _ => {}
        }
        return;
    }
    let redraw = || PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.redraw()));
    match act {
        Act::Out(t, at) => {
            // from here on the dock follows the mouse, as with one of its own icons
            let icon = apps::icon(&t, apps::ICON.load(Relaxed)).map(|i| (*i).clone()).unwrap_or_else(gear);
            close_for_app();
            crate::take_guest(t, icon, at);
        }
        Act::Open(t) => {
            win::launch(&t);
            close_for_app();
        }
        Act::Job(j) => {
            quick::ask(j);
            redraw();
        }
        Act::Network(name) => {
            if PANEL.with_borrow_mut(|p| p.as_mut().is_none_or(|p| p.choose(&name))) {
                redraw();
            } else {
                crate::system::start("ms-settings:network-wifi"); // a company network, which wants more than a password
                close();
            }
        }
        Act::Connect => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.connect()));
            redraw();
        }
        Act::Reveal => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.reveal = !p.reveal));
            redraw();
        }
        Act::Devices(on) => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| {
                (p.devices, p.asking, p.scroll, p.goal) = (on, None, 0.0, 0.0);
                p.secret.clear();
            }));
            bluetooth::watch(on);
            redraw();
        }
        Act::Device(a) => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.choose_device(&a, false)));
            redraw();
        }
        Act::Bluetooth(job) => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.asking = None));
            bluetooth::ask(job);
            redraw();
        }
        Act::Pin => {
            let pin = PANEL.with_borrow_mut(|p| p.as_mut().map(|p| std::mem::take(&mut p.secret).text)).unwrap_or_default();
            if !pin.is_empty() {
                bluetooth::ask(bluetooth::Job::Answer(Some(pin)));
            }
            redraw();
        }
        Act::Captions => {
            close();
            win::press(&[VK_LWIN, VK_CONTROL, VK_L]);
        }
        Act::Mute => {
            if let Some((level, mute)) = win::loudness() {
                win::set_loudness(level, !mute);
            }
            redraw();
        }
        Act::PowerMenu => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.power = true));
            redraw();
        }
        Act::Power(i) => {
            close();
            power(i);
        }
        Act::Tray(h, id) => tray::click(h, id, button),
        Act::Taskbar => {
            let owner = PANEL.with_borrow(|p| p.as_ref().map(|p| p.owner));
            close();
            unsafe { _ = PostMessageW(owner, crate::PEEK, WPARAM(0), LPARAM(0)) };
        }
        Act::Output(id) => {
            sound::use_output(&id);
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| (p.outputs, p.voices) = (sound::outputs(), sound::voices())));
            redraw();
        }
        Act::PowerMode(i) => {
            win::set_power_mode(i);
            redraw();
        }
        Act::Month(by) => {
            PANEL.with_borrow_mut(|p| p.iter_mut().for_each(|p| p.month = if by == 0 { 0 } else { p.month + by }));
            redraw();
        }
        Act::Notifications => {
            close();
            win::press(&[VK_LWIN, VK_N]);
        }
        Act::Brightness | Act::Volume | Act::Voice(_) | Act::Search => {}
    }
}

fn power(i: usize) {
    use std::os::windows::process::CommandExt;
    // without /f: an app with unsaved work can still stop it
    let shutdown = |args: &[&str]| _ = std::process::Command::new("shutdown.exe").args(args).creation_flags(0x08000000).spawn(); // no console
    unsafe {
        match i {
            0 => _ = LockWorkStation(),
            // laptops with "modern standby" refuse the old way, and sleep when the screen is switched off
            1 => if SetSuspendState(0, 0, 0) == 0 {
                DefWindowProcW(window(), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
            },
            2 => shutdown(&["/r", "/t", "0"]),
            _ => shutdown(&["/s", "/hybrid", "/t", "0"]),
        }
    }
}

/// For what has no icon of its own.
fn gear() -> Image {
    let m = win::text("\u{E713}", crate::GLYPHS, 60.0, 400);
    let mut i = Image::new(96, 96);
    i.fill(Rect { x: 4.0, y: 4.0, w: 88.0, h: 88.0 }, 24.0, [110, 118, 130, 255]);
    i.mask(&m, (96 - m.w) / 2, (96 - m.h) / 2, glass::LIGHT);
    i
}

fn app_menu(target: &str) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let pinned = apps::pinned().iter().any(|p| p.target == target);
        let add = |id: usize, t: &str, icon| crate::menus::add(m, crate::menus::LAST, id, t, icon);
        if pinned { add(1, "Unpin", '\u{E77A}') } else { add(1, "Pin to top", '\u{E718}') }
        if win::in_dock(target) { add(3, "Unpin from dock", '\u{E77A}') } else { add(3, "Pin to dock", '\u{E718}') }
        add(2, "Run as administrator", '\u{EA18}');
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        let pick = TrackPopupMenu(m, TPM_RETURNCMD, p.x, p.y, None, window(), None);
        _ = DestroyMenu(m);
        match pick.0 {
            1 => {
                apps::toggle_pin(target);
                poke();
            }
            2 => {
                win::launch_as_admin(target);
                close();
            }
            3 => win::pin(target, 0),
            _ => {}
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
            // where something can be typed the mouse says so
            let on = PANEL.with(|p| p.try_borrow().is_ok_and(|p| p.as_ref().is_some_and(|p| {
                let mut m = POINT::default();
                unsafe { _ = (GetCursorPos(&mut m), windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut m)) };
                p.at(m.x, m.y).is_some_and(|z| z.1 == Act::Search)
            })));
            if on {
                unsafe { SetCursor(LoadCursorW(None, IDC_IBEAM).ok()) };
                return LRESULT(1);
            }
        }
        WM_ACTIVATE if wp.0 & 0xFFFF == WA_INACTIVE as usize => close(),
        WM_CLOSE => { // Alt+F4; the window itself is kept for next time
            close();
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            // first empties the search or the power row, then closes
            let done = PANEL.with_borrow_mut(|p| p.as_mut().is_none_or(|p| {
                let busy = p.power || !p.query.is_empty() || p.asking.is_some();
                p.power = false;
                p.asking = None;
                p.secret.clear();
                p.query.clear();
                if busy {
                    p.typed();
                }
                !busy
            }));
            if done {
                shut(true);
            }
        }
        _ => {
            let act = PANEL.with(|p| p.try_borrow_mut().ok()?.as_mut()?.message(msg, wp, lp));
            if let Some((act, button)) = act {
                run(act, button);
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn create() -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap().into();
        let class = w!("SqueegeePanel");
        RegisterClassW(&WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() });
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Squeegee panel"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
            .expect("window")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pen::wrap;
    use windows::Win32::System::Com::*;

    /// How long one frame of scrolling through Start takes, and how long starting the hover sound holds up the dock (silent).
    /// cargo test --release panel::tests::costs -- --ignored --nocapture
    #[test]
    #[ignore]
    fn costs() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        apps::refresh();
        std::thread::sleep(std::time::Duration::from_secs(4));
        let look = glass::Look { frost: 3.0, bend: 26.0, tint: 0.1, ..Default::default() };
        let place = Place { middle: 1280.0, bottom: 1480.0, screen: RECT { left: 0, top: 0, right: 2560, bottom: 1600 }, scale: 1.5, theme: Theme { look, shade: 0.25, live: false, shadow: false }, owner: HWND::default() };
        let mut p = Panel::new(Kind::Start, place, Some(Image { w: 600, h: 600, px: vec![0xFF305080; 360000] }));
        p.spare = p.draw(false);
        let time = |name: &str, f: &mut dyn FnMut()| {
            let from = Instant::now();
            (0..40).for_each(|_| f());
            println!("{name}: {:.2} ms", from.elapsed().as_secs_f32() * 25.0);
        };
        let (glass, mut img, white) = (p.glass.clone(), p.glass.clone(), Image { w: 54, h: 54, px: vec![0x80808080; 54 * 54] });
        time("copy of the panel", &mut || img = glass.clone());
        time("24 tiles", &mut || (0..24).for_each(|i| img.tile(Rect { x: 20.0 + i as f32 * 30.0, y: 90.0, w: 84.0, h: 84.0 }, 27.0, [255, 255, 255, 26], 1.5)));
        time("24 icons", &mut || (0..24).for_each(|i| img.draw(&white, 60.0 + i as f32 * 30.0, 300.0, 51.0)));
        time("everything new", &mut || p.spare = p.draw(false));
        for round in ["first pass", "names and icons ready"] {
            let from = Instant::now();
            for i in 0..40 {
                p.scroll = (i as f32 * 20.0).min(p.room);
                p.spare = p.draw(true);
            }
            println!("scrolling, {round}: {:.1} ms a frame, {} apps", from.elapsed().as_secs_f32() * 1000.0 / 40.0, apps::all().len());
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        for _ in 0..4 {
            let from = Instant::now();
            sound::play(sound::When::Hover, 0);
            println!("hover sound: {:.1} ms", from.elapsed().as_secs_f32() * 1000.0);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }

    #[test]
    fn names_break_at_the_last_space_that_fits() {
        let fits = |t: &str| t.len() <= 12;
        assert_eq!(wrap("Brave", fits), ("Brave", ""));
        assert_eq!(wrap("AIDA64 Extreme on the Web", fits), ("AIDA64", "Extreme on the Web"));
        assert_eq!(wrap("Visual Code Insiders", fits), ("Visual Code", "Insiders"));
        assert_eq!(wrap("ArduinoUNOsimulator", fits), ("ArduinoUNOsimulator", ""));
    }

    /// Draws every panel off screen, so a bad index or size shows up here and not on the desktop.
    /// With PANELS set to a file name it also saves them side by side as raw pixels.
    #[test]
    fn every_panel_draws() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let look = glass::Look { frost: 2.2, bend: 26.0, tint: 0.1, ..Default::default() };
        let place = Place { middle: 1280.0, bottom: 1480.0, screen: RECT { left: 0, top: 0, right: 2560, bottom: 1600 }, scale: 1.5, theme: Theme { look, shade: 0.25, live: false, shadow: false }, owner: HWND::default() };
        let back = |w: i32, h: i32| {
            let px = (0..w * h).map(|i| 0xFF000000 | if (i % w + i / w) / 24 % 2 == 0 { 0x305080 } else { 0x90A040 }).collect();
            Some(Image { w, h, px })
        };
        apps::refresh();
        let from = Instant::now();
        while apps::search("a").len() < 2 && from.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut shots = vec![];
        for (kind, query) in [(Kind::Start, ""), (Kind::Start, "sett"), (Kind::Network, ""), (Kind::Sound, ""), (Kind::Battery, ""), (Kind::Calendar, ""), (Kind::Tray, "")] {
            quick::watch(kind == Kind::Network, kind == Kind::Sound);
            let mut p = Panel::new(kind, place, back(600, 600));
            p.query = Field { text: query.into(), caret: query.len(), ..Default::default() };
            p.found = if query.is_empty() { vec![] } else { apps::search(query) };
            p.draw(false); // asks for the icons
            std::thread::sleep(std::time::Duration::from_millis(500));
            shots.push(p.draw(false));
            assert!(!p.zones.is_empty(), "{kind:?}");
            // scrolling in steps must give the same picture as drawing it all at once; also covers the far end
            for i in 1..=5 {
                p.scroll = p.room * i as f32 / 5.0;
                p.spare = p.draw(true);
            }
            let (quick, zones) = (p.spare.clone(), p.zones.clone());
            let full = p.draw(false);
            assert_eq!(zones, p.zones, "{kind:?}");
            let off = quick.px.iter().zip(&full.px).filter(|(a, b)| (0..4).any(|c| ((**a >> (c * 8) & 255) as i32 - (**b >> (c * 8) & 255) as i32).abs() > 3)).count();
            assert!(off < 60, "{kind:?}: {off} pixels differ after scrolling");
        }
        // networks in every condition: joined, being joined, failed, asking for a password. This list scrolls too.
        quick::watch(false, false);
        std::thread::sleep(std::time::Duration::from_millis(300)); // a reading may be on its way
        let net = |name: &str, quality, secure, connected, saved: bool| quick::Network {
            name: name.into(), quality, secure, connected, profile: saved.then(|| name.into()), kind: (7, 4) };
        let list = vec![net("Home", 90, true, true, true), net("Phone", 60, true, false, true), net("Neighbour with a very long name 5G", 40, true, false, false),
            net("Cafe", 20, false, false, false), net("Upstairs", 55, true, false, false), net("Printer", 10, false, false, false), net("Last", 30, true, false, false)];
        for join in [("Phone", quick::Joining::Busy), ("Upstairs", quick::Joining::Failed)] {
            *quick::STATE.lock().unwrap() = quick::State { wifi: Some(true), bluetooth: Some(true), airplane: Some(false), online: Some("Home".into()),
                networks: Some(list.clone()), join: Some((join.0.into(), join.1)), media: None };
            let mut p = Panel::new(Kind::Network, place, back(600, 600));
            assert!(p.choose("Upstairs") && p.asking.is_some());
            p.secret = Field { text: "secret12".into(), caret: 8, mark: 5, ..Default::default() };
            p.draw(false);
            p.scroll = p.goal; // the password field comes into view by itself
            p.hot = Some(Act::Network("Cafe".into()));
            shots.push(p.draw(false));
            assert!(p.zones.iter().any(|z| z.1 == Act::Connect));
            let rows: Vec<_> = p.zones.iter().filter(|z| matches!(z.1, Act::Network(_))).map(|z| z.1.clone()).collect();
            assert!(rows.iter().enumerate().all(|(i, a)| !rows[..i].contains(a))); // each row lights up alone
            p.scroll = p.room;
            p.spare = p.draw(false);
            assert!(p.room > 0.0);
        }
        // Bluetooth: connected, connecting, failed, and a question while pairing
        let dev = |a: &str, name: &str, glyph, paired, connected, battery| bluetooth::Device { address: a.into(), name: name.into(), glyph, paired, connected, battery };
        let all = vec![dev("1", "Earbuds", '\u{E7F6}', true, true, Some(80)), dev("2", "Speaker", '\u{E7F5}', true, false, None), dev("3", "Mouse", '\u{E962}', false, false, None),
            dev("4", "A television with a very long name", '\u{E7F4}', false, false, None)];
        for (address, doing) in [("2", Doing::Connecting), ("2", Doing::Failed("Not found. Is it on and close by?")), ("3", Doing::Compare("123456".into())), ("3", Doing::WantsPin)] {
            bluetooth::pretend(all.clone(), Some((address.into(), doing)));
            let mut p = Panel::new(Kind::Network, place, back(600, 600));
            (p.devices, p.bring) = (true, true);
            p.draw(false);
            p.scroll = p.goal;
            shots.push(p.draw(false));
            assert!(p.zones.iter().any(|z| z.1 == Act::Device(address.into())));
        }
        if let Ok(file) = std::env::var("PANELS") {
            let (w, h) = (shots.iter().map(|s| s.w).sum(), shots.iter().map(|s| s.h).max().unwrap());
            let (mut all, mut x) = (Image { w, h, px: vec![0xFF203040; (w * h) as usize] }, 0);
            for s in &shots {
                all.draw(s, x as f32 + s.w as f32 / 2.0, s.h as f32 / 2.0, s.w as f32);
                x += s.w;
            }
            let bytes: Vec<u8> = [w, h].iter().flat_map(|v| v.to_le_bytes()).chain(all.px.iter().flat_map(|p| p.to_le_bytes())).collect();
            std::fs::write(file, bytes).unwrap();
        }
    }
}
