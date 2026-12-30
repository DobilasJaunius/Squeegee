//! The parts of the computer for the graphs of Task Manager: how busy each one is, and all that Windows tells about it.
use crate::system::{self, reg, size};
use crate::usage::{PLAIN, Proc, Totals, speed};
use crate::more;
use std::collections::HashMap;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::PERFORMANCE_INFORMATION;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::{IsProcessorFeaturePresent, PROCESSOR_FEATURE_ID};
use windows::core::{HSTRING, PCWSTR, w};

pub type Facts = Vec<(&'static str, String)>;

/// Something with a graph of its own: the processor, one graphics card, one disk, one network card.
#[derive(Clone, Default, Debug)]
pub struct View {
    pub name: String,  // to choose it by
    pub title: String, // of the hardware
    pub now: f32,      // 0 to 1, or bytes a second for the network
    pub moved: (f64, f64), // bytes a second in and out, of a network card
    pub past: Vec<f32>,
    pub facts: Facts,
}

/// Which program uses which part of which graphics card: "pid_4040_luid_0x..._phys_0_eng_3_engtype_3D".
fn engine(name: &str) -> Option<(u32, &str)> {
    let (pid, rest) = name.strip_prefix("pid_")?.split_once('_')?;
    Some((pid.parse().ok()?, rest))
}

const DISK: [PCWSTR; 6] = [w!(r"\PhysicalDisk(*)\% Idle Time"), w!(r"\PhysicalDisk(*)\Disk Read Bytes/sec"), w!(r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
    w!(r"\PhysicalDisk(*)\Avg. Disk sec/Transfer"), w!(r"\PhysicalDisk(*)\Disk Transfers/sec"), w!(r"\PhysicalDisk(*)\Current Disk Queue Length")];

struct Counters { query: PDH_HQUERY, gpu: PDH_HCOUNTER, own: PDH_HCOUNTER, shared: PDH_HCOUNTER, pace: PDH_HCOUNTER, switches: PDH_HCOUNTER, faults: PDH_HCOUNTER, disk: [PDH_HCOUNTER; 6] }

impl Counters {
    fn new() -> Self {
        unsafe {
            let mut query = Default::default();
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            let add = |path| { let mut c = Default::default(); PdhAddEnglishCounterW(query, path, 0, &mut c); c }; // one that is not there reads as nothing
            Counters { query, gpu: add(w!(r"\GPU Engine(*)\Utilization Percentage")), own: add(w!(r"\GPU Adapter Memory(*)\Dedicated Usage")), shared: add(w!(r"\GPU Adapter Memory(*)\Shared Usage")),
                pace: add(w!(r"\Processor Information(_Total)\% Processor Performance")), switches: add(w!(r"\System\Context Switches/sec")), faults: add(w!(r"\Memory\Pages Input/sec")), disk: DISK.map(add) }
        }
    }

    fn one(c: PDH_HCOUNTER) -> Option<f64> {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        unsafe { (PdhGetFormattedCounterValue(c, PLAIN, None, &mut v) == 0).then(|| v.Anonymous.doubleValue) }
    }

    fn many(c: PDH_HCOUNTER, mut each: impl FnMut(&str, f64)) {
        let (mut size, mut n) = (0, 0);
        unsafe {
            PdhGetFormattedCounterArrayW(c, PLAIN, &mut size, &mut n, None);
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let first = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if size == 0 || PdhGetFormattedCounterArrayW(c, PLAIN, &mut size, &mut n, Some(first)) != 0 {
                return;
            }
            for i in std::slice::from_raw_parts(first, n as usize) {
                if i.FmtValue.CStatus == 0 {
                    each(&i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue);
                }
            }
        }
    }
}

/// How busy the graphics cards and the disks are, in percent, and nothing else.
pub struct Meter { query: PDH_HQUERY, gpu: PDH_HCOUNTER, idle: PDH_HCOUNTER }

impl Meter {
    pub fn new() -> Self {
        unsafe {
            let mut query = Default::default();
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            let add = |path| { let mut c = Default::default(); PdhAddEnglishCounterW(query, path, 0, &mut c); c };
            let m = Meter { query, gpu: add(w!(r"\GPU Engine(*)\Utilization Percentage")), idle: add(w!(r"\PhysicalDisk(_Total)\% Idle Time")) };
            PdhCollectQueryData(query);
            m
        }
    }

    pub fn read(&self) -> (f32, f32) {
        unsafe { PdhCollectQueryData(self.query) };
        let mut engines = HashMap::<String, f64>::new();
        Counters::many(self.gpu, |name, v| if v > 0.0 && let Some((_, rest)) = engine(name) { *engines.entry(rest.into()).or_default() += v });
        // the busiest engine counts, like in the Task Manager of Windows
        (engines.into_values().fold(0.0, f64::max).min(100.0) as f32, Counters::one(self.idle).map_or(0.0, |v| (100.0 - v).clamp(0.0, 100.0)) as f32)
    }
}

/// Bytes that came in and went out through all network cards.
pub fn traffic() -> (u64, u64) {
    network().iter().fold((0, 0), |a, n| (a.0 + n.came, a.1 + n.went))
}

// ---- processor

/// Cores, those that save power, packages, and the caches by level.
fn processor() -> Facts {
    let mut len = 0;
    unsafe { _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut len) };
    let mut b = vec![0u64; len as usize / 8 + 1];
    if unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(b.as_mut_ptr() as _), &mut len) }.is_err() {
        return vec![];
    }
    let b = unsafe { std::slice::from_raw_parts(b.as_ptr() as *const u8, len as usize) };
    let int = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let (mut at, mut classes, mut packages, mut cache) = (0, vec![], 0, [0u64; 5]);
    while at + 20 <= b.len() && int(at + 4) > 0 {
        match int(at) {
            0 => classes.push(b[at + 9]),
            2 => cache[(b[at + 8] as usize).min(4)] += int(at + 12) as u64,
            3 => packages += 1,
            _ => {}
        }
        at += int(at + 4) as usize;
    }
    let best = classes.iter().max().copied().unwrap_or(0);
    let small = classes.iter().filter(|c| **c < best).count();
    let kb = |v: u64| if v >= 1 << 20 { format!("{:.1} MB", v as f64 / 1048576.0) } else { format!("{} KB", v >> 10) };
    let machine = unsafe { IsProcessorFeaturePresent(PROCESSOR_FEATURE_ID(21)) }.as_bool();
    #[cfg(target_arch = "x86_64")]
    let machine = machine || std::arch::x86_64::__cpuid(1).ecx >> 31 == 1; // hides itself once Windows uses it
    let mut v = vec![("Sockets", packages.to_string()), ("Cores", if small > 0 { format!("{} + {small} efficient", classes.len() - small) } else { classes.len().to_string() }),
        ("Logical processors", std::thread::available_parallelism().map_or(0, |n| n.get()).to_string()), ("Virtualization", if machine { "Enabled" } else { "Disabled" }.into())];
    v.extend(["L1 cache", "L2 cache", "L3 cache"].into_iter().zip(&cache[1..]).filter(|c| *c.1 > 0).map(|(n, v)| (n, kb(*v))));
    v
}

