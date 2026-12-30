//! What the programs and the parts of the computer are doing, for Task Manager. Read once a second on a thread of its own.
//! One question to Windows brings all programs at once, so nothing has to be opened to read it.
use crate::glass::Image;
use crate::parts::{Parts, View};
use crate::{panel, win};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Performance::PDH_FMT;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::core::HSTRING;

pub const KEPT: usize = 60; // seconds in a graph
pub const PLAIN: PDH_FMT = PDH_FMT(0x200 | 0x8000); // a number with decimals, not cut off at 100

#[derive(Clone, Default, Debug)]
pub struct Proc {
    pub pid: u32,
    pub born: i64, // tells it from a later one with the same number
    pub name: String, // of the file
    pub path: String,
    pub cpu: f32, // percent of the whole processor
    pub gpu: f32,
    pub mem: u64, // bytes nobody else uses
    pub set: u64, // and with what is shared
    pub disk: f64, // bytes read and written a second
    pub threads: u32,
    pub handles: u32,
    pub time: i64,
    pub moved: u64,
}

/// How a program is called, and its icon.
#[derive(Clone, Default)]
pub struct Face {
    pub name: String,
    pub icon: Option<Arc<Image>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part { Cpu, Memory, Gpu, Disk, Network }
pub const PARTS: [Part; 5] = [Part::Cpu, Part::Memory, Part::Gpu, Part::Disk, Part::Network];

#[derive(Clone, Default)]
pub struct Totals {
    pub cpu: f32,
    pub memory: (u64, u64), // used, all
    pub promised: (u64, u64), // what programs asked for, and how much there can be
    pub cached: u64,
    pub gpu: f32,
    pub disk: f32, // percent of the time it is busy
    pub down: f64, // bytes a second
    pub up: f64,
    pub count: (u32, u32, u32), // programs, threads, handles
    pub running: u64, // seconds since Windows started
}

#[derive(Default)]
pub struct Now {
    pub procs: Vec<Proc>,
    pub faces: HashMap<String, Face>, // by path
    pub totals: Totals,
    pub past: [Vec<f32>; 5], // the last minute of each of PARTS, 0 to 1, but bytes a second for the network
    pub views: [Vec<View>; 5], // each graphics card, disk and network card by itself
    pub cores: Vec<Vec<f32>>, // the last minute of each logical processor
    pub fresh: u32, // counts up with every reading
}

pub static NOW: Mutex<Option<Now>> = Mutex::new(None);
pub static ICON: AtomicI32 = AtomicI32::new(24);
/// Nobody looks at it: the window is minimized.
pub static RESTING: AtomicBool = AtomicBool::new(false);
static HURRY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Reads again at once, after a program was ended.
pub fn hurry() {
    *HURRY.0.lock().unwrap() = true;
    HURRY.1.notify_all();
}

#[link(name = "ntdll")]
unsafe extern "system" {
    pub fn NtQuerySystemInformation(class: i32, into: *mut u8, size: u32, needed: *mut u32) -> i32;
}

/// All programs from the list Windows gives, SYSTEM_PROCESS_INFORMATION one after the other.
fn programs(buf: &mut Vec<u64>) -> Vec<Proc> {
    let mut need = 0;
    // it can grow between two questions
    while unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr() as _, buf.len() as u32 * 8, &mut need) } != 0 {
        if need as usize > 64 << 20 {
            return vec![];
        }
        buf.resize(need as usize / 8 + 8192, 0);
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
    let (mut at, mut v) = (0, vec![]);
    loop {
        let long = |o: usize| u64::from_le_bytes(bytes[at + o..at + o + 8].try_into().unwrap());
        let short = |o: usize| u32::from_le_bytes(bytes[at + o..at + o + 4].try_into().unwrap());
        let (len, text) = (short(56) as usize & 0xFFFF, long(64) as usize);
        let from = text.wrapping_sub(bytes.as_ptr() as usize); // the name lies in the same list
        let name = bytes.get(from..from.saturating_add(len)).map(|b| String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()));
        let pid = long(80) as u32;
        if pid != 0 { // that is the time nobody uses
            v.push(Proc { pid, born: long(32) as i64, name: name.unwrap_or_default(), mem: long(8), set: long(144), time: (long(40) + long(48)) as i64, moved: long(232).wrapping_add(long(240)),
                threads: short(4), handles: short(96), ..Default::default() });
        }
        let next = short(0) as usize;
        if next == 0 {
            return v;
        }
        at += next;
    }
}

