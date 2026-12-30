//! The pages of the settings window that need more than a value in the registry: lists of printers, senders, users and
//! so on, and settings that only a function of Windows can change.
use crate::dates;
use crate::lines::{Line, lines};
use crate::pages::{ALL, Act, Item, Key, button, choice, find, head, text};
use crate::system::{self as sys, param, reg, set_param};
use crate::{panel, win};
use std::sync::{LazyLock, Mutex};
use windows::Networking::Connectivity::NetworkInformation;
use windows::Networking::NetworkOperators::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Printing::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::NetManagement::*;
use windows::Win32::Networking::WinInet::*;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::Security::Authentication::Identity::*;
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Com::*;
use windows::Win32::System::Search::*;
use windows::Win32::System::SecurityCenter::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::System::UpdateAgent::*;
use windows::Win32::System::Variant::VT_DATE;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutList, HKL};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Result, w};

const CV: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion";
const CONSENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
const GEOMETRY: SYSTEM_PARAMETERS_INFO_ACTION = SYSTEM_PARAMETERS_INFO_ACTION(0x2029); // size of the mouse pointer, not in the headers
const PAD: [SYSTEM_PARAMETERS_INFO_ACTION; 2] = [SYSTEM_PARAMETERS_INFO_ACTION(0xAE), SYSTEM_PARAMETERS_INFO_ACTION(0xAF)]; // touchpad: read, write

/// What a control of these pages does.
#[derive(Clone, PartialEq, Debug)]
pub enum Do {
    Sender(String), Quiet,
    OwnPrinter, DefaultPrinter(String), RemovePrinter(String),
    PadOn(usize, u32), PadSet(usize), // word and bit of the touchpad's settings; word
    Handed, PenShow, PlugIn(&'static str),
    Hotspot, HotspotName, HotspotKey,
    ProxyFlag(u32), ProxyText(u32),
    LockPicture(String), Spotlight, Theme(String),
    Country, Format(u32), Voice,
    PointerSize, Trails, Sonar, Vanish, Caret, Cues,
    Filter(&'static str), Contrast, Mono, Sentry,
    Help(usize, u32), Steer(usize), // sticky keys and the like, and a bit in it; a number of the mouse keys
    Allow(&'static str, String), Device(&'static str, bool), Background(String),
    Check, Restart,
}

impl Do {
    /// True if the row it belongs to has done its work.
    pub fn ends(&self) -> bool {
        matches!(self, Do::HotspotName | Do::HotspotKey | Do::ProxyText(_) | Do::RemovePrinter(_) | Do::Restart)
    }
}

/// One of the things that a page lists.
#[derive(Clone, Default, PartialEq, Debug)]
struct Thing {
    id: String,
    icon: String,
    name: String,
    about: String,
    on: bool,
}

/// What was read when the page opened.
#[derive(Default)]
pub struct More {
    page: String,
    list: Vec<Thing>,
}

/// Name and address of every app in the Start menu. Takes Windows half a second, so `warm_up` asks early.
static APPS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| win::folder_items("shell:AppsFolder", SIGDN_PARENTRELATIVEPARSING));

pub fn warm_up() {
    std::thread::spawn(|| {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        LazyLock::force(&APPS);
    });
}

fn wide(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default() }
}

fn cd(d: Do) -> Act { Act::Set(Key::Do(d)) }
fn flag(t: &str, on: bool, d: Do) -> Item { Item::Toggle(t.into(), on, cd(d)) }
fn range(t: &str, v: i32, ends: (i32, i32), d: Do) -> Item { Item::Slider(t.into(), v.clamp(ends.0, ends.1), ends, cd(d)) }
fn list(t: &str, names: &[&str], now: usize, d: Do) -> Item { choice(t, names.iter().map(|n| n.to_string()).collect(), now, Key::Do(d)) }
fn fact(a: &str, b: impl Into<String>) -> Item { Item::Fact(a.into(), b.into()) }
fn link(t: &str, to: &str) -> Item { Item::Link(t.into(), leads(to)) }
fn row(t: &Thing, more: Vec<(String, Act)>) -> Item {
    Item::Entry { icon: t.icon.clone(), name: t.name.clone(), about: t.about.clone(), right: String::new(), act: Act::Set(Key::Fold(t.id.clone(), String::new())), more }
}

fn leads(to: &str) -> Act {
    find(to).map_or_else(|| Act::Open(to.into()), |p| Act::Go(p.1.id))
}

/// A text that can be changed: a row that folds out into a text box.
fn editable(v: &mut Vec<Item>, picked: &str, name: &str, now: &str, d: Do) {
    let about = if now.is_empty() { "Not set. Click to change." } else { now };
    v.push(Item::Entry { icon: '\u{E70F}'.into(), name: name.into(), about: about.into(), right: String::new(), act: Act::Set(Key::Fold(name.into(), now.into())), more: vec![] });
    if picked == name {
        v.extend([Item::Input(name.into(), false, cd(d.clone())), Item::Button("Save".into(), cd(d))]);
    }
}

/// A button that asks once more, because what it does cannot be undone.
fn sure(v: &mut Vec<Item>, picked: &str, name: &str, warning: &str, yes: &str, d: Do) {
    let fold = || Act::Set(Key::Fold(format!("sure {name}"), String::new()));
    if picked == format!("sure {name}") {
        v.extend([text(warning), Item::Button(yes.into(), cd(d)), Item::Button("Cancel".into(), fold())]);
    } else {
        v.push(Item::Button(name.into(), fold()));
    }
}

// ---- plain values

fn line(l: &'static Line) -> Item {
    let set = Act::Set(Key::Line(l));
    let now = |path: &str, names: &str, or: u32| reg::number(path, names.split('|').next().unwrap()).unwrap_or(or);
    match l {
        Line::Head(t) => head(t),
        Line::Text(t) => text(t),
        Line::Link(t, to) => link(t, to),
        Line::Button(t, to) => Item::Button((*t).into(), leads(to)),
        Line::Switch(t, path, name, [off, _], or) => {
            let forbidden = *name == "AppCaptureEnabled" && reg::number(DVR.0, DVR.1) == Some(0); // Windows looks at both
            Item::Toggle((*t).into(), now(path, name, *or) != *off && !forbidden, set)
        }
        Line::Pick(t, path, name, all, or) => {
            let v = now(path, name, *or);
            let mut names: Vec<String> = all.iter().map(|a| a.0.into()).collect();
            let at = all.iter().position(|a| a.1 == v).unwrap_or_else(|| { names.push(format!("Something else ({v})")); all.len() });
            Item::Choice((*t).into(), names, at, set)
        }
        Line::Range(t, path, name, ends, or) => Item::Slider((*t).into(), now(path, name, *or as u32) as i32, *ends, set),
    }
}

/// Value of a line at this position of its control.
fn value(l: &Line, v: i32) -> Option<(&'static str, &'static str, u32)> {
    Some(match l {
        Line::Switch(_, path, name, pair, _) => (path, name, pair[(v != 0) as usize]),
        Line::Pick(_, path, name, all, _) => (path, name, all.get(v as usize)?.1),
        Line::Range(_, path, name, (a, b), _) => (path, name, v.clamp(*a, *b) as u32),
        _ => return None,
    })
}

pub fn set_line(l: &'static Line, v: i32) {
    let Some((path, names, to)) = value(l, v) else { return };
    if path.starts_with("HKLM") {
        return admin(&format!("line \"{path}\" {names} {v}"));
    }
    names.split('|').for_each(|n| _ = reg::set_number(path, n, to));
    if names == "AppCaptureEnabled" {
        reg::set_number(DVR.0, DVR.1, to);
    }
    if path.contains(r"\Explorer\") {
        sys::tell("TraySettings");
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }; // open folders and the desktop
    }
}

/// Starts ourselves once more with the rights of an administrator, for one change. Windows asks the user.
fn admin(what: &str) {
    let Ok(exe) = std::env::current_exe() else { return };
    let (exe, args) = (HSTRING::from(exe.as_os_str()), HSTRING::from(format!("--admin {what}")));
    let mut i = SHELLEXECUTEINFOW { cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOCLOSEPROCESS, lpVerb: w!("runas"), lpFile: PCWSTR(exe.as_ptr()), lpParameters: PCWSTR(args.as_ptr()), ..Default::default() };
    unsafe {
        if ShellExecuteExW(&mut i).is_ok() && !i.hProcess.is_invalid() {
            WaitForSingleObject(i.hProcess, 5000);
            _ = CloseHandle(i.hProcess);
        }
    }
}

/// Ends programs we have no rights over.
pub fn end_as_admin(all: &[(u32, i64)]) {
    admin(&format!("end {}", all.iter().map(|(pid, born)| format!("{pid}:{born}")).collect::<Vec<_>>().join(",")));
}

/// The other end of `admin`. It takes nothing but what the pages and Task Manager offer.
pub fn as_admin(args: &[String]) {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a[..] {
        ["line", path, name, v] => if let Some((path, name, to)) = offered(path, name, v) { _ = reg::set_number(path, name, to) },
        ["device", cap, v] if CAPS.iter().any(|c| c.0 == cap) => _ = reg::set_words(&format!(r"HKLM\{CONSENT}\{cap}"), "Value", if v == "1" { "Allow" } else { "Deny" }),
        ["end", list] => for (pid, born) in list.split(',').filter_map(|p| p.split_once(':')) {
            if let (Ok(pid), Ok(born)) = (pid.parse(), born.parse()) {
                _ = win::end_exactly(pid, born);
            }
        },
        _ => {}
    }
}

fn offered(path: &str, name: &str, v: &str) -> Option<(&'static str, &'static str, u32)> {
    let v = v.parse().ok()?;
    ALL.iter().flat_map(|c| c.pages).flat_map(|p| lines(p.id)).filter_map(|l| value(l, v)).find(|l| l.0 == path && l.1 == name && path.starts_with("HKLM"))
}

// ---- lists

/// A time as Windows writes it down, in ours.
fn when(t: u64) -> String {
    let t = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut here, mut s) = (FILETIME::default(), SYSTEMTIME::default());
    unsafe { _ = FileTimeToLocalFileTime(&t, &mut here).and_then(|_| FileTimeToSystemTime(&here, &mut s)) };
    format!("{} {}:{:02}", dates::format(s.wYear as i32, s.wMonth as i32, s.wDay as i32, "yyyy-MM-dd"), s.wHour, s.wMinute)
}

/// The same from the days since 1900 that Office and Windows Update count in.
fn from_days(d: f64) -> u64 {
    (((d - 25569.0) * 86400.0 + 11_644_473_600.0).max(0.0) * 1e7) as u64
}

