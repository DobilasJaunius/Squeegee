//! The settings window, laid out like the one of Windows 10 but made of glass: tiles first, then a list of pages at the left
//! and one page at the right. ink.rs has the drawing and the window. Runs as its own process, so it costs nothing while closed. pages.rs says what is on each page.
//! ponytail: drawn by hand, so screen readers find nothing in it; that needs a UI Automation provider.
use crate::config::Config;
use crate::field::Field;
use crate::ink::{self, BEHIND, Ink, LOOK, RADIUS, RED, Rgb, TITLE, mix, rect, tell, within};
use crate::glass::{Image, Rect};
use crate::more::Do;
use crate::pages::{self, ALL, Act, Data, Item, Key, Page};
use crate::pane::Pane;
use crate::sound::When;
use crate::update::{self, Found, Step};
use crate::{panel, system, win};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// A build for trying things out has its own name, so it does not disturb a window that is open.
const CLASS: PCWSTR = if option_env!("SQUEEGEE_TRY").is_some() { w!("SqueegeeSettingsTry") } else { w!("SqueegeeSettings") };
const NAV: f32 = 320.0;
const LEFT: f32 = NAV + 24.0; // where a page begins
const WIDE: f32 = 548.0; // of a page
const FIELD: f32 = 296.0; // of a slider, list or text box
const KNOB: f32 = 26.0; // of a slider
const SHORT: f32 = 164.0; // a slider on a card,
const VALUE: f32 = 58.0; // the number behind it,
const SIDE: f32 = 18.0; // and how far things stay away from the edge of the card
const LOW: f32 = 24.0; // the scroll bar stays out of the round corner
const ROW: f32 = 36.0; // of an open list
const TOP: f32 = 112.0; // where the part that scrolls begins
const EDGE: f32 = 10.0; // between the glass and the list of pages on it
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit { Back, Min, Max, Close, Home, Search, Clear, Found(usize), Tile(usize), Nav(&'static str), Item(usize), More(usize, usize), Picture(usize, usize), Side(usize), Pick(usize), Bar, Cancel, Update }

impl Hit {
    fn on_page(&self) -> bool {
        matches!(self, Hit::Item(_) | Hit::More(..) | Hit::Picture(..) | Hit::Side(_))
    }
}

/// An open list: whose, the row under the pointer, the first row shown, and where it was drawn.
struct List { item: usize, at: usize, first: usize, shown: usize, since: Instant }

/// The sheet that tells about a new version: the first line shown, and how many more there are below the last.
struct Sheet { first: usize, below: usize, since: Instant }

struct Ui {
    paper: Ink<Hit>,
    page: Option<&'static Page>, // None: the tiles
    tab: usize, // category
    back: Vec<(Option<&'static Page>, usize)>,
    data: Data,
    items: Vec<Item>,
    side: Vec<Item>,
    query: Field,
    pick: usize, // highlighted search result
    typing: bool, // the keys go to the text box on the page
    drag: f32, // where in the scroll bar it was taken
    focus: Option<Hit>, // by Tab
    list: Option<List>,
    sheet: Option<Sheet>,
    scroll: f32,
    goal: f32,
    tall: f32, // the whole page
    came: Instant, // when the page was opened
    flip: Option<(usize, Instant)>, // a switch on its way
}

impl std::ops::Deref for Ui {
    type Target = Ink<Hit>;
    fn deref(&self) -> &Ink<Hit> { &self.paper }
}

impl std::ops::DerefMut for Ui {
    fn deref_mut(&mut self) -> &mut Ink<Hit> { &mut self.paper }
}

thread_local!(static UI: RefCell<Option<Ui>> = const { RefCell::new(None) });
/// Pictures by path and size. None while loading.
static PICTURES: Mutex<Vec<((String, u32), Option<Image>)>> = Mutex::new(vec![]);

/// The picture if it is there already, else it is loaded and the window hears about it.
fn picture(path: &str, size: u32) -> Option<Image> {
    let key = (path.to_string(), size);
    let mut all = PICTURES.lock().unwrap();
    if let Some(p) = all.iter().find(|p| p.0 == key) {
        return p.1.clone();
    }
    all.push((key.clone(), None));
    std::thread::spawn(move || unsafe {
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let read = SHCreateStreamOnFileEx(&HSTRING::from(&key.0), 0, 0, false, None).and_then(|s| win::picture(&s, size));
        if let (Ok(i), Some(p)) = (read, PICTURES.lock().unwrap().iter_mut().find(|p| p.0 == key)) {
            p.1 = Some(i);
        }
        panel::poke();
    });
    None
}

impl Ui {
    fn new(hwnd: HWND, scale: f32) -> Self {
        Ui { paper: Ink::new(hwnd, scale), page: None, tab: 0, back: vec![], data: Data::default(), items: vec![], side: vec![], query: Field::default(), pick: 0, typing: false,
            drag: 0.0, focus: None, list: None, sheet: None, scroll: 0.0, goal: 0.0, tall: 0.0, came: Instant::now(), flip: None }
    }

    /// How far the page has come in, 0 to 1.
    fn arrived(&self) -> f32 {
        (self.came.elapsed().as_secs_f32() / 0.18).min(1.0)
    }

    fn hit(&mut self, r: Rect, h: Hit) -> (bool, bool) {
        let r = if h.on_page() { rect(r.x, r.y - self.scroll, r.w, r.h) } else { r };
        self.paper.hit(r, h)
    }

    fn button(&mut self, r: Rect, t: &str, h: Hit) {
        let (_, down) = self.hit(rect(r.x, r.y + if h.on_page() { self.scroll } else { 0.0 }, r.w, r.h), h);
        self.paper.tile(r, r.h / 2.0, 34.0 + 34.0 * self.lit(h) + if down { 40.0 } else { 0.0 });
        let w = self.paper.wide(t, 14.0, 500);
        self.paper.say(t, r.x + (r.w - w) / 2.0, r.y + r.h / 2.0 - 0.5, 14.0, 500, self.tone.text, r.w);
    }

    fn search_box(&mut self, r: Rect) {
        let q = std::mem::take(&mut self.query);
        self.hit(r, Hit::Search);
        let on = self.active && !self.typing && (self.page.is_none() || !q.is_empty() || self.focus == Some(Hit::Search));
        self.paper.input(r, &q, "Find a setting", false, on, self.lit(Hit::Search));
        let c = self.tone.grey;
        if q.is_empty() {
            self.paper.glyph('\u{E721}', r.x + r.w - 18.0, r.y + r.h / 2.0, 14.0, c);
        } else {
            self.hit(rect(r.x + r.w - 34.0, r.y, 34.0, r.h), Hit::Clear);
            self.paper.glyph('\u{E711}', r.x + r.w - 18.0, r.y + r.h / 2.0, 12.0, c);
        }
        self.query = q;
    }

    /// What was found, under the search box.
    fn found(&mut self, r: Rect) {
        let all = pages::search(&self.query.text);
        if self.query.text.trim().is_empty() {
            return;
        }
        let k = self.tone;
        let h = if all.is_empty() { 44.0 } else { all.len() as f32 * 48.0 } + 12.0;
        let r = rect(r.x, r.y + r.h + 6.0, r.w, h);
        self.paper.sheet(r, 18.0);
        if all.is_empty() {
            self.paper.say("No results", r.x + 18.0, r.y + 28.0, 14.0, 400, k.grey, r.w);
        }
        for (i, (c, p)) in all.into_iter().enumerate() {
            let row = rect(r.x + 6.0, r.y + i as f32 * 48.0 + 6.0, r.w - 12.0, 48.0);
            self.hit(row, Hit::Found(i));
            self.paper.fill(row, 12.0, k.ink, if i == self.pick { 44.0 } else { 34.0 * self.lit(Hit::Found(i)) });
            self.paper.glyph(p.glyph, row.x + 24.0, row.y + 24.0, 18.0, k.accent);
            self.paper.say(p.name, row.x + 50.0, row.y + 16.0, 14.0, 500, k.text, r.w - 70.0);
            self.paper.say(c.name, row.x + 50.0, row.y + 34.0, 12.0, 400, k.grey, r.w - 70.0);
        }
    }

    fn draw(&mut self) {
        let (_, h) = self.size;
        self.paper.clear();
        self.paper.arrived = self.arrived();
        match self.page {
            None => self.home(),
            Some(p) => {
                self.clip = (TOP - 4.0, h);
                self.content(p);
                self.clip = (0.0, 1e5);
                self.nav(p);
            }
        }
        self.title();
        if self.list.is_some() {
            self.open_list();
        }
        if self.sheet.is_some() {
            self.open_sheet();
        }
        if let Some(r) = self.focus.and_then(|f| self.hits.iter().find(|h| h.1 == f)).map(|h| h.0) {
            if self.focus != Some(Hit::Search) && (!self.focus.is_some_and(|f| f.on_page()) || r.y >= TOP) {
                self.paper.ring(rect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0), 14.0, self.tone.ink);
            }
        }
    }

    fn title(&mut self) {
        let k = self.tone;
        let ink = if self.active { k.text } else { k.grey };
        let (mut x, y) = (28.0, 31.0);
        if !self.back.is_empty() || self.page.is_some() {
            self.hit(rect(EDGE + 6.0, 13.0, 40.0, 36.0), Hit::Back);
            self.paper.fill(rect(EDGE + 10.0, y - 15.0, 30.0, 30.0), 15.0, k.ink, 60.0 * self.lit(Hit::Back));
            self.paper.glyph('\u{E72B}', EDGE + 25.0, y, 13.0, ink);
            x = EDGE + 50.0;
        }
        self.paper.say("Settings", x, y - 0.5, 13.0, 600, ink, 200.0);
        self.paper.caption(Hit::Close, Hit::Max, Hit::Min);
    }

    /// The tiles, as many beside each other as fit.
    fn home(&mut self) {
        let (k, (w, h)) = (self.tone, self.size);
        let room = (w - 48.0).min(1240.0);
        let across = ((room / 270.0) as usize).clamp(1, 5);
        let wide = (room / across as f32).min(300.0);
        let left = (w - wide * across as f32 + 10.0) / 2.0;
        let top = 184.0 - self.scroll;
        self.clip = (160.0, h);
        for (i, c) in ALL.iter().enumerate() {
            let r = rect(left + (i % across) as f32 * wide, top + (i / across) as f32 * 94.0, wide - 10.0, 84.0);
            let (_, down) = self.hit(r, Hit::Tile(i));
            self.paper.tile(r, 20.0, 16.0 + 30.0 * self.lit(Hit::Tile(i)) + if down { 24.0 } else { 0.0 });
            self.paper.glyph(c.glyph, r.x + 36.0, r.y + 42.0, 26.0, k.accent);
            let about = self.paper.lines(c.about, 12.0, r.w - 82.0);
            let y = r.y + if about.len() > 1 { 25.0 } else { 32.0 };
            self.paper.say(c.name, r.x + 68.0, y, 15.0, 600, k.text, r.w - 78.0);
            for (j, l) in about.into_iter().take(2).enumerate() {
                self.paper.say(&l, r.x + 68.0, y + 20.0 + j as f32 * 16.0, 12.0, 400, k.grey, r.w - 78.0);
            }
        }
        self.tall = 184.0 + ALL.len().div_ceil(across) as f32 * 94.0 + 24.0;
        self.melt(0.0, 164.0);
        let t = self.paper.wide("Windows Settings", 28.0, 600);
        self.paper.say("Windows Settings", (w - t) / 2.0, 76.0, 28.0, 600, k.text, w);
        self.bar(164.0, h);
        let r = rect((w - 340.0) / 2.0, 112.0, 340.0, 34.0);
        self.fade(164.0, 0.0);
        self.clip = (0.0, 1e5);
        self.search_box(r);
        self.found(r);
    }

    /// A page comes in softly instead of being there at once.
    fn fade(&mut self, top: f32, left: f32) {
        let (t, s, end) = (self.arrived(), self.scale, (self.img.w, self.img.h));
        if t < 1.0 {
            self.img.weaken(((left * s) as i32, end.0), ((top * s) as i32, end.1), |_| (t * 255.0) as u32);
        }
    }

    /// What scrolls melts away under the heading, and at the bottom edge while there is more.
    fn melt(&mut self, left: f32, top: f32) {
        let (s, end) = (self.scale, (self.img.w, self.img.h));
        let (left, top, soft, more) = ((left * s) as i32, (top * s) as i32, 16.0 * s, (self.last() - self.scroll).min(40.0) / 40.0);
        self.img.weaken((left, end.0), (0, top), |_| 0);
        self.img.weaken((left, end.0), (top, top + soft as i32), |y| ((y - top) as f32 / soft * 255.0) as u32);
        let soft = soft * 2.0;
        self.img.weaken((left, end.0), (end.1 - soft as i32, end.1), |y| ((1.0 - more * (1.0 - (end.1 - y) as f32 / soft)) * 255.0) as u32);
    }

    fn nav(&mut self, page: &'static Page) {
        let (k, h) = (self.tone, self.size.1);
        let (x, wide) = (EDGE, NAV - 2.0 * EDGE);
        self.paper.tile(rect(x, EDGE, wide, h - 2.0 * EDGE), RADIUS - EDGE, 16.0);
        let c = &ALL[self.tab];
        // little windows push the rows together, so that the last one can still be reached
        let step = ((h - 192.0) / c.pages.len() as f32).clamp(23.0, 38.0);
        let row = |s: &mut Self, y: f32, high: f32, g: char, name: &str, hit: Hit, now: bool| {
            let r = rect(x + 8.0, y, wide - 16.0, high);
            let (_, down) = s.hit(r, hit);
            let body = rect(r.x, r.y + 1.0, r.w, r.h - 2.0);
            if now {
                s.tile(body, 11.0, 46.0);
                s.fill(rect(r.x + 4.0, y + high / 2.0 - 7.0, 3.0, 14.0), 1.5, k.accent, 255.0);
            }
            s.paper.fill(body, 11.0, k.ink, 30.0 * s.lit(hit) + if down { 20.0 } else { 0.0 });
            s.glyph(g, r.x + 24.0, y + high / 2.0, 16.0, k.accent);
            s.say(name, r.x + 46.0, y + high / 2.0 - 0.5, 14.0, if now { 600 } else { 400 }, k.text, r.w - 54.0);
        };
        row(self, 52.0, 36.0, '\u{E80F}', "Home", Hit::Home, false);
        self.paper.say(c.name, x + 18.0, 154.0, 14.0, 600, k.text, wide - 32.0);
        for (i, p) in c.pages.iter().enumerate() {
            row(self, 172.0 + i as f32 * step, step, p.glyph, p.name, Hit::Nav(p.id), p == page);
        }
        let r = rect(x + 10.0, 96.0, wide - 20.0, 34.0);
        self.search_box(r);
        self.found(r);
    }

    fn content(&mut self, page: &'static Page) {
        let (k, (w, h)) = (self.tone, self.size);
        let wide = WIDE.min(w - LEFT - 32.0);
        let beside = w >= LEFT + WIDE + 48.0 + 220.0;
        // while a page comes in it also rises a little
        let t = 1.0 - self.arrived();
        let start = TOP + 8.0 + 24.0 * t * t;
        let mut y = start;
        let items = std::mem::take(&mut self.items);
        let card = |i: &&Item| matches!(i, Item::Card(..));
        for (i, item) in items.iter().enumerate() {
            match (i > 0 && card(&&items[i - 1]), card(&item)) {
                (false, true) => {
                    y += 6.0;
                    let high: f32 = items[i..].iter().take_while(card).map(|c| self.card(c, wide).0).sum();
                    self.paper.tile(rect(LEFT, y - self.scroll, wide, high), 18.0, 16.0);
                }
                (true, true) => self.paper.fill(rect(LEFT + SIDE, y - self.scroll - 0.5, wide - 2.0 * SIDE, 1.0), 0.5, k.ink, 26.0),
                (true, false) => y += 10.0,
                _ => {}
            }
            let row = |i: &Item| matches!(i, Item::Entry { .. } | Item::Flip(..));
            if i > 0 && row(&items[i - 1]) && !row(item) {
                y += 10.0; // a list ends
            }
            y = self.item(i, item, y, wide);
        }
        self.items = items;
        if !self.side.is_empty() {
            let (x, mut at) = if beside { (LEFT + WIDE + 48.0, start) } else { (LEFT, y + 20.0) };
            self.paper.say("Related settings", x, at + 14.0 - self.scroll, 18.0, 600, k.text, 300.0);
            at += 44.0;
            for i in 0..self.side.len() {
                let Item::Link(name, _) = self.side[i].clone() else { continue };
                self.link(&name, x, at, Hit::Side(i));
                at += 34.0;
            }
            y = y.max(at);
        }
        self.tall = y + 32.0 - 24.0 * t * t;
        self.melt(NAV, TOP - 4.0);
        self.paper.say(page.name, LEFT, 76.0, 28.0, 600, k.text, w - LEFT - 24.0);
        self.bar(TOP, h);
        self.fade(TITLE, NAV);
    }

    fn link(&mut self, t: &str, x: f32, y: f32, h: Hit) {
        let k = self.tone;
        let most = self.size.0 - x - 40.0;
        let w = self.paper.wide(t, 14.0, 500).min(most);
        self.hit(rect(x, y, w + 18.0, 26.0), h);
        let (lit, y) = (self.lit(h), y - self.scroll);
        self.paper.fill(rect(x - 10.0, y, w + 36.0, 27.0), 13.5, k.ink, 34.0 * lit);
        self.paper.say(t, x, y + 13.0, 14.0, 500, k.accent, most);
        self.paper.glyph('\u{E76C}', x + w + 12.0 + 2.0 * lit, y + 14.0, 9.0, k.accent); // says that it leads somewhere, white on white text would not
    }

    /// How high a card is, the lines of its name and of its small text, and how wide its control.
    fn card(&mut self, item: &Item, wide: f32) -> (f32, Vec<String>, Vec<String>, f32) {
        let Item::Card(name, about, what) = item else { return Default::default() };
        let control = match &**what {
            Item::Toggle(..) => 82.0,
            Item::Slider(..) => SHORT + VALUE,
            Item::Choice(_, names, ..) => (names.iter().map(|n| self.paper.wide(n, 14.0, 600)).fold(0.0, f32::max) + 54.0).max(130.0).min(wide * 0.5),
            Item::Button(t, _) => (self.paper.wide(t, 14.0, 500) + 36.0).max(96.0),
            Item::Text(t) if !t.is_empty() => self.paper.wide(t, 14.0, 400),
            _ => 0.0,
        };
        let room = (wide - 2.0 * SIDE - control - 14.0).max(20.0);
        let (name, mut small) = (self.paper.lines(name, 14.0, room), vec![]);
        if !about.is_empty() { small = self.paper.lines(about, 12.0, room) }
        ((26.0 + name.len() as f32 * 20.0 + small.len() as f32 * 16.0).max(52.0), name, small, control)
    }

    /// The bar of a slider and its knob, with the middle at `y`.
    fn track(&mut self, i: usize, part: f32, x: f32, y: f32, field: f32) {
        let k = self.tone;
        let (_, down) = self.hit(rect(x, y + self.scroll - 14.0, field, 28.0), Hit::Item(i));
        let at = x + part.clamp(0.0, 1.0) * (field - KNOB);
        self.paper.tile(rect(x, y - 5.0, field, 10.0), 5.0, 34.0 + 16.0 * self.lit(Hit::Item(i)));
        self.paper.fill(rect(x + 2.0, y - 3.0, at - x + KNOB / 2.0, 6.0), 3.0, k.accent, 210.0);
        self.knob(rect(at, y - 9.0, KNOB, 18.0), if down { 1.5 } else { 0.0 }, [255; 3]);
    }

    /// The closed list at `r`.
    fn chosen(&mut self, i: usize, name: &str, r: Rect) {
        let k = self.tone;
        self.hit(rect(r.x, r.y + self.scroll, r.w, r.h), Hit::Item(i));
        self.paper.tile(r, 12.0, 30.0 + 30.0 * self.lit(Hit::Item(i)));
        self.paper.say(name, r.x + 14.0, r.y + 16.5, 14.0, 400, k.text, r.w - 44.0);
        self.paper.glyph('\u{E70D}', r.x + r.w - 20.0, r.y + 17.5, 11.0, k.text);
    }

    /// Draws one thing on the page and says where the next begins. `top` does not know about scrolling.
    fn item(&mut self, i: usize, item: &Item, top: f32, wide: f32) -> f32 {
        let (k, y) = (self.tone, top - self.scroll);
        let field = FIELD.min(wide);
        let label = |s: &mut Self, t: &str| { // above a control
            let lines = s.lines(t, 14.0, wide);
            let n = lines.len() as f32;
            for (j, l) in lines.iter().enumerate() {
                s.say(l, LEFT, y + 14.0 + j as f32 * 20.0, 14.0, 400, k.text, wide);
            }
            8.0 + n * 20.0
        };
        match item {
            Item::Head(t) => {
                let gap = if i == 0 { 0.0 } else { 20.0 };
                let lines = self.paper.lines(t, 19.0, wide);
                for (j, l) in lines.iter().enumerate() {
                    self.paper.say(l, LEFT, y + gap + 14.0 + j as f32 * 26.0, 18.0, 600, k.text, wide);
                }
                top + gap + 12.0 + lines.len() as f32 * 26.0
            }
            Item::Text(t) => {
                let lines = self.paper.lines(t, 14.0, wide);
                for (j, l) in lines.iter().enumerate() {
                    self.paper.say(l, LEFT, y + 12.0 + j as f32 * 20.0, 14.0, 400, k.grey, wide);
                }
                top + lines.len() as f32 * 20.0 + 14.0
            }
            Item::Toggle(t, on, _) => {
                let y0 = label(self, t);
                self.hit(rect(LEFT, top + y0 - 4.0, 90.0, 32.0), Hit::Item(i));
                self.switch(i, *on, LEFT, y + y0 + 12.0);
                self.paper.say(if *on { "On" } else { "Off" }, LEFT + 56.0, y + y0 + 11.5, 14.0, 400, k.text, 60.0);
                top + y0 + 42.0
            }
            Item::Slider(t, v, (from, to), _) => {
                let y0 = label(self, t);
                let (y, part) = (y + y0 + 14.0, (*v - from) as f32 / (to - from).max(1) as f32);
                self.track(i, part, LEFT, y, field);
                self.paper.say(&v.to_string(), LEFT + field + 16.0, y - 0.5, 15.0, 500, k.text, 60.0);
                top + y0 + 42.0
            }
            Item::Choice(t, names, now, _) => {
                let y0 = label(self, t);
                let long = names.iter().max_by_key(|n| n.chars().count()).map_or(0.0, |n| self.paper.wide(n, 14.0, 400));
                let field = (long + 60.0).max(field).min(wide);
                self.chosen(i, names.get(*now).map_or("", |n| n), rect(LEFT, y + y0, field, 34.0));
                top + y0 + 48.0
            }
            Item::Button(t, _) => {
                let w = (self.paper.wide(t, 14.0, 500) + 36.0).max(120.0);
                self.button(rect(LEFT, y + 6.0, w, 34.0), t, Hit::Item(i));
                top + 52.0
            }
            Item::Link(t, _) => {
                self.link(t, LEFT, top + 4.0, Hit::Item(i));
                top + 38.0
            }
            Item::Fact(a, b) => {
                self.paper.say(a, LEFT, y + 14.0, 14.0, 400, k.text, wide * 0.4 - 8.0);
                let lines = self.paper.lines(b, 14.0, wide * 0.6);
                for (j, l) in lines.iter().enumerate() {
                    self.paper.say(l, LEFT + wide * 0.4, y + 14.0 + j as f32 * 20.0, 14.0, 400, k.grey, wide * 0.6);
                }
                top + 10.0 + lines.len() as f32 * 20.0
            }
            Item::Bar(t, about, part, _) => {
                self.hit(rect(LEFT, top, wide, 64.0), Hit::Item(i));
                self.paper.fill(rect(LEFT - 12.0, y - 2.0, wide + 24.0, 68.0), 14.0, k.ink, 24.0 * self.lit(Hit::Item(i)));
                self.paper.say(t, LEFT, y + 15.0, 15.0, 500, k.text, wide);
                self.paper.tile(rect(LEFT, y + 29.0, wide, 10.0), 5.0, 34.0);
                let full = *part > 0.9 && about.contains("used");
                self.paper.fill(rect(LEFT + 2.0, y + 31.0, ((wide - 4.0) * part.clamp(0.0, 1.0)).max(6.0), 6.0), 3.0, if full { RED } else { k.accent }, 225.0);
                self.paper.say(about, LEFT, y + 51.0, 12.0, 400, k.grey, wide);
                top + 78.0
            }
            Item::Flip(icon, name, about, on, _) => {
                let high = 56.0;
                self.hit(rect(LEFT, top, wide, high), Hit::Item(i));
                if y > self.size.1 || y + high < 0.0 {
                    return top + high;
                }
                self.paper.fill(rect(LEFT - 4.0, y + 1.0, wide + 4.0, high - 2.0), 14.0, k.ink, 26.0 * self.lit(Hit::Item(i)));
                self.row(icon, name, about, y, wide - 108.0);
                self.paper.say(if *on { "On" } else { "Off" }, LEFT + wide - 86.0, y + 27.5, 14.0, 400, k.text, 30.0);
                self.switch(i, *on, LEFT + wide - 54.0, y + 28.0);
                top + high
            }
            Item::Entry { icon, name, about, right, more, .. } => {
                let picked = !more.is_empty() && self.picked(item);
                let high = if picked { 104.0 } else { 56.0 };
                self.hit(rect(LEFT, top, wide, high), Hit::Item(i));
                if y > self.size.1 || y + high < 0.0 {
                    return top + high; // out of sight in a long list
                }
                let r = rect(LEFT - 4.0, y + 1.0, wide + 4.0, high - 2.0);
                if picked { self.paper.tile(r, 16.0, 34.0) } else { self.paper.fill(r, 14.0, k.ink, 26.0 * self.lit(Hit::Item(i))) }
                let r = if right.is_empty() { 0.0 } else { self.paper.wide(right, 12.0, 400) + 14.0 };
                self.row(icon, name, about, y, wide - r);
                if r > 0.0 {
                    self.paper.say(right, LEFT + wide - r, y + 19.0, 12.0, 400, k.grey, r);
                }
                if picked {
                    let mut x = LEFT + wide - 8.0;
                    for (j, (t, _)) in more.iter().enumerate().rev() {
                        let w = (self.paper.wide(t, 14.0, 500) + 32.0).max(112.0);
                        x -= w;
                        self.button(rect(x, y + 59.0, w, 34.0), t, Hit::More(i, j));
                        x -= 8.0;
                    }
                }
                top + high
            }
            Item::Image(path, w, h) => {
                self.shot(path, rect(LEFT, y, *w, *h), 16.0);
                top + h + 16.0
            }
            Item::Font(name) => {
                if y < self.size.1 && y > -72.0 {
                    let px = (24.0 * self.scale).round();
                    let key = (format!("{name}\0"), px as u32, 400); // not the same as the name in our own font
                    let m = self.masks.entry(key).or_insert_with(|| Rc::new(win::text("The quick brown fox jumps over", name, px, 400))).clone();
                    let m = if m.w as f32 > wide * self.scale { crate::pen::cut((*m).clone(), (wide * self.scale) as i32, px) } else { (*m).clone() };
                    self.paper.img.mask(&m, (LEFT * self.scale) as i32, ((y + 22.0) * self.scale) as i32 - m.h / 2, k.text);
                    self.paper.say(name, LEFT, y + 50.0, 12.0, 400, k.grey, wide);
                }
                top + 72.0
            }
            Item::Card(_, _, what) => {
                let (high, name, small, control) = self.card(item, wide);
                if y > self.size.1 || y + high < 0.0 {
                    return top + high;
                }
                let (mid, x) = (y + high / 2.0, LEFT + wide - SIDE - control);
                if matches!(**what, Item::Toggle(..)) { // the whole row, as a switch is small
                    self.hit(rect(LEFT, top, wide, high), Hit::Item(i));
                    self.paper.fill(rect(LEFT + 4.0, y + 4.0, wide - 8.0, high - 8.0), 14.0, k.ink, 20.0 * self.lit(Hit::Item(i)));
                }
                let mut line = mid - (name.len() as f32 * 20.0 + small.len() as f32 * 16.0) / 2.0;
                for l in &name {
                    self.paper.say(l, LEFT + SIDE, line + 9.5, 14.0, 500, k.text, wide);
                    line += 20.0;
                }
                for l in &small {
                    self.paper.say(l, LEFT + SIDE, line + 8.0, 12.0, 400, k.grey, wide);
                    line += 16.0;
                }
                match &**what {
                    Item::Toggle(_, on, _) => {
                        self.paper.say(if *on { "On" } else { "Off" }, x, mid - 0.5, 14.0, 400, k.text, 34.0);
                        self.switch(i, *on, x + control - 44.0, mid);
                    }
                    Item::Slider(unit, v, (from, to), _) => {
                        self.track(i, (*v - from) as f32 / (to - from).max(1) as f32, x, mid, SHORT);
                        let shown = match unit.as_str() { "" => v.to_string(), "%" => format!("{v}%"), "s" => format!("{}.{} s", v / 10, v % 10), u => format!("{v} {u}") };
                        let w = self.paper.wide(&shown, 14.0, 500);
                        self.paper.say(&shown, x + control - w, mid - 0.5, 14.0, 500, k.text, VALUE);
                    }
                    Item::Choice(_, names, now, _) => self.chosen(i, names.get(*now).map_or("", |n| n), rect(x, mid - 17.0, control, 34.0)),
                    Item::Button(t, _) => self.button(rect(x, mid - 17.0, control, 34.0), t, Hit::Item(i)),
                    Item::Text(t) => _ = self.paper.say(t, x, mid - 0.5, 14.0, 400, k.grey, control + 1.0),
                    _ => {}
                }
                top + high
            }
            Item::Preview => {
                // the desktop in small, with a window in the colours in use
                let (w, h) = (320.0, 200.0);
                self.shot(&pages::wallpaper_path().unwrap_or_default(), rect(LEFT, y, w, h), 16.0);
                let r = rect(LEFT + 96.0, y + 48.0, 128.0, 84.0);
                self.paper.fill(r, 10.0, if k.light { [250; 3] } else { [28; 3] }, 255.0);
                self.paper.fill(rect(r.x + 10.0, r.y + 10.0, r.w - 20.0, 12.0), 6.0, win::accent().map(|c| (c * 235.0) as u8), 255.0);
                self.paper.say("Sample text", r.x + 12.0, r.y + 48.0, 14.0, 400, if k.light { [0; 3] } else { [255; 3] }, 110.0);
                top + h + 16.0
            }
            Item::Pictures(all) => {
                let across = ((wide + 8.0) / 104.0) as usize;
                for (j, p) in all.iter().enumerate() {
                    let (x, down) = (LEFT + (j % across) as f32 * 104.0, (j / across) as f32 * 104.0);
                    let (top, y) = (top + down, y + down);
                    self.hit(rect(x, top, 96.0, 96.0), Hit::Picture(i, j));
                    self.shot(p, rect(x, y, 96.0, 96.0), 14.0);
                    if self.lit(Hit::Picture(i, j)) > 0.5 {
                        self.paper.ring(rect(x, y, 96.0, 96.0), 14.0, k.ink);
                    }
                }
                top + all.len().div_ceil(across) as f32 * 104.0
            }
            Item::Input(hint, secret, _) => {
                self.hit(rect(LEFT, top, field, 34.0), Hit::Item(i));
                let f = std::mem::take(&mut self.data.input);
                self.paper.input(rect(LEFT, y, field, 34.0), &f, hint, *secret, self.typing && self.active, self.lit(Hit::Item(i)));
                self.data.input = f;
                top + 46.0
            }
        }
    }

    /// A switch with its middle at `y`, sliding over if it was just clicked.
    fn switch(&mut self, i: usize, on: bool, x: f32, y: f32) {
        let k = self.tone;
        let t = self.flip.filter(|f| f.0 == i).map_or(1.0, |f| (f.1.elapsed().as_secs_f32() / 0.16).min(1.0));
        let t = t * t * (3.0 - 2.0 * t);
        let t = if on { t } else { 1.0 - t };
        let r = rect(x, y - 12.0, 44.0, 24.0);
        self.paper.tile(r, 12.0, 38.0 + 20.0 * self.lit(Hit::Item(i)));
        self.paper.fill(rect(r.x + 1.0, r.y + 1.0, 42.0, 22.0), 11.0, k.accent, 235.0 * t);
        self.knob(rect(x + 3.0 + 16.0 * t, y - 9.0, 22.0, 18.0), 0.0, mix([255; 3], k.on, t));
    }

    /// The solid part one takes hold of, with a hair of shade around it so that it shows on anything.
    fn knob(&mut self, r: Rect, more: f32, c: Rgb) {
        let r = rect(r.x - more, r.y - more, r.w + 2.0 * more, r.h + 2.0 * more);
        self.paper.fill(rect(r.x - 0.75, r.y - 0.75, r.w + 1.5, r.h + 1.5), r.h, [0; 3], 45.0);
        self.paper.fill(r, r.h, c, 255.0);
    }

    /// A picture, cut to the shape of `r`.
    fn shot(&mut self, path: &str, r: Rect, radius: f32) {
        let s = self.scale;
        self.paper.tile(r, radius, 20.0);
        if let Some(p) = picture(path, (r.w.max(r.h) * s) as u32) {
            let q = rect((r.x * s).round(), (r.y * s).round(), (r.w * s).round(), (r.h * s).round());
            let made = self.paper.keep(path.into(), q, |i| {
                let high = ((r.h / r.w * p.w as f32) as i32).min(p.h);
                i.draw(&p.crop(0, (p.h - high) / 2, p.w, high), q.w / 2.0, q.h / 2.0, q.w);
                i.round_corners(radius * s);
            });
            self.img.stamp(&made, q.x as i32, q.y as i32);
        }
    }

    /// Icon, name and small text of a row. One without small text has its name in the middle.
    fn row(&mut self, icon: &str, name: &str, about: &str, y: f32, wide: f32) {
        let k = self.tone;
        let mut letters = icon.chars();
        match (letters.next(), letters.next()) {
            (Some(g), None) => self.paper.glyph(g, LEFT + 26.0, y + 28.0, 22.0, k.accent),
            (None, _) => self.paper.glyph('\u{E71D}', LEFT + 26.0, y + 28.0, 22.0, k.grey),
            _ => match crate::apps::icon(icon, (32.0 * self.scale) as i32) {
                Some(p) => self.paper.img.draw(&p, (LEFT + 26.0) * self.scale, (y + 28.0) * self.scale, 32.0 * self.scale),
                None => self.paper.glyph('\u{E71D}', LEFT + 26.0, y + 28.0, 22.0, k.grey),
            },
        }
        self.paper.say(name, LEFT + 54.0, y + if about.is_empty() { 28.0 } else { 19.0 }, 15.0, 500, k.text, wide - 62.0);
        self.paper.say(about, LEFT + 54.0, y + 38.0, 12.0, 400, k.grey, wide - 62.0);
    }

    /// True for the row of a list that is folded out.
    fn picked(&self, item: &Item) -> bool {
        let Item::Entry { act: Act::Set(k), .. } = item else { return false };
        match k {
            Key::App(i) => self.data.picked == i.to_string(),
            Key::Fold(n, _) => self.data.picked == *n,
            Key::Net(n) | Key::Device(n) => self.data.picked == *n || matches!(item, Item::Entry { more, .. } if more.iter().any(|m| matches!(&m.1, Act::Set(Key::Bt(crate::bluetooth::Job::Answer(_)))))),
            _ => false,
        }
    }

    /// The scroll bar: its thumb, if there is anything to scroll.
    fn thumb(&self, top: f32, end: f32) -> Option<Rect> {
        let room = end - top;
        let all = self.tall - top;
        (all > room + 1.0).then(|| {
            let h = ((room - LOW) * room / all).max(32.0);
            rect(self.size.0 - 16.0, top + (room - LOW - h) * (self.scroll / (all - room)).clamp(0.0, 1.0), 16.0, h)
        })
    }

    fn bar(&mut self, top: f32, end: f32) {
        let Some(r) = self.thumb(top, end) else { return };
        self.hit(r, Hit::Bar);
        let lit = if self.down == Some(Hit::Bar) { 1.0 } else { self.lit(Hit::Bar) };
        let w = 3.0 + 4.0 * lit;
        self.paper.fill(rect(self.size.0 - 5.0 - w, r.y, w, r.h), w / 2.0, self.tone.ink, 90.0 + 70.0 * lit);
    }

    fn open_list(&mut self) {
        let Some(l) = &self.list else { return };
        let (i, at) = (l.item, l.at);
        let (Some(Item::Choice(_, names, now, _)), Some(r)) = (self.items.get(i).map(|i| i.core().clone()), self.hits.iter().find(|h| h.1 == Hit::Item(i)).map(|h| h.0)) else {
            self.list = None;
            return;
        };
        let (k, h) = (self.tone, self.size.1);
        let shown = names.len().min(((h - TITLE - 16.0) / ROW) as usize).max(1);
        let first = l.first.min(names.len() - shown);
        // like Windows 10 it opens with the chosen row over the box
        let y = (r.y - 2.0 - now.saturating_sub(first).min(shown - 1) as f32 * ROW).min(h - 8.0 - shown as f32 * ROW).max(TITLE + 8.0);
        let b = rect(r.x, y, r.w, shown as f32 * ROW);
        let since = (l.since.elapsed().as_secs_f32() / 0.12).min(1.0);
        let before = (since < 1.0).then(|| self.img.clone());
        self.hits.push((rect(0.0, 0.0, 0.0, 0.0), Hit::Pick(usize::MAX)));
        self.paper.sheet(rect(b.x - 5.0, b.y - 5.0, b.w + 10.0, b.h + 10.0), 17.0);
        for (row, name) in names.iter().enumerate().skip(first).take(shown) {
            let r = rect(b.x, y + (row - first) as f32 * ROW, b.w, ROW);
            self.hit(r, Hit::Pick(row));
            self.paper.fill(r, 12.0, k.ink, if row == at { 46.0 } else { 0.0 });
            self.paper.say(name, r.x + 14.0, r.y + ROW / 2.0 - 0.5, 14.0, if row == now { 600 } else { 400 }, k.text, r.w - 50.0);
            if row == now {
                self.paper.glyph('\u{E73E}', r.x + r.w - 20.0, r.y + ROW / 2.0, 13.0, k.accent);
            }
        }
        if let Some(b) = before {
            self.img.mix(&b, since);
        }
        if let Some(l) = &mut self.list { (l.first, l.shown) = (first, shown) }
    }

    /// A new version: what has changed, and whether to take it.
    fn open_sheet(&mut self) {
        let (Some(sheet), Found::New(n)) = (&self.sheet, update::found()) else {
            self.sheet = None;
            return;
        };
        let (k, (w, h), first) = (self.tone, self.size, sheet.first);
        let since = (sheet.since.elapsed().as_secs_f32() / 0.16).min(1.0);
        let before = (since < 1.0).then(|| self.img.clone());
        self.clip = (0.0, 1e5);
        self.paper.fill(rect(0.0, 0.0, w, h), RADIUS, crate::glass::opposite(k.ink), 110.0);
        let wide = 520f32.min(w - 48.0);
        let mut lines = vec![];
        for l in if n.notes.is_empty() { vec!["Nothing was written about this version.".to_string()] } else { n.notes.clone() } {
            let bold = l.starts_with("Version ") && !l.contains(". ");
            lines.extend(self.paper.lines(&l, 14.0, wide - 68.0).into_iter().map(|l| (l, bold)));
        }
        const LINE: f32 = 21.0;
        let shown = lines.len().min(((h - 2.0 * TITLE - 178.0) / LINE).max(1.0) as usize).min(16);
        let first = first.min(lines.len() - shown);
        let high = 178.0 + shown as f32 * LINE;
        let r = rect((w - wide) / 2.0, (h - high) / 2.0, wide, high);
        self.paper.sheet(r, 24.0);
        let x = r.x + 28.0;
        self.paper.say(&format!("Squeegee {}", n.version), x, r.y + 38.0, 22.0, 600, k.text, wide - 56.0);
        self.paper.say(&format!("You have {}. The dock goes away for a moment.", update::VERSION), x, r.y + 65.0, 13.0, 400, k.grey, wide - 56.0);
        for (i, (l, bold)) in lines.iter().skip(first).take(shown).enumerate() {
            self.paper.say(l, x, r.y + 98.0 + i as f32 * LINE, 14.0, if *bold { 600 } else { 400 }, k.text, wide - 56.0);
        }
        if lines.len() > shown {
            let (all, room) = (lines.len() as f32, shown as f32 * LINE);
            let long = (room * shown as f32 / all).max(24.0);
            let part = first as f32 / (lines.len() - shown) as f32;
            self.paper.fill(rect(r.x + wide - 14.0, r.y + 88.0 + (room - long) * part, 4.0, long), 2.0, k.ink, 90.0);
        }
        let (step, low) = (update::step(), r.y + high - 56.0);
        let (say, busy) = match &step {
            Step::Idle => (String::new(), false),
            Step::Loading(p) => (format!("Downloading, {p} %"), true),
            Step::Placing | Step::Done => ("Starting the new version".into(), true),
            Step::Failed(e) => (format!("That did not work: {e}"), false),
        };
        if let Step::Loading(p) = step {
            self.paper.tile(rect(x, low + 27.0, wide - 200.0, 8.0), 4.0, 34.0);
            self.paper.fill(rect(x + 1.0, low + 28.0, (wide - 202.0) * p as f32 / 100.0, 6.0), 3.0, k.accent, 225.0);
        }
        for (j, l) in self.paper.lines(&say, 12.5, wide - 300.0).iter().take(3).enumerate() {
            self.paper.say(l, x, low + if busy { 11.0 } else { 3.0 } + j as f32 * 16.0, 12.5, 400, k.text, wide - 270.0);
        }
        let b = |i: f32| rect(r.x + wide - 28.0 - 112.0 - i * 120.0, low, 112.0, 36.0);
        if !matches!(step, Step::Placing | Step::Done) { self.button(b(if busy { 0.0 } else { 1.0 }), "Cancel", Hit::Cancel) }
        if !busy {
            let (r, h) = (b(0.0), Hit::Update);
            let (_, down) = self.hit(r, h);
            self.paper.tile(r, 18.0, 34.0);
            self.paper.fill(r, 18.0, k.accent, if down { 200.0 } else { 225.0 + 30.0 * self.lit(h) });
            let w = self.paper.wide("Update", 14.0, 600);
            self.paper.say("Update", r.x + (r.w - w) / 2.0, r.y + 17.5, 14.0, 600, k.on, r.w);
        }
        if let Some(b) = before {
            self.img.mix(&b, since);
        }
        if let Some(s) = &mut self.sheet { (s.first, s.below) = (first, lines.len() - shown - first) }
    }

    // ---- what the user does

    /// Reads the page anew. Says whether that changed anything.
    fn refresh(&mut self) -> bool {
        let Some(p) = self.page else { return false };
        let new = self.data.items(p);
        let changed = new != self.items;
        self.items = new;
        changed
    }

    fn show(&mut self, page: Option<&'static Page>, tab: usize) {
        (self.page, self.tab) = (page, tab);
        self.sheet = None;
        (self.scroll, self.goal, self.list, self.focus, self.typing, self.over, self.flip) = (0.0, 0.0, None, None, false, None, None);
        self.glow.retain(|g| !g.0.on_page()); // the same numbers stand for other things now
        self.query.clear();
        self.came = Instant::now();
        self.data.enter(page.map_or("", |p| p.id));
        self.side = page.map_or(vec![], |p| self.data.side(p.id));
        self.items.clear();
        self.refresh();
    }

    fn go(&mut self, id: &str) {
        let to = pages::find(id).map(|(tab, p)| (Some(p), tab)).unwrap_or((None, 0));
        if to.0 != self.page && (self.sheet.is_none() || update::cancel()) {
            self.back.push((self.page, self.tab));
            self.show(to.0, to.1);
        }
    }

    fn go_back(&mut self) {
        if self.sheet.is_some() {
            self.click(Hit::Cancel);
            return;
        }
        let (page, tab) = self.back.pop().unwrap_or((None, 0));
        self.show(page, tab);
    }

    /// Carries out what a control stands for. The file dialog has to wait until nobody holds the window: it is given back.
    fn act(&mut self, a: Act, v: i32) -> Option<Key> {
        match a {
            Act::Go(id) => self.go(id),
            Act::Open(t) => system::start(&t),
            Act::Set(k @ (Key::Browse | Key::Sound(_))) => return Some(k),
            Act::Set(Key::News) => (self.sheet, self.focus) = (Some(Sheet { first: 0, below: 0, since: Instant::now() }), None),
            Act::Set(k) => {
                self.data.apply(&k, v);
                if matches!(k, Key::Row(_) | Key::ResetRows | Key::Template) {
                    self.colours();
                }
                if k == Key::Filter {
                    self.goal = 0.0;
                }
                self.refresh();
                if matches!(k, Key::Net(_) | Key::Device(_) | Key::Fold(..)) {
                    self.typing = self.items.iter().any(|i| matches!(i, Item::Input(..)));
                }
            }
        }
        None
    }

    /// Puts a control in a new position at once; what Windows says about it comes after.
    fn set(&mut self, i: usize, v: i32) -> Option<Key> {
        let a = match self.items.get_mut(i)?.core_mut() {
            Item::Toggle(_, on, a) | Item::Flip(_, _, _, on, a) => {
                *on = v != 0;
                self.flip = Some((i, Instant::now()));
                a.clone()
            }
            Item::Slider(_, now, (from, to), a) => {
                let v = v.clamp(*from, *to);
                if v == *now {
                    return None;
                }
                *now = v;
                let a = a.clone();
                if self.down == Some(Hit::Item(i)) { // reading everything back can wait until the mouse lets go
                    if let Act::Set(k) = a { self.data.apply(&k, v) }
                    if self.page.is_some_and(|p| p.id.starts_with("squeegee")) { self.colours() }
                    return None;
                }
                return self.act(a, v);
            }
            Item::Choice(_, _, now, a) => {
                *now = v as usize;
                a.clone()
            }
            _ => return None,
        };
        self.act(a, v)
    }

    fn slide(&mut self, i: usize, x: f32) -> Option<Key> {
        let item = self.items.get(i)?;
        let Item::Slider(_, _, (from, to), _) = item.core() else { return None };
        let wide = WIDE.min(self.size.0 - LEFT - 32.0);
        let (left, field) = if matches!(item, Item::Card(..)) { (LEFT + wide - SIDE - SHORT - VALUE, SHORT) } else { (LEFT, FIELD.min(wide)) };
        let v = *from as f32 + (x - left - KNOB / 2.0) / (field - KNOB) * (to - from) as f32;
        self.set(i, v.round() as i32)
    }

    fn click(&mut self, h: Hit) -> Option<Key> {
        if h != Hit::Search && h != Hit::Clear && !matches!(h, Hit::Found(_)) && self.focus == Some(Hit::Search) {
            self.focus = None;
        }
        let command = |c: u32| unsafe { _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)) };
        match h {
            Hit::Back => self.go_back(),
            Hit::Min => command(SC_MINIMIZE),
            Hit::Max => command(if unsafe { IsZoomed(self.hwnd) }.as_bool() { SC_RESTORE } else { SC_MAXIMIZE }),
            Hit::Close => command(SC_CLOSE),
            Hit::Home => {
                self.back.push((self.page, self.tab));
                self.show(None, 0);
            }
            Hit::Search => (self.typing, self.focus) = (false, Some(Hit::Search)),
            Hit::Clear => self.query.clear(),
            Hit::Found(i) => if let Some((_, p)) = pages::search(&self.query.text).get(i) {
                self.query.clear();
                self.go(p.id);
            },
            Hit::Tile(i) => self.go(ALL[i].pages[0].id),
            Hit::Nav(id) => self.go(id),
            Hit::Side(i) => if let Some(Item::Link(_, a)) = self.side.get(i).cloned() { return self.act(a, 0) },
            Hit::More(i, j) => if let Some(Item::Entry { more, .. }) = self.items.get(i) { let a = more.get(j)?.1.clone(); return self.act(a, 0) },
            Hit::Picture(i, j) => if let Some(Item::Pictures(all)) = self.items.get(i) { let p = all.get(j)?.clone(); return self.act(Act::Set(Key::Picture(p)), 0) },
            Hit::Item(i) => match self.items.get(i)?.core().clone() {
                Item::Toggle(_, on, _) | Item::Flip(_, _, _, on, _) => return self.set(i, !on as i32),
                Item::Choice(_, names, now, _) => {
                    let fits = ((self.size.1 - TITLE - 16.0) / ROW) as usize;
                    self.list = Some(List { item: i, at: now, first: now.saturating_sub(fits / 2).min(names.len().saturating_sub(fits)), shown: fits, since: Instant::now() });
                }
                Item::Button(_, a) | Item::Link(_, a) | Item::Bar(_, _, _, a) | Item::Entry { act: a, .. } => return self.act(a, 0),
                Item::Input(..) => self.typing = true,
                _ => {}
            },
            Hit::Pick(row) => {
                let i = self.list.take()?.item;
                if row != usize::MAX {
                    return self.set(i, row as i32);
                }
            }
            Hit::Bar => {}
            Hit::Cancel => if update::cancel() { self.sheet = None },
            Hit::Update => if let Found::New(n) = update::found() { update::install(n) },
        }
        None
    }

    fn at(&self, x: f32, y: f32) -> Option<Hit> {
        let top = if self.page.is_some() { TOP - 4.0 } else { 164.0 };
        let free = |h: &Hit| match h {
            h if self.sheet.is_some() => matches!(h, Hit::Cancel | Hit::Update | Hit::Min | Hit::Max | Hit::Close),
            h if self.list.is_some() => matches!(h, Hit::Pick(_)),
            h if h.on_page() => y >= top && x > NAV,
            Hit::Tile(_) => y >= top,
            _ => true,
        };
        self.hits.iter().rev().find(|(r, h)| within(r, x, y) && free(h)).map(|h| h.1)
    }

    fn last(&self) -> f32 {
        (self.tall - self.size.1).max(0.0)
    }

    fn mouse(&mut self, msg: u32, x: f32, y: f32) -> Option<Key> {
        let hit = self.at(x, y);
        match msg {
            WM_MOUSEMOVE => {
                match self.down {
                    Some(Hit::Item(i)) if matches!(self.items.get(i).map(Item::core), Some(Item::Slider(..))) => return self.slide(i, x),
                    Some(Hit::Bar) => {
                        let top = if self.page.is_some() { TOP } else { 164.0 };
                        if let Some(r) = self.thumb(top, self.size.1) {
                            self.goal = ((y - self.drag - top) / (self.size.1 - LOW - top - r.h).max(1.0) * self.last()).clamp(0.0, self.last());
                            self.scroll = self.goal;
                        }
                    }
                    _ => {}
                }
                self.over = hit;
                if let (Some(l), Some(Hit::Pick(row))) = (&mut self.list, hit) {
                    l.at = row;
                }
            }
            WM_LBUTTONDOWN => {
                if self.list.is_some() {
                    self.down = Some(hit.unwrap_or(Hit::Pick(usize::MAX)));
                    return None;
                }
                if !matches!(hit, Some(Hit::Search | Hit::Clear | Hit::Found(_))) && !self.query.is_empty() {
                    self.query.clear(); // a click beside the results closes them
                    return None;
                }
                (self.down, self.focus) = (hit, None);
                self.typing &= hit.is_none_or(|h| h.on_page());
                match hit {
                    Some(Hit::Bar) => self.drag = y - self.hits.iter().find(|h| h.1 == Hit::Bar).map_or(0.0, |h| h.0.y),
                    Some(Hit::Item(i)) => return self.slide(i, x),
                    _ => {}
                }
            }
            _ => { // the button is up
                let down = self.down.take()?;
                if let Hit::Item(i) = down && matches!(self.items.get(i).map(Item::core), Some(Item::Slider(..))) {
                    self.refresh();
                } else if hit == Some(down) || down == Hit::Pick(usize::MAX) {
                    return self.click(down);
                }
            }
        }
        None
    }

    fn wheel(&mut self, by: f32) {
        if let Some(s) = &mut self.sheet {
            s.first = if by > 0.0 { s.first.saturating_sub(3) } else { s.first + s.below.min(3) };
            return;
        }
        if let Some(l) = &mut self.list {
            if let Some(Item::Choice(_, names, ..)) = self.items.get(l.item).map(Item::core) {
                l.first = (l.first as i32 - by.signum() as i32 * 2).clamp(0, names.len().saturating_sub(l.shown) as i32) as usize;
            }
            return;
        }
        self.goal = (self.goal - by * 110.0).clamp(0.0, self.last());
    }

    fn text_box(&mut self) -> &mut Field {
        if self.typing { &mut self.data.input } else { &mut self.query }
    }

    /// The page's own action for its text box.
    fn entered(&self) -> Option<Act> {
        self.items.iter().find_map(|i| if let Item::Input(_, _, a) = i { Some(a.clone()) } else { None })
    }

    fn letter(&mut self, c: char) -> Option<Key> {
        if c == '\r' || c == '\t' || c == '\u{1B}' || self.list.is_some() || self.sheet.is_some() || (c == ' ' && self.focus.is_some_and(|f| f != Hit::Search)) {
            return None;
        }
        let secret = self.typing && self.items.iter().any(|i| matches!(i, Item::Input(_, true, _)));
        let changed = self.text_box().typed(c, 128, secret);
        self.pick = 0;
        if self.typing && changed && let Some(a @ Act::Set(Key::Filter)) = self.entered() {
            return self.act(a, 0);
        }
        None
    }

    fn key(&mut self, k: VIRTUAL_KEY) -> Option<Key> {
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
        let step = match k { VK_UP | VK_LEFT => -1, VK_DOWN | VK_RIGHT => 1, _ => 0i32 };
        if self.sheet.is_some() {
            match k {
                VK_ESCAPE => return self.click(Hit::Cancel),
                VK_RETURN => return self.click(Hit::Update),
                _ if step != 0 => self.wheel(-step as f32),
                _ => {}
            }
            return None;
        }
        if let Some(l) = &mut self.list {
            let most = match self.items.get(l.item).map(Item::core) { Some(Item::Choice(_, names, ..)) => names.len() as i32 - 1, _ => 0 };
            match k {
                VK_ESCAPE | VK_TAB => self.list = None,
                VK_RETURN | VK_SPACE => { let at = l.at; return self.click(Hit::Pick(at)) }
                _ if step != 0 => {
                    l.at = (l.at as i32 + step).clamp(0, most) as usize;
                    l.first = l.first.clamp((l.at + 1).saturating_sub(l.shown), l.at);
                }
                _ => {}
            }
            return None;
        }
        let found = if self.typing { 0 } else { pages::search(&self.query.text).len() };
        match k {
            VK_ESCAPE => {
                self.query.clear();
                (self.focus, self.typing) = (None, false);
            }
            VK_RETURN if found > 0 => return self.click(Hit::Found(self.pick.min(found - 1))),
            VK_UP | VK_DOWN if found > 0 => self.pick = (self.pick as i32 + step).rem_euclid(found as i32) as usize,
            VK_RETURN if self.typing => { let a = self.entered()?; return self.act(a, 0) }
            VK_TAB => self.tab_to(shift),
            VK_RETURN | VK_SPACE if self.focus.is_some_and(|f| f != Hit::Search) => return self.click(self.focus?),
            _ if step != 0 && matches!(self.focus, Some(Hit::Item(_))) && !self.typing => {
                let Some(Hit::Item(i)) = self.focus else { return None };
                match self.items.get(i)?.core() {
                    Item::Slider(_, v, (a, b), _) => { let v = v + step * ((b - a) / 50).max(1); return self.set(i, v) }
                    Item::Choice(_, names, now, _) => {
                        let to = (*now as i32 + step).clamp(0, names.len() as i32 - 1);
                        // a new screen mode only by opening the list, not by passing over it
                        if to != *now as i32 && !matches!(&self.items[i], Item::Choice(_, _, _, Act::Set(Key::Resolution | Key::Hertz | Key::Turn))) { return self.set(i, to) }
                    }
                    _ => self.wheel(-step as f32 * 0.5),
                }
            }
            VK_PRIOR | VK_NEXT => self.goal = (self.goal + (self.size.1 - TOP) * if k == VK_NEXT { 0.9 } else { -0.9 }).clamp(0.0, self.last()),
            _ => {
                if self.text_box().key(k, ctrl, shift).is_none() && step != 0 {
                    self.wheel(-step as f32 * 0.5);
                }
            }
        }
        None
    }

    fn tab_to(&mut self, back: bool) {
        let mut stops: Vec<(Rect, Hit)> = self.hits.iter().filter(|h| !matches!(h.1, Hit::Min | Hit::Max | Hit::Close | Hit::Bar | Hit::Clear | Hit::Found(_))).copied().collect();
        stops.sort_by_key(|h| match h.1 { Hit::Back => 0, Hit::Home => 1, Hit::Search => 2, Hit::Tile(_) | Hit::Nav(_) => 3, _ => 4 });
        if stops.is_empty() {
            return;
        }
        let n = stops.len();
        let at = self.focus.and_then(|f| stops.iter().position(|h| h.1 == f));
        let (r, h) = stops[match (at, back) { (None, false) => 0, (None, true) => n - 1, (Some(i), false) => (i + 1) % n, (Some(i), true) => (i + n - 1) % n }];
        self.focus = Some(h);
        self.typing = matches!(h, Hit::Item(i) if matches!(self.items.get(i), Some(Item::Input(..))));
        if h.on_page() || matches!(h, Hit::Tile(_)) {
            let top = if self.page.is_some() { TOP } else { 164.0 };
            if r.y < top + 8.0 { self.goal = (self.goal + r.y - top - 40.0).max(0.0) }
            if r.y + r.h > self.size.1 - 8.0 { self.goal = (self.goal + r.y + r.h - self.size.1 + 24.0).min(self.last()) }
        }
    }

    /// Moves what is moving. False when everything stands still.
    fn step(&mut self) -> bool {
        self.goal = self.goal.clamp(0.0, self.last());
        let d = self.goal - self.scroll;
        self.scroll = if d.abs() < 0.5 { self.goal } else { self.scroll + d * 0.28 };
        self.flip = self.flip.filter(|f| f.1.elapsed().as_millis() < 180);
        let moving = d.abs() >= 0.5 || self.flip.is_some() || self.came.elapsed().as_millis() < 200 || self.list.as_ref().is_some_and(|l| l.since.elapsed().as_millis() < 140) || self.sheet.as_ref().is_some_and(|s| s.since.elapsed().as_millis() < 180);
        self.paper.light(moving)
    }

    fn paint(&mut self) {
        let Some(new) = self.paper.measure() else { return };
        if new {
            self.list = None;
        }
        let moving = self.step();
        let new = self.stale || moving || new;
        if new {
            self.draw();
        }
        self.paper.show(new, moving);
    }

}