/// Where the file of a program is. Windows tells this about every program, also those we may not open.
fn path_of(pid: u32, drives: &[(String, String)]) -> String {
    #[repr(C)]
    struct Ask { pid: usize, len: u16, most: u16, text: *mut u16 }
    let mut buf = [0u16; 1024];
    let mut a = Ask { pid: pid as usize, len: 0, most: 2046, text: buf.as_mut_ptr() };
    if unsafe { NtQuerySystemInformation(88, &mut a as *mut _ as _, size_of::<Ask>() as u32, std::ptr::null_mut()) } != 0 {
        return String::new();
    }
    let long = String::from_utf16_lossy(&buf[..a.len as usize / 2]); // \Device\HarddiskVolume3\Windows\...
    drives.iter().find_map(|(d, to)| Some(format!("{d}{}", long.strip_prefix(to.as_str()).filter(|r| r.starts_with('\\'))?))).unwrap_or_default()
}

/// What Windows calls each drive letter inside.
fn drives() -> Vec<(String, String)> {
    ('A'..='Z').filter_map(|c| {
        let (d, mut to) = (format!("{c}:"), [0u16; 300]);
        let n = unsafe { QueryDosDeviceW(&HSTRING::from(&d), Some(&mut to)) } as usize;
        (n > 0).then(|| (d, String::from_utf16_lossy(&to[..to.iter().position(|c| *c == 0).unwrap_or(0)])))
    }).collect()
}

fn idle_and_all() -> (u64, u64) {
    let (mut i, mut k, mut u) = Default::default();
    unsafe { _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) };
    let n = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    (n(i), n(k) + n(u)) // the time in the kernel counts the idle time too
}

/// What the new list says about the time since the old one.
fn compare(new: &mut [Proc], old: &HashMap<(u32, i64), (i64, u64)>, seconds: f64, cores: f64) {
    for p in new {
        if let Some((time, moved)) = old.get(&(p.pid, p.born)) {
            p.cpu = ((p.time - time) as f64 / 1e5 / seconds / cores).clamp(0.0, 100.0) as f32;
            p.disk = p.moved.saturating_sub(*moved) as f64 / seconds;
        }
    }
}