fn printers() -> Vec<Thing> {
    unsafe {
        let (mut need, mut n, mut own) = (0, 0, [0u16; 260]);
        let mut len = own.len() as u32;
        let own = if GetDefaultPrinterW(Some(PWSTR(own.as_mut_ptr())), &mut len).as_bool() { wide(PWSTR(own.as_mut_ptr())) } else { String::new() };
        _ = EnumPrintersW(PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS, PCWSTR::null(), 4, None, &mut need, &mut n);
        let mut b = vec![0u64; need as usize / 8 + 1]; // on the right boundary for pointers
        let bytes = std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, need as usize);
        if need == 0 || EnumPrintersW(PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS, PCWSTR::null(), 4, Some(bytes), &mut need, &mut n).is_err() {
            return vec![];
        }
        std::slice::from_raw_parts(b.as_ptr() as *const PRINTER_INFO_4W, n as usize).iter().map(|p| {
            let name = wide(p.pPrinterName);
            Thing { icon: '\u{E749}'.into(), about: if name == own { "Default" } else { "" }.into(), on: name == own, id: name.clone(), name }
        }).collect()
    }
}

pub struct Adapter { pub name: String, about: String, kind: u32, up: bool, speed: u64, pub mac: String, pub ips: Vec<String> }

pub fn adapters() -> Vec<Adapter> {
    let mut len = 32768u32;
    let mut b = vec![0u64; 0];
    let how = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut all = vec![];
    unsafe {
        for _ in 0..3 {
            b.resize(len as usize / 8 + 1, 0);
            let e = GetAdaptersAddresses(AF_UNSPEC.0 as u32, how, None, Some(b.as_mut_ptr() as _), &mut len);
            if e == 0 { break }
            if e != ERROR_BUFFER_OVERFLOW.0 { return all }
        }
        let mut p = b.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(a) = p.as_ref() {
            let (mut ips, mut u) = (vec![], a.FirstUnicastAddress);
            while let Some(one) = u.as_ref() {
                if let Some(s) = one.Address.lpSockaddr.as_ref() {
                    if s.sa_family == AF_INET { ips.push(std::net::Ipv4Addr::from((*(s as *const _ as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes()).to_string()) }
                    if s.sa_family == AF_INET6 { ips.push(std::net::Ipv6Addr::from((*(s as *const _ as *const SOCKADDR_IN6)).sin6_addr.u.Byte).to_string()) }
                }
                u = one.Next;
            }
            let mac = a.PhysicalAddress[..(a.PhysicalAddressLength as usize).min(8)].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-");
            all.push(Adapter { name: wide(a.FriendlyName), about: wide(a.Description), kind: a.IfType, up: a.OperStatus.0 == 1, speed: a.TransmitLinkSpeed, mac, ips });
            p = a.Next;
        }
    }
    all
}

/// Dial-up and VPN connections from the phone book of Windows. Type 2 is a VPN.
fn phone_book(book: &str, vpn: bool) -> Vec<String> {
    let mut all: Vec<(String, bool)> = vec![];
    for l in book.lines().map(str::trim) {
        if let Some(name) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) { all.push((name.into(), false)) }
        else if l == "Type=2" && let Some(last) = all.last_mut() { last.1 = true }
    }
    all.into_iter().filter(|a| a.1 == vpn).map(|a| a.0).collect()
}

fn connections(vpn: bool) -> Vec<Thing> {
    let up: Vec<_> = adapters().into_iter().filter(|a| a.up).map(|a| a.name).collect();
    let books = ["APPDATA", "ProgramData"].into_iter().filter_map(|v| std::fs::read(format!(r"{}\Microsoft\Network\Connections\Pbk\rasphone.pbk", std::env::var(v).ok()?)).ok());
    books.flat_map(|b| phone_book(&String::from_utf8_lossy(&b), vpn)).map(|name| {
        let on = up.contains(&name);
        Thing { id: name.clone(), icon: if vpn { '\u{E705}' } else { '\u{E717}' }.into(), about: if on { "Connected" } else { "Not connected" }.into(), name, on }
    }).collect()
}

fn users() -> Vec<Thing> {
    let (mut p, mut n, mut total) = (std::ptr::null_mut(), 0, 0);
    unsafe {
        if NetUserEnum(PCWSTR::null(), 20, FILTER_NORMAL_ACCOUNT, &mut p, u32::MAX, &mut n, &mut total, None) != 0 || p.is_null() {
            return vec![];
        }
        let me = std::env::var("USERNAME").unwrap_or_default();
        let all = std::slice::from_raw_parts(p as *const USER_INFO_20, n as usize).iter().filter(|u| u.usri20_flags.0 & 2 == 0) // 2: switched off
            .map(|u| (wide(u.usri20_name), wide(u.usri20_full_name))).map(|(name, full)| Thing { on: name.eq_ignore_ascii_case(&me), icon: '\u{E77B}'.into(),
                about: if name.eq_ignore_ascii_case(&me) { format!("{name}, that's you") } else { name.clone() }, name: if full.is_empty() { name.clone() } else { full }, id: name }).collect();
        NetApiBufferFree(Some(p as _));
        all
    }
}

fn fonts() -> Vec<Thing> {
    unsafe extern "system" fn each(f: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, to: LPARAM) -> i32 {
        unsafe {
            let name = &(*f).lfFaceName;
            (*(to.0 as *mut Vec<String>)).push(String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]));
        }
        1
    }
    let mut names: Vec<String> = vec![];
    unsafe {
        let dc = GetDC(None);
        EnumFontFamiliesExW(dc, &LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() }, Some(each), LPARAM(&mut names as *mut _ as isize), 0);
        ReleaseDC(None, dc);
    }
    names.retain(|n| !n.starts_with('@')); // the same ones for writing downwards
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.into_iter().map(|name| Thing { name, ..Default::default() }).collect()
}

fn themes() -> Vec<Thing> {
    let own = std::env::var("LOCALAPPDATA").unwrap_or_default() + r"\Microsoft\Windows\Themes";
    let now = reg::words(&format!(r"{CV}\Themes"), "CurrentTheme").unwrap_or_default();
    let files = [own.as_str(), r"C:\Windows\Resources\Themes"].into_iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|f| f.path());
    files.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("theme"))).map(|p| {
        let (b, id) = (std::fs::read(&p).unwrap_or_default(), p.to_string_lossy().into_owned());
        let t = if b.starts_with(&[0xFF, 0xFE]) { String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()) } else { String::from_utf8_lossy(&b).into_owned() };
        let mut name = t.lines().find_map(|l| l.trim().strip_prefix("DisplayName=").map(str::to_string)).unwrap_or_default();
        if name.starts_with('@') {
            let mut b = [0u16; 128];
            name = unsafe { SHLoadIndirectString(&HSTRING::from(&name), &mut b, None) }.map(|_| wide(PWSTR(b.as_mut_ptr()))).unwrap_or_default();
        }
        if name.is_empty() { name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned() }
        let on = id.eq_ignore_ascii_case(&now);
        Thing { icon: '\u{E771}'.into(), name, about: if on { "In use" } else { "" }.into(), on, id }
    }).collect()
}

/// Countries and regions as code and name.
fn countries() -> Vec<Thing> {
    unsafe extern "system" fn each(code: PCWSTR, to: LPARAM) -> BOOL {
        unsafe { (*(to.0 as *mut Vec<String>)).push(code.to_string().unwrap_or_default()) };
        true.into()
    }
    let mut codes: Vec<String> = vec![];
    unsafe { _ = EnumSystemGeoNames(GEOCLASS_NATION.0 as u32, Some(each), LPARAM(&mut codes as *mut _ as isize)) };
    let mut b = [0u16; 16];
    unsafe { GetUserDefaultGeoName(&mut b) };
    let own = wide(PWSTR(b.as_mut_ptr()));
    let mut all: Vec<Thing> = codes.into_iter().map(|id| {
        let mut b = [0u16; 128];
        unsafe { GetGeoInfoEx(&HSTRING::from(&id), GEO_FRIENDLYNAME, Some(&mut b)) };
        Thing { name: wide(PWSTR(b.as_mut_ptr())), on: id == own, id, ..Default::default() }
    }).filter(|t| !t.name.is_empty()).collect();
    all.sort_by_key(|t| t.name.to_lowercase());
    all
}

const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const FORMATS: [(&str, u32); 4] = [("Short date", LOCALE_SSHORTDATE), ("Long date", LOCALE_SLONGDATE), ("Short time", LOCALE_SSHORTTIME), ("Long time", LOCALE_STIMEFORMAT)];

fn locale(what: u32, of: Option<&str>) -> String {
    let mut b = [0u16; 128];
    match of {
        Some(l) => unsafe { GetLocaleInfoEx(&HSTRING::from(l), what, Some(&mut b)) },
        None => unsafe { GetLocaleInfoEx(PCWSTR::null(), what, Some(&mut b)) },
    };
    wide(PWSTR(b.as_mut_ptr()))
}

/// The ways to write a date or time that belong to the region, and the one in use.
fn formats(what: u32) -> Vec<String> {
    unsafe extern "system" fn time(t: PCWSTR, to: LPARAM) -> BOOL {
        unsafe { (*(to.0 as *mut Vec<String>)).push(t.to_string().unwrap_or_default()) };
        true.into()
    }
    unsafe extern "system" fn date(t: PCWSTR, _: u32, to: LPARAM) -> BOOL {
        unsafe { time(t, to) }
    }
    let mut all = vec![locale(what, None)];
    let to = LPARAM(&mut all as *mut _ as isize);
    unsafe {
        _ = match what {
            LOCALE_SSHORTDATE => EnumDateFormatsExEx(Some(date), PCWSTR::null(), DATE_SHORTDATE, to),
            LOCALE_SLONGDATE => EnumDateFormatsExEx(Some(date), PCWSTR::null(), DATE_LONGDATE, to),
            _ => EnumTimeFormatsEx(Some(time), PCWSTR::null(), if what == LOCALE_SSHORTTIME { TIME_NOSECONDS.0 } else { 0 }, to),
        };
    }
    let mut seen = vec![];
    all.retain(|f| !f.is_empty() && !seen.contains(f) && { seen.push(f.clone()); true });
    all
}

/// Now, written like that.
fn sample(what: u32, how: &str) -> String {
    let t = dates::now();
    if what == LOCALE_SSHORTDATE || what == LOCALE_SLONGDATE {
        return dates::format(t.wYear as i32, t.wMonth as i32, t.wDay as i32, how);
    }
    let mut b = [0u16; 96];
    unsafe { GetTimeFormatEx(PCWSTR::null(), Default::default(), Some(&t), &HSTRING::from(how), Some(&mut b)) };
    wide(PWSTR(b.as_mut_ptr()))
}

