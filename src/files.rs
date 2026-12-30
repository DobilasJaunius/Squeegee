//! Our file browser, all of glass. A process of its own like Settings, one for each window. Reading folders, searching and
//! making thumbnails happen on threads; what is done to files is done by the shell of Windows (its menus, its copying,
//! its Recycle Bin), so programs that add to those are there too.
use crate::config::Config;
use crate::field::Field;
use crate::glass::{Image, Rect};
use crate::ink::{self, BEHIND, Ink, LOOK, RADIUS, RED, mix, rect, tell, within};
use crate::pane::Pane;
use crate::shell::{self, Do};
use crate::{panel, system, win};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const CLASS: PCWSTR = if option_env!("SQUEEGEE_TRY").is_some() { w!("SqueegeeFilesTry") } else { w!("SqueegeeFiles") };
/// File Explorer in the list of apps. The dock then shows its name and icon, and a pinned one leads here.
pub const WINDOWS_FILES: &str = "Microsoft.Windows.Explorer";
pub const CHANGED: u32 = WM_APP + 60; // something in the folder is different
const RELOAD: usize = 7;
const EDGE: f32 = 10.0;
const NAV: f32 = 226.0;
const LEFT: f32 = NAV + 18.0;
const ROW: f32 = 34.0;
const CELL: (f32, f32) = (116.0, 126.0);
const HEADS: [(&str, f32); 4] = [("Name", 0.0), ("Date modified", 150.0), ("Type", 160.0), ("Size", 90.0)];
const TOOLS: [(char, &str); 7] = [('\u{E8F4}', "New folder"), ('\u{E8C6}', "Cut"), ('\u{E8C8}', "Copy"), ('\u{E77F}', "Paste"), ('\u{E8AC}', "Rename"), ('\u{E74D}', "Delete"), ('\u{E718}', "Pin")];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit { Close, Max, Min, Tab(usize), Shut(usize), More, Back, Ahead, Up, Address, Crumb(usize), Search, Clear, Tool(usize), Grid(bool), Head(usize), Item(usize), Place(usize), Pins, Name, Empty, Bar }

#[derive(Clone, Default, Debug)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    pub time: i64,
    pub attr: u32,
    pub kind: Arc<str>, // what Windows calls this type, or in search results the folder it is in
    pub disk: Option<(u64, u64)>, // used and all of a drive
    order: HSTRING,
    on: bool,
}

#[derive(Default)]
struct Tab {
    path: String, // empty: the start page with places and drives
    back: Vec<String>,
    ahead: Vec<String>,
    items: Vec<Entry>, // in the order they are shown
    caret: usize,
    anchor: usize, // where a selection with Shift begins
    scroll: f32,
    goal: f32,
    sort: (usize, bool), // column, and whether it is turned around
    query: Field,
    serial: u32, // of the last reading that was asked for
    read: Option<Result<(), String>>,
    since: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Focus { List, Search, Address, Name }

enum News { Folder(u32, Result<Vec<Entry>, String>), Found(u32, Vec<Entry>, bool), Picture((String, i32), Option<Arc<Image>>), Places(Vec<Entry>), Told(String) }

static NEWS: Mutex<Vec<News>> = Mutex::new(vec![]);
static SERIAL: AtomicU32 = AtomicU32::new(0);
static SEARCH: AtomicU32 = AtomicU32::new(0); // the search that still counts

struct Wish { key: (String, i32), path: String, thumb: bool }
static WISHES: (Mutex<Vec<Wish>>, Condvar) = (Mutex::new(vec![]), Condvar::new());

fn send(n: News) {
    NEWS.lock().unwrap().push(n);
    panel::poke();
}

/// A few words for the line at the bottom.
pub fn told(t: String) {
    send(News::Told(t));
}

/// Something was pinned, moved or taken away.
pub fn pins_changed() {
    std::thread::spawn(|| { unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) }; send(News::Places(places())) });
}

// ---- how a folder is shown

/// Chosen in a folder, it stays with that folder. The others look as Settings say.
#[derive(Clone, Copy, PartialEq, Debug)]
struct View { grid: bool, zoom: f32, sort: (usize, bool) }

fn views_file() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-views.txt")
}

/// One folder a line. ponytail: by its path, so one that is moved or renamed begins anew.
fn views(text: &str) -> Vec<(String, View)> {
    text.lines().filter_map(|l| {
        let p: Vec<&str> = l.splitn(5, '\t').collect();
        let [grid, zoom, by, down, path] = p[..] else { return None };
        Some((path.to_string(), View { grid: grid == "1", zoom: (zoom.parse::<i32>().ok()? as f32 / 100.0).clamp(0.5, 3.4), sort: (by.parse().ok().filter(|b| *b < HEADS.len())?, down == "1") }))
    }).collect()
}

fn view_of(path: &str) -> View {
    let own = views(&std::fs::read_to_string(views_file()).unwrap_or_default()).into_iter().find(|v| v.0.to_lowercase() == path.to_lowercase());
    own.map_or_else(|| { let c = Config::load(); View { grid: c.grid == 1, zoom: c.view_zoom as f32 / 100.0, sort: (0, false) } }, |v| v.1)
}

fn keep_view(path: &str, v: View) {
    let mut all = views(&std::fs::read_to_string(views_file()).unwrap_or_default());
    all.retain(|o| o.0.to_lowercase() != path.to_lowercase());
    all.push((path.into(), v));
    let text: String = all.iter().map(|(p, v)| format!("{}\t{}\t{}\t{}\t{p}\n", v.grid as i32, (v.zoom * 100.0).round(), v.sort.0, v.sort.1 as i32)).collect();
    if let Err(e) = std::fs::write(views_file(), text) { win::note(&format!("could not save how a folder is shown: {e}")) }
}

/// How many folders have a view of their own.
pub fn own_views() -> usize {
    views(&std::fs::read_to_string(views_file()).unwrap_or_default()).len()
}

pub fn forget_views() {
    _ = std::fs::remove_file(views_file());
}

// ---- reading

fn hidden_too() -> bool {
    system::reg::number(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "Hidden") == Some(1)
}

fn endings_hidden() -> bool {
    system::reg::number(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "HideFileExt") != Some(0)
}

fn ending(name: &str) -> String {
    Path::new(name).extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase())
}

/// What Windows calls a type of file.
fn kind_of(name: &str, dir: bool, known: &mut HashMap<String, Arc<str>>) -> Arc<str> {
    let key = if dir { "\\".into() } else { ending(name) };
    known.entry(key.clone()).or_insert_with(|| {
        let mut i = SHFILEINFOW::default();
        let file = if dir { "x".into() } else { format!("x.{key}") };
        unsafe { SHGetFileInfoW(&HSTRING::from(file), if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL }, Some(&mut i), size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES) };
        String::from_utf16_lossy(&i.szTypeName).trim_end_matches('\0').into()
    }).clone()
}

fn entry(d: &std::fs::DirEntry, known: &mut HashMap<String, Arc<str>>) -> Option<Entry> {
    let (m, name) = (d.metadata().ok()?, d.file_name().to_string_lossy().into_owned());
    let dir = m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0; // also a link to a folder
    Some(Entry { path: d.path().to_string_lossy().into_owned(), dir, size: m.file_size(), time: m.last_write_time() as i64, attr: m.file_attributes(), kind: kind_of(&name, dir, known), order: HSTRING::from(&name), name, ..Default::default() })
}

fn shown(e: &Entry, all: bool) -> bool {
    all && e.attr & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0 != (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0 || e.attr & FILE_ATTRIBUTE_HIDDEN.0 == 0
}

fn read(path: &str) -> Result<Vec<Entry>, String> {
    if path.is_empty() {
        return Ok(places());
    }
    let mut known = HashMap::new();
    let all = hidden_too();
    let d = std::fs::read_dir(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "You do not have permission to open this folder.".into(),
        std::io::ErrorKind::NotFound => "This folder is not there any more.".into(),
        _ => e.to_string(),
    })?;
    Ok(d.flatten().filter_map(|d| entry(&d, &mut known)).filter(|e| shown(e, all)).collect())
}

/// Pinned folders and drives.
fn places() -> Vec<Entry> {
    let mut v = shell::pinned();
    for (root, name, room) in system::drives_of(&[2, 3, 4, 5]).into_iter().map(|d| (d.root, d.name, (d.used, d.total))) {
        v.push(Entry { order: HSTRING::from(&name), name, path: root, dir: true, disk: Some(room), ..Default::default() });
    }
    v
}

pub fn place(name: String, path: String) -> Entry {
    Entry { order: HSTRING::from(&name), name, path, dir: true, attr: FILE_ATTRIBUTE_READONLY.0, ..Default::default() }
}

/// Files and folders below `path` with all the words in their name, the nearest first.
fn search(path: String, words: String, serial: u32) {
    let words: Vec<String> = words.to_lowercase().split_whitespace().map(String::from).collect();
    let root = path.clone();
    let mut todo: VecDeque<String> = if path.is_empty() { system::drives().into_iter().map(|d| d.root).collect() } else { [path].into() };
    let (mut known, mut found, mut n, all, mut told) = (HashMap::new(), vec![], 0, hidden_too(), Instant::now());
    while let Some(dir) = todo.pop_front() {
        let Ok(d) = std::fs::read_dir(&dir) else { continue };
        let below = dir[root.len()..].trim_start_matches('\\'); // only what comes after the folder that is searched
        let folder: Arc<str> = if below.is_empty() { title(&dir) } else { below.into() }.into();
        for d in d.flatten() {
            let name = d.file_name().to_string_lossy().to_lowercase();
            let fits = words.iter().all(|w| name.contains(w));
            let dir = d.file_type().is_ok_and(|t| t.is_dir()); // not through links, those can lead in a circle
            if !fits && !dir {
                continue;
            }
            let Some(mut e) = entry(&d, &mut known).filter(|e| shown(e, all)) else { continue };
            if dir { todo.push_back(e.path.clone()) }
            if fits {
                e.kind = folder.clone();
                found.push(e);
                n += 1;
            }
        }
        if SEARCH.load(Relaxed) != serial {
            return;
        }
        if n >= 5000 { break } // ponytail: nobody reads more, a longer name finds less
        if !found.is_empty() && told.elapsed().as_millis() > 120 {
            send(News::Found(serial, std::mem::take(&mut found), false));
            told = Instant::now();
        }
    }
    send(News::Found(serial, found, true));
}

/// Makes icons and thumbnails, the ones that are in sight.
fn painter() {
    unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    loop {
        let mut w = WISHES.0.lock().unwrap();
        while w.is_empty() { w = WISHES.1.wait(w).unwrap() }
        let Wish { key, path, thumb } = w.remove(0);
        drop(w);
        let (size, mut img) = (key.1, None);
        if thumb && let Some(mut i) = win::thumbnail(&path, size) {
            if i.w == size || i.h == size { i.round_corners(size as f32 * 0.06) }
            img = Some(i);
        }
        let img = img.or_else(|| win::icon(&path, size)).map(Arc::new);
        send(News::Picture(key, img));
    }
}