pub fn start() {
    std::thread::spawn(|| {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) }; // for the icons
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let (mut buf, drives) = (vec![], drives());
        let mut paths: HashMap<(u32, i64), String> = HashMap::new();
        let mut faces: HashMap<String, Face> = HashMap::new();
        let (mut last, mut old, mut times) = (Instant::now(), HashMap::new(), idle_and_all());
        let mut fresh = 0;
        let mut parts = None::<Parts>;
        loop {
            // ---- read
            let mut all = programs(&mut buf);
            let seconds = std::mem::replace(&mut last, Instant::now()).elapsed().as_secs_f64().max(0.01);
            compare(&mut all, &old, seconds, cores);
            old = all.iter().map(|p| ((p.pid, p.born), (p.time, p.moved))).collect();
            let mut t = Totals { running: unsafe { GetTickCount64() } / 1000, count: (all.len() as u32, all.iter().map(|p| p.threads).sum(), all.iter().map(|p| p.handles).sum()), ..Default::default() };
            let now = idle_and_all();
            t.cpu = (100.0 - 100.0 * (now.0 - times.0) as f32 / (now.1 - times.1).max(1) as f32).clamp(0.0, 100.0);
            times = now;
            let mut p = PERFORMANCE_INFORMATION::default();
            unsafe { _ = GetPerformanceInfo(&mut p, size_of::<PERFORMANCE_INFORMATION>() as u32) };
            let page = p.PageSize as u64;
            t.memory = ((p.PhysicalTotal - p.PhysicalAvailable) as u64 * page, p.PhysicalTotal as u64 * page);
            t.promised = (p.CommitTotal as u64 * page, p.CommitLimit as u64 * page);
            t.cached = p.SystemCache as u64 * page;
            let (mut views, cores) = parts.as_mut().map(|x| x.read(&mut t, &p, &mut all, seconds)).unwrap_or_default();
            (t.down, t.up) = views[4].iter().fold((0.0, 0.0), |a, v| (a.0 + v.moved.0, a.1 + v.moved.1));
            // the path of a program never changes, so it is asked for only once
            paths.retain(|k, _| old.contains_key(k));
            for p in &mut all {
                p.path = paths.entry((p.pid, p.born)).or_insert_with(|| path_of(p.pid, &drives)).clone();
            }
            // ---- tell
            fresh += 1;
            {
                let mut n = NOW.lock().unwrap();
                let n = n.get_or_insert_default();
                let read = parts.is_some();
                let now = [t.cpu / 100.0, t.memory.0 as f32 / t.memory.1.max(1) as f32, t.gpu / 100.0, t.disk / 100.0, (t.down + t.up) as f32];
                for (past, v) in n.past.iter_mut().zip(now) {
                    if read { keep(past, v) } // before that there is nothing to compare with
                }
                n.cores.resize(cores.len(), vec![]);
                n.cores.iter_mut().zip(cores).for_each(|(past, v)| keep(past, v));
                for (new, old) in views.iter_mut().zip(&mut n.views) {
                    for v in new {
                        v.past = old.iter_mut().find(|o| o.title == v.title && o.name == v.name).map(|o| std::mem::take(&mut o.past)).unwrap_or_default();
                        keep(&mut v.past, v.now);
                    }
                }
                n.views = views;
                (n.procs, n.totals, n.fresh) = (all, t, fresh);
            }
            panel::poke();
            // ---- until the next time: names and icons, a few at once
            let mut wait = Duration::from_millis(if fresh == 1 { 200 } else { 1000 });
            if fresh == 2 {
                // these take a moment to load, and the window should not wait for them
                parts = Some(Parts::new());
                wait = Duration::from_millis(400);
            }
            // the large ones first, those are at the top of the list
            let mut missing: Vec<(u64, String)> = { let n = NOW.lock().unwrap(); n.iter().flat_map(|n| &n.procs).filter(|p| !p.path.is_empty() && !faces.contains_key(&p.path)).map(|p| (p.mem, p.path.clone())).collect() };
            missing.sort_by(|a, b| b.cmp(a));
            let (mut told, mut new) = (Instant::now(), 0);
            for (_, path) in missing {
                if faces.contains_key(&path) {
                    continue;
                }
                let name = win::AppId { id: String::new(), exe: path.clone() }.name();
                faces.insert(path.clone(), Face { name: name.trim().into(), icon: win::icon(&path, ICON.load(Relaxed)).map(Arc::new) });
                new += 1;
                if last.elapsed() > wait {
                    break;
                }
                if told.elapsed().as_millis() > 150 {
                    if let Some(n) = NOW.lock().unwrap().as_mut() { n.faces = faces.clone() }
                    panel::poke();
                    (told, new) = (Instant::now(), 0);
                }
            }
            if new > 0 {
                if let Some(n) = NOW.lock().unwrap().as_mut() { n.faces = faces.clone() }
                panel::poke();
            }
            let mut now = HURRY.0.lock().unwrap();
            while !*now && (last.elapsed() < wait || RESTING.load(Relaxed)) {
                now = HURRY.1.wait_timeout(now, wait.saturating_sub(last.elapsed()).max(Duration::from_millis(5))).unwrap().0;
            }
            *now = false;
        }
    });
}

/// A program with everything it has running, for the widgets.
#[derive(Clone, Default, Debug)]
pub struct App {
    pub name: String,
    pub path: String,
    pub cpu: f32, // percent of the whole processor
    pub mem: u64,
}

#[derive(Clone, Default)]
pub struct Brief {
    pub cpu: f32, // percent, like the two below
    pub gpu: f32,
    pub disk: f32,
    pub memory: (u64, u64), // used, all
    pub down: f64, // bytes a second
    pub up: f64,
    pub apps: Vec<App>,
}

/// What the widgets show, for a small part of the work of `start`: they are there all day.
pub struct Sampler {
    buf: Vec<u64>,
    drives: Vec<(String, String)>,
    paths: HashMap<(u32, i64), String>,
    old: HashMap<(u32, i64), (i64, u64)>,
    times: (u64, u64),
    net: (u64, u64),
    meter: crate::parts::Meter,
    last: Instant,
}