/// Languages of the user, each with its keyboards.
fn languages() -> Vec<Thing> {
    let mut b = [HKL::default(); 32];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut b)) }.max(0) as usize;
    let boards: Vec<(u32, String)> = b[..n.min(32)].iter().map(|h| h.0 as usize as u32).map(|h| {
        let id = if h >> 28 == 0xF { h & 0xFFFF } else { h >> 16 }; // the rare second layouts of a language are named after its first
        (h & 0xFFFF, reg::words(&format!(r"HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{id:08X}"), "Layout Text").unwrap_or_default())
    }).collect();
    reg::many(r"HKCU\Control Panel\International\User Profile", "Languages").into_iter().map(|id| {
        let lang = u32::from_str_radix(&locale(LOCALE_ILANGUAGE, Some(&id)), 16).unwrap_or(0) & 0x3FF; // without the country
        let mut mine: Vec<_> = boards.iter().filter(|b| b.0 & 0x3FF == lang && !b.1.is_empty()).map(|b| b.1.clone()).collect();
        mine.dedup();
        Thing { icon: '\u{F2B7}'.into(), name: locale(LOCALE_SLOCALIZEDDISPLAYNAME, Some(&id)), about: if mine.is_empty() { id.clone() } else { format!("Keyboard: {}", mine.join(", ")) }, id, on: false }
    }).collect()
}

const VOICES: &str = r"HKLM\SOFTWARE\Microsoft\Speech_OneCore\Voices\Tokens";

fn voices() -> Vec<Thing> {
    let now = reg::words(r"HKCU\Software\Microsoft\Speech_OneCore\Voices", "DefaultTokenId").unwrap_or_default();
    reg::keys(VOICES).into_iter().map(|k| Thing { name: reg::words(&format!(r"{VOICES}\{k}"), "").unwrap_or_default(), on: now.ends_with(&format!("\\{k}")), id: k, ..Default::default() }).collect()
}

/// The app that opens this kind of file or address.
fn opens(kind: &str) -> (String, String) {
    let ask = |what| {
        let (mut b, mut n) = ([0u16; 520], 520);
        unsafe { AssocQueryStringW(ASSOCF_NONE, what, &HSTRING::from(kind), PCWSTR::null(), Some(PWSTR(b.as_mut_ptr())), &mut n) }.is_ok().then(|| wide(PWSTR(b.as_mut_ptr()))).unwrap_or_default()
    };
    (ask(ASSOCSTR_FRIENDLYAPPNAME), ask(ASSOCSTR_EXECUTABLE))
}

const DEFAULTS: [(&str, &str); 6] = [("Email", "mailto"), ("Music player", ".mp3"), ("Photo viewer", ".jpg"), ("Video player", ".mp4"), ("Web browser", "https"), ("PDF reader", ".pdf")];

// ---- who may use what

/// What Windows calls it, what to call it here, and whether programs that are not from the Store are listed.
const CAPS: [(&str, &str, bool); 5] = [("location", "location", true), ("webcam", "camera", true), ("microphone", "microphone", true), ("userNotificationListener", "notifications", false), ("broadFileSystemAccess", "file system", false)];

fn cap_of(page: &str) -> Option<&'static (&'static str, &'static str, bool)> {
    let i = ["privacy-location", "privacy-webcam", "privacy-microphone", "privacy-notifications", "privacy-broadfilesystemaccess"].iter().position(|p| *p == page)?;
    CAPS.get(i)
}

fn allowed(path: &str) -> Option<bool> {
    reg::words(path, "Value").map(|v| v == "Allow")
}

/// "Last used", and the time for sorting.
fn used(path: &str) -> (u64, String) {
    let (from, to) = (reg::long(path, "LastUsedTimeStart").unwrap_or(0), reg::long(path, "LastUsedTimeStop").unwrap_or(0));
    match (from, to) {
        (0, _) => (0, String::new()),
        (_, 0) => (u64::MAX, "Currently in use".into()),
        _ => (to, format!("Last accessed {}", when(to))),
    }
}

/// Programs that are not from the Store, once each however many versions there were, the last used first.
fn programs(cap: &str) -> Vec<Thing> {
    let root = format!(r"HKCU\{CONSENT}\{cap}\NonPackaged");
    let mut all: Vec<(u64, Thing)> = reg::keys(&root).into_iter().filter(|k| k.contains('#')).map(|k| {
        let (at, about) = used(&format!(r"{root}\{k}"));
        let icon = k.replace('#', "\\");
        let file = icon.rsplit('\\').next().unwrap_or_default();
        (at, Thing { name: file.strip_suffix(".exe").unwrap_or(file).into(), about, icon, id: k, on: false })
    }).collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut seen = std::collections::HashSet::new();
    all.retain(|a| a.0 > 0 && seen.insert(a.1.name.to_lowercase()));
    all.into_iter().map(|a| a.1).collect()
}