/// How long each logical processor did nothing, and all of its time.
fn cores() -> Vec<(i64, i64)> {
    let mut b = vec![[0i64; 6]; 256];
    let mut len = 0;
    if unsafe { crate::usage::NtQuerySystemInformation(8, b.as_mut_ptr() as _, 256 * 48, &mut len) } != 0 {
        return vec![];
    }
    b.truncate(len as usize / 48);
    b.into_iter().map(|c| (c[0], c[1] + c[2])).collect() // the time in the kernel counts the idle time too
}

// ---- memory

/// The memory sticks from what the maker of the computer wrote into its firmware (SMBIOS, type 17).
fn sticks(b: &[u8]) -> Facts {
    let (mut at, mut found, mut slots) = (0, vec![], 0);
    let mut about: Facts = vec![];
    while at + 4 <= b.len() {
        let (kind, len) = (b[at], b[at + 1] as usize);
        if len < 4 || at + len > b.len() {
            break;
        }
        let one = &b[at..at + len];
        let mut end = at + len;
        while end + 1 < b.len() && (b[end], b[end + 1]) != (0, 0) { end += 1 }
        let words: Vec<String> = b[at + len..end.min(b.len())].split(|c| *c == 0).map(|w| String::from_utf8_lossy(w).trim().to_string()).collect();
        let short = |i: usize| one.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        let word = |i: usize| one.get(i).and_then(|n| words.get((*n as usize).wrapping_sub(1))).cloned().unwrap_or_default();
        if kind == 17 {
            slots += 1;
            let mb = match short(0x0C) { 0x7FFF => u32::from(short(0x1C)) | u32::from(short(0x1E)) << 16, n => (n & 0x7FFF) as u32 };
            if mb > 0 && short(0x0C) != 0xFFFF {
                found.push(mb);
                if found.len() == 1 {
                    let pace = if short(0x20) > 0 { short(0x20) } else { short(0x15) };
                    let type_ = match one.get(0x12) { Some(0x18) => "DDR3", Some(0x1A) => "DDR4", Some(0x1B..=0x1D) => "LPDDR", Some(0x1E) => "LPDDR4", Some(0x22) => "DDR5", Some(0x23) => "LPDDR5", _ => "" };
                    let form = match one.get(0x0E) { Some(9) => "DIMM", Some(0x0D) => "SODIMM", Some(0x0B) => "Soldered", _ => "" };
                    about = vec![("Speed", format!("{pace} MT/s")), ("Type", type_.into()), ("Form factor", form.into()), ("Maker", word(0x17)), ("Part number", word(0x1A))];
                }
            }
        }
        at = end + 2;
    }
    if !found.is_empty() {
        about.insert(1, ("Slots used", format!("{} of {slots}", found.len())));
        about.insert(2, ("Sticks", found.iter().map(|mb| format!("{} GB", mb / 1024)).collect::<Vec<_>>().join(" + ")));
    }
    about.retain(|f| !f.1.is_empty());
    about
}