fn sort(all: &mut [Entry], (by, down): (usize, bool)) {
    all.sort_by(|a, b| {
        let name = || unsafe { StrCmpLogicalW(&a.order, &b.order) }.cmp(&0);
        let o = match by { 1 => b.time.cmp(&a.time), 2 => a.kind.cmp(&b.kind), 3 => b.size.cmp(&a.size), _ => name() };
        let o = if down { o.reverse() } else { o };
        b.dir.cmp(&a.dir).then(o).then_with(name)
    });
}

// ---- paths and words

/// The folders on the way to this one, by name and path, the start page first.
fn crumbs(path: &str) -> Vec<(String, String)> {
    let mut v = vec![("Home".to_string(), String::new())];
    let (mut at, rest) = match path.strip_prefix(r"\\") {
        Some(p) => { // \\server\share is one thing
            let end = p.match_indices('\\').nth(1).map_or(path.len(), |i| i.0 + 2);
            v.push((path[..end].into(), path[..end].into()));
            (path[..end].to_string(), &path[end..])
        }
        None => (String::new(), path),
    };
    for part in rest.split('\\').filter(|p| !p.is_empty()) {
        at = if at.is_empty() { format!("{part}\\") } else { format!("{}\\{part}", at.trim_end_matches('\\')) };
        v.push((part.into(), at.clone()));
    }
    v
}

fn parent(path: &str) -> Option<String> {
    let mut c = crumbs(path);
    c.pop();
    c.pop().map(|c| c.1)
}

/// Something typed or handed over, as a path: with %NAMES% filled in and no quotes or slashes too many.
pub fn tidy(text: &str) -> String {
    let mut t = text.trim().trim_matches('"').replace('/', "\\");
    while let Some((a, b)) = t.find('%').and_then(|a| Some((a, a + 1 + t[a + 1..].find('%')?))) {
        let Ok(v) = std::env::var(&t[a + 1..b]) else { break };
        t.replace_range(a..=b, &v);
    }
    let t = if t.len() > 3 { t.trim_end_matches('\\') } else { &t };
    if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.into() }
}

fn title(path: &str) -> String {
    crumbs(path).pop().map_or(String::new(), |c| c.0)
}

fn when(t: i64) -> String {
    let f = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut u, mut l, mut a, mut b) = (SYSTEMTIME::default(), SYSTEMTIME::default(), [0u16; 40], [0u16; 40]);
    unsafe {
        if t == 0 || FileTimeToSystemTime(&f, &mut u).is_err() || SystemTimeToTzSpecificLocalTime(None, &u, &mut l).is_err() {
            return String::new();
        }
        let n = GetDateFormatEx(None, DATE_SHORTDATE, Some(&l), None, Some(&mut a), None).max(1) as usize - 1;
        let m = GetTimeFormatEx(None, TIME_NOSECONDS, Some(&l), None, Some(&mut b)).max(1) as usize - 1;
        format!("{} {}", String::from_utf16_lossy(&a[..n]), String::from_utf16_lossy(&b[..m]))
    }
}

fn weigh(b: u64) -> String {
    match b {
        b if b < 1024 => format!("{b} B"),
        b if b < 1 << 20 => format!("{} KB", b.div_ceil(1024)),
        b if b < 10 << 20 => format!("{:.1} MB", b as f64 / 1048576.0),
        b => system::size(b),
    }
}

struct Ui {
    paper: Ink<Hit>,
    tabs: Vec<Tab>,
    at: usize,
    places: Vec<Entry>,
    grid: bool,
    bare: bool, // names without their endings
    focus: Focus,
    address: Field,
    name: Field, // the new name of the item at the caret
    pics: HashMap<(String, i32), Option<Arc<Image>>>,
    wishes: Vec<Wish>,
    halves: HashMap<String, (String, String)>, // names on two lines
    band: Option<((f32, f32), (f32, f32), Vec<bool>)>, // the selection being drawn, in the list, and what was chosen before
    press: Option<(usize, (f32, f32))>, // an item the mouse went down on, and may be dragged
    drag: f32,
    typed: (String, Option<Instant>), // letters that jump to a name
    want: Option<(String, Option<HashSet<String>>, Instant)>, // to choose when it is there; with what was there before: anything new, to be named
    cut: (Vec<String>, u32), // shown weaker while they are on the clipboard
    watch: u32,
    came: Instant,
    zoom: (f32, f32), // how large things are, and how large they are going to be
    hold: (usize, f32), // the item that stays where it is meanwhile, and where that is
    old: Vec<i32>, // sizes of the pictures from before
    order: bool, // pinned places were moved
    told: Option<(String, Instant)>,
}

impl std::ops::Deref for Ui {
    type Target = Ink<Hit>;
    fn deref(&self) -> &Ink<Hit> { &self.paper }
}

impl std::ops::DerefMut for Ui {
    fn deref_mut(&mut self) -> &mut Ink<Hit> { &mut self.paper }
}

thread_local!(static UI: RefCell<Option<Ui>> = const { RefCell::new(None) });

impl Ui {
    fn new(hwnd: HWND, scale: f32) -> Self {
        let View { grid, zoom, .. } = view_of("");
        Ui { paper: Ink::new(hwnd, scale), tabs: vec![Tab::default()], at: 0, places: vec![], grid, bare: endings_hidden(), focus: Focus::List, address: Field::default(), name: Field::default(),
            pics: HashMap::new(), wishes: vec![], halves: HashMap::new(), band: None, press: None, drag: 0.0, typed: (String::new(), None), want: None, cut: (vec![], 0), watch: 0, came: Instant::now(), zoom: (zoom, zoom), hold: (0, 0.0), old: vec![], order: false, told: None }
    }

    fn tab(&mut self) -> &mut Tab { &mut self.tabs[self.at] }
    fn now(&self) -> &Tab { &self.tabs[self.at] }
    fn home(&self) -> bool { self.now().path.is_empty() && self.now().query.is_empty() }
    /// Pictures instead of lines, always on the start page.
    fn wide_view(&self) -> bool { self.grid || self.home() }

    // ---- going places

    fn go(&mut self, path: &str) {
        let path = tidy(path);
        let t = self.tab();
        if t.path != path {
            let old = std::mem::replace(&mut t.path, path);
            t.back.push(old);
            t.ahead.clear();
        }
        self.enter();
    }

    fn back(&mut self, ahead: bool) {
        let t = self.tab();
        let Some(to) = (if ahead { &mut t.ahead } else { &mut t.back }).pop() else { return };
        let old = std::mem::replace(&mut t.path, to);
        if ahead { &mut t.back } else { &mut t.ahead }.push(old.clone());
        self.enter();
        self.want = Some((old, None, Instant::now())); // where one came from is chosen
    }

    fn up(&mut self) {
        if let Some(p) = parent(&self.now().path) {
            let old = self.now().path.clone();
            self.go(&p);
            self.want = Some((old, None, Instant::now()));
        }
    }

    /// The path of this tab is new.
    fn enter(&mut self) {
        SEARCH.store(0, Relaxed);
        let t = self.tab();
        (t.items, t.caret, t.anchor, t.scroll, t.goal, t.read) = (vec![], 0, 0, 0.0, 0.0, None);
        t.query.clear();
        self.focus = Focus::List;
        self.load();
        self.shown();
    }

    /// Another tab or folder is in sight.
    fn shown(&mut self) {
        let (path, h) = (self.now().path.clone(), self.hwnd);
        self.watch = shell::watch(h, self.watch, &path);
        if !h.is_invalid() { unsafe { _ = SetWindowTextW(h, &HSTRING::from(title(&path))) } }
        (self.band, self.press) = (None, None);
        self.look();
        self.came = Instant::now();
    }

    /// Shows the folder the way it is meant to be shown.
    fn look(&mut self) {
        let v = view_of(&self.now().path);
        (self.grid, self.zoom) = (v.grid, (v.zoom, v.zoom));
        let t = self.tab();
        if t.query.is_empty() && t.sort != v.sort {
            t.sort = v.sort;
            if !t.path.is_empty() { sort(&mut t.items, v.sort) }
        }
    }

    /// Something about the view was changed by hand. What is done to the results of a search is over with the search.
    fn keep(&self) -> bool {
        let t = self.now();
        let folder = !t.path.is_empty() && t.query.is_empty();
        if folder { keep_view(&t.path, View { grid: self.grid, zoom: self.zoom.1, sort: t.sort }) }
        folder
    }