impl More {
    /// The app of the Start menu that belongs to a package, or has this address.
    fn app(id: &str) -> Option<&'static (String, String)> {
        APPS.iter().find(|a| a.1.eq_ignore_ascii_case(id) || a.1.split_once('!').is_some_and(|p| p.0.eq_ignore_ascii_case(id)))
    }

    fn packages(&self, keys: Vec<String>, about: impl Fn(&str) -> Option<(bool, String)>) -> Vec<Thing> {
        let mut all: Vec<Thing> = keys.into_iter().filter_map(|k| {
            let ((name, at), (on, about)) = (Self::app(&k)?, about(&k)?);
            Some(Thing { icon: format!("shell:AppsFolder\\{at}"), name: name.clone(), about, on, id: k })
        }).collect();
        all.sort_by_key(|t| t.name.to_lowercase());
        all
    }

    /// Reads what takes a while.
    pub fn load(&mut self, id: &str) {
        self.page = id.into();
        self.list = match id {
            "notifications" => {
                let root = format!(r"{CV}\Notifications\Settings");
                self.packages(reg::keys(&root), |k| Some((reg::number(&format!(r"{root}\{k}"), "Enabled") != Some(0), String::new())))
            }
            "privacy-backgroundapps" => {
                let mut keys: Vec<String> = APPS.iter().filter_map(|a| a.1.split_once('!').map(|p| p.0.to_string())).collect();
                keys.sort();
                keys.dedup();
                self.packages(keys, |k| Some((reg::number(&format!(r"{CV}\BackgroundAccessApplications\{k}"), "DisabledByUser") != Some(1), String::new())))
            }
            "printers" => printers(),
            "network-dialup" | "network-vpn" => connections(id == "network-vpn"),
            "network-mobilehotspot" => { hotspot(None); vec![] }
            "themes" => themes(),
            "fonts" => fonts(),
            "defaultapps" => DEFAULTS.iter().map(|(name, kind)| { let (app, icon) = opens(kind); Thing { id: (*name).into(), name: if app.is_empty() { "Choose a default".into() } else { app }, icon, ..Default::default() } }).collect(),
            "otherusers" | "yourinfo" => users(),
            "regionformatting" => countries(),
            "regionlanguage" => languages(),
            "speech" => voices(),
            "windowsupdate" => { updates(false); vec![] }
            "windowsdefender" => AREAS.iter().map(|(name, about, icon, to, health)| {
                let mut h = WSC_SECURITY_PROVIDER_HEALTH::default();
                let bad = *health != 0 && unsafe { WscGetSecurityProviderHealth(*health, &mut h) }.is_ok() && h != WSC_SECURITY_PROVIDER_HEALTH_GOOD;
                Thing { id: (*to).into(), icon: icon.to_string(), name: (*name).into(), about: if bad { "Actions recommended." } else if *health != 0 { "No actions needed." } else { about }.into(), on: !bad }
            }).collect(),
            "activation" => {
                let (app, mut state) = (GUID::from_u128(0x55c92734_d682_4d71_983e_d6ec3f16059f), SL_GENUINE_STATE::default());
                let on = unsafe { SLIsGenuineLocal(&app, &mut state, None) }.is_ok() && state == SL_GEN_STATE_IS_GENUINE;
                vec![Thing { on, ..Default::default() }]
            }
            "cortana-windowssearch" => vec![Thing { name: indexed().unwrap_or_default(), ..Default::default() }],
            id => match cap_of(id) {
                Some((cap, _, _)) => self.packages(reg::keys(&format!(r"HKCU\{CONSENT}\{cap}")), |k| { let p = format!(r"HKCU\{CONSENT}\{cap}\{k}"); Some((allowed(&p)?, used(&p).1)) }),
                None => vec![],
            },
        };
    }

    pub fn items(&self, id: &str, picked: &str, typed: &str) -> Vec<Item> {
        let mut v: Vec<Item> = lines(id).iter().map(line).collect();
        let act = |t: &str, a: Act| (t.to_string(), a);
        let run = |t: &str, c: String| (t.to_string(), Act::Open(c));
        match id {
            "notifications" => {
                v.push(head("Get notifications from these senders"));
                v.extend(self.list.iter().map(|t| Item::Flip(t.icon.clone(), t.name.clone(), if t.on { "On: Banners, Sounds" } else { "Off" }.into(), t.on, cd(Do::Sender(t.id.clone())))));
            }
            "quiethours" => {
                v.push(text("Fewer interruptions: what is held back waits in the notification list."));
                let now = quiet().unwrap_or_default();
                v.push(list("Focus assist", &["Off: get all notifications from your apps and contacts", "Priority only: see only selected notifications", "Alarms only: hide all notifications, except for alarms"], QUIET.iter().position(|q| now.ends_with(q)).unwrap_or(0), Do::Quiet));
            }
            "remotedesktop" => {
                v.push(head("Remote Desktop"));
                if reg::words(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "EditionID").is_some_and(|e| e.starts_with("Core")) {
                    v.push(text("The Home edition of Windows can only connect to other PCs, not be connected to."));
                } else {
                    v.extend([text("Lets you use this PC from another device."), Item::Button("Allow or forbid it".into(), Act::Open("SystemPropertiesRemote.exe".into()))]);
                }
                v.push(Item::Button("Connect to another PC".into(), Act::Open("mstsc.exe".into())));
            }
            "printers" => {
                const TOOL: &str = "rundll32.exe printui.dll,PrintUIEntry";
                v.extend([head("Add printers & scanners"), Item::Button("Add a printer or scanner".into(), Act::Open(format!("{TOOL} /il"))), head("Printers & scanners")]);
                for t in &self.list {
                    let mut more = vec![run("Open queue", format!("{TOOL} /o /n \"{}\"", t.id)), run("Properties", format!("{TOOL} /p /n \"{}\"", t.id))];
                    if !t.on { more.push(act("Set as default", cd(Do::DefaultPrinter(t.id.clone())))) }
                    v.push(row(t, more));
                    if picked == t.id || picked == format!("sure Remove {}", t.id) {
                        sure(&mut v, picked, &format!("Remove {}", t.id), "The printer goes from this PC, for everyone who uses it.", "Remove", Do::RemovePrinter(t.id.clone()));
                    }
                }
                v.push(flag("Let Windows manage my default printer", reg::number(PRINT.0, PRINT.1) != Some(1), Do::OwnPrinter));
                v.push(text("The printer you used last at the place where you are becomes the default one."));
            }
            "devices-touchpad" => {
                let Some(p) = pad() else { return vec![text("This PC has no precision touchpad.")] };
                let on = |word: usize, bit: u32| p[word] & bit != 0;
                v.extend([flag("Leave touchpad on when a mouse is connected", on(4, 1), Do::PadOn(4, 1)), range("Change the cursor speed", p[6] as i32, (1, 20), Do::PadSet(6)),
                    head("Taps"), list("Touchpad sensitivity", &["Most sensitive", "High sensitivity", "Medium sensitivity", "Low sensitivity"], p[5].min(3) as usize, Do::PadSet(5)),
                    flag("Tap with a single finger to single-click", on(4, 4), Do::PadOn(4, 4)), flag("Tap with two fingers to right-click", on(4, 16), Do::PadOn(4, 16)),
                    flag("Tap twice and drag to multi-select", on(4, 8), Do::PadOn(4, 8)), flag("Press the lower right corner of the touchpad to right-click", on(4, 32), Do::PadOn(4, 32)),
                    head("Scroll and zoom"), flag("Drag two fingers to scroll", on(4, 128), Do::PadOn(4, 128)),
                    list("Scrolling direction", &["Down motion scrolls up", "Down motion scrolls down"], on(4, 512) as usize, Do::PadOn(4, 512)), flag("Pinch to zoom", on(4, 256), Do::PadOn(4, 256))]);
            }
            "pen" => v.extend([head("Pen"), list("Choose which hand you write with", &["Left Hand", "Right Hand"], (param(SPI_GETMENUDROPALIGNMENT) != 0) as usize, Do::Handed),
                flag("Show visual effects", param(SPI_GETPENVISUALIZATION) != 0, Do::PenShow), text("Menus open on the other side of your hand, so that it doesn't cover them.")]),
            "autoplay" => {
                v.extend([flag("Use AutoPlay for all media and devices", reg::number(&format!(r"{CV}\Explorer\AutoplayHandlers"), "DisableAutoplay") != Some(1), Do::PlugIn("")), head("Choose AutoPlay defaults")]);
                for (name, event) in [("Removable drive", "StorageOnArrival"), ("Memory card", r"CameraAlternate\ShowPicturesOnArrival")] {
                    let now = reg::words(&format!(r"{CV}\Explorer\AutoplayHandlers\UserChosenExecuteHandlers\{event}"), "").unwrap_or_default();
                    v.push(list(name, &["Choose a default", "Take no action", "Open folder to view files (File Explorer)", "Ask me every time"], PLUGGED.iter().position(|p| *p == now).unwrap_or(0), Do::PlugIn(event)));
                }
            }
            "network-ethernet" => {
                for a in adapters().into_iter().filter(|a| a.kind == 6) {
                    v.extend([head(&a.name), fact("Status", if !a.up { "Not connected".into() } else if a.speed > 0 && a.speed < u64::MAX { format!("Connected, {} Mbps", a.speed / 1_000_000) } else { "Connected".into() }), fact("Description", a.about), fact("Physical address (MAC)", a.mac)]);
                    if a.up && !a.ips.is_empty() { v.push(fact("IP addresses", a.ips.join(", "))) }
                }
                if v.is_empty() { v.push(text("This PC has no Ethernet.")) }
            }
            "network-dialup" | "network-vpn" => {
                let vpn = id == "network-vpn";
                v.extend([head(if vpn { "VPN" } else { "Dial-up" }), Item::Button(if vpn { "Add a VPN connection" } else { "Set up a new connection" }.into(), Act::Open(if vpn { "ms-settings:network-vpn".into() } else { "rasphone.exe -a".into() }))]);
                if self.list.is_empty() { v.push(text(if vpn { "No VPN is set up in Windows. VPN apps such as Proton VPN connect by themselves and are not listed here." } else { "No dial-up connections." })) }
                for t in &self.list {
                    let one = |name: &str, how: &str| run(name, format!("rasphone.exe {how} \"{}\"", t.id));
                    v.push(row(t, vec![if t.on { one("Disconnect", "-h") } else { one("Connect", "-d") }, one("Edit", "-e"), one("Remove", "-r")]));
                }
            }
            "network-mobilehotspot" => match HOTSPOT.lock().unwrap().clone() {
                None => v.push(text("Looking for the connection to share.")),
                Some(None) => v.push(text("There is no connection to share right now.")),
                Some(Some(h)) => {
                    v.extend([flag("Share my Internet connection with other devices", h.on, Do::Hotspot), fact("Shared from", h.from), fact("Devices connected", h.guests.to_string())]);
                    if !h.why.is_empty() { v.push(Item::Text(h.why)) }
                    editable(&mut v, picked, "Network name", &h.name, Do::HotspotName);
                    editable(&mut v, picked, "Network password", &h.key, Do::HotspotKey);
                }
            },
            "network-proxy" => {
                let p = proxy();
                v.extend([head("Automatic proxy setup"), flag("Automatically detect settings", p.flags & PROXY_TYPE_AUTO_DETECT != 0, Do::ProxyFlag(PROXY_TYPE_AUTO_DETECT)), flag("Use setup script", p.flags & PROXY_TYPE_AUTO_PROXY_URL != 0, Do::ProxyFlag(PROXY_TYPE_AUTO_PROXY_URL))]);
                editable(&mut v, picked, "Script address", &p.script, Do::ProxyText(INTERNET_PER_CONN_AUTOCONFIG_URL.0));
                v.extend([head("Manual proxy setup"), text("For Ethernet and Wi-Fi. A VPN has a proxy of its own."), flag("Use a proxy server", p.flags & PROXY_TYPE_PROXY != 0, Do::ProxyFlag(PROXY_TYPE_PROXY))]);
                editable(&mut v, picked, "Address and port", &p.server, Do::ProxyText(INTERNET_PER_CONN_PROXY_SERVER.0));
                editable(&mut v, picked, "Don't use the proxy server for", &p.bypass, Do::ProxyText(INTERNET_PER_CONN_PROXY_BYPASS.0));
            }
            "lockscreen" => {
                let now = windows::System::UserProfile::LockScreen::OriginalImageFile().and_then(|u| windows::Foundation::Uri::UnescapeComponent(&u.AbsoluteUri()?)).map(|p| p.to_string_lossy().trim_start_matches("file:///").replace('/', "\\")).unwrap_or_default();
                let spot = reg::number(&format!(r"{CV}\ContentDeliveryManager"), "RotatingLockScreenEnabled") == Some(1);
                v.extend([head("Preview"), Item::Image(now, 320.0, 200.0), list("Background", &["Picture", "Windows spotlight"], spot as usize, Do::Spotlight), text("Choose your picture"), button("Browse", Key::Browse)]);
                if !spot {
                    v.push(line(&FACTS));
                }
            }
            "themes" => {
                let mut top = vec![Item::Preview, head("Change theme"), text("A theme sets the background, colors, sounds and mouse cursor all at once.")];
                top.extend(self.list.iter().map(|t| row(t, vec![act("Apply", cd(Do::Theme(t.id.clone())))])));
                v.splice(0..0, top);
            }
            "fonts" => {
                let q = typed.trim().to_lowercase();
                let hits: Vec<_> = self.list.iter().filter(|t| t.name.to_lowercase().contains(&q)).collect();
                v.extend([head("Add fonts"), text("Double-click a font file to install it."), head("Available fonts"), Item::Input("Type to search".into(), false, Act::Set(Key::Filter)), Item::Text(format!("{} fonts", hits.len()))]);
                v.extend(hits.into_iter().map(|t| Item::Font(t.name.clone())));
            }
            "defaultapps" => {
                v.push(text("Choose default apps. Windows guards this choice, so clicking one opens the page of Windows where it can be changed."));
                for t in &self.list {
                    v.extend([text(&t.id), Item::Entry { icon: t.icon.clone(), name: t.name.clone(), about: String::new(), right: String::new(), act: Act::Open("ms-settings:defaultapps".into()), more: vec![] }]);
                }
            }
            "yourinfo" => {
                let me = self.list.iter().find(|t| t.on);
                let picture = picture_of(me.map_or("", |t| &t.id));
                v.extend([Item::Image(picture, 160.0, 160.0), head(me.map_or("", |t| &t.name))]);
                v.extend(accounts().into_iter().map(|a| Item::Text(a)));
                v.push(text(if unsafe { IsUserAnAdmin() }.as_bool() || is_admin() { "Administrator" } else { "Standard user" }));
                v.extend([head("Create your picture"), Item::Button("Change my picture".into(), Act::Open("ms-settings:yourinfo".into())), link("Sign in with a local account instead", "ms-settings:yourinfo")]);
            }
            "emailandaccounts" => {
                v.push(head("Accounts used by email, calendar, and contacts"));
                let all = accounts();
                if all.is_empty() { v.push(text("No accounts.")) }
                v.extend(all.into_iter().map(|a| Item::Entry { icon: '\u{E715}'.into(), name: a, about: "Microsoft account".into(), right: String::new(), act: Act::Open("https://account.microsoft.com".into()), more: vec![] }));
                v.push(Item::Button("Add an account".into(), Act::Open("ms-settings:emailandaccounts".into())));
            }
            "signinoptions" => {
                let mut top = vec![head("Manage how you sign in to your device"), text("Windows itself asks for these, so that no other program sees your PIN or password.")];
                top.extend([("Windows Hello Face", '\u{E8D7}', "ms-settings:signinoptions-launchfaceenrollment"), ("Windows Hello Fingerprint", '\u{E928}', "ms-settings:signinoptions-launchfingerprintenrollment"), ("Windows Hello PIN", '\u{E75F}', "ms-settings:signinoptions-launchpinenrollment"),
                    ("Security Key", '\u{E88E}', "ms-settings:signinoptions-launchsecuritykeyenrollment"), ("Password", '\u{E8AC}', "ms-settings:signinoptions")]
                    .map(|(name, icon, to)| Item::Entry { icon: icon.into(), name: name.into(), about: "Set up, change or remove".into(), right: String::new(), act: Act::Open(to.into()), more: vec![] }));
                v.splice(0..0, top);
            }
            "workplace" => {
                let (mut p, mut state) = (PWSTR::null(), NETSETUP_JOIN_STATUS::default());
                let name = unsafe { if NetGetJoinInformation(PCWSTR::null(), &mut p, &mut state) == 0 { let n = wide(p); NetApiBufferFree(Some(p.0 as _)); n } else { String::new() } };
                v.extend([text("Connects this PC to an account from work or school. The organization can then decide about some of its settings."),
                    Item::Button("Connect".into(), Act::Open("ms-settings:workplace".into())), fact(if state == NetSetupDomainName { "Domain" } else { "Workgroup" }, name)]);
            }
            "otherusers" => {
                v.extend([head("Your family"), text("Everybody in the family can have an account of their own here. For children you can limit websites, apps and time."), link("Manage family settings online", "https://account.microsoft.com/family"), head("Other users"),
                    Item::Button("Add someone else to this PC".into(), Act::Open("ms-settings:otherusers".into()))]);
                v.extend(self.list.iter().map(|t| row(t, vec![run("Change account type or remove", "netplwiz.exe".into())])));
            }
            "regionformatting" => {
                v.extend([head("Region"), choice("Country or region", self.list.iter().map(|t| t.name.clone()).collect(), self.list.iter().position(|t| t.on).unwrap_or(0), Key::Do(Do::Country)), text("Windows and apps might use your country or region to give you local content."),
                    head("Region format"), fact("Current format", locale(LOCALE_SLOCALIZEDDISPLAYNAME, None)), list("First day of week", &DAYS, locale(LOCALE_IFIRSTDAYOFWEEK, None).parse().unwrap_or(0).min(6), Do::Format(LOCALE_IFIRSTDAYOFWEEK))]);
                v.extend(FORMATS.iter().map(|(name, what)| choice(name, formats(*what).iter().map(|f| sample(*what, f)).collect(), 0, Key::Do(Do::Format(*what)))));
            }
            "regionlanguage" => {
                v.extend([head("Windows display language"), text(&self.list.first().map_or(String::new(), |t| format!("Windows features like Settings and File Explorer will appear in {}.", t.name))), head("Preferred languages"), text("Programs and websites use the highest language in this list that they know.")]);
                v.extend(self.list.iter().map(|t| row(t, vec![run("Options", "ms-settings:regionlanguage".into())])));
                v.push(Item::Button("Add a language".into(), Act::Open("ms-settings:regionlanguage-adddisplaylanguage".into())));
            }
            "speech" => {
                v.extend([head("Voices"), text("Manage the voice for your device and apps.")]);
                if !self.list.is_empty() { v.push(choice("Choose a voice", self.list.iter().map(|t| t.name.clone()).collect(), self.list.iter().position(|t| t.on).unwrap_or(0), Key::Do(Do::Voice))) }
                v.extend([Item::Button("Add voices".into(), Act::Open("ms-settings:speech".into())), link("Online speech recognition", "privacy-speech")]);
            }
            "easeofaccess-mousepointer" => v.extend([head("Change pointer size"), range("Change pointer size", reg::number(r"HKCU\Software\Microsoft\Accessibility", "CursorSize").unwrap_or(1) as i32, (1, 15), Do::PointerSize),
                head("Make it easier to find"), range("Display pointer trails (0: none)", param(SPI_GETMOUSETRAILS).max(0), (0, 7), Do::Trails), flag("Show location of pointer when I press the CTRL key", param(SPI_GETMOUSESONAR) != 0, Do::Sonar), flag("Hide pointer while typing", param(SPI_GETMOUSEVANISH) != 0, Do::Vanish)]),
            "easeofaccess-cursor" => v.extend([head("Change cursor thickness"), range("Change cursor thickness", param(SPI_GETCARETWIDTH), (1, 20), Do::Caret)]),
            "easeofaccess-colorfilter" => {
                let get = |n| reg::number(COLORS, n);
                v.extend([head("Use color filters"), text("Changes the colors of the whole screen, so that things that differ only in color are easier to tell apart."), flag("Turn on color filters", get("Active") == Some(1), Do::Filter("Active")),
                    list("Select a color filter", &["Grayscale", "Invert", "Grayscale inverted", "Red-green (green weak, deuteranopia)", "Red-green (red weak, protanopia)", "Blue-yellow (tritanopia)"], get("FilterType").unwrap_or(0).min(5) as usize, Do::Filter("FilterType")),
                    flag("Allow the shortcut key to toggle filter on or off", get("HotkeyEnabled") == Some(1), Do::Filter("HotkeyEnabled")), text("The shortcut is the Windows logo key + Ctrl + C.")]);
            }
            "easeofaccess-highcontrast" => v.extend([head("Use high contrast"), text("Makes text and apps easier to see by using more distinct colors. It changes all of Windows at once, which takes a few seconds."), flag("Turn on high contrast", contrast().0.dwFlags.0 & 1 != 0, Do::Contrast), text("Left Alt + left Shift + Print Screen turns high contrast on and off.")]),
            "easeofaccess-audio" => {
                let mut s = SOUNDSENTRYW { cbSize: size_of::<SOUNDSENTRYW>() as u32, ..Default::default() };
                unsafe { _ = SystemParametersInfoW(SPI_GETSOUNDSENTRY, s.cbSize, Some(&mut s as *mut _ as _), Default::default()) };
                v.extend([head("Make your device easier to hear"), flag("Turn on mono audio", reg::number(MONO.0, MONO.1) == Some(1), Do::Mono), text("Combines left and right audio channels into one."),
                    list("Show audio alerts visually", &["No visual alerts", "Flash the title bar of the active window", "Flash the active window", "Flash the entire screen"], if s.dwFlags.0 & 1 == 0 { 0 } else { s.iWindowsEffect.0.min(3) as usize }, Do::Sentry)]);
            }
            "easeofaccess-keyboard" => {
                v.extend([head("Use your device without a physical keyboard"), Item::Button("Open the On-Screen Keyboard".into(), Act::Open("osk.exe".into()))]);
                for (i, (name, about, hot)) in HELP[..3].iter().enumerate() {
                    let f = help(i)[1];
                    v.extend([head(name), flag(about, f & 1 != 0, Do::Help(i, 1)), flag(&format!("Allow the shortcut key to start {name}"), f & 4 != 0, Do::Help(i, 4)), text(hot)]);
                }
                v.extend([head("Make it easier to type"), flag("Underline access keys when available", param(SPI_GETKEYBOARDCUES) != 0, Do::Cues), head("Print Screen shortcut"), line(&SNIP)]);
            }
            "easeofaccess-mouse" => {
                let k = help(3);
                v.extend([head(HELP[3].0), flag(HELP[3].1, k[1] & 1 != 0, Do::Help(3, 1)), flag("Use mouse keys when Num Lock is on", k[1] & 128 != 0, Do::Help(3, 128)), flag("Hold the Ctrl key to speed up and the Shift key to slow down", k[1] & 64 != 0, Do::Help(3, 64)),
                    range("Change mouse keys speed", k[2] as i32, (10, 360), Do::Steer(2)), range("Change mouse keys acceleration, in milliseconds until full speed", k[3] as i32, (1000, 5000), Do::Steer(3)), Item::Link("Change other mouse options".into(), leads("mousetouchpad"))]);
            }
            "cortana-windowssearch" => v.extend([head("Find My Files"), text(self.list.first().map_or("", |t| &t.name)), text("Windows can search only your own folders and the desktop, or the whole PC. Indexing Options has that choice and can build the index again."), Item::Button("Indexing Options".into(), Act::Open("control.exe srchadmin.dll".into()))]),
            "privacy-backgroundapps" => {
                let on = reg::number(BACK, "GlobalUserDisabled") != Some(1);
                v.extend([head("Background Apps"), flag("Let apps run in the background", on, Do::Background(String::new())), text("Which apps may go on working while you don't use them. Turning some off saves battery.")]);
                if on {
                    v.push(head("Choose which apps can run in the background"));
                    v.extend(self.list.iter().map(|t| Item::Flip(t.icon.clone(), t.name.clone(), String::new(), t.on, cd(Do::Background(t.id.clone())))));
                }
            }
            "windowsupdate" => {
                let u = UPDATES.lock().unwrap().clone();
                let restart = reg::there(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired");
                let state = match &u.found { _ if restart => "Restart required to finish installing updates", None if u.busy => "Checking for updates", Some(Err(())) => "Couldn't check for updates", Some(Ok(f)) if !f.is_empty() => "Updates available", _ => "You're up to date" };
                let state = if u.found.is_none() && !u.busy && !restart { "Windows Update" } else { state };
                let mut top = vec![head(state)];
                if !u.checked.is_empty() { top.push(Item::Text(format!("Last checked: {}", u.checked))) }
                if let Some(Ok(f)) = &u.found && !f.is_empty() {
                    top.extend(f.iter().map(|t| Item::Text(t.clone())));
                    top.push(Item::Button("Download and install".into(), Act::Open("ms-settings:windowsupdate-action".into())));
                }
                if restart { sure(&mut top, picked, "Restart now", "Save your work first. The PC restarts at once.", "Restart", Do::Restart) }
                if !u.busy { top.push(Item::Button("Check for updates".into(), cd(Do::Check))) }
                v.splice(0..0, top);
                v.push(head("Update history"));
                v.extend(u.history.iter().map(|t| row(t, vec![])));
                if u.history.is_empty() { v.push(text("Nothing yet.")) }
            }
            "windowsdefender" => {
                v.extend([text("Protection against viruses, the firewall and the health of this PC."), Item::Button("Open Windows Security".into(), Act::Open("windowsdefender:".into())), head("Protection areas")]);
                v.extend(self.list.iter().map(|t| Item::Entry { icon: t.icon.clone(), name: t.name.clone(), about: t.about.clone(), right: String::new(), act: Act::Open(t.id.clone()), more: vec![] }));
            }
            "troubleshoot" => {
                v.extend([head("Troubleshoot"), text("Each of these looks for the usual causes of a problem and repairs what it can.")]);
                v.extend(FIXES.iter().map(|(name, about, icon, pack)| Item::Entry { icon: icon.to_string(), name: (*name).into(), about: (*about).into(), right: String::new(), act: Act::Set(Key::Fold((*name).into(), String::new())), more: vec![run("Run the troubleshooter", format!("msdt.exe /id {pack}"))] }));
            }
            "recovery" => {
                v.extend([head("Reset this PC"), text("Installs Windows again, as a last resort. It asks first whether your own files should stay."), Item::Button("Get started".into(), Act::Open("ms-settings:recovery".into())),
                    head("Advanced startup"), text("Restarts into the menu for repairs: starting from a USB drive, changing how Windows starts, or restoring an image.")]);
                sure(&mut v, picked, "Restart now", "Save your work first. The PC restarts at once and shows the recovery menu.", "Restart", Do::Restart);
                v.extend([head("More recovery options"), link("Go back to a restore point", "rstrui.exe"), link("Create a recovery drive", "RecoveryDrive.exe")]);
            }
            "activation" => {
                let on = self.list.first().is_some_and(|t| t.on);
                let edition = sys::specs()[1].first().map(|e| e.1.clone()).unwrap_or_default();
                v.extend([head("Windows"), fact("Edition", edition), fact("Activation", if on { "Windows is activated" } else { "Windows is not activated" }), head("Update product key"), text("To use a different product key on this device, select Change product key."), Item::Button("Change product key".into(), Act::Open("slui.exe 3".into()))]);
            }
            id => if let Some((cap, name, desktop)) = cap_of(id) { self.consent(&mut v, cap, name, *desktop) },
        }
        v
    }

    fn consent(&self, v: &mut Vec<Item>, cap: &'static str, name: &str, desktop: bool) {
        let device = allowed(&format!(r"HKLM\{CONSENT}\{cap}")).unwrap_or(true);
        let user = allowed(&format!(r"HKCU\{CONSENT}\{cap}")).unwrap_or(true);
        v.extend([Item::Head(format!("Allow access to the {name} on this device")), Item::Text(format!("Access to the {name} for this device is {}. Windows asks for permission to change it, because it counts for everyone who uses this PC.", if device { "on" } else { "off" })),
            Item::Button(if device { "Turn off" } else { "Turn on" }.into(), cd(Do::Device(cap, !device)))]);
        if !device {
            return;
        }
        v.extend([Item::Head(format!("Allow apps to access your {name}")), Item::Toggle("The list below decides about each app".into(), user, cd(Do::Allow(cap, String::new())))]);
        if user && !self.list.is_empty() {
            v.push(Item::Head(format!("Choose which Microsoft Store apps can access your {name}")));
            v.extend(self.list.iter().map(|t| Item::Flip(t.icon.clone(), t.name.clone(), t.about.clone(), t.on, cd(Do::Allow(cap, t.id.clone())))));
        }
        if user && desktop {
            v.extend([Item::Head(format!("Allow desktop apps to access your {name}")), Item::Toggle("Programs that are not from the Store can only be allowed all together".into(), allowed(&format!(r"HKCU\{CONSENT}\{cap}\NonPackaged")).unwrap_or(true), cd(Do::Allow(cap, "NonPackaged".into())))]);
            v.extend(programs(cap).iter().map(|t| row(t, vec![])));
        }
    }

    pub fn act(&mut self, d: &Do, v: i32, typed: &str) {
        let (on, at) = (v != 0, v.max(0) as usize);
        match d {
            Do::Sender(id) => _ = reg::set_number(&format!(r"{CV}\Notifications\Settings\{id}"), "Enabled", on as u32),
            Do::Quiet => set_quiet(QUIET[at.min(2)]),
            Do::OwnPrinter => _ = reg::set_number(PRINT.0, PRINT.1, !on as u32),
            Do::DefaultPrinter(name) => unsafe {
                reg::set_number(PRINT.0, PRINT.1, 1); // else Windows chooses another one again
                _ = SetDefaultPrinterW(&HSTRING::from(name));
            },
            Do::RemovePrinter(name) => sys::start(&format!("rundll32.exe printui.dll,PrintUIEntry /dl /n \"{name}\"")),
            Do::PadOn(word, bit) => change_pad(|p| if on { p[*word] |= bit } else { p[*word] &= !bit }),
            Do::PadSet(word) => change_pad(|p| p[*word] = v as u32),
            Do::Handed => set_param(SPI_SETMENUDROPALIGNMENT, v, 0),
            Do::PenShow => set_param(SPI_SETPENVISUALIZATION, 0, if on { 0x23 } else { 0 }),
            Do::PlugIn("") => _ = reg::set_number(&format!(r"{CV}\Explorer\AutoplayHandlers"), "DisableAutoplay", !on as u32),
            Do::PlugIn(event) => for place in ["UserChosenExecuteHandlers", "EventHandlersDefaultSelection"] {
                let key = format!(r"{CV}\Explorer\AutoplayHandlers\{place}\{event}");
                _ = if at == 0 { reg::remove(&key, "") } else { reg::set_words(&key, "", PLUGGED[at.min(3)]) };
            },
            Do::Hotspot => hotspot(Some(Change::On(on))),
            Do::HotspotName => if (1..=32).contains(&typed.len()) { hotspot(Some(Change::Name(typed.into()))) },
            Do::HotspotKey => if (8..=63).contains(&typed.len()) { hotspot(Some(Change::Key(typed.into()))) },
            Do::ProxyFlag(f) => {
                let now = proxy().flags;
                set_proxy(INTERNET_PER_CONN_FLAGS.0, None, PROXY_TYPE_DIRECT | if on { now | f } else { now & !f });
            }
            Do::ProxyText(what) => set_proxy(*what, Some(typed.trim()), 0),
            Do::LockPicture(p) => {
                reg::set_number(&format!(r"{CV}\ContentDeliveryManager"), "RotatingLockScreenEnabled", 0);
                let p = HSTRING::from(p);
                std::thread::spawn(move || {
                    let set = || -> Result<()> { windows::System::UserProfile::LockScreen::SetImageFileAsync(&windows::Storage::StorageFile::GetFileFromPathAsync(&p)?.join()?)?.join() };
                    if let Err(e) = set() { win::note(&format!("lock screen picture: {e}")) }
                    panel::poke();
                });
            }
            Do::Spotlight => {
                reg::set_number(&format!(r"{CV}\ContentDeliveryManager"), "RotatingLockScreenEnabled", on as u32);
            }
            Do::Theme(path) => if !apply_theme(path) { sys::start(&format!("\"{path}\"")) },
            Do::Country => if let Some(t) = self.list.get(at) {
                unsafe { _ = SetUserGeoName(&HSTRING::from(&t.id)) };
                sys::tell("intl");
            },
            Do::Format(what) => {
                let to = if *what == LOCALE_IFIRSTDAYOFWEEK { Some(at.min(6).to_string()) } else { formats(*what).get(at).cloned() };
                if let Some(to) = to {
                    unsafe { _ = SetLocaleInfoW(0x400, *what, &HSTRING::from(to)) }; // of this user
                    sys::tell("intl");
                }
            }
            Do::Voice => if let Some(t) = self.list.get(at) {
                reg::set_words(r"HKCU\Software\Microsoft\Speech_OneCore\Voices", "DefaultTokenId", &format!("{}\\{}", VOICES.replace("HKLM", "HKEY_LOCAL_MACHINE"), t.id));
            },
            Do::PointerSize => {
                let v = v.clamp(1, 15);
                reg::set_number(r"HKCU\Software\Microsoft\Accessibility", "CursorSize", v as u32);
                reg::set_number(r"HKCU\Control Panel\Cursors", "CursorBaseSize", (16 + v * 16) as u32);
                set_param(GEOMETRY, 0, 16 + v * 16);
            }
            Do::Trails => set_param(SPI_SETMOUSETRAILS, if v < 2 { 0 } else { v }, 0),
            Do::Sonar => set_param(SPI_SETMOUSESONAR, 0, v),
            Do::Vanish => set_param(SPI_SETMOUSEVANISH, 0, v),
            Do::Caret => set_param(SPI_SETCARETWIDTH, 0, v.clamp(1, 20)),
            Do::Cues => {
                set_param(SPI_SETKEYBOARDCUES, 0, v);
            }
            Do::Filter(name) => {
                // Windows only follows its own shortcut, which turns the filter over
                let active = reg::number(COLORS, "Active") == Some(1);
                let turn = || sys::start("atbroker.exe /colorfiltershortcut /resettransferkeys");
                if *name == "Active" {
                    if active != on {
                        reg::set_number(COLORS, "HotkeyEnabled", 1);
                        turn();
                    }
                } else {
                    reg::set_number(COLORS, name, v as u32);
                }
            }
            Do::Contrast => _ = std::thread::spawn(move || { // takes seconds
                let (mut h, _name) = contrast();
                h.dwFlags.0 = if on { h.dwFlags.0 | 1 } else { h.dwFlags.0 & !1 };
                unsafe { _ = SystemParametersInfoW(SPI_SETHIGHCONTRAST, h.cbSize, Some(&mut h as *mut _ as _), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
            }),
            Do::Mono => _ = reg::set_number(MONO.0, MONO.1, on as u32),
            Do::Sentry => {
                let mut s = SOUNDSENTRYW { cbSize: size_of::<SOUNDSENTRYW>() as u32, dwFlags: SOUNDSENTRY_FLAGS(if on { 3 } else { 2 }), iWindowsEffect: SOUNDSENTRY_WINDOWS_EFFECT(v as _), ..Default::default() };
                sys::change(SPI_SETSOUNDSENTRY, s.cbSize, &mut s as *mut _ as _);
            }
            Do::Help(i, bit) => change_help(*i, |k| if on { k[1] |= bit } else { k[1] &= !bit }),
            Do::Steer(word) => change_help(3, |k| k[*word] = v as u32),
            Do::Allow(cap, app) => _ = reg::set_words(format!(r"HKCU\{CONSENT}\{cap}\{app}").trim_end_matches('\\'), "Value", if on { "Allow" } else { "Deny" }),
            Do::Device(cap, on) => admin(&format!("device {cap} {}", *on as u8)),
            Do::Background(app) if app.is_empty() => _ = reg::set_number(BACK, "GlobalUserDisabled", !on as u32),
            Do::Background(app) => for n in ["Disabled", "DisabledByUser"] {
                reg::set_number(&format!(r"{BACK}\{app}"), n, !on as u32);
            },
            Do::Check => updates(true),
            Do::Restart => sys::start(if self.page == "recovery" { "shutdown.exe /r /o /t 0" } else { "shutdown.exe /r /t 0" }),
        }
        if !matches!(d, Do::Check | Do::Hotspot | Do::HotspotKey | Do::HotspotName | Do::PadSet(_) | Do::Steer(_)) {
            let page = std::mem::take(&mut self.page);
            self.load(&page);
        }
    }
}

const DVR: (&str, &str) = (r"HKCU\System\GameConfigStore", "GameDVR_Enabled");
const PRINT: (&str, &str) = (r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Windows", "LegacyDefaultPrinterMode");
const PLUGGED: [&str; 4] = ["", "MSTakeNoAction", "MSOpenFolder", "MSPromptEachTime"];
const COLORS: &str = r"HKCU\Software\Microsoft\ColorFiltering";
const MONO: (&str, &str) = (r"HKCU\Software\Microsoft\Multimedia\Audio", "AccessibilityMonoMixState");
const BACK: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications";
static FACTS: Line = Line::Switch("Tips and facts on the lock screen", r"HKCU\Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager", "SubscribedContent-338387Enabled|RotatingLockScreenOverlayEnabled", [0, 1], 1);
static SNIP: Line = Line::Switch("Use the PrtScn button to open screen snipping", r"HKCU\Control Panel\Keyboard", "PrintScreenKeyForSnippingEnabled", [0, 1], 1);

/// Name, a word about it, icon, where it opens, and what the Security Center calls it.
const AREAS: [(&str, &str, char, &str, u32); 7] = [("Virus & threat protection", "", '\u{EA18}', "windowsdefender://threat", WSC_SECURITY_PROVIDER_ANTIVIRUS.0 as u32), ("Account protection", "Security for your account and sign-in.", '\u{E77B}', "windowsdefender://account", 0),
    ("Firewall & network protection", "", '\u{E701}', "windowsdefender://network", WSC_SECURITY_PROVIDER_FIREWALL.0 as u32), ("App & browser control", "Protection against dangerous apps, files and websites.", '\u{E737}', "windowsdefender://appbrowser", 0),
    ("Device security", "Security that comes built into your device.", '\u{E950}', "windowsdefender://devicesecurity", 0), ("Device performance & health", "Reports on the health of your device.", '\u{E95E}', "windowsdefender://perfhealth", 0), ("Family options", "Manage how your family uses their devices.", '\u{E716}', "windowsdefender://family", 0)];

const FIXES: [(&str, &str, char, &str); 11] = [("Internet Connections", "Find and fix problems with connecting to the Internet or to websites.", '\u{E774}', "NetworkDiagnosticsWeb"), ("Playing Audio", "Find and fix problems with playing sound.", '\u{E767}', "AudioPlaybackDiagnostic"),
    ("Printer", "Find and fix problems with printing.", '\u{E749}', "PrinterDiagnostic"), ("Windows Update", "Resolve problems that prevent you from updating Windows.", '\u{E895}', "WindowsUpdateDiagnostic"), ("Bluetooth", "Find and fix problems with Bluetooth devices.", '\u{E702}', "BluetoothDiagnostic"),
    ("Keyboard", "Find and fix problems with your computer's keyboard settings.", '\u{E765}', "KeyboardDiagnostic"), ("Network Adapter", "Find and fix problems with wireless and other network adapters.", '\u{E839}', "NetworkDiagnosticsNetworkAdapter"), ("Power", "Find and fix problems with your computer's power settings.", '\u{E7E8}', "PowerDiagnostic"),
    ("Recording Audio", "Find and fix problems with recording sound.", '\u{E720}', "AudioRecordingDiagnostic"), ("Search and Indexing", "Find and fix problems with Windows Search.", '\u{E721}', "SearchDiagnostic"), ("Video Playback", "Find and fix problems playing movies, television, and video.", '\u{E714}', "VideoPlaybackDiagnostic")];

/// Email addresses of the Microsoft accounts of this user.
fn accounts() -> Vec<String> {
    reg::keys(r"HKCU\Software\Microsoft\IdentityCRL\UserExtendedProperties")
}

/// The largest picture of the account that suits the page.
fn picture_of(_user: &str) -> String {
    let all = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AccountPicture\Users";
    // ponytail: the first user with a picture; go by the id of the user if several share this PC
    reg::keys(all).into_iter().find_map(|k| reg::words(&format!(r"{all}\{k}"), "Image448")).unwrap_or_default()
}

/// Whether the user may become an administrator, not whether this program is one.
fn is_admin() -> bool {
    let (mut p, name) = (std::ptr::null_mut(), HSTRING::from(std::env::var("USERNAME").unwrap_or_default()));
    unsafe {
        if NetUserGetInfo(PCWSTR::null(), &name, 1, &mut p) != 0 || p.is_null() { return false }
        let yes = (*(p as *const USER_INFO_1)).usri1_priv == USER_PRIV_ADMIN;
        NetApiBufferFree(Some(p as _));
        yes
    }
}

// ---- focus assist: no public call, but one that has been the same since Windows 10

const QUIET: [&str; 3] = ["Unrestricted", "PriorityOnly", "AlarmsOnly"];

fn with_quiet<T>(f: impl FnOnce(*mut core::ffi::c_void, *const usize) -> T) -> Option<T> {
    const SETTINGS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);
    const ISETTINGS: GUID = GUID::from_u128(0x6bff4732_81ec_4ffb_ae67_b6c1bc29631f);
    unsafe {
        let any: IUnknown = CoCreateInstance(&SETTINGS, None, CLSCTX_ALL).ok()?;
        let mut p = std::ptr::null_mut();
        any.query(&ISETTINGS, &mut p).ok().ok()?;
        let _keep = IUnknown::from_raw(p);
        Some(f(p, *(p as *const *const usize)))
    }
}

fn quiet() -> Option<String> {
    type Get = unsafe extern "system" fn(*mut core::ffi::c_void, *mut PWSTR) -> HRESULT;
    with_quiet(|p, table| unsafe {
        let mut t = PWSTR::null();
        std::mem::transmute::<usize, Get>(*table.add(3))(p, &mut t).is_ok().then(|| win::take(t))
    })?
}

fn set_quiet(name: &str) {
    type Put = unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR) -> HRESULT;
    let name = HSTRING::from(format!("Microsoft.QuietHoursProfile.{name}"));
    with_quiet(|p, table| unsafe { _ = std::mem::transmute::<usize, Put>(*table.add(4))(p, PCWSTR(name.as_ptr())) });
}

/// Puts a whole theme on without opening the window that a theme file opens.
fn apply_theme(path: &str) -> bool {
    const MANAGER: GUID = GUID::from_u128(0xc04b329e_5823_4415_9c93_ba44688947b0);
    const IMANAGER: GUID = GUID::from_u128(0x0646ebbe_c1b7_4045_8fd0_ffd65d3fc792);
    type Apply = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16) -> HRESULT;
    unsafe {
        let Ok(any) = CoCreateInstance::<_, IUnknown>(&MANAGER, None, CLSCTX_ALL) else { return false };
        let mut p = std::ptr::null_mut();
        if any.query(&IMANAGER, &mut p).is_err() || p.is_null() { return false }
        let _keep = IUnknown::from_raw(p);
        let path = BSTR::from(path);
        std::mem::transmute::<usize, Apply>(*(*(p as *const *const usize)).add(4))(p, path.as_ptr()).is_ok()
    }
}