/// Runs `f` on the window, then draws it anew. Windows sometimes calls back while we are still asking it for something;
/// such a call is left out, for the page is read again afterwards anyway.
fn with(f: impl FnOnce(&mut Ui) -> Option<Key>) {
    let left = UI.with(|u| u.try_borrow_mut().ok().and_then(|mut u| {
        let u = u.as_mut()?;
        let left = f(u);
        u.dirty();
        left
    }));
    let owner = || UI.with_borrow(|u| u.as_ref().map(|u| u.hwnd)).unwrap_or_default();
    if let Some(Key::Sound(w)) = left && let Some(p) = system::choose_sound(owner()) {
        let c = Config::load();
        w.choose(p, if w == When::Hover { c.hover_volume } else { c.popup_volume });
        UI.with_borrow_mut(|u| u.iter_mut().for_each(|u| { u.refresh(); u.dirty() }));
    }
    if left == Some(Key::Browse) {
        if let Some(p) = system::choose_picture(owner()) {
            UI.with_borrow_mut(|u| u.iter_mut().for_each(|u| {
                let lock = u.page.is_some_and(|p| p.id == "lockscreen");
                u.act(Act::Set(if lock { Key::Do(Do::LockPicture(p.clone())) } else { Key::Picture(p.clone()) }), 0);
                u.dirty();
            }));
        }
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let msg = if msg == WM_LBUTTONDBLCLK { WM_LBUTTONDOWN } else { msg }; // two quick clicks are two clicks here
    let used = |x, y| UI.with(|u| u.try_borrow().ok().and_then(|u| u.as_ref().map(|u| u.list.is_some() || u.at(x, y).is_some_and(|h| matches!(h, Hit::Back | Hit::Min | Hit::Max | Hit::Close)))));
    if let Some(done) = ink::frame(h, msg, wp, lp, (760.0, 480.0), used) {
        return done;
    }
    let text = |u: &Ui, h| match h { Hit::Search => true, Hit::Item(i) => matches!(u.items.get(i), Some(Item::Input(..))), _ => false };
    if ink::beam(h, msg, lp, |x, y| UI.with(|u| u.try_borrow().is_ok_and(|u| u.as_ref().is_some_and(|u| u.at(x, y).is_some_and(|h| text(u, h)))))) {
        return LRESULT(1);
    }
    unsafe {
        match msg {
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                BeginPaint(h, &mut p);
                _ = EndPaint(h, &p); // first, or asking for the next picture would be taken back here
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.paint() });
            }
            BEHIND => {
                ink::heard();
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.look_behind() });
            }
            WM_WINDOWPOSCHANGED => {
                // the glass shows what is behind it, so it changes when the window moves
                let done = DefWindowProcW(h, msg, wp, lp);
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.look_behind() });
                _ = InvalidateRect(Some(h), None, false);
                _ = UpdateWindow(h);
                return done;
            }
            WM_SIZE => with(|_| None),
            WM_ACTIVATE => with(|u| {
                u.active = wp.0 & 0xFFFF != 0;
                if u.active {
                    u.data.load(u.page.map_or("", |p| p.id)); // something may have been uninstalled meanwhile
                    u.refresh();
                }
                None
            }),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, ..Default::default() };
                _ = TrackMouseEvent(&mut t);
                match msg { WM_LBUTTONDOWN => _ = SetCapture(h), WM_LBUTTONUP => _ = ReleaseCapture(), _ => {} }
                let (x, y) = ink::mouse_at(h, lp);
                if msg == WM_MOUSEMOVE && wp.0 & 1 == 0 && UI.with(|u| u.try_borrow().is_ok_and(|u| u.as_ref().is_some_and(|u| u.down.is_some()))) {
                    with(|u| { u.down = None; None }); // the button was let go where we could not see it
                }
                let still = msg == WM_MOUSEMOVE && UI.with(|u| u.try_borrow().is_ok_and(|u| u.as_ref().is_some_and(|u| u.down.is_none() && u.over == u.at(x, y))));
                if !still {
                    with(|u| u.mouse(msg, x, y));
                }
            }
            WM_MOUSELEAVE => with(|u| { u.over = None; None }),
            // our own ReleaseCapture comes with 0, and before the click is carried out
            WM_CAPTURECHANGED if lp.0 != 0 => with(|u| { u.down = None; None }),
            WM_MOUSEWHEEL => with(|u| { u.wheel((wp.0 >> 16) as i16 as f32 / 120.0); None }),
            WM_XBUTTONUP if wp.0 >> 16 == 1 => with(|u| { u.go_back(); None }),
            WM_CHAR => if let Some(c) = char::from_u32(wp.0 as u32) { with(|u| u.letter(c)) },
            WM_KEYDOWN => with(|u| u.key(VIRTUAL_KEY(wp.0 as u16))),
            WM_SYSKEYDOWN if wp.0 == VK_LEFT.0 as usize => with(|u| { u.go_back(); None }),
            WM_TIMER if wp.0 == LOOK => UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.look_behind() }),
            WM_TIMER => UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() {
                u.data.tick();
                let live = u.page.is_some_and(|p| matches!(p.id, "sound" | "batterysaver" | "dateandtime")) || u.data.trial.is_some();
                if live && u.down.is_none() && u.list.is_none() && !IsIconic(h).as_bool() && u.refresh() {
                    u.dirty();
                }
            }),
            panel::DATA | WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, Some(h), panel::DATA, panel::DATA, PM_REMOVE).as_bool() {}
                if update::done() { _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) } // see `run`
                with(|u| {
                    if msg != panel::DATA {
                        u.colours();
                        u.pane.as_mut().map(|p| p.new_wallpaper());
                    }
                    if u.down.is_none() && u.list.is_none() { u.refresh(); }
                    None
                });
                return if msg == panel::DATA { LRESULT(0) } else { DefWindowProcW(h, msg, wp, lp) };
            }
            WM_COPYDATA => {
                // started a second time: that one sends its page here
                let d = &*(lp.0 as *const COPYDATASTRUCT);
                let id = String::from_utf8_lossy(std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize)).into_owned();
                with(|u| { if !id.is_empty() { u.go(&id) } None });
                return LRESULT(1);
            }
            WM_DESTROY => {
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.data.enter(""); if u.data.trial.is_some() { system::drop_mode() } });
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}