    fn load(&mut self) {
        let serial = SERIAL.fetch_add(1, Relaxed) + 1;
        let t = self.tab();
        (t.serial, t.since) = (serial, Some(Instant::now()));
        let (path, q) = (t.path.clone(), t.query.text.trim().to_string());
        if q.is_empty() {
            std::thread::spawn(move || { unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) }; send(News::Folder(serial, read(&path))) });
        } else {
            SEARCH.store(serial, Relaxed);
            std::thread::spawn(move || search(path, q, serial));
        }
    }

    /// The words in the search are different.
    fn find(&mut self) {
        SEARCH.store(0, Relaxed);
        let t = self.tab();
        (t.items, t.caret, t.anchor, t.scroll, t.goal, t.read) = (vec![], 0, 0, 0.0, 0.0, None);
        if t.query.is_empty() { self.look() }
        self.load();
    }

    fn open_tab(&mut self, path: &str) {
        self.at += 1;
        self.tabs.insert(self.at, Tab { path: tidy(path), ..Default::default() });
        self.enter();
    }

    /// True if it was the last one.
    fn shut_tab(&mut self, i: usize) -> bool {
        if self.tabs.len() == 1 { return true }
        self.tabs.remove(i);
        if self.at > i || self.at == self.tabs.len() { self.at -= 1 }
        self.focus = Focus::List;
        self.load(); // it may have changed meanwhile
        self.shown();
        false
    }

    fn turn(&mut self, i: usize) {
        if i != self.at {
            self.at = i;
            self.focus = Focus::List;
            self.load();
            self.shown();
        }
    }

    /// Takes over what the threads have found.
    fn news(&mut self) {
        for n in std::mem::take(&mut *NEWS.lock().unwrap()) {
            match n {
                News::Places(p) => {
                    self.places = p;
                    if self.home() && self.now().read.is_some() { self.load() }
                }
                News::Told(t) => self.told = Some((t, Instant::now())),
                News::Picture(key, img) => {
                    if self.pics.values().flatten().map(|i| i.px.len()).sum::<usize>() > 25 << 20 { self.pics.clear() } // 100 MB
                    self.pics.insert(key, img);
                }
                News::Folder(serial, found) => {
                    let Some(i) = self.tabs.iter().position(|t| t.serial == serial) else { continue };
                    let new = self.tabs[i].read.is_none();
                    if new && i == self.at { self.came = Instant::now() }
                    let t = &mut self.tabs[i];
                    t.read = Some(found.as_ref().map(|_| ()).map_err(|e| e.clone()));
                    let old = std::mem::replace(&mut t.items, found.unwrap_or_default());
                    let (on, caret): (HashSet<String>, _) = (old.iter().filter(|e| e.on).map(|e| e.path.clone()).collect(), old.get(t.caret).map(|e| e.path.clone()));
                    if !t.path.is_empty() { sort(&mut t.items, t.sort) }
                    t.items.iter_mut().for_each(|e| e.on = on.contains(&e.path));
                    t.caret = caret.and_then(|c| t.items.iter().position(|e| e.path == c)).unwrap_or(t.caret).min(t.items.len().saturating_sub(1));
                    t.anchor = t.caret;
                    if self.focus == Focus::Name && !self.now().items.get(self.now().caret).is_some_and(|e| e.on) { self.focus = Focus::List }
                    if i == self.at { self.wanted() }
                }
                News::Found(serial, found, done) => {
                    let Some(t) = self.tabs.iter_mut().find(|t| t.serial == serial) else { continue };
                    let caret = t.items.get(t.caret).map(|e| e.path.clone());
                    t.items.extend(found);
                    sort(&mut t.items, t.sort);
                    t.caret = caret.and_then(|c| t.items.iter().position(|e| e.path == c)).unwrap_or(0);
                    if done { t.read = Some(Ok(())) }
                }
            }
        }
    }

    /// Chooses what was waited for, if it has come.
    fn wanted(&mut self) {
        let Some((path, before, since)) = &self.want else { return };
        let (name, made) = (before.is_some(), path == "new");
        let at = match before {
            None => self.now().items.iter().position(|e| e.path.eq_ignore_ascii_case(path)),
            Some(b) => { let mut n = self.now().items.iter().enumerate().filter(|e| !b.contains(&e.1.path)); n.next().filter(|_| n.next().is_none()).map(|e| e.0) }
        };
        let late = since.elapsed().as_secs() > 8;
        if let Some(i) = at {
            self.pick(i, false, false);
            self.reveal(i);
            if made { crate::undo::record(vec![crate::undo::Act { kind: 'N', from: String::new(), to: self.now().items[i].path.clone() }]) } // by the New menu
            if name { self.rename() }
        }
        if at.is_some() || late { self.want = None }
    }

    // ---- choosing

    fn chosen(&self) -> Vec<String> {
        self.now().items.iter().filter(|e| e.on).map(|e| e.path.clone()).collect()
    }

    fn pick(&mut self, i: usize, ctrl: bool, shift: bool) {
        let t = self.tab();
        if i >= t.items.len() { return }
        if shift {
            let (a, b) = (t.anchor.min(i), t.anchor.max(i));
            t.items.iter_mut().enumerate().for_each(|(n, e)| e.on = (a..=b).contains(&n) || (ctrl && e.on));
        } else {
            if ctrl { t.items[i].on ^= true } else { t.items.iter_mut().enumerate().for_each(|(n, e)| e.on = n == i) }
            t.anchor = i;
        }
        t.caret = i;
    }

    fn rename(&mut self) {
        let t = self.now();
        let Some(e) = t.items.get(t.caret).filter(|e| e.on && e.disk.is_none() && !self.home()) else { return };
        let stem = if e.dir { e.name.chars().count() } else { e.name.rfind('.').filter(|i| *i > 0).map_or(e.name.chars().count(), |i| e.name[..i].chars().count()) };
        self.name = Field { text: e.name.clone(), caret: stem, mark: 0, before: vec![] };
        self.focus = Focus::Name;
        self.reveal(self.now().caret);
    }

    fn reveal(&mut self, i: usize) {
        let (r, room) = (self.spot(i), self.room());
        self.tab().goal = self.now().goal.clamp((r.y + r.h + 10.0 - room).max(0.0), (r.y - 6.0).max(0.0));
    }

    // ---- where things are

    fn top(&self) -> f32 { if self.wide_view() { 138.0 } else { 166.0 } }
    fn room(&self) -> f32 { self.size.1 - 40.0 - self.top() }
    fn across(&self) -> usize { (((self.size.0 - LEFT - 14.0) / self.cell().0) as usize).max(1) }
    fn cell(&self) -> (f32, f32) { if self.home() { (212.0, 72.0) } else { let more = 76.0 * (self.zoom.0 - 1.0); (CELL.0 + more, CELL.1 + more) } }
    /// How large lines are; they need less than pictures do.
    fn high(&self) -> f32 { self.zoom.0.clamp(0.75, 2.2) }
    fn row(&self) -> f32 { ROW * self.high() }

    /// Place in the list, which begins at 0.
    fn spot(&self, i: usize) -> Rect {
        if !self.wide_view() {
            return rect(LEFT - 8.0, i as f32 * self.row() + 4.0, self.size.0 - LEFT - 6.0, self.row());
        }
        let ((w, h), n) = (self.cell(), self.across());
        // on the start page the drives begin on a line of their own, below their heading
        let first = if self.home() { self.now().items.iter().position(|e| e.disk.is_some()).unwrap_or(usize::MAX) } else { usize::MAX };
        let (i, down) = if i >= first { (i - first, first.div_ceil(n) as f32 * h + 42.0) } else { (i, 0.0) };
        rect(LEFT - 6.0 + (i % n) as f32 * w, (i / n) as f32 * h + 4.0 + down + if self.home() { 30.0 } else { 0.0 }, w - 6.0, h - 6.0)
    }

    fn last(&self) -> f32 {
        let n = self.now().items.len();
        if n == 0 { 0.0 } else { let r = self.spot(n - 1); (r.y + r.h + 16.0 - self.room()).max(0.0) }
    }

    fn column(&self, i: usize) -> f32 {
        self.size.0 - 26.0 - HEADS[i..].iter().map(|h| h.1).sum::<f32>()
    }

    fn thumb(&self) -> Option<Rect> {
        let (last, room) = (self.last(), self.room());
        (last > 0.0).then(|| {
            let h = (room * room / (last + room)).max(32.0);
            rect(self.size.0 - 14.0, self.top() + (room - h) * (self.now().scroll / last).clamp(0.0, 1.0), 14.0, h)
        })
    }

    // ---- drawing

    /// The icon or thumbnail, if it is there already. If not it is asked for.
    fn face(&mut self, e: &Entry, px: i32, thumbs: bool) -> Option<Arc<Image>> {
        self.face_of(e, px, thumbs).map(|f| f.0)
    }

    /// With the size it was made for, which is another one while a new size is on its way.
    fn face_of(&mut self, e: &Entry, px: i32, thumbs: bool) -> Option<(Arc<Image>, i32)> {
        let end = ending(&e.name);
        let here = e.attr & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS).0 == 0; // else looking at it would download it
        let own = if e.dir { e.disk.is_some() || e.attr & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM).0 != 0 } else { matches!(end.as_str(), "exe" | "lnk" | "ico" | "url" | "appref-ms" | "cur" | "msc" | "scr" | "") };
        let thumb = thumbs && !e.dir && here && !own;
        let key = if thumb { format!("t{} {}", e.time, e.path) } else if own { format!("p{}", e.path) } else if e.dir { "\\".into() } else { end.clone() };
        let key = (key, px);
        if let Some(p) = self.pics.get(&key) {
            return p.clone().map(|p| (p, px));
        }
        let common = if e.dir { "\\".to_string() } else { end };
        if !self.wishes.iter().any(|w| w.key == key) { self.wishes.push(Wish { key: key.clone(), path: e.path.clone(), thumb }) }
        let sizes = || self.old.iter().rev().copied().filter(|o| *o != px);
        let have = |k: &str, px: i32| self.pics.get(&(k.to_string(), px)).cloned().flatten().map(|p| (p, px));
        sizes().find_map(|o| have(&key.0, o)).or_else(|| have(&common, px)).or_else(|| sizes().find_map(|o| have(&common, o)))
    }

    fn label(&self, e: &Entry) -> String {
        match e.name.rfind('.') { Some(i) if i > 0 && !e.dir && (self.bare || e.name.to_lowercase().ends_with(".lnk")) => e.name[..i].into(), _ => e.name.clone() }
    }

    fn button(&mut self, r: Rect, g: char, h: Hit, can: bool) {
        let down = can && self.paper.hit(r, h).1;
        let lit = if can { self.lit(h) } else { 0.0 };
        self.paper.fill(r, r.h / 2.0, self.tone.ink, 34.0 * lit + if down { 20.0 } else { 0.0 });
        let k = self.tone;
        self.paper.glyph(g, r.x + r.w / 2.0, r.y + r.h / 2.0, 15.0, if can { k.text } else { mix(k.grey, crate::glass::opposite(k.ink), 0.45) });
    }

    fn draw(&mut self) {
        self.paper.clear();
        self.wishes.clear();
        self.paper.arrived = (self.came.elapsed().as_secs_f32() / 0.14).min(1.0);
        self.list();
        self.side();
        self.head();
        self.paper.caption(Hit::Close, Hit::Max, Hit::Min);
        let mut w = WISHES.0.lock().unwrap();
        *w = std::mem::take(&mut self.wishes);
        WISHES.1.notify_all();
    }

    fn side(&mut self) {
        let (k, h) = (self.tone, self.size.1);
        self.paper.clip = (0.0, 1e5);
        self.paper.tile(rect(EDGE, EDGE, NAV - EDGE, h - 2.0 * EDGE), RADIUS - EDGE, 16.0);
        self.paper.say("Files", 28.0, 30.5, 13.0, 600, if self.active { k.text } else { k.grey }, 160.0);
        let places = std::mem::take(&mut self.places);
        let here = self.now().path.clone();
        self.paper.hit(rect(EDGE, 50.0, NAV - EDGE, h - EDGE - 50.0), Hit::Pins);
        let mut y = 54.0;
        let row = |s: &mut Self, y: f32, high: f32, hit: Hit, on: bool| {
            let r = rect(EDGE + 6.0, y, NAV - EDGE - 12.0, high);
            let down = s.paper.hit(r, hit).1;
            let lit = s.lit(hit);
            if on { s.paper.tile(r, 11.0, 46.0 + 14.0 * lit) } else { s.paper.fill(r, 11.0, k.ink, 28.0 * lit + if down { 16.0 } else { 0.0 }) }
            r
        };
        let r = row(self, y, 32.0, Hit::Place(usize::MAX), here.is_empty());
        self.paper.glyph('\u{E80F}', r.x + 19.0, r.y + 16.0, 15.0, k.text);
        self.paper.say("Home", r.x + 38.0, r.y + 15.5, 13.5, if here.is_empty() { 600 } else { 400 }, k.text, 150.0);
        y += 42.0;
        let lit = if self.over == Some(Hit::Pins) && self.band.is_none() { k.text } else { k.grey };
        self.paper.say("Quick access", 28.0, y + 8.0, 12.0, 600, lit, 160.0);
        y += 22.0;
        let drives = places.iter().filter(|p| p.disk.is_some()).count();
        let room = ((h - y - 24.0 - drives as f32 * 46.0) / 32.0).max(0.0) as usize; // a low window shows fewer of the pinned ones
        let px = (18.0 * self.scale).round() as i32;
        let skip = places.len() - drives;
        for (i, p) in places.iter().enumerate().filter(|(i, _)| *i < room || *i >= skip) {
            if i == skip { y += 10.0 }
            let (on, s) = (here.eq_ignore_ascii_case(&p.path), self.scale);
            let r = row(self, y, if p.disk.is_some() { 44.0 } else { 31.0 }, Hit::Place(i), on);
            if let Some(img) = self.face(p, px, false) { self.paper.img.draw(&img, (r.x + 19.0) * s, (r.y + r.h / 2.0) * s, 18.0 * s) }
            let mid = if p.disk.is_some() { r.y + 15.5 } else { r.y + 15.0 };
            self.paper.say(&p.name, r.x + 38.0, mid, 13.5, if on { 600 } else { 400 }, k.text, r.w - 48.0);
            if let Some(d) = p.disk { self.room_bar(rect(r.x + 38.0, r.y + 30.0, r.w - 52.0, 4.0), d) }
            y += r.h + 1.0;
        }
        self.places = places;
    }

    fn room_bar(&mut self, r: Rect, (used, all): (u64, u64)) {
        if all == 0 { return }
        let part = used as f32 / all as f32;
        self.paper.fill(r, r.h / 2.0, self.tone.ink, 46.0);
        self.paper.fill(rect(r.x, r.y, (r.w * part).max(r.h), r.h), r.h / 2.0, if part > 0.9 { RED } else { self.tone.accent }, 220.0);
    }

    /// What stays in place: tabs, the way here, search, buttons and columns.
    fn head(&mut self) {
        let (k, w) = (self.tone, self.size.0);
        self.paper.clip = (0.0, 1e5);
        let names: Vec<String> = self.tabs.iter().map(|t| title(&t.path)).collect();
        let each = ((w - LEFT - 180.0) / names.len() as f32).clamp(56.0, 190.0);
        for (i, name) in names.iter().enumerate() {
            let (r, on) = (rect(LEFT - 8.0 + i as f32 * each, 14.0, each - 4.0, 32.0), i == self.at);
            self.paper.hit(r, Hit::Tab(i));
            let lit = self.lit(Hit::Tab(i)).max(self.lit(Hit::Shut(i)));
            if on { self.paper.tile(r, 12.0, 46.0) } else { self.paper.fill(r, 12.0, k.ink, 26.0 * lit) }
            self.paper.say(name, r.x + 13.0, r.y + 15.5, 13.0, if on { 600 } else { 400 }, if on { k.text } else { k.grey }, r.w - 42.0);
            if self.tabs.len() > 1 && (on || lit > 0.0) {
                let c = rect(r.x + r.w - 28.0, r.y + 4.0, 24.0, 24.0);
                self.paper.hit(c, Hit::Shut(i));
                let lit = self.lit(Hit::Shut(i));
                self.paper.fill(c, 12.0, k.ink, 50.0 * lit);
                self.paper.glyph('\u{E711}', c.x + 12.0, c.y + 12.0, 9.0, k.text);
            }
        }
        self.button(rect(LEFT - 8.0 + names.len() as f32 * each, 15.0, 30.0, 30.0), '\u{E710}', Hit::More, true);
        // ---- the way here
        let (back, ahead, up) = (!self.now().back.is_empty(), !self.now().ahead.is_empty(), !self.now().path.is_empty());
        for (i, (g, h, can)) in [('\u{E72B}', Hit::Back, back), ('\u{E72A}', Hit::Ahead, ahead), ('\u{E74A}', Hit::Up, up)].into_iter().enumerate() {
            self.button(rect(LEFT - 8.0 + i as f32 * 36.0, 54.0, 34.0, 34.0), g, h, can);
        }
        let find = (w * 0.22).clamp(150.0, 260.0);
        let r = rect(LEFT + 106.0, 54.0, w - 26.0 - find - 10.0 - LEFT - 106.0, 34.0);
        self.paper.hit(r, Hit::Address);
        let lit = self.lit(Hit::Address);
        if self.focus == Focus::Address {
            let (f, on) = (std::mem::take(&mut self.address), self.active);
            self.paper.input(r, &f, "Type where to go", false, on, lit);
            self.address = f;
        } else {
            self.paper.tile(r, 17.0, 26.0 + 14.0 * lit);
            let all = crumbs(&self.now().path);
            let wides: Vec<f32> = all.iter().map(|c| self.paper.wide(&c.0, 13.5, 400) + 28.0).collect();
            // the end of a long way counts
            let mut first = 0;
            while first + 1 < all.len() && wides[first..].iter().sum::<f32>() > r.w - 24.0 { first += 1 }
            let mut x = r.x + 6.0;
            for (i, (name, _)) in all.iter().enumerate().skip(first) {
                let one = rect(x, r.y + 4.0, wides[i] - 10.0, 26.0);
                self.paper.hit(one, Hit::Crumb(i));
                let lit = self.lit(Hit::Crumb(i));
                self.paper.fill(one, 13.0, k.ink, 34.0 * lit);
                let last = i + 1 == all.len();
                self.paper.say(name, one.x + 9.0, r.y + 16.5, 13.5, 400, if last { k.text } else { mix(k.grey, k.text, 0.5) }, (r.x + r.w - one.x - 18.0).max(10.0));
                if !last { self.paper.glyph('\u{E76C}', one.x + one.w + 5.0, r.y + 17.0, 8.0, k.grey) }
                x += wides[i];
            }
        }
        let r = rect(w - 26.0 - find, 54.0, find, 34.0);
        self.paper.hit(r, Hit::Search);
        let q = self.now().query.clone();
        let (on, lit) = (self.active && self.focus == Focus::Search, self.lit(Hit::Search));
        let hint = if self.home() { "Search the computer".to_string() } else { format!("Search {}", title(&self.now().path)) };
        self.paper.input(r, &q, &hint, false, on, lit);
        if q.is_empty() {
            self.paper.erase(rect(r.x + r.w - 32.0, r.y + 6.0, 20.0, 22.0));
            self.paper.fill(rect(r.x + r.w - 32.0, r.y + 6.0, 20.0, 22.0), 0.0, k.ink, if on { 52.0 } else { 26.0 + 22.0 * lit });
            self.paper.glyph('\u{E721}', r.x + r.w - 20.0, r.y + 17.0, 14.0, k.grey);
        } else {
            self.paper.hit(rect(r.x + r.w - 34.0, r.y, 34.0, r.h), Hit::Clear);
            self.paper.glyph('\u{E711}', r.x + r.w - 18.0, r.y + 17.0, 12.0, k.grey);
        }
        // ---- buttons
        let (some, one, home) = (self.now().items.iter().any(|e| e.on && e.disk.is_none()), self.now().items.iter().filter(|e| e.on).count() == 1, self.home());
        let target = self.to_pin();
        let pinned = target.as_ref().is_some_and(|t| self.places.iter().any(|p| p.disk.is_none() && p.path.eq_ignore_ascii_case(t)));
        let mut x = LEFT - 8.0;
        for (i, (g, name)) in TOOLS.into_iter().enumerate() {
            let name = if i == 6 && pinned { "Unpin" } else { name };
            let can = match i { 0 => !home, 6 => target.is_some(), 1 | 5 => some && !home, 2 => some, 3 => !home && shell::can_paste(), _ => one && some && !home };
            let wide = if w > 900.0 || i == 0 { self.paper.wide(name, 12.5, 400) + 6.0 } else { 0.0 };
            let r = rect(x, 97.0, 34.0 + wide, 30.0);
            let down = can && self.paper.hit(r, Hit::Tool(i)).1;
            let lit = if can { self.lit(Hit::Tool(i)) } else { 0.0 };
            self.paper.fill(r, 15.0, k.ink, 32.0 * lit + if down { 20.0 } else { 0.0 });
            let c = if can { k.text } else { mix(k.grey, crate::glass::opposite(k.ink), 0.45) };
            self.paper.glyph(g, x + 17.0, 112.0, 14.0, c);
            if wide > 0.0 { self.paper.say(name, x + 31.0, 111.5, 12.5, 400, c, wide); }
            x += r.w + 2.0;
        }
        if !home {
            for (i, g) in ['\u{E8FD}', '\u{E80A}'].into_iter().enumerate() {
                let (r, hit, on) = (rect(w - 26.0 - 72.0 + i as f32 * 37.0, 97.0, 35.0, 30.0), Hit::Grid(i == 1), self.grid == (i == 1));
                if on { self.paper.tile(r, 15.0, 46.0) }
                self.button(r, g, hit, true);
            }
        }
        // ---- columns
        if !self.wide_view() {
            let finding = !self.now().query.is_empty();
            for (i, (name, wide)) in HEADS.into_iter().enumerate() {
                let x = if i == 0 { LEFT + 28.0 } else { self.column(i) };
                let r = if i == 0 { rect(LEFT - 4.0, 135.0, self.column(1) - LEFT - 6.0, 28.0) } else { rect(x - 8.0, 135.0, wide - 4.0, 28.0) };
                self.paper.hit(r, Hit::Head(i));
                let lit = self.lit(Hit::Head(i));
                self.paper.fill(r, 9.0, k.ink, 28.0 * lit);
                let (by, down) = self.now().sort;
                let end = self.paper.say(if finding && i == 2 { "Folder" } else { name }, x, 148.5, 12.0, if by == i { 600 } else { 400 }, if by == i { k.text } else { k.grey }, 140.0);
                if by == i { self.paper.glyph(if down != (i == 1 || i == 3) { '\u{E70D}' } else { '\u{E70E}' }, x + end + 11.0, 149.0, 8.0, k.text) }
            }
        }
        // ---- below: how many
        let t = self.now();
        let (n, on) = (t.items.len(), t.items.iter().filter(|e| e.on).count());
        let files = t.items.iter().filter(|e| e.on && !e.dir);
        let (many, sum) = (files.clone().count(), files.map(|e| e.size).sum::<u64>());
        let mut note = format!("{n} item{}", if n == 1 { "" } else { "s" });
        if t.read.is_none() && !t.query.is_empty() { note = format!("Searching\u{2026} {n} found") }
        if on > 0 { note += &format!("   \u{00B7}   {on} selected") }
        if many > 0 { note += &format!("   \u{00B7}   {}", weigh(sum)) }
        if let Some((t, _)) = self.told.as_ref().filter(|t| t.1.elapsed().as_secs() < 5) { note = t.clone() }
        self.paper.say(&note, LEFT, self.size.1 - 21.0, 12.0, 400, k.grey, w - LEFT - 40.0);
        if let Some(r) = self.thumb() {
            self.paper.hit(r, Hit::Bar);
            let lit = if self.down == Some(Hit::Bar) { 1.0 } else { self.lit(Hit::Bar) };
            let wide = 3.0 + 4.0 * lit;
            self.paper.fill(rect(w - 5.0 - wide, r.y, wide, r.h), wide / 2.0, k.ink, 90.0 + 70.0 * lit);
        }
    }

    fn list(&mut self) {
        let (k, s, w) = (self.tone, self.scale, self.size.0);
        let (top, room, wide, home) = (self.top(), self.room(), self.wide_view(), self.home());
        let end = top + room;
        self.paper.hit(rect(NAV, top, w - NAV, room), Hit::Empty);
        self.paper.clip = (top, end);
        let t = self.tab();
        let (scroll, caret, read) = (t.scroll, t.caret, t.read.clone());
        let slow = t.since.is_some_and(|t| t.elapsed().as_millis() > 400);
        let items = std::mem::take(&mut t.items);
        let n = items.len();
        self.tab().items = items;
        // the first one in sight, without looking at all of them
        let (cell, across) = (if wide { self.cell().1 } else { self.row() }, if wide { self.across() } else { 1 });
        let ((z, goal), high) = (self.zoom, self.high());
        let from = if home { 0 } else { ((scroll / cell) as usize).saturating_sub(1) * across };
        let to = if home { n } else { (from + ((room / cell) as usize + 3) * across).min(n) };
        let cut = if self.cut.1 == shell::clipboard() { self.cut.0.clone() } else { vec![] };
        if home && n > 0 {
            self.paper.say("Quick access", LEFT, top + 17.0 - scroll, 14.0, 600, k.text, 200.0);
            if let Some(i) = self.now().items.iter().position(|e| e.disk.is_some()) {
                let y = self.spot(i).y;
                self.paper.say("Drives", LEFT, top + y - 17.0 - scroll, 14.0, 600, k.text, 200.0);
            }
        }
        for i in from..to {
            let mut r = self.spot(i);
            r.y += top - scroll;
            if r.y > end || r.y + r.h < top { continue }
            let e = self.now().items[i].clone();
            self.paper.hit(r, Hit::Item(i));
            let (lit, mid) = (self.lit(Hit::Item(i)), r.y + r.h / 2.0);
            let dim = e.attr & FILE_ATTRIBUTE_HIDDEN.0 != 0 || cut.contains(&e.path);
            let ink = if dim { k.grey } else { k.text };
            let naming = self.focus == Focus::Name && i == caret;
            if home { self.paper.tile(r, 14.0, if e.on { 70.0 } else { 18.0 + 26.0 * lit }) }
            else if e.on { self.paper.fill(r, 10.0, k.accent, 62.0 + 16.0 * lit) }
            else { self.paper.fill(r, 10.0, k.ink, 24.0 * lit) }
            if home {
                let px = (32.0 * s).round() as i32;
                if let Some(img) = self.face(&e, px, false) { self.paper.img.draw(&img, (r.x + 32.0) * s, mid * s, 32.0 * s) }
                self.paper.say(&e.name, r.x + 58.0, mid - if e.disk.is_some() { 17.0 } else { 0.5 }, 13.5, 500, k.text, r.w - 68.0);
                if let Some((used, all)) = e.disk {
                    self.room_bar(rect(r.x + 58.0, mid - 3.0, r.w - 74.0, 5.0), (used, all));
                    self.paper.say(&if all == 0 { "Empty".into() } else { format!("{} free of {}", system::size(all - used), system::size(all)) }, r.x + 58.0, mid + 16.0, 11.5, 400, k.grey, r.w - 66.0);
                }
            } else if wide {
                let px = (76.0 * goal * s).round() as i32;
                let (cx, cy) = (r.x + r.w / 2.0, r.y + 8.0 + 38.0 * z);
                if let Some((img, made)) = self.face_of(&e, px, true) {
                    if made == px && z == goal {
                        let (x, y) = ((cx * s) as i32 - img.w / 2, (cy * s) as i32 - img.h / 2);
                        self.paper.img.stamp(&img, x, y);
                    } else {
                        self.paper.img.draw(&img, cx * s, cy * s, img.w as f32 * 76.0 * z * s / made as f32);
                    }
                }
                if naming {
                    let f = self.name.clone();
                    self.paper.input(rect(r.x - 4.0, r.y + 10.0 + 76.0 * z, r.w + 8.0, 28.0), &f, "", false, true, 0.0);
                } else {
                    let (a, b) = self.halved(&self.label(&e), CELL.0 - 16.0 + 76.0 * (goal - 1.0));
                    for (n, t) in [a, b].iter().enumerate().filter(|t| !t.1.is_empty()) {
                        let wide = self.paper.wide(t, 12.0, 400).min(r.w - 8.0);
                        self.paper.say(t, cx - wide / 2.0, r.y + 19.0 + 76.0 * z + n as f32 * 15.0, 12.0, 400, ink, r.w - 8.0);
                    }
                }
            } else {
                let px = (20.0 * goal.clamp(0.75, 2.2) * s).round() as i32;
                let (text, x) = (13.5 * high.clamp(0.85, 1.7), 16.0 + 20.0 * high);
                if let Some(img) = self.face(&e, px, false) { self.paper.img.draw(&img, (r.x + 10.0 + 10.0 * high) * s, mid * s, 20.0 * high * s) }
                let room = self.column(1) - r.x - x - 12.0;
                if naming {
                    let f = self.name.clone();
                    self.paper.input(rect(r.x + x - 12.0, mid - 14.0, room + 8.0, 28.0), &f, "", false, true, 0.0);
                } else {
                    let name = self.label(&e);
                    self.paper.say(&name, r.x + x, mid - 0.5, text, 400, ink, room);
                }
                self.paper.say(&when(e.time), self.column(1), mid - 0.5, 12.5, 400, k.grey, HEADS[1].1 - 10.0);
                self.paper.say(&e.kind, self.column(2), mid - 0.5, 12.5, 400, k.grey, HEADS[2].1 - 12.0);
                if !e.dir { self.paper.say(&weigh(e.size), self.column(3), mid - 0.5, 12.5, 400, k.grey, 80.0); }
            }
            if i == caret && !e.on && self.typed.1.is_none() && self.active && self.focus == Focus::List && n > 1 && caret > 0 { self.paper.ring(r, 10.0, k.grey) }
        }
        if n == 0 {
            let t = match (&read, slow) { (Some(Err(e)), _) => e.as_str(), (Some(Ok(())), _) => if self.now().query.is_empty() { "This folder is empty." } else { "Nothing found." }, (None, true) => "Reading\u{2026}", _ => "" };
            if !t.is_empty() { self.paper.say(t, LEFT, top + 26.0, 14.0, 400, k.grey, w - LEFT - 30.0); }
        }
        if let Some((a, b, _)) = &self.band {
            let (x, y) = (a.0.min(b.0), a.1.min(b.1) + top - scroll);
            let r = rect(x, y, (a.0 - b.0).abs(), (a.1 - b.1).abs());
            if r.w > 2.0 && r.h > 2.0 { self.paper.fill(r, 4.0, k.accent, 44.0) }
        }
        self.paper.melt(NAV, top, end);
    }

    /// A name on two lines, the second one with what is left.
    fn halved(&mut self, t: &str, most: f32) -> (String, String) {
        let key = format!("{most:.0} {t}");
        if let Some(h) = self.halves.get(&key) { return h.clone() }
        if self.halves.len() > 4000 { self.halves.clear() }
        let all: Vec<char> = t.chars().collect();
        let mut made = (t.to_string(), String::new());
        if self.paper.wide(t, 12.0, 400) > most {
            let (mut a, mut b) = (1, all.len());
            while a < b { // the longest beginning that fits
                let m = (a + b).div_ceil(2);
                let p: String = all[..m].iter().collect();
                if self.paper.wide(&p, 12.0, 400) <= most { a = m } else { b = m - 1 }
            }
            let cut = all[..a].iter().rposition(|c| " -_.".contains(*c)).filter(|i| *i > a / 2).map_or(a, |i| i + 1);
            made = (all[..cut].iter().collect(), all[cut..].iter().collect::<String>().trim_start().into());
        }
        self.halves.insert(key, made.clone());
        made
    }

    /// Everything in the folder larger or smaller; what is at `y` stays there.
    fn enlarge(&mut self, by: f32, y: f32) {
        let to = if by == 0.0 { 1.0 } else { (self.zoom.1 * by).clamp(0.5, 3.4) };
        if self.home() || to == self.zoom.1 { return }
        let at = y - self.top() + self.now().scroll;
        let n = self.now().items.len();
        let i = (0..n).find(|i| { let r = self.spot(*i); r.y + r.h > at }).unwrap_or(n.saturating_sub(1));
        let r = self.spot(i);
        self.hold = (i, r.y + r.h / 2.0 - self.now().scroll);
        for k in [76.0 * self.zoom.1, 20.0 * self.zoom.1.clamp(0.75, 2.2)] {
            let px = (k * self.scale).round() as i32;
            self.old.retain(|o| *o != px);
            self.old.push(px);
        }
        if self.old.len() > 12 { self.old.drain(..2); }
        self.zoom.1 = to;
        self.keep();
    }

    /// What the pin button is about: the chosen one, or else the folder itself.
    fn to_pin(&self) -> Option<String> {
        let mut on = self.now().items.iter().filter(|e| e.on);
        match (on.next(), on.next()) {
            (Some(e), None) => e.disk.is_none().then(|| e.path.clone()),
            (None, _) => Some(self.now().path.clone()).filter(|p| !p.is_empty()),
            _ => None,
        }
    }

    fn step(&mut self) -> bool {
        let (z, to) = self.zoom;
        let growing = z != to;
        if growing {
            self.zoom.0 = if (to - z).abs() < 0.004 { to } else { z + (to - z) * 0.24 };
            let (i, y) = self.hold;
            if i < self.now().items.len() {
                let r = self.spot(i);
                let at = (r.y + r.h / 2.0 - y).clamp(0.0, self.last());
                (self.tab().scroll, self.tab().goal) = (at, at);
            }
        }
        let last = self.last();
        let t = self.tab();
        t.goal = t.goal.clamp(0.0, last);
        let d = t.goal - t.scroll;
        t.scroll = if d.abs() < 0.5 { t.goal } else { t.scroll + d * 0.28 };
        let moving = growing || d.abs() >= 0.5 || self.came.elapsed().as_millis() < 160;
        self.paper.light(moving)
    }

    fn paint(&mut self) {
        let Some(new) = self.paper.measure() else { return };
        let moving = self.step();
        let new = self.stale || moving || new;
        if new { self.draw() }
        self.paper.show(new, moving);
    }

    // ---- use

    fn at(&self, x: f32, y: f32) -> Option<Hit> {
        let free = |h: &Hit| !matches!(h, Hit::Item(_)) || (y >= self.top() && y < self.top() + self.room() && x > NAV);
        let h = self.hits.iter().rev().find(|(r, h)| within(r, x, y) && free(h)).map(|h| h.1)?;
        Some(if self.focus == Focus::Name && h == Hit::Item(self.now().caret) { Hit::Name } else { h })
    }

    /// The folder at a place, for something that is dropped there.
    pub fn folder_at(&self, x: f32, y: f32) -> Option<(Hit, String)> {
        let h = self.at(x, y)?;
        let p = match h {
            Hit::Item(i) if self.now().items[i].dir => self.now().items[i].path.clone(),
            Hit::Place(i) if i < self.places.len() && self.places[i].dir => self.places[i].path.clone(),
            Hit::Pins | Hit::Place(_) => return Some((Hit::Pins, shell::PINS.into())),
            Hit::Tab(i) => self.tabs[i].path.clone(),
            Hit::Crumb(i) => crumbs(&self.now().path)[i].1.clone(),
            _ => return (!self.now().path.is_empty()).then(|| (Hit::Empty, self.now().path.clone())),
        };
        (!p.is_empty()).then_some((h, p))
    }

    /// Leaves the text that is typed into. A new name counts, unless it is given up.
    fn leave(&mut self, keep: bool) -> Option<Do> {
        let was = std::mem::replace(&mut self.focus, Focus::List);
        if was != Focus::Name || !keep { return None }
        let (t, new) = (self.now(), self.name.text.trim().to_string());
        let e = t.items.get(t.caret)?;
        if new.is_empty() || new == e.name { return None }
        let (old, to) = (e.path.clone(), format!("{}\\{new}", parent(&e.path)?.trim_end_matches('\\')));
        self.want = Some((to, None, Instant::now()));
        Some(Do::Rename(old, new))
    }

    fn mouse(&mut self, msg: u32, x: f32, y: f32, ctrl: bool, shift: bool) -> Option<Do> {
        let hit = self.at(x, y);
        let inside = (x, y - self.top() + self.now().scroll);
        match msg {
            WM_MOUSEMOVE => {
                if self.down == Some(Hit::Bar) && let Some(r) = self.thumb() {
                    let to = ((y - self.drag - self.top()) / (self.room() - r.h).max(1.0) * self.last()).clamp(0.0, self.last());
                    (self.tab().goal, self.tab().scroll) = (to, to);
                }
                if let Some((_, from)) = self.press && (x - from.0).hypot(y - from.1) > 6.0 {
                    (self.press, self.down) = (None, None);
                    return Some(Do::Drag(self.chosen()));
                }
                if let Some((a, b, before)) = &mut self.band {
                    *b = inside;
                    let (a, b, before) = (*a, *b, before.clone());
                    let (l, r, t, e) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
                    let on: Vec<bool> = (0..before.len()).map(|i| { let s = self.spot(i); before[i] || (s.x < r && s.x + s.w > l && s.y < e && s.y + s.h > t) }).collect();
                    self.tab().items.iter_mut().zip(on).for_each(|(e, on)| e.on = on);
                    // at the edge the list goes along
                    if y < self.top() { self.tab().goal -= 12.0 } else if y > self.top() + self.room() { self.tab().goal += 12.0 }
                }
                // a pinned place goes along with the mouse
                if let (Some(Hit::Place(a)), Some(Hit::Place(b))) = (self.down, hit) && a != b && [a, b].iter().all(|i| self.places.get(*i).is_some_and(|p| p.disk.is_none())) {
                    let one = self.places.remove(a);
                    self.places.insert(b, one);
                    (self.down, self.order) = (hit, true);
                }
                self.over = hit;
            }
            WM_LBUTTONDOWN => {
                self.down = hit;
                if hit == Some(Hit::Name) { return None }
                let done = if !matches!((self.focus, hit), (Focus::Search, Some(Hit::Search | Hit::Clear)) | (Focus::Address, Some(Hit::Address))) { self.leave(true) } else { None };
                match hit {
                    Some(Hit::Bar) => self.drag = y - self.thumb().map_or(0.0, |r| r.y),
                    Some(Hit::Item(i)) => {
                        // one that is chosen already may be the beginning of a drag of all of them
                        if ctrl || shift || !self.now().items[i].on { self.pick(i, ctrl, shift) }
                        if self.now().items[i].on { self.press = Some((i, (x, y))) }
                    }
                    Some(Hit::Empty) => {
                        if !ctrl { self.tab().items.iter_mut().for_each(|e| e.on = false) }
                        self.band = Some((inside, inside, self.now().items.iter().map(|e| e.on).collect()));
                    }
                    _ => {}
                }
                return done;
            }
            _ => {
                self.band = None;
                if std::mem::take(&mut self.order) {
                    self.down = None;
                    shell::order_pins(&self.places.iter().filter(|p| p.disk.is_none()).map(|p| p.path.clone()).collect::<Vec<_>>());
                    pins_changed();
                    return None;
                }
                if let Some((i, _)) = self.press.take() && hit == Some(Hit::Item(i)) && !ctrl && !shift { self.pick(i, false, false) }
                if let Some(down) = self.down.take() && hit == Some(down) { return self.click(down) }
            }
        }
        None
    }

    fn click(&mut self, h: Hit) -> Option<Do> {
        let hwnd = self.hwnd;
        let system = |c: u32| unsafe { _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)) };
        match h {
            Hit::Close => unsafe { _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) },
            Hit::Max => system(if unsafe { IsZoomed(hwnd) }.as_bool() { SC_RESTORE } else { SC_MAXIMIZE }),
            Hit::Min => system(SC_MINIMIZE),
            Hit::Tab(i) => self.turn(i),
            Hit::Shut(i) => _ = self.shut_tab(i),
            Hit::More => self.open_tab(""),
            Hit::Back => self.back(false),
            Hit::Ahead => self.back(true),
            Hit::Up => self.up(),
            Hit::Address => self.edit_address(),
            Hit::Crumb(i) => { let to = crumbs(&self.now().path).swap_remove(i).1; if to != self.now().path { self.go(&to) } else { self.edit_address() } }
            Hit::Search => self.focus = Focus::Search,
            Hit::Clear => { self.tab().query.clear(); self.find() }
            Hit::Place(i) if self.places.get(i).is_some_and(|p| !p.dir) => return Some(Do::Open(vec![self.places[i].path.clone()])),
            Hit::Place(i) => { let to = self.places.get(i).map_or(String::new(), |p| p.path.clone()); self.go(&to) }
            Hit::Grid(g) => if self.grid != g {
                (self.grid, self.came) = (g, Instant::now());
                (self.tab().scroll, self.tab().goal) = (0.0, 0.0);
                if self.keep() { self.told = Some((format!("{} always shows like this now", title(&self.now().path)), Instant::now())) }
            },
            Hit::Head(i) => {
                let t = self.tab();
                t.sort = (i, t.sort.0 == i && !t.sort.1);
                sort(&mut t.items, t.sort);
                t.goal = 0.0;
                self.keep();
            }
            Hit::Tool(i) => return self.tool(i),
            _ => {}
        }
        None
    }

    fn tool(&mut self, i: usize) -> Option<Do> {
        let (path, chosen) = (self.now().path.clone(), self.chosen());
        if i == 6 {
            let p = self.to_pin()?;
            let on = shell::is_pinned(&p);
            return Some(Do::Pin(p, !on));
        }
        if i != 2 && self.home() || matches!(i, 1 | 2 | 5) && chosen.is_empty() { return None }
        Some(match i {
            0 => {
                self.want = Some((String::new(), Some(self.now().items.iter().map(|e| e.path.clone()).collect()), Instant::now()));
                Do::Folder(path)
            }
            1 => Do::Verb(chosen, "cut", false),
            2 => Do::Verb(chosen, "copy", false),
            3 => Do::Paste(path),
            4 => { self.rename(); return None }
            _ => Do::Verb(chosen, "delete", false),
        })
    }

    fn edit_address(&mut self) {
        let text = self.now().path.clone();
        self.address = Field { caret: text.chars().count(), mark: 0, text, before: vec![] };
        self.focus = Focus::Address;
    }

    fn open(&mut self) -> Option<Do> {
        let all: Vec<(String, bool)> = self.now().items.iter().filter(|e| e.on).map(|e| (e.path.clone(), e.dir)).collect();
        match &all[..] {
            [] => None,
            [(path, true)] => { let p = path.clone(); self.go(&p); None }
            _ => {
                all.iter().filter(|a| a.1).for_each(|a| self.open_tab(&a.0));
                Some(Do::Open(all.into_iter().filter(|a| !a.1).map(|a| a.0).collect()))
            }
        }
    }

    fn letter(&mut self, c: char) -> Option<Do> {
        if matches!(c, '\r' | '\t' | '\u{1B}' | '\n') { return None }
        match self.focus {
            Focus::Search => if self.tab().query.typed(c, 120, false) { self.find() },
            Focus::Address => _ = self.address.typed(c, 1000, false),
            Focus::Name => if !r#"\/:*?"<>|"#.contains(c) { _ = self.name.typed(c, 255, false) }, // no name can have those
            Focus::List => if !c.is_control() && !(c == ' ' && self.typed.0.is_empty()) {
                // jumps to the next name that begins like this
                if self.typed.1.is_none_or(|t| t.elapsed().as_millis() > 900) { self.typed.0.clear() }
                self.typed.1 = Some(Instant::now());
                self.typed.0.extend(c.to_lowercase());
                let (t, n) = (self.typed.0.clone(), self.now().items.len());
                let same = t.chars().all(|x| Some(x) == t.chars().next());
                let (word, from) = if same { (t.chars().take(1).collect(), self.now().caret + 1) } else { (t, self.now().caret) };
                let from = if self.now().items.iter().any(|e| e.on) { from } else { 0 };
                let to = (0..n).map(|i| (i + from) % n).find(|i| self.now().items[*i].name.to_lowercase().starts_with(&word));
                if let Some(i) = to { self.pick(i, false, false); self.reveal(i) }
            },
        }
        None
    }

    fn key(&mut self, k: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> Option<Do> {
        if alt {
            match k {
                VK_LEFT => self.back(false),
                VK_RIGHT => self.back(true),
                VK_UP => self.up(),
                VK_D => self.edit_address(),
                VK_RETURN => { let c = self.chosen(); return Some(Do::Verb(if c.is_empty() { vec![self.now().path.clone()] } else { c }, "properties", false)) }
                _ => {}
            }
            return None;
        }
        if ctrl {
            match k {
                VK_T => { self.open_tab(""); return None }
                VK_W => { let i = self.at; return self.shut_tab(i).then_some(Do::Close) }
                VK_N if shift => return self.tool(0),
                VK_N => return Some(Do::Window(self.now().path.clone())),
                VK_TAB => { let n = self.tabs.len(); self.turn((self.at + if shift { n - 1 } else { 1 }) % n); return None }
                VK_L => { self.edit_address(); return None }
                VK_F | VK_E => { let done = self.leave(true); self.focus = Focus::Search; self.tab().query.select_all(); return done }
                VK_OEM_PLUS | VK_ADD | VK_OEM_MINUS | VK_SUBTRACT | VK_0 | VK_NUMPAD0 => {
                    self.enlarge(match k { VK_OEM_PLUS | VK_ADD => 1.2, VK_0 | VK_NUMPAD0 => 0.0, _ => 1.0 / 1.2 }, self.top());
                    return None;
                }
                VK_Z if self.focus == Focus::List => return Some(Do::Turn(!shift)),
                VK_Y if self.focus == Focus::List => return Some(Do::Turn(false)),
                _ => {}
            }
        }
        match k {
            VK_F5 => { self.load(); return None }
            VK_ESCAPE => {
                let finding = self.focus != Focus::Name && self.focus != Focus::Address && !self.now().query.is_empty();
                self.leave(false);
                if finding { self.tab().query.clear(); self.find() } else { self.tab().items.iter_mut().for_each(|e| e.on = false) }
                return None;
            }
            _ => {}
        }
        match self.focus {
            Focus::Name => match k {
                VK_RETURN | VK_TAB => return self.leave(true),
                _ => _ = self.name.key(k, ctrl, shift),
            },
            Focus::Address => match k {
                VK_RETURN => {
                    self.focus = Focus::List;
                    let (text, here) = (self.address.text.trim().to_string(), self.now().path.clone());
                    // a folder in this one counts as well, then a file, and everything else is a command
                    let to = tidy(&text);
                    let full = if to.is_empty() || here.is_empty() { to } else { std::path::absolute(Path::new(&here).join(&to)).map_or(to, |p| p.to_string_lossy().into_owned()) };
                    let p = Path::new(&full);
                    if full.is_empty() || p.is_dir() { self.go(&full) } else if p.is_absolute() && p.exists() { return Some(Do::Open(vec![full])) } else { return Some(Do::Command(text, here)) }
                }
                _ => _ = self.address.key(k, ctrl, shift),
            },
            Focus::Search if matches!(k, VK_RETURN | VK_DOWN) => { self.focus = Focus::List; if k == VK_DOWN { self.pick(0, false, false) } }
            Focus::Search => if self.tab().query.key(k, ctrl, shift) == Some(true) { self.find() },
            Focus::List => {
                let (n, at, page) = (self.now().items.len(), self.now().caret, if self.wide_view() { self.across() } else { 1 });
                let some = self.now().items.iter().any(|e| e.on);
                let screen = ((self.room() / if self.wide_view() { self.cell().1 } else { self.row() }) as usize).max(1) * page;
                let to = match k {
                    VK_RETURN => return self.open(),
                    VK_BACK => { self.back(false); return None }
                    VK_DELETE => return (some && !self.home()).then(|| Do::Verb(self.chosen(), "delete", shift)),
                    VK_F2 => { self.rename(); return None }
                    VK_APPS => return Some(Do::Menu(self.chosen(), self.now().path.clone())),
                    VK_A if ctrl => { self.tab().items.iter_mut().for_each(|e| e.on = true); return None }
                    VK_C if ctrl => return self.tool(2),
                    VK_X if ctrl => return self.tool(1),
                    VK_V if ctrl => return self.tool(3),
                    VK_UP => at.saturating_sub(page),
                    VK_DOWN => at + page,
                    VK_LEFT if self.wide_view() => at.saturating_sub(1),
                    VK_RIGHT if self.wide_view() => at + 1,
                    VK_HOME => 0,
                    VK_END => n.saturating_sub(1),
                    VK_PRIOR => at.saturating_sub(screen),
                    VK_NEXT => at + screen,
                    _ => return None,
                };
                if n > 0 {
                    let to = if some { to.min(n - 1) } else { at.min(n - 1) };
                    self.pick(to, false, shift);
                    self.reveal(to);
                }
            }
        }
        None
    }
}