// ---- touchpad, sticky keys and so on: blocks of numbers

/// 0 version, 1 fingers, 3 what there is, 4 switches, 5 sensitivity, 6 speed, then feedback, force and the right-click zone.
fn pad() -> Option<[u32; 11]> {
    let mut p = [0u32; 11];
    p[0] = 1;
    unsafe { SystemParametersInfoW(PAD[0], 44, Some(p.as_mut_ptr() as _), Default::default()) }.ok()?;
    (p[3] & 1 != 0).then_some(p)
}

fn change_pad(f: impl FnOnce(&mut [u32; 11])) {
    if let Some(mut p) = pad() {
        f(&mut p);
        sys::change(PAD[1], 44, p.as_mut_ptr() as _);
    }
}

const HELP: [(&str, &str, &str); 4] = [("Sticky Keys", "Press one key at a time for keyboard shortcuts", "Pressing Shift five times turns Sticky Keys on or off."), ("Toggle Keys", "Play a sound whenever you press Caps Lock, Num Lock, or Scroll Lock", "Holding Num Lock for five seconds turns Toggle Keys on."),
    ("Filter Keys", "Ignore short and repeated key presses", "Holding the right Shift key for eight seconds turns Filter Keys on."), ("Mouse Keys", "Use numeric keypad to move mouse around the screen", "")];