fn firmware() -> Vec<u8> {
    unsafe {
        let mut b = vec![0; GetSystemFirmwareTable(RSMB, 0, None) as usize];
        GetSystemFirmwareTable(RSMB, 0, Some(&mut b));
        if b.len() > 8 { b.split_off(8) } else { vec![] }
    }
}

// ---- graphics cards

#[repr(C)]
struct Opened { luid: LUID, handle: u32 }
#[repr(C)]
struct Query { handle: u32, kind: i32, data: *mut core::ffi::c_void, size: u32 }
#[repr(C)]
#[derive(Default)]
struct Health { index: u32, clock: u64, most: u64, most_oc: u64, bandwidth: u64, pcie: u64, fan: u32, power: u32, heat: u32, state: u8 }

#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTOpenAdapterFromLuid(a: *mut Opened) -> i32;
    fn D3DKMTQueryAdapterInfo(q: *const Query) -> i32;
}

struct Card { keys: Vec<String>, handle: u32, name: String, own: u64, shared: u64, driver: Facts }

/// The graphics cards, the one with the most memory first.
fn cards() -> Vec<Card> {
    let mut all: Vec<Card> = vec![];
    const DRIVERS: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return all };
        for d in (0..).map_while(|i| f.EnumAdapters1(i).ok()).filter_map(|a| a.GetDesc1().ok()).filter(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0) {
            let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
            let mut o = Opened { luid: d.AdapterLuid, handle: 0 };
            _ = D3DKMTOpenAdapterFromLuid(&mut o);
            let folder = reg::keys(DRIVERS).into_iter().map(|k| format!(r"{DRIVERS}\{k}")).find(|k| reg::words(k, "DriverDesc").is_some_and(|n| n == name));
            let driver = folder.map_or(vec![], |k| [("Driver version", "DriverVersion"), ("Driver date", "DriverDate"), ("Location", "")].into_iter()
                .filter_map(|(n, v)| Some((n, reg::words(&k, v).filter(|t| !t.is_empty())?))).collect());
            let key = format!("luid_0x{:08X}_0x{:08X}", d.AdapterLuid.HighPart, d.AdapterLuid.LowPart).to_lowercase();
            // ponytail: programs that make virtual screens list the same card once more, so two of the same kind count as one
            if let Some(same) = all.iter_mut().find(|c| c.name == name && c.own == d.DedicatedVideoMemory as u64) {
                if !same.keys.contains(&key) { same.keys.push(key) }
            } else {
                all.push(Card { keys: vec![key], handle: o.handle, name, own: d.DedicatedVideoMemory as u64, shared: d.SharedSystemMemory as u64, driver });
            }
        }
    }
    all.sort_by_key(|c| std::cmp::Reverse(c.own));
    all
}