/// Runs `f` on the window and draws it anew, then does what has to be done while nothing is held, because Windows calls back.
fn with(f: impl FnOnce(&mut Ui) -> Option<Do>) {
    let (todo, h) = UI.with(|u| match u.try_borrow_mut() { Ok(mut u) => u.as_mut().map_or((None, HWND::default()), |u| { let d = f(u); u.dirty(); (d, u.hwnd) }), _ => (None, HWND::default()) });
    let Some(todo) = todo else { return };
    let cut = if let Do::Verb(p, "cut", _) = &todo { p.clone() } else { vec![] };
    let after = shell::run(h, todo);
    UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() {
        if !cut.is_empty() { u.cut = (cut, shell::clipboard()) }
        match after {
            shell::After::Nothing => {}
            shell::After::Go(p) => u.go(&p),
            shell::After::Tab(p) => u.open_tab(&p),
            shell::After::Rename => u.rename(),
            shell::After::Pins => pins_changed(),
            shell::After::New => u.want = Some(("new".into(), Some(u.now().items.iter().map(|e| e.path.clone()).collect()), Instant::now())),
        }
        (u.down, u.press, u.band) = (None, None, None);
        u.dirty();
    });
}

/// For the drop target: the folder at a place on the screen. `light` shows it.
pub fn folder_at(p: POINT) -> Option<String> {
    UI.with(|u| {
        let mut u = u.try_borrow_mut().ok()?;
        let u = u.as_mut()?;
        let mut p = p;
        unsafe { _ = ScreenToClient(u.hwnd, &mut p) };
        let (x, y) = ink::mouse_at(u.hwnd, LPARAM((p.x & 0xFFFF | p.y << 16) as isize));
        let (hit, path) = u.folder_at(x, y).map_or((None, None), |(h, p)| (Some(h), Some(p)));
        if u.over != hit { u.over = hit; u.dirty() }
        path
    })
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let used = |x, y| UI.with(|u| u.try_borrow().ok().and_then(|u| u.as_ref().map(|u| u.at(x, y).is_some())));
    if let Some(done) = shell::menu_message(msg, wp, lp).or_else(|| ink::frame(h, msg, wp, lp, (720.0, 440.0), used)) {
        return done;
    }
    let text = |x, y| UI.with(|u| u.try_borrow().is_ok_and(|u| u.as_ref().is_some_and(|u| match u.at(x, y) { Some(Hit::Search | Hit::Name) => true, Some(Hit::Address) => u.focus == Focus::Address, _ => false })));
    if ink::beam(h, msg, lp, text) {
        return LRESULT(1);
    }
    let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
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
                let done = DefWindowProcW(h, msg, wp, lp);
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.look_behind() });
                _ = InvalidateRect(Some(h), None, false);
                _ = UpdateWindow(h);
                return done;
            }
            WM_SIZE => with(|_| None),
            WM_ACTIVATE => with(|u| { if wp.0 & 0xFFFF != 0 { pins_changed() } u.active = wp.0 & 0xFFFF != 0; if u.active { u.bare = endings_hidden() } None }),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, ..Default::default() };
                _ = TrackMouseEvent(&mut t);
                match msg { WM_LBUTTONDOWN => _ = SetCapture(h), WM_LBUTTONUP => _ = ReleaseCapture(), _ => {} }
                let (x, y) = ink::mouse_at(h, lp);
                let still = msg == WM_MOUSEMOVE && UI.with(|u| u.try_borrow().is_ok_and(|u| u.as_ref().is_some_and(|u| u.down.is_none() && u.over == u.at(x, y))));
                if !still {
                    with(|u| { if msg == WM_MOUSEMOVE && wp.0 & 1 == 0 { (u.down, u.press, u.band) = (None, None, None) } u.mouse(msg, x, y, ctrl, shift) });
                }
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = ink::mouse_at(h, lp);
                with(|u| match u.at(x, y) {
                    Some(Hit::Item(_)) if !ctrl && !shift => { u.press = None; u.open() }
                    Some(Hit::Search) => { u.focus = Focus::Search; u.tab().query.select_all(); None }
                    Some(Hit::Address) => { if u.focus == Focus::Address { u.address.select_all() } None }
                    Some(Hit::Name) => { u.name.select_all(); None }
                    _ => { SetCapture(h); u.mouse(WM_LBUTTONDOWN, x, y, ctrl, shift) }
                });
            }
            WM_RBUTTONUP => {
                let (x, y) = ink::mouse_at(h, lp);
                with(|u| {
                    let done = u.leave(true);
                    match u.at(x, y) {
                        Some(Hit::Item(i)) => {
                            if !u.now().items[i].on { u.pick(i, false, false) }
                            u.tab().caret = i;
                            Some(Do::Menu(u.chosen(), u.now().path.clone()))
                        }
                        Some(Hit::Place(i)) if i < u.places.len() => Some(Do::Menu(vec![u.places[i].path.clone()], String::new())),
                        Some(Hit::Empty) if !u.now().path.is_empty() => { u.tab().items.iter_mut().for_each(|e| e.on = false); Some(Do::Menu(vec![], u.now().path.clone())) }
                        _ => done,
                    }
                });
            }
            WM_MBUTTONUP => {
                let (x, y) = ink::mouse_at(h, lp);
                with(|u| {
                    match u.at(x, y) {
                        Some(Hit::Tab(i) | Hit::Shut(i)) => return u.shut_tab(i).then_some(Do::Close),
                        Some(Hit::Item(i)) if u.now().items[i].dir => { let p = u.now().items[i].path.clone(); u.open_tab(&p) }
                        Some(Hit::Place(i)) if i < u.places.len() => { let p = u.places[i].path.clone(); u.open_tab(&p) }
                        Some(Hit::Crumb(i)) => { let p = crumbs(&u.now().path).swap_remove(i).1; u.open_tab(&p) }
                        _ => {}
                    }
                    None
                });
            }
            WM_XBUTTONUP => with(|u| { u.back(wp.0 >> 16 == 2); None }),
            WM_MOUSELEAVE => with(|u| { u.over = None; None }),
            WM_CAPTURECHANGED if lp.0 != 0 => with(|u| { (u.down, u.press, u.band) = (None, None, None); None }),
            WM_MOUSEWHEEL if wp.0 & 8 != 0 => { // with Ctrl
                let mut p = POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 };
                _ = ScreenToClient(h, &mut p);
                let (_, y) = ink::mouse_at(h, LPARAM((p.x & 0xFFFF | p.y << 16) as isize));
                with(|u| { u.enlarge(1.15f32.powf((wp.0 >> 16) as i16 as f32 / 120.0), y); None });
            }
            WM_MOUSEWHEEL => with(|u| { let by = if u.wide_view() { 90.0 } else { u.row() * 3.0 }; u.tab().goal -= (wp.0 >> 16) as i16 as f32 / 120.0 * by; None }),
            WM_CHAR => if let Some(c) = char::from_u32(wp.0 as u32) { with(|u| u.letter(c)) },
            WM_KEYDOWN => with(|u| u.key(VIRTUAL_KEY(wp.0 as u16), ctrl, shift, false)),
            WM_SYSKEYDOWN if matches!(VIRTUAL_KEY(wp.0 as u16), VK_LEFT | VK_RIGHT | VK_UP | VK_D | VK_RETURN) && lp.0 & 1 << 29 != 0 => with(|u| u.key(VIRTUAL_KEY(wp.0 as u16), ctrl, shift, true)),
            WM_SYSCHAR if matches!(wp.0, 0x0D | 0x64 | 0x44) => {} // or Windows beeps
            CHANGED => {
                shell::heard(wp, lp);
                SetTimer(Some(h), RELOAD, 150, None); // many come at once
            }
            WM_DEVICECHANGE => pins_changed(),
            WM_TIMER if wp.0 == RELOAD => {
                _ = KillTimer(Some(h), RELOAD);
                with(|u| { if u.now().query.is_empty() { u.load() } None });
            }
            WM_TIMER if wp.0 == LOOK => UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.look_behind() }),
            WM_TIMER => {}
            panel::DATA => {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, Some(h), panel::DATA, panel::DATA, PM_REMOVE).as_bool() {}
                with(|u| { u.news(); None });
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                with(|u| { u.colours(); u.pane.as_mut().map(|p| p.new_wallpaper()); None });
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_DESTROY => {
                shell::finish(h);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}