impl Sampler {
    pub fn new() -> Self {
        Sampler { buf: vec![], drives: drives(), paths: HashMap::new(), old: HashMap::new(), times: idle_and_all(), net: crate::parts::traffic(), meter: crate::parts::Meter::new(), last: Instant::now() }
    }

    /// Everything counts since the last time.
    pub fn read(&mut self) -> Brief {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let mut all = programs(&mut self.buf);
        let seconds = std::mem::replace(&mut self.last, Instant::now()).elapsed().as_secs_f64().max(0.01);
        compare(&mut all, &self.old, seconds, cores);
        self.old = all.iter().map(|p| ((p.pid, p.born), (p.time, p.moved))).collect();
        let (now, net) = (idle_and_all(), crate::parts::traffic());
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe { _ = GlobalMemoryStatusEx(&mut m) };
        let (gpu, disk) = self.meter.read();
        let mut b = Brief { cpu: (100.0 - 100.0 * (now.0 - self.times.0) as f32 / (now.1 - self.times.1).max(1) as f32).clamp(0.0, 100.0), gpu, disk, memory: (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys),
            down: net.0.saturating_sub(self.net.0) as f64 / seconds, up: net.1.saturating_sub(self.net.1) as f64 / seconds, apps: vec![] };
        (self.times, self.net) = (now, net);
        self.paths.retain(|k, _| self.old.contains_key(k));
        let mut by: HashMap<&str, App> = HashMap::new();
        for p in &all {
            self.paths.entry((p.pid, p.born)).or_insert_with(|| path_of(p.pid, &self.drives));
        }
        for p in &all {
            let path = self.paths[&(p.pid, p.born)].as_str();
            if path.is_empty() { continue } // parts of Windows itself, with nothing to end or open
            let a = by.entry(path).or_insert_with(|| App { name: p.name.clone(), path: path.into(), ..Default::default() });
            (a.cpu, a.mem) = (a.cpu + p.cpu, a.mem + p.mem);
        }
        b.apps = by.into_values().collect();
        b
    }
}

/// The last minute, and a value more.
fn keep(past: &mut Vec<f32>, v: f32) {
    past.push(v);
    if past.len() > KEPT + 1 { past.remove(0); }
}

pub fn speed(b: f64) -> String {
    match b {
        b if b < 1024.0 => "0 KB/s".into(),
        b if b < 1024.0 * 1000.0 => format!("{:.0} KB/s", b / 1024.0),
        b if b < 1048576.0 * 1000.0 => format!("{:.1} MB/s", b / 1048576.0),
        b => format!("{:.2} GB/s", b / 1073741824.0),
    }
}

pub fn cpu_name() -> String {
    crate::system::reg::words(r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default().trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ourselves_and_our_work() {
        let mut buf = vec![];
        let first = programs(&mut buf);
        let (me, t) = (std::process::id(), Instant::now());
        let mut n = 0u64;
        while t.elapsed().as_millis() < 300 { n = std::hint::black_box(n + 1) }
        let mut second = programs(&mut buf);
        compare(&mut second, &first.iter().map(|p| ((p.pid, p.born), (p.time, p.moved))).collect(), t.elapsed().as_secs_f64(), 1.0);
        let p = second.iter().find(|p| p.pid == me).unwrap();
        assert!(p.cpu > 50.0 && p.mem > 100_000 && p.threads > 0 && p.handles > 0 && !p.name.is_empty(), "{p:?}");
        assert!(second.len() > 20 && second.iter().any(|p| p.name.eq_ignore_ascii_case("explorer.exe")));
        assert_eq!(path_of(me, &drives()).to_lowercase(), std::env::current_exe().unwrap().to_string_lossy().to_lowercase());
    }

    /// What one reading costs.
    #[test]
    #[ignore]
    fn costs() {
        let time = |name: &str, f: &mut dyn FnMut()| { let t = Instant::now(); f(); println!("{name}: {:?}", t.elapsed()) };
        let mut buf = vec![];
        for _ in 0..2 { time("programs", &mut || _ = programs(&mut buf)) }
        let all = programs(&mut buf);
        let drives = drives();
        time("paths", &mut || println!("{} without a path", all.iter().filter(|p| path_of(p.pid, &drives).is_empty()).count()));
    }
}