fn health(c: &Card) -> Option<Health> {
    let mut h = Health::default();
    let q = Query { handle: c.handle, kind: 62, data: &mut h as *mut _ as _, size: size_of::<Health>() as u32 };
    (c.handle != 0 && unsafe { D3DKMTQueryAdapterInfo(&q) } == 0).then_some(h)
}

// ---- disks

struct Disk { number: u32, handle: HANDLE, name: String, about: Facts }

fn ask<const N: usize>(h: HANDLE, code: u32, input: &[u32]) -> Option<[u8; N]> {
    let (mut out, mut n) = ([0u8; N], 0);
    unsafe { DeviceIoControl(h, code, Some(input.as_ptr() as _), size_of_val(input) as u32, Some(out.as_mut_ptr() as _), N as u32, Some(&mut n), None) }.ok()?;
    (n > 0).then_some(out)
}
const PROPERTY: u32 = 0x2D1400; // IOCTL_STORAGE_QUERY_PROPERTY

fn disks() -> Vec<Disk> {
    (0..16).filter_map(|number| {
        // without asking for access to what is on it, that needs no permission
        let handle = unsafe { CreateFileW(&HSTRING::from(format!(r"\\.\PhysicalDrive{number}")), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None) }.ok()?;
        let d = ask::<1024>(handle, PROPERTY, &[0, 0, 0]);
        let int = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let (mut name, mut about) = (String::new(), vec![]);
        if let Some(d) = d {
            let text = |at: usize| match int(&d, at) as usize { 0 => String::new(), o => String::from_utf8_lossy(d.get(o..).unwrap_or(&[]).split(|c| *c == 0).next().unwrap_or(&[])).trim().to_string() };
            name = text(16);
            let bus = match int(&d, 28) { 7 => "USB", 8 => "RAID", 11 => "SATA", 12 => "SD", 17 => "NVMe", _ => "" };
            let turns = ask::<12>(handle, PROPERTY, &[7, 0, 0]).is_some_and(|s| s[8] != 0);
            about.push(("Type", format!("{}{}", if turns { "HDD" } else { "SSD" }, if bus.is_empty() { String::new() } else { format!(" ({bus})") })));
            if !text(20).is_empty() { about.push(("Firmware", text(20))) }
        }
        if let Some(g) = ask::<64>(handle, 0x700A0, &[]) {
            about.insert(0, ("Capacity", size(u64::from_le_bytes(g[24..32].try_into().unwrap()))));
        }
        Some(Disk { number, handle, name, about })
    }).collect()
}

fn heat(d: &Disk) -> Option<i16> {
    let t = ask::<64>(d.handle, PROPERTY, &[52, 0, 0])?;
    (t[12] > 0).then(|| i16::from_le_bytes([t[26], t[27]])).filter(|t| (1..120).contains(t))
}

// ---- network

#[derive(Clone, Default)]
struct Net { name: String, about: String, came: u64, went: u64, pace: (u64, u64), wireless: bool }

/// Real network cards that are connected, with the bytes that came in and went out since then.
fn network() -> Vec<Net> {
    let (mut all, mut table) = (vec![], std::ptr::null_mut());
    unsafe {
        if GetIfTable2(&mut table) == NO_ERROR {
            let t = &*table;
            for i in std::slice::from_raw_parts(t.Table.as_ptr(), t.NumEntries as usize) {
                if i.InterfaceAndOperStatusFlags._bitfield & 1 != 0 && i.OperStatus == IfOperStatusUp { // hardware
                    let text = |t: &[u16]| String::from_utf16_lossy(t).trim_end_matches('\0').to_string();
                    all.push(Net { name: text(&i.Alias), about: text(&i.Description), came: i.InOctets, went: i.OutOctets, pace: (i.ReceiveLinkSpeed, i.TransmitLinkSpeed), wireless: i.Type == 71 });
                }
            }
            FreeMibTable(table as _);
        }
    }
    all.sort_by_key(|n| std::cmp::Reverse(n.came));
    all
}