/// `what` is a folder, a file (its folder opens), or "/select,path" like for Explorer.
pub fn run(what: &str) {
    unsafe {
        let taken = what.strip_prefix(crate::takeover::WINDOW).and_then(|h| h.parse().ok()).map(|h| std::thread::spawn(move || crate::takeover::take(h)));
        let pane = Pane::begin(tell);
        win::dark_menus();
        shell::begin();
        for _ in 0..3 { std::thread::spawn(painter); }
        let h = ink::create(CLASS, w!("Files"), Some(wndproc));
        _ = SHGetPropertyStoreForWindow::<IPropertyStore>(h).and_then(|p| p.SetValue(&PKEY_AppUserModel_ID, &WINDOWS_FILES.into()));
        shell::accept(h);
        let mut ui = Ui::new(h, GetDpiForWindow(h) as f32 / 96.0);
        ui.colours();
        ui.pane = pane().map_err(|e| win::note(&format!("files: {e}"))).ok();
        let taken = match taken.map(|t| t.join()) {
            Some(Ok(Some(t))) => Some(t),
            Some(_) => return, // Explorer goes on with it
            None => None,
        };
        let what = taken.as_deref().unwrap_or(what);
        let chosen = what.strip_prefix("/select,").map(tidy);
        let path = tidy(chosen.as_deref().unwrap_or(what));
        let (dir, file) = if path.is_empty() || (chosen.is_none() && Path::new(&path).is_dir()) { (path, None) } else { (parent(&path).unwrap_or_default(), Some(path)) };
        ui.tabs[0].path = dir;
        ui.want = file.map(|f| (f, None, Instant::now()));
        ui.enter();
        pins_changed();
        UI.set(Some(ui));
        ink::place(h, (1120.0, 720.0));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        drop(UI.take()); // while the threads that capture windows still run
        shell::end(); // what is still being copied goes on until it is done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane;

    static ONE: Mutex<()> = Mutex::new(()); // these share what the threads send and the search that counts

    fn folder(name: &str) -> String {
        let d = std::env::temp_dir().join(format!("squeegee-{name}-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d); // of an earlier run of this test
        std::fs::create_dir_all(d.join("sub 2").join("deep")).unwrap();
        for f in ["a10.txt", "a9.txt", "Report.docx", r"sub 2\deep\report old.txt"] { std::fs::write(d.join(f), f.repeat(400)).unwrap() }
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn lives_through_tiny_sizes() {
        let _one = ONE.lock().unwrap();
        let mut u = window("C:/Users");
        for (w, h) in crate::ink::TINY {
            u.paper.resize(w, h, 1.5);
            u.draw();
        }
    }

    fn window(path: &str) -> Ui {
        forget_views();
        let mut u = Ui::new(HWND::default(), 1.5);
        u.paper.resize(1680, 1080, 1.5);
        u.grid = false;
        u.tab().path = path.into();
        u.tab().items = read(path).unwrap();
        u.tab().read = Some(Ok(()));
        let by = u.tab().sort;
        sort(&mut u.tab().items, by);
        u
    }

    #[test]
    fn paths_are_understood() {
        let names = |p: &str| crumbs(p).into_iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(names(r"C:\Users\me"), ["", r"C:\", r"C:\Users", r"C:\Users\me"]);
        assert_eq!(names(r"\\nas\share\a b"), ["", r"\\nas\share", r"\\nas\share\a b"]);
        assert_eq!((parent(r"C:\Users"), parent(r"C:\"), parent("")), (Some(r"C:\".into()), Some(String::new()), None));
        assert_eq!((tidy(r#" "C:/Users/me\" "#), tidy("c:"), tidy(r"C:\"), tidy("100%")), (r"C:\Users\me".into(), r"c:\".into(), r"C:\".into(), "100%".into()));
        assert_eq!(tidy(r"%windir%\System32").to_lowercase(), format!(r"{}\system32", std::env::var("windir").unwrap().to_lowercase()));
        assert_eq!((weigh(5), weigh(1500), weigh(3 << 20)), ("5 B".into(), "2 KB".into(), "3.0 MB".into()));
    }

    #[test]
    fn lists_chooses_searches_and_names() {
        let _one = ONE.lock().unwrap();
        let dir = folder("list");
        let mut u = window(&dir);
        let names = |u: &Ui| u.now().items.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&u), ["sub 2", "a9.txt", "a10.txt", "Report.docx"]); // folders first, and 9 before 10
        u.draw();
        u.click(Hit::Head(0));
        assert_eq!(names(&u), ["sub 2", "Report.docx", "a10.txt", "a9.txt"]);
        let none = (false, false, false);
        u.pick(1, false, false);
        u.key(VK_DOWN, false, true, false);
        assert_eq!(u.chosen().len(), 2);
        u.key(VK_A, true, false, false);
        assert_eq!(u.chosen().len(), 4);
        u.letter('r');
        assert_eq!(u.chosen(), [format!(r"{dir}\Report.docx")]);
        // a new name: only the part before the ending is chosen, and nothing that is not allowed goes in
        u.key(VK_F2, none.0, none.1, none.2);
        "New/*".chars().for_each(|c| _ = u.letter(c));
        assert!(matches!(u.key(VK_RETURN, false, false, false), Some(Do::Rename(a, b)) if a.ends_with("Report.docx") && b == "New.docx"));
        u.key(VK_F2, false, false, false);
        assert!(u.key(VK_ESCAPE, false, false, false).is_none() && u.focus == Focus::List);
        // drawing a box over two lines
        let (a, b) = (u.spot(1), u.spot(2));
        u.band = Some(((a.x + 300.0, a.y + 5.0), (0.0, 0.0), vec![false; 4]));
        let top = u.top();
        u.mouse(WM_MOUSEMOVE, a.x + 320.0, b.y + 5.0 + top, false, false);
        assert_eq!(u.now().items.iter().map(|e| e.on).collect::<Vec<_>>(), [false, true, true, false]);
        u.band = None;
        // in folders below as well, and told where
        SEARCH.store(77, Relaxed);
        search(dir.clone(), "REP".into(), 77);
        let mut found: Vec<String> = std::mem::take(&mut *NEWS.lock().unwrap()).into_iter().filter_map(|n| if let News::Found(77, v, _) = n { Some(v) } else { None }).flatten().map(|e| if e.dir || &*e.kind == title(&dir) { e.name } else { format!(r"{}\{}", e.kind, e.name) }).collect();
        found.sort();
        assert_eq!(found, ["Report.docx", r"sub 2\deep\report old.txt"]);
        assert!(read(r"C:\no such folder").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn grows_and_runs_commands() {
        let _one = ONE.lock().unwrap();
        let mut u = window(r"C:\Windows");
        (u.grid, u.zoom) = (true, (1.0, 1.0));
        let i = 6 * u.across() + 2;
        (u.tab().scroll, u.tab().goal) = (300.0, 300.0);
        let place = |u: &Ui| { let r = u.spot(i); r.y + r.h / 2.0 - u.now().scroll };
        let y = place(&u);
        u.enlarge(2.0, y + u.top());
        let first = u.hold.0;
        assert!(first <= i && i - first < 12);
        let was = u.hold.1;
        while u.zoom.0 != u.zoom.1 { u.step(); }
        let r = u.spot(first);
        assert!((r.y + r.h / 2.0 - u.now().scroll - was).abs() < 1.0 && u.zoom.0 == 2.0);
        u.enlarge(0.0, 0.0);
        assert_eq!(u.zoom.1, 1.0);
        let mut typed = |t: &str| { u.edit_address(); u.address.text = t.into(); u.key(VK_RETURN, false, false, false) };
        assert!(matches!(typed("cmd /k dir"), Some(Do::Command(t, d)) if t == "cmd /k dir" && d == r"C:\Windows"));
        assert!(matches!(typed("explorer.exe"), Some(Do::Open(p)) if p == [r"C:\Windows\explorer.exe"]));
        assert!(typed("system32").is_none());
        assert_eq!(u.now().path.to_lowercase(), r"c:\windows\system32");
        assert!(matches!(u.key(VK_Z, true, false, false), Some(Do::Turn(true))) && matches!(u.key(VK_Y, true, false, false), Some(Do::Turn(false))));
        _ = std::fs::remove_file(std::env::current_exe().unwrap().with_extension("ini"));
    }

    #[test]
    fn a_folder_keeps_its_own_view() {
        let _one = ONE.lock().unwrap();
        let mut u = window("");
        let way = |u: &Ui| (u.grid, u.zoom.1, u.now().sort);
        u.go(r"C:\Windows");
        let usual = way(&u);
        u.click(Hit::Grid(!usual.0));
        u.enlarge(2.0, 0.0);
        u.click(Hit::Head(1));
        let own = way(&u);
        assert!(own.0 != usual.0 && own.1 != usual.1 && own.2 == (1, false));
        u.go(r"C:\Windows\System32");
        assert_eq!(way(&u), usual); // not the ones below it
        u.up();
        assert_eq!(way(&u), own);
        u.open_tab(r"C:\Users");
        assert_eq!(way(&u), usual);
        u.turn(0);
        assert_eq!(way(&u), own);
        u.go(r"c:\windows\system32");
        u.go(r"c:\WINDOWS");
        assert_eq!((way(&u), own_views()), (own, 1));
        // what is found may look different, but only until the search is over
        u.tab().query.text = "x".into();
        u.click(Hit::Grid(!own.0));
        u.click(Hit::Head(3));
        assert!(way(&u) != own);
        u.click(Hit::Clear);
        assert_eq!((way(&u), own_views()), (own, 1));
        assert!(views("1\t100\t9\t0\tC:\\x\nnonsense\n1\t\t0\t0\ty").is_empty());
        forget_views();
        u.up();
        u.back(false);
        assert_eq!(way(&u), usual);
    }

    #[test]
    fn tabs_and_the_way_back() {
        let _one = ONE.lock().unwrap();
        let mut u = window("");
        u.go(r"C:\Windows");
        u.go(r"C:\Windows\System32");
        u.back(false);
        assert_eq!((u.now().path.as_str(), u.now().ahead.len()), (r"C:\Windows", 1));
        u.back(true);
        u.up();
        assert_eq!((u.now().path.as_str(), u.now().ahead.len(), u.now().back.len()), (r"C:\Windows", 0, 3));
        u.open_tab(r"C:\Users");
        assert_eq!((u.at, u.tabs.len()), (1, 2));
        assert!(!u.shut_tab(0) && u.now().path == r"C:\Users" && u.shut_tab(0));
    }

    /// Pictures of the window: SHOTS=folder, and how long the largest folder takes.
    #[test]
    #[ignore]
    fn pictures() {
        unsafe { _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        shell::begin();
        for _ in 0..3 { std::thread::spawn(painter); }
        let dir = std::env::var("SHOTS").unwrap();
        let mut glass = Pane::new(|| {}, pane::wallpaper()).unwrap();
        let user = std::env::var("USERPROFILE").unwrap();
        for (name, path, grid) in [("home", "".to_string(), false), ("list", r"C:\Windows".into(), false), ("grid", format!(r"{user}\Downloads"), true), ("big", r"C:\Windows\System32".into(), false)] {
            let t = Instant::now();
            let mut u = window(&path);
            println!("{name}: {} items read in {:?}", u.now().items.len(), t.elapsed());
            (u.grid, u.places) = (grid, places());
            u.colours();
            u.came -= std::time::Duration::from_secs(1);
            if name != "home" { u.pick(3, false, false); u.pick(5, true, false) }
            let from = Instant::now();
            while from.elapsed().as_millis() < 2500 { u.news(); u.draw(); std::thread::sleep(std::time::Duration::from_millis(15)) }
            println!("{} pictures wait", WISHES.0.lock().unwrap().len());
            let best = (0..10).map(|_| { let t = Instant::now(); u.draw(); t.elapsed() }).min().unwrap();
            println!("one frame {best:?}");
            let size = (u.img.w + 48, u.img.h + 48);
            let shot = glass.picture(&u.shape((120, 60), size, 24.0), &u.img);
            let mut b: Vec<u8> = [size.0 as u32, size.1 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
            b.extend(shot.px.iter().flat_map(|p| p.to_le_bytes()));
            std::fs::write(format!("{dir}/page-{name}.raw"), b).unwrap();
        }
    }
}