const HELPERS: [(SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_ACTION, usize); 4] = [(SPI_GETSTICKYKEYS, SPI_SETSTICKYKEYS, 2), (SPI_GETTOGGLEKEYS, SPI_SETTOGGLEKEYS, 2), (SPI_GETFILTERKEYS, SPI_SETFILTERKEYS, 6), (SPI_GETMOUSEKEYS, SPI_SETMOUSEKEYS, 7)];

/// Size in bytes, flags, and for the mouse keys speed and acceleration.
fn help(i: usize) -> [u32; 7] {
    let mut k = [0u32; 7];
    k[0] = HELPERS[i].2 as u32 * 4;
    unsafe { _ = SystemParametersInfoW(HELPERS[i].0, k[0], Some(k.as_mut_ptr() as _), Default::default()) };
    k
}

fn change_help(i: usize, f: impl FnOnce(&mut [u32; 7])) {
    let mut k = help(i);
    f(&mut k);
    sys::change(HELPERS[i].1, k[0], k.as_mut_ptr() as _);
}

/// With the name of the scheme, which it points into.
fn contrast() -> (HIGHCONTRASTW, Vec<u16>) {
    let mut h = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe { _ = SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, Some(&mut h as *mut _ as _), Default::default()) };
    let mut name: Vec<u16> = wide(h.lpszDefaultScheme).encode_utf16().chain([0]).collect();
    h.lpszDefaultScheme = PWSTR(name.as_mut_ptr());
    (h, name)
}