fn pace(bits: u64) -> String {
    if bits >= 1_000_000_000 { format!("{:.1} Gbit/s", bits as f64 / 1e9) } else { format!("{:.0} Mbit/s", bits as f64 / 1e6) }
}

// ---- all of it

pub struct Parts { counters: Counters, cpu: Facts, base: f64, sticks: Facts, installed: u64, cards: Vec<Card>, disks: Vec<Disk>, cores: Vec<(i64, i64)>, net: Vec<Net>, adapters: Vec<more::Adapter>, turn: u32 }

impl Parts {
    /// Takes a few hundred milliseconds.
    pub fn new() -> Self {
        let mut kb = 0;
        unsafe { _ = GetPhysicallyInstalledSystemMemory(&mut kb) };
        let base = reg::number(r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "~MHz").unwrap_or(0) as f64 / 1000.0;
        let p = Parts { counters: Counters::new(), cpu: processor(), base, sticks: sticks(&firmware()), installed: kb << 10, cards: cards(), disks: disks(), cores: cores(), net: network(), adapters: more::adapters(), turn: 0 };
        unsafe { PdhCollectQueryData(p.counters.query) };
        p
    }

    /// Reads everything, fills in what each program does with the graphics card, and gives a view of each thing by part,
    /// together with how busy each logical processor is.
    pub fn read(&mut self, t: &mut Totals, p: &PERFORMANCE_INFORMATION, procs: &mut [Proc], seconds: f64) -> ([Vec<View>; 5], Vec<f32>) {
        let c = &self.counters;
        unsafe { PdhCollectQueryData(c.query) };
        let percent = |v: f64| format!("{v:.0}%");
        // ---- processor
        let now = cores();
        let busy: Vec<f32> = now.iter().zip(&self.cores).map(|(n, o)| (1.0 - (n.0 - o.0) as f32 / (n.1 - o.1).max(1) as f32).clamp(0.0, 1.0)).collect();
        self.cores = now;
        let mut facts = vec![("Utilization", percent(t.cpu as f64)), ("Speed", format!("{:.2} GHz", self.base * Counters::one(c.pace).unwrap_or(100.0) / 100.0)), ("Processes", t.count.0.to_string()),
            ("Threads", t.count.1.to_string()), ("Handles", t.count.2.to_string()), ("Up time", format!("{}:{:02}:{:02}:{:02}", t.running / 86400, t.running / 3600 % 24, t.running / 60 % 60, t.running % 60)),
            ("Busiest core", busy.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(String::new(), |(i, v)| format!("{i} at {:.0}%", v * 100.0))),
            ("Context switches", Counters::one(c.switches).map_or(String::new(), |v| format!("{:.0} /s", v))), ("Base speed", format!("{:.2} GHz", self.base))];
        facts.extend(self.cpu.iter().cloned());
        let cpu = View { title: crate::usage::cpu_name(), now: t.cpu / 100.0, facts, ..Default::default() };
        // ---- memory
        let page = p.PageSize as u64;
        let squeezed = procs.iter().find(|p| p.name == "Memory Compression").map_or(0, |p| p.set);
        let mut facts = vec![("In use", size(t.memory.0)), ("Available", size(t.memory.1 - t.memory.0)), ("Committed", format!("{} of {}", size(t.promised.0), size(t.promised.1))), ("Cached", size(t.cached)),
            ("Compressed", size(squeezed)), ("Paged pool", size(p.KernelPaged as u64 * page)), ("Non-paged pool", size(p.KernelNonpaged as u64 * page)), ("Read back from disk", Counters::one(c.faults).map_or(String::new(), |v| format!("{:.0} pages/s", v))),
            ("Installed", size(self.installed)), ("Kept by hardware", size(self.installed.saturating_sub(t.memory.1)))];
        facts.extend(self.sticks.iter().cloned());
        let kind = self.sticks.iter().find(|s| s.0 == "Type").map_or(String::new(), |s| format!(" {}", s.1));
        let memory = View { title: format!("{}{kind}", size(self.installed)), now: t.memory.0 as f32 / t.memory.1.max(1) as f32, facts, ..Default::default() };
        // ---- graphics cards
        let (mut by_program, mut by_engine) = (HashMap::<(u32, String), f64>::new(), HashMap::<String, f64>::new());
        Counters::many(c.gpu, |name, v| if v > 0.0 && let Some((pid, rest)) = engine(name) {
            *by_program.entry((pid, rest.into())).or_default() += v;
            *by_engine.entry(rest.to_lowercase()).or_default() += v;
        });
        let mut most: HashMap<u32, f64> = HashMap::new();
        for ((pid, _), v) in by_program {
            let m = most.entry(pid).or_default();
            *m = m.max(v);
        }
        procs.iter_mut().for_each(|p| p.gpu = most.get(&p.pid).map_or(0.0, |v| v.min(100.0) as f32));
        let memory_of = |counter| { let mut m = HashMap::<String, u64>::new(); Counters::many(counter, |n, v| *m.entry(n.to_lowercase().split("_phys").next().unwrap_or_default().into()).or_default() += v as u64); m };
        let (own, shared) = (memory_of(c.own), memory_of(c.shared));
        let many = self.cards.len() > 1;
        let gpus: Vec<View> = self.cards.iter().map(|g| {
            // the busiest engine counts, like in the Task Manager of Windows
            let busy = |kind: &str| by_engine.iter().filter(|(k, _)| g.keys.iter().any(|g| k.starts_with(g)) && k.split("engtype_").nth(1).is_some_and(|e| e.starts_with(kind))).fold(0.0f64, |a, (_, v)| a.max(*v)).min(100.0);
            let (o, s) = (g.keys.iter().filter_map(|k| own.get(k)).sum::<u64>(), g.keys.iter().filter_map(|k| shared.get(k)).sum::<u64>());
            let mut facts = vec![("Utilization", percent(busy(""))), ("Dedicated memory", format!("{} of {}", size(o), size(g.own))), ("Shared memory", format!("{} of {}", size(s), size(g.shared))), ("All its memory", format!("{} of {}", size(o + s), size(g.own + g.shared))),
                ("3D", percent(busy("3d"))), ("Copy", percent(busy("copy"))), ("Video decode", percent(busy("videodec"))), ("Video encode", percent(busy("videoenc"))), ("Compute", percent(busy("compute")))];
            if let Some(h) = health(g) {
                if h.heat > 0 { facts.push(("Temperature", format!("{:.0} \u{B0}C", h.heat as f64 / 10.0))) }
                if h.fan > 0 { facts.push(("Fan", format!("{} rpm", h.fan))) }
                if h.power > 0 { facts.push(("Power", format!("{:.0}%", h.power as f64 / 10.0))) }
                if h.clock > 0 { facts.push(("Memory clock", format!("{:.0} MHz", h.clock as f64 / 1e6))) }
            }
            facts.extend(g.driver.iter().cloned());
            View { name: if many { g.name.replace("(TM)", "").replace("(R)", "") } else { String::new() }, title: g.name.clone(), now: busy("") as f32 / 100.0, facts, ..Default::default() }
        }).collect();
        t.gpu = gpus.iter().fold(0.0, |a, g| g.now.max(a)) * 100.0;
        // ---- disks
        let mut read: HashMap<String, [f64; 6]> = HashMap::new();
        for (i, c) in c.disk.iter().enumerate() {
            Counters::many(*c, |n, v| read.entry(n.into()).or_default()[i] = v);
        }
        let letters = system::drives();
        let mut disks: Vec<View> = self.disks.iter().filter_map(|d| {
            let (key, v) = read.iter().find(|(k, _)| k.split(' ').next() == Some(&d.number.to_string()))?; // "0 C: D:"
            let on: Vec<&str> = key.split(' ').skip(1).collect();
            let busy = (100.0 - v[0]).clamp(0.0, 100.0);
            let mut facts = vec![("Active time", percent(busy)), ("Read speed", speed(v[1])), ("Write speed", speed(v[2])), ("Response time", format!("{:.1} ms", v[3] * 1000.0)), ("Transfers", format!("{:.0} /s", v[4])), ("Waiting", format!("{:.0}", v[5]))];
            facts.extend(d.about.iter().cloned());
            if let Some(t) = heat(d) { facts.push(("Temperature", format!("{t} \u{B0}C"))) }
            for l in letters.iter().filter(|l| on.contains(&&l.root[..2])) {
                facts.push((["Used on C:", "Used on D:", "Used on E:", "Used on F:"].into_iter().find(|n| n.ends_with(&l.root[..2])).unwrap_or("Used"), format!("{} of {}", size(l.used), size(l.total))));
            }
            Some(View { name: format!("Disk {} {}", d.number, on.join(" ")).trim().into(), title: d.name.clone(), now: busy as f32 / 100.0, facts, ..Default::default() })
        }).collect();
        t.disk = disks.iter().fold(0.0, |a, d| d.now.max(a)) * 100.0;
        if disks.len() == 1 { disks[0].name.clear() }
        // ---- network
        let now = network();
        self.turn += 1;
        if self.turn % 15 == 0 || now.len() != self.net.len() { self.adapters = more::adapters() }
        let mut nets: Vec<View> = now.iter().map(|n| {
            let old = self.net.iter().find(|o| o.name == n.name).unwrap_or(n);
            let (down, up) = (n.came.saturating_sub(old.came) as f64 / seconds, n.went.saturating_sub(old.went) as f64 / seconds);
            let mut facts = vec![("Receive", speed(down)), ("Send", speed(up)), ("Received", size(n.came)), ("Sent", size(n.went)), ("Link speed", if n.pace.0 == n.pace.1 { pace(n.pace.0) } else { format!("{} / {}", pace(n.pace.0), pace(n.pace.1)) }),
                ("Kind", if n.wireless { "Wi-Fi" } else { "Ethernet" }.into())];
            if let Some(a) = self.adapters.iter().find(|a| a.name == n.name) {
                if let Some(ip) = a.ips.iter().find(|i| !i.contains(':')) { facts.push(("IPv4 address", ip.clone())) }
                if let Some(ip) = a.ips.iter().find(|i| i.contains(':')) { facts.push(("IPv6 address", ip.clone())) }
                facts.push(("Physical address", a.mac.clone()));
            }
            View { name: n.name.clone(), title: n.about.clone(), now: (down + up) as f32, moved: (down, up), facts, ..Default::default() }
        }).collect();
        if nets.len() == 1 { nets[0].name.clear() }
        self.net = now;
        let mut all = [vec![cpu], vec![memory], gpus, disks, nets];
        all.iter_mut().flatten().for_each(|v| v.facts.retain(|f| !f.1.is_empty()));
        (all, busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_memory_sticks_and_engine_names() {
        assert_eq!(engine("pid_4040_luid_0x0_0x1_phys_0_eng_3_engtype_3D"), Some((4040, "luid_0x0_0x1_phys_0_eng_3_engtype_3D")));
        assert_eq!(engine("nonsense"), None);
        let mut b = vec![17, 0x22, 0, 0];
        b.resize(0x22, 0);
        (b[0x0C], b[0x0D], b[0x0E], b[0x12], b[0x17], b[0x1A]) = (0, 0x40, 0x0D, 0x22, 1, 2); // 16384 MB
        (b[0x20], b[0x21]) = (0xC0, 0x12);
        b.extend(b"Maker\0ABC-1\0\0");
        let mut empty = vec![17, 0x22, 0, 0];
        empty.resize(0x22, 0);
        empty.extend(b"\0\0");
        b.extend(empty);
        let f = sticks(&b);
        let get = |n: &str| f.iter().find(|f| f.0 == n).map(|f| f.1.as_str());
        assert_eq!((get("Speed"), get("Slots used"), get("Sticks"), get("Type"), get("Maker"), get("Part number")), (Some("4800 MT/s"), Some("1 of 2"), Some("16 GB"), Some("DDR5"), Some("Maker"), Some("ABC-1")));
        assert!(sticks(&[17, 200, 0]).is_empty() && sticks(&[]).is_empty()); // cut off in the middle
    }

    /// Everything found on this computer, and what reading it costs.
    #[test]
    #[ignore]
    fn shows() {
        let t = std::time::Instant::now();
        let mut p = Parts::new();
        println!("begun in {:?}", t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(600));
        for i in 0..3 {
            let t = std::time::Instant::now();
            let (views, cores) = p.read(&mut Totals { memory: (1, 2), ..Default::default() }, &PERFORMANCE_INFORMATION::default(), &mut [], 0.6);
            println!("read in {:?}", t.elapsed());
            if i == 2 { println!("{views:#?} {cores:?}") }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}