pub fn run(id: &str) {
    unsafe {
        if let Ok(open) = FindWindowW(CLASS, None) {
            let d = COPYDATASTRUCT { dwData: 1, cbData: id.len() as u32, lpData: id.as_ptr() as _ };
            SendMessageTimeoutW(open, WM_COPYDATA, WPARAM(0), LPARAM(&d as *const _ as isize), SMTO_ABORTIFHUNG, 1000, None);
            if IsIconic(open).as_bool() {
                _ = ShowWindowAsync(open, SW_RESTORE);
            }
            return win::come_forward(open);
        }
        let pane = Pane::begin(tell);
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let h = ink::create(CLASS, w!("Settings"), Some(wndproc));
        let s = GetDpiForWindow(h) as f32 / 96.0;
        // the dock then shows the name and icon of Settings, and a pinned one leads here
        _ = SHGetPropertyStoreForWindow::<IPropertyStore>(h).and_then(|p| p.SetValue(&PKEY_AppUserModel_ID, &pages::WINDOWS_SETTINGS.into()));
        crate::more::warm_up();
        let mut ui = Ui::new(h, s);
        ui.colours();
        ui.show(pages::find(id).map(|p| p.1), pages::find(id).map_or(0, |p| p.0));
        ui.pane = pane().map_err(|e| win::note(&format!("settings window: {e}"))).ok();
        UI.set(Some(ui));
        ink::place(h, (1200.0, 800.0));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        drop(UI.take()); // while the threads that capture windows still run; at the very end this would wait for ever
        update::finish();
        if update::done() {
            _ = std::process::Command::new(crate::setup::me()).args(["--settings", "squeegee"]).spawn(); // the new version, in our place
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{glass, ink::{FACE, tone}, pane};

    #[test]
    fn lives_through_tiny_sizes() {
        let mut u = window(1200, 800);
        for (w, h) in crate::ink::TINY {
            u.paper.resize(w, h, 1.5);
            u.draw();
        }
    }

    fn window(w: i32, h: i32) -> Ui {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut u = Ui::new(HWND::default(), 1.5);
        u.resize(w * 3 / 2, h * 3 / 2, 1.5);
        u
    }

    fn still(u: &mut Ui) {
        u.came = Instant::now() - std::time::Duration::from_secs(1);
        u.step();
        u.draw();
    }

    /// Up to date there is nothing to press; a new version shows its changes, and nothing below the sheet can be reached.
    #[test]
    fn a_new_version_asks_first() {
        let _alone = update::ALONE.lock();
        let mut u = window(1200, 800);
        update::pretend(Found::Current, Step::Idle);
        u.go("squeegee");
        assert!(matches!(&u.items[0], Item::Card(t, a, _) if t.contains(update::VERSION) && a == "Up to date"));
        still(&mut u);
        assert!(!u.hits.iter().any(|h| h.1 == Hit::Item(0)));
        update::pretend(Found::New(update::example(40)), Step::Idle);
        u.refresh();
        u.click(Hit::Item(0));
        for (w, h) in [(1200, 800), (760, 480), (300, 200), (40, 40)] {
            u.resize(w * 3 / 2, h * 3 / 2, 1.5);
            still(&mut u);
        }
        u.resize(1800, 1200, 1.5);
        still(&mut u);
        let r = u.hits.iter().find(|h| h.1 == Hit::Update).unwrap().0;
        assert_eq!((u.at(r.x + 5.0, r.y + 5.0), u.at(LEFT + 20.0, TOP + 40.0)), (Some(Hit::Update), None));
        for _ in 0..60 { u.wheel(-1.0); u.draw(); }
        let s = u.sheet.as_ref().unwrap();
        assert!(s.first > 40 && s.below == 0);
        update::pretend(Found::New(update::example(40)), Step::Placing);
        for _ in 0..2 { u.go_back(); u.go("sound"); u.key(VK_ESCAPE); }
        assert!(u.sheet.is_some() && u.page.unwrap().id == "squeegee"); // too late to leave
        update::pretend(Found::New(update::example(40)), Step::Idle);
        u.go_back();
        assert!(u.sheet.is_none() && u.page.unwrap().id == "squeegee");
        update::pretend(Found::Current, Step::Idle);
    }

    #[test]
    fn every_page_draws_and_leads_back() {
        for (w, h) in [(1200, 800), (760, 480)] {
            let mut u = window(w, h);
            still(&mut u);
            assert_eq!(u.hits.iter().filter(|h| matches!(h.1, Hit::Tile(_))).count(), ALL.len());
            for (i, c) in ALL.iter().enumerate() {
                u.click(Hit::Tile(i));
                for p in c.pages {
                    if p.id == "bluetooth" { continue } // would look for devices
                    u.click(Hit::Nav(p.id));
                    still(&mut u);
                    assert!(u.page == Some(p) && u.tab == i, "{}", p.id);
                    // everything can be reached: inside the window at the side, or by scrolling
                    for (r, h) in &u.hits {
                        assert!(r.x >= 0.0 && r.x + r.w <= u.size.0 + 0.1, "{} {h:?} {r:?}", p.id);
                        assert!(if h.on_page() { r.y + r.h <= u.tall } else { r.y + r.h <= u.size.1 + 0.1 }, "{} {h:?} {r:?}", p.id);
                    }
                }
            }
            while !u.back.is_empty() { u.go_back() }
            assert!(u.page.is_none());
        }
    }

    #[test]
    fn rows_fold_out_and_a_restart_asks_first() {
        let mut u = window(1200, 800);
        let named = |u: &Ui, n: &str| u.items.iter().position(|i| matches!(i, Item::Entry { name, .. } | Item::Button(name, _) if name == n));
        u.go("network-proxy");
        let i = named(&u, "Address and port").unwrap();
        u.click(Hit::Item(i));
        assert!(u.typing && named(&u, "Save").is_some());
        u.letter('x');
        assert_eq!(u.data.input.text, "x");
        u.click(Hit::Item(i));
        assert!(!u.typing && named(&u, "Save").is_none());
        u.go("recovery");
        let i = named(&u, "Restart now").unwrap();
        u.click(Hit::Item(i));
        assert!(named(&u, "Restart now").is_none() && named(&u, "Restart").is_some());
        let i = named(&u, "Cancel").unwrap();
        u.click(Hit::Item(i));
        assert!(named(&u, "Restart now").is_some());
    }

    /// The mouse meets the slider of a card where it is drawn. Nothing is saved: the setting is only looked at.
    #[test]
    fn cards_can_be_used() {
        for w in [1200, 760] {
            let mut u = window(w, 800);
            u.go("squeegee-glass");
            still(&mut u);
            let i = u.items.iter().position(|i| matches!(i.core(), Item::Slider(..))).unwrap();
            let r = u.hits.iter().find(|h| h.1 == Hit::Item(i)).unwrap().0;
            let Item::Slider(_, v, (from, to), a) = u.items[i].core_mut() else { unreachable!() };
            (*v, *a) = (from.midpoint(*to), Act::Go("squeegee-glass"));
            let (from, to) = (*from, *to);
            let now = |u: &Ui| { let Item::Slider(_, v, ..) = u.items[i].core() else { unreachable!() }; *v };
            u.slide(i, r.x + r.w - 1.0);
            assert_eq!(now(&u), to);
            u.slide(i, r.x + 1.0);
            assert_eq!(now(&u), from);
            u.go("squeegee");
            still(&mut u);
            let named = |u: &Ui, n: &str| u.items.iter().position(|i| matches!(i.core(), Item::Button(t, _) if t == n));
            let i = named(&u, "Reset").unwrap();
            u.click(Hit::Item(i));
            assert!(named(&u, "Cancel") == Some(i) && named(&u, "Yes, reset").is_some()); // two quick clicks do no harm
            u.click(Hit::Item(i));
            assert!(named(&u, "Reset") == Some(i) && named(&u, "Yes, reset").is_none());
        }
    }

    #[test]
    fn keys_search_and_open() {
        let mut u = window(1200, 800);
        still(&mut u);
        "startup".chars().for_each(|c| _ = u.letter(c));
        still(&mut u);
        assert!(u.hits.iter().any(|h| h.1 == Hit::Found(0)));
        u.key(VK_RETURN);
        assert_eq!(u.page.unwrap().id, "startupapps");
        u.go("squeegee");
        still(&mut u);
        let i = u.items.iter().position(|i| matches!(i.core(), Item::Choice(..))).unwrap();
        u.click(Hit::Item(i));
        still(&mut u);
        let r = u.hits.iter().find(|h| h.1 == Hit::Pick(0)).unwrap().0;
        assert_eq!(u.at(r.x + 5.0, r.y + 5.0), Some(Hit::Pick(0)));
        u.key(VK_ESCAPE);
        assert!(u.list.is_none());
    }

    /// Pictures of some pages, to look at: SHOTS=folder PAGES=display,about. BACK=page puts them over a white document,
    /// SKY=1 over made-up colours, for the README. ACROSS and HIGH are the size of the window.
    #[test]
    #[ignore]
    fn pictures() {
        let dir = std::env::var("SHOTS").unwrap();
        let page = std::env::var("BACK").is_ok();
        unsafe { _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let (mut walls, _) = if std::env::var("SKY").is_ok() { pane::sky() } else { pane::wallpaper() };
        let wall = &mut walls[0].1;
        if page {
            let line = win::text("The quick brown fox jumps over the lazy dog and runs into the dark green wood", FACE, 11.0, 400);
            wall.px.fill(0xFFFFFFFF);
            for i in 0..80 { wall.mask(&line, 40 + (i * 37) % 500, 12 + i * 13, [0; 3]) }
        }
        let mut glass = Pane::new(|| {}, (walls, None)).unwrap();
        for id in std::env::var("PAGES").unwrap().split(',') {
            let mut u = { let n = |k: &str, or| std::env::var(k).map_or(or, |v| v.parse().unwrap()); window(n("ACROSS", 1200), n("HIGH", 800)) };
            u.colours();
            if std::env::var("LIGHT").is_ok() {
                *glass::PAINT.lock().unwrap() = [None, None];
                u.tone = tone(true);
            }
            let t = Instant::now();
            u.go(id);
            if let Ok(q) = std::env::var("FIND") { q.chars().for_each(|c| _ = u.letter(c)) }
            let read = t.elapsed();
            still(&mut u);
            std::thread::sleep(std::time::Duration::from_millis(700));
            u.refresh();
            if let Ok(s) = std::env::var("NEWS") {
                update::pretend(Found::New(update::example(5)), match s.as_str() { "load" => Step::Loading(42), "bad" => Step::Failed("the file did not arrive as it was published".into()), _ => Step::Idle });
                u.refresh();
                if s != "page" { u.click(Hit::Item(0)); u.sheet.as_mut().unwrap().since -= std::time::Duration::from_secs(1) }
            }
            if std::env::var("OPEN").is_ok() {
                let i = u.items.iter().position(|i| matches!(i.core(), Item::Choice(..))).unwrap();
                u.click(Hit::Item(i));
                u.list.as_mut().unwrap().since -= std::time::Duration::from_secs(1);
            }
            if let Some(h) = u.hits.iter().find(|h| h.1 == Hit::Tile(1) || matches!(h.1, Hit::Nav(_))).copied() { u.glow.push((h.1, 1.0)) }
            let best = (0..20).map(|_| { let t = Instant::now(); u.draw(); t.elapsed() }).min().unwrap();
            println!("{id}: read {read:?}, drawn {best:?}");
            let size = (u.img.w + 48, u.img.h + 48);
            let shot = glass.picture(&u.shape((380, 149), size, 24.0), &u.img);
            u.img = Image { w: size.0, h: size.1, px: vec![if page { 0xFFFFFFFF } else { 0xFF303038 }; (size.0 * size.1) as usize] };
            u.img.draw(&shot, size.0 as f32 / 2.0, size.1 as f32 / 2.0, size.0 as f32);
            let mut b: Vec<u8> = [u.img.w as u32, u.img.h as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
            b.extend(u.img.px.iter().flat_map(|p| p.to_le_bytes()));
            std::fs::write(format!("{dir}/page-{}.raw", if id.is_empty() { "home" } else { id }), b).unwrap();
        }
    }
}