// ---- proxy

#[derive(Default, Debug)]
struct Proxy { flags: u32, server: String, bypass: String, script: String }

fn proxy() -> Proxy {
    let ask = |what| INTERNET_PER_CONN_OPTIONW { dwOption: what, ..Default::default() };
    let mut o = [ask(INTERNET_PER_CONN_FLAGS), ask(INTERNET_PER_CONN_PROXY_SERVER), ask(INTERNET_PER_CONN_PROXY_BYPASS), ask(INTERNET_PER_CONN_AUTOCONFIG_URL)];
    let mut l = INTERNET_PER_CONN_OPTION_LISTW { dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32, dwOptionCount: 4, pOptions: o.as_mut_ptr(), ..Default::default() };
    let mut n = l.dwSize;
    unsafe {
        if InternetQueryOptionW(None, INTERNET_OPTION_PER_CONNECTION_OPTION, Some(&mut l as *mut _ as _), &mut n).is_err() { return Proxy::default() }
        let word = |i: usize| { let p = o[i].Value.pszValue; let t = wide(p); if !p.is_null() { _ = GlobalFree(Some(HGLOBAL(p.0 as _))) } t };
        Proxy { flags: o[0].Value.dwValue, server: word(1), bypass: word(2), script: word(3) }
    }
}

fn set_proxy(what: u32, t: Option<&str>, n: u32) {
    let mut t: Option<Vec<u16>> = t.map(|t| t.encode_utf16().chain([0]).collect());
    let value = match &mut t { Some(t) => INTERNET_PER_CONN_OPTIONW_0 { pszValue: PWSTR(t.as_mut_ptr()) }, None => INTERNET_PER_CONN_OPTIONW_0 { dwValue: n } };
    let mut o = INTERNET_PER_CONN_OPTIONW { dwOption: INTERNET_PER_CONN(what), Value: value };
    let l = INTERNET_PER_CONN_OPTION_LISTW { dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32, dwOptionCount: 1, pOptions: &mut o, ..Default::default() };
    unsafe {
        _ = InternetSetOptionW(None, INTERNET_OPTION_PER_CONNECTION_OPTION, Some(&l as *const _ as _), l.dwSize);
        _ = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0);
        _ = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0);
    }
}

// ---- what takes long enough for a thread of its own: hotspot and updates

#[derive(Clone, Default, PartialEq)]
struct Hotspot { on: bool, name: String, key: String, from: String, guests: u32, why: String }
/// None: not read yet. Some(None): there is no connection to share.
static HOTSPOT: Mutex<Option<Option<Hotspot>>> = Mutex::new(None);

enum Change { On(bool), Name(String), Key(String) }

fn hotspot(change: Option<Change>) {
    let work = move || -> Result<Hotspot> {
        let from = NetworkInformation::GetInternetConnectionProfile()?;
        let m = NetworkOperatorTetheringManager::CreateFromConnectionProfile(&from)?;
        let c = m.GetCurrentAccessPointConfiguration()?;
        let mut why = String::new();
        match change {
            Some(Change::On(on)) => {
                let done = if on { m.StartTetheringAsync()? } else { m.StopTetheringAsync()? }.join()?;
                if done.Status()? != TetheringOperationStatus::Success { why = format!("Windows could not do that: {}", done.AdditionalErrorMessage()?.to_string_lossy()) }
            }
            Some(Change::Name(n)) => { c.SetSsid(&n.into())?; m.ConfigureAccessPointAsync(&c)?.join()? }
            Some(Change::Key(k)) => { c.SetPassphrase(&k.into())?; m.ConfigureAccessPointAsync(&c)?.join()? }
            None => {}
        }
        Ok(Hotspot { on: m.TetheringOperationalState()? == TetheringOperationalState::On, name: c.Ssid()?.to_string_lossy(), key: c.Passphrase()?.to_string_lossy(), from: from.ProfileName()?.to_string_lossy(), guests: m.ClientCount()?, why })
    };
    std::thread::spawn(move || {
        let new = Some(work().ok());
        let mut now = HOTSPOT.lock().unwrap();
        if *now != new {
            *now = new;
            drop(now);
            panel::poke();
        }
    });
}

#[derive(Clone)]
struct Updates { busy: bool, checked: String, history: Vec<Thing>, found: Option<std::result::Result<Vec<String>, ()>> }
static UPDATES: Mutex<Updates> = Mutex::new(Updates { busy: false, checked: String::new(), history: vec![], found: None });

/// Reads what was installed, and looks for new updates if asked to. It never installs or stops anything.
fn updates(look: bool) {
    if look {
        let mut u = UPDATES.lock().unwrap();
        if u.busy { return }
        (u.busy, u.found) = (true, None);
    }
    std::thread::spawn(move || unsafe {
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let session = || CoCreateInstance::<_, IUpdateSession>(&UpdateSession, None, CLSCTX_INPROC_SERVER)?.CreateUpdateSearcher();
        if look {
            let find = || -> Result<Vec<String>> {
                // drivers have their own page, the optional updates
                let all = session()?.Search(&"Type='Software' and IsInstalled=0 and IsHidden=0".into())?.Updates()?;
                (0..all.Count()?).map(|i| Ok(String::from_utf16_lossy(&all.get_Item(i)?.Title()?))).collect()
            };
            let found = find().map_err(|e| win::note(&format!("looking for updates: {e}")));
            let mut u = UPDATES.lock().unwrap();
            (u.busy, u.found) = (false, Some(found));
        }
        let old = || -> Result<Vec<Thing>> {
            let s = session()?;
            let all = s.QueryHistory(0, s.GetTotalHistoryCount()?.min(20))?;
            (0..all.Count()?).map(|i| {
                let e = all.get_Item(i)?;
                let state = match e.ResultCode()?.0 { 2 | 3 => "Successfully installed on", 4 => "Failed to install on", _ => "Not finished on" };
                Ok(Thing { icon: '\u{E895}'.into(), name: String::from_utf16_lossy(&e.Title()?), about: format!("{state} {}", when(from_days(e.Date()?))), ..Default::default() })
            }).collect()
        };
        let checked = || -> Result<String> {
            let d = CoCreateInstance::<_, IAutomaticUpdates2>(&AutomaticUpdates, None, CLSCTX_INPROC_SERVER)?.Results()?.LastSearchSuccessDate()?;
            let d = &d.Anonymous.Anonymous;
            Ok(if d.vt == VT_DATE { when(from_days(d.Anonymous.date)) } else { String::new() })
        };
        let (old, checked) = (old().unwrap_or_default(), checked().unwrap_or_default());
        let mut u = UPDATES.lock().unwrap();
        (u.history, u.checked) = (old, checked);
        drop(u);
        panel::poke();
    });
}

fn indexed() -> Option<String> {
    unsafe {
        let m: ISearchManager = CoCreateInstance(&CSearchManager, None, CLSCTX_ALL).ok()?;
        let c = m.GetCatalog(w!("SystemIndex")).ok()?;
        let (mut state, mut why, mut a, mut b, mut d) = (Default::default(), Default::default(), 0, 0, 0);
        c.GetCatalogStatus(&mut state, &mut why).ok()?;
        _ = c.NumberOfItemsToIndex(&mut a, &mut b, &mut d);
        let left = a + b + d;
        Some(format!("{} Items indexed: {}. Pending: {left}.", if left > 0 { "Indexing in progress." } else { "Indexing complete." }, c.NumberOfItems().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_administrator_only_writes_what_a_page_offers() {
        const HOURS: &str = r"HKLM\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";
        assert_eq!(offered(HOURS, "ActiveHoursStart", "9").map(|o| o.2), Some(9));
        for (path, name, v) in [(HOURS, "ActiveHoursStart", "24"), (HOURS, "ActiveHoursStart", "-1"), (HOURS, "Other", "1"), (r"HKCU\Software\Microsoft\Input\TIPC", "Enabled", "1"), (r"HKLM\SOFTWARE", "x", "1")] {
            assert!(offered(path, name, v).is_none(), "{path} {name} {v}");
        }
    }

    #[test]
    fn phone_book_and_times() {
        let book = "[Work]\r\nEncoding=1\r\nType=2\r\n\r\n[Modem]\r\nType=1\r\n";
        assert_eq!((phone_book(book, true), phone_book(book, false)), (vec!["Work".to_string()], vec!["Modem".to_string()]));
        assert_eq!(from_days(25569.0), 116_444_736_000_000_000); // 1970
        assert!(when(from_days(46000.5)).starts_with("2025-12-09"));
    }

    #[test]
    fn reads_this_computer() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        assert!(quiet().is_some_and(|q| q.starts_with("Microsoft.QuietHoursProfile.")));
        assert!(countries().len() > 200 && countries().iter().filter(|c| c.on).count() == 1);
        assert!(fonts().iter().any(|f| f.name == "Segoe UI") && !users().is_empty() && !adapters().is_empty());
        assert!(FORMATS.iter().all(|f| !formats(f.1).is_empty() && !sample(f.1, &formats(f.1)[0]).is_empty()));
        assert!(languages().iter().all(|l| !l.name.is_empty()) && !themes().is_empty() && proxy().flags & 1 == 1);
    }

    /// Turns controls that go through functions of Windows over for a moment and back. Prints what did not follow.
    #[test]
    #[ignore]
    fn changes_reach_windows() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let (mut m, mut bad, mut tried) = (More::default(), vec![], 0);
        let now = |i: &Item| match i { Item::Toggle(_, on, _) => *on as i32, Item::Slider(_, v, ..) => *v, Item::Choice(_, _, v, _) => *v as i32, _ => -1 };
        let only = std::env::var("PAGES").unwrap_or_default();
        for page in ["quiethours", "devices-touchpad", "pen", "easeofaccess-mousepointer", "easeofaccess-cursor", "easeofaccess-audio", "easeofaccess-keyboard", "easeofaccess-mouse", "regionformatting"].into_iter().filter(|p| only.is_empty() || only.contains(p)) {
            m.load(page);
            for (i, old) in m.items(page, "", "").into_iter().enumerate() {
                let (name, d, to) = match &old {
                    Item::Toggle(t, on, Act::Set(Key::Do(d))) => (t, d, !on as i32),
                    Item::Slider(t, v, (a, b), Act::Set(Key::Do(d))) => (t, d, if v < b { v + 1 + (v == a && *d == Do::Trails) as i32 } else { v - 1 }),
                    Item::Choice(t, names, v, Act::Set(Key::Do(d))) if names.len() > 1 && !matches!(d, Do::Country) => (t, d, if *v == 0 { 1 } else { 0 }),
                    _ => continue,
                };
                if matches!(d, Do::Help(_, 1) | Do::Mono) { continue } // would beep, or lives in the registry only
                tried += 1;
                m.act(d, to, "");
                let seen = m.items(page, "", "").get(i).map(now);
                let moved = matches!(d, Do::Format(f) if *f != LOCALE_IFIRSTDAYOFWEEK); // the one in use comes first
                let back = if moved { let Item::Choice(_, was, ..) = &old else { unreachable!() }; let Some(Item::Choice(_, is, ..)) = m.items(page, "", "").get(i).cloned() else { unreachable!() }; if is[0] == was[0] { bad.push(format!("{name} stayed {}", is[0])) } is.iter().position(|n| *n == was[0]).unwrap_or(0) as i32 } else { now(&old) };
                m.act(d, back, "");
                let end = m.items(page, "", "").get(i).cloned();
                if (seen != Some(to) && !moved) || end.as_ref().map(now) != Some(now(&old)) { bad.push(format!("{page}, {name}: {} -> {to} gave {seen:?}, back to {:?}", now(&old), end.as_ref().map(now))) }
            }
        }
        println!("tried {tried}");
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// Asks Microsoft whether there are updates. Installs nothing.
    #[test]
    #[ignore]
    fn looks_for_updates() {
        updates(true);
        let t = std::time::Instant::now();
        while UPDATES.lock().unwrap().checked.is_empty() && t.elapsed().as_secs() < 80 { std::thread::sleep(std::time::Duration::from_millis(200)) }
        let u = UPDATES.lock().unwrap();
        println!("{:?} in {:?}, last checked {}, {} old ones", u.found, t.elapsed(), u.checked, u.history.len());
        assert!(!u.busy && matches!(u.found, Some(Ok(_))) && !u.history.is_empty());
    }
}
