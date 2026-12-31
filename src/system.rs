//! What the settings window reads from Windows and changes in it, apart from what the panels already do.
use crate::win;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, GUID, HSTRING, PWSTR, w};

pub mod reg {
    use super::*;

    /// `path` starts with HKCU\ or HKLM\.
    fn split(path: &str) -> (HKEY, HSTRING) {
        let (root, rest) = path.split_once('\\').unwrap_or((path, ""));
        (if root == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, rest.into())
    }

    fn read(path: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let ((root, key), name) = (split(path), HSTRING::from(name));
        let mut len = 0;
        unsafe {
            RegGetValueW(root, &key, &name, kind, None, None, Some(&mut len)).ok().ok()?;
            let mut b = vec![0u8; len as usize + 2]; // the text may grow by a letter the second time
            len = b.len() as u32;
            RegGetValueW(root, &key, &name, kind, None, Some(b.as_mut_ptr() as _), Some(&mut len)).ok().ok()?;
            b.truncate(len as usize);
            Some(b)
        }
    }

    pub fn number(path: &str, name: &str) -> Option<u32> {
        Some(u32::from_le_bytes(read(path, name, RRF_RT_REG_DWORD)?.try_into().ok()?))
    }

    pub fn bytes(path: &str, name: &str) -> Option<Vec<u8>> {
        read(path, name, RRF_RT_REG_BINARY)
    }

    pub fn words(path: &str, name: &str) -> Option<String> {
        let b = read(path, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ)?;
        let t: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
        Some(String::from_utf16_lossy(&t))
    }

    /// A list of texts.
    pub fn many(path: &str, name: &str) -> Vec<String> {
        let b = read(path, name, RRF_RT_REG_MULTI_SZ).unwrap_or_default();
        let t: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        t.split(|c| *c == 0).filter(|w| !w.is_empty()).map(String::from_utf16_lossy).collect()
    }

    /// A long number, as Windows keeps times.
    pub fn long(path: &str, name: &str) -> Option<u64> {
        Some(u64::from_le_bytes(read(path, name, RRF_RT_REG_QWORD)?.try_into().ok()?))
    }

    pub fn there(path: &str) -> bool {
        let ((root, key), mut h) = (split(path), HKEY::default());
        unsafe { RegOpenKeyExW(root, &key, None, KEY_READ, &mut h).is_ok() && RegCloseKey(h).is_ok() }
    }

    fn write(path: &str, name: &str, kind: REG_VALUE_TYPE, b: &[u8]) -> bool {
        let (root, key) = split(path);
        unsafe { RegSetKeyValueW(root, &key, &HSTRING::from(name), kind.0, Some(b.as_ptr() as _), b.len() as u32) }.is_ok()
    }

    pub fn set_number(path: &str, name: &str, v: u32) -> bool {
        write(path, name, REG_DWORD, &v.to_le_bytes())
    }

    pub fn set_bytes(path: &str, name: &str, b: &[u8]) -> bool {
        write(path, name, REG_BINARY, b)
    }

    pub fn set_words(path: &str, name: &str, t: &str) -> bool {
        let b: Vec<u8> = t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        write(path, name, REG_SZ, &b)
    }

    pub fn remove(path: &str, name: &str) -> bool {
        let (root, key) = split(path);
        unsafe { RegDeleteKeyValueW(root, &key, &HSTRING::from(name)) }.is_ok()
    }

    fn each(path: &str, next: impl Fn(HKEY, u32, PWSTR, &mut u32) -> WIN32_ERROR) -> Vec<String> {
        let ((root, key), mut h, mut all) = (split(path), HKEY::default(), vec![]);
        unsafe {
            if RegOpenKeyExW(root, &key, None, KEY_READ, &mut h).is_err() {
                return all;
            }
            let mut name = vec![0u16; 16384];
            for i in 0.. {
                let mut len = name.len() as u32;
                if next(h, i, PWSTR(name.as_mut_ptr()), &mut len).is_err() {
                    break;
                }
                all.push(String::from_utf16_lossy(&name[..len as usize]));
            }
            _ = RegCloseKey(h);
        }
        all
    }

    pub fn keys(path: &str) -> Vec<String> {
        each(path, |h, i, name, len| unsafe { RegEnumKeyExW(h, i, Some(name), len, None, None, None, None) })
    }

    pub fn names(path: &str) -> Vec<String> {
        each(path, |h, i, name, len| unsafe { RegEnumValueW(h, i, Some(name), len, None, None, None, None) })
    }
}

// ---- mouse, windows, animations

pub fn param(get: SYSTEM_PARAMETERS_INFO_ACTION) -> i32 {
    let mut v = 0i32;
    unsafe { _ = SystemParametersInfoW(get, 0, Some(&mut v as *mut _ as _), Default::default()) };
    v
}

/// Windows wants some numbers in the one place and some in the other.
pub fn set_param(set: SYSTEM_PARAMETERS_INFO_ACTION, a: i32, b: i32) {
    change(set, a as u32, b as isize as _);
}

/// Changes a setting and lets every program know. Windows would wait for the slowest of them, about half a second.
pub fn change(set: SYSTEM_PARAMETERS_INFO_ACTION, a: u32, b: *mut core::ffi::c_void) {
    unsafe { _ = SystemParametersInfoW(set, a, Some(b), SPIF_UPDATEINIFILE) };
    std::thread::spawn(move || unsafe { _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(set.0 as usize), LPARAM(0), SMTO_ABORTIFHUNG, 200, None) });
}

pub fn mouse_speed() -> i32 { param(SPI_GETMOUSESPEED) }
pub fn set_mouse_speed(v: i32) { set_param(SPI_SETMOUSESPEED, 0, v.clamp(1, 20)) }
pub fn wheel_lines() -> i32 { param(SPI_GETWHEELSCROLLLINES).clamp(1, 100) }
pub fn set_wheel_lines(v: i32) { set_param(SPI_SETWHEELSCROLLLINES, v, 0) }
pub fn wheel_hover() -> bool { param(SPI_GETMOUSEWHEELROUTING) != 0 }
pub fn set_wheel_hover(on: bool) { set_param(SPI_SETMOUSEWHEELROUTING, 0, if on { 2 } else { 0 }) }
pub fn swapped() -> bool { unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 } }
pub fn set_swapped(on: bool) { set_param(SPI_SETMOUSEBUTTONSWAP, on as i32, 0) }
pub fn snapping() -> bool { param(SPI_GETWINARRANGING) != 0 }
pub fn set_snapping(on: bool) { set_param(SPI_SETWINARRANGING, on as i32, 0) }
pub fn animations() -> bool { param(SPI_GETCLIENTAREAANIMATION) != 0 }
pub fn set_animations(on: bool) { set_param(SPI_SETCLIENTAREAANIMATION, 0, on as i32) }

pub fn precision() -> bool {
    let mut v = [0i32; 3];
    unsafe { _ = SystemParametersInfoW(SPI_GETMOUSE, 0, Some(v.as_mut_ptr() as _), Default::default()) };
    v[2] != 0
}

pub fn set_precision(on: bool) {
    let mut v = if on { [6i32, 10, 1] } else { [0; 3] };
    change(SPI_SETMOUSE, 0, v.as_mut_ptr() as _);
}

// ---- display

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
    pub turn: u32, // quarter turns
}

fn mode_at(i: ENUM_DISPLAY_SETTINGS_MODE) -> Option<(Mode, DEVMODEW)> {
    let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsW(None, i, &mut m) }.as_bool().then(|| {
        (Mode { w: m.dmPelsWidth, h: m.dmPelsHeight, hz: m.dmDisplayFrequency, turn: unsafe { m.Anonymous1.Anonymous2.dmDisplayOrientation.0 } }, m)
    })
}

pub fn mode() -> Option<Mode> {
    mode_at(ENUM_CURRENT_SETTINGS).map(|m| m.0)
}

/// Every size and refresh rate, largest first, as they are when the screen is not turned.
pub fn modes() -> Vec<Mode> {
    let mut all: Vec<Mode> = (0..).map_while(|i| mode_at(ENUM_DISPLAY_SETTINGS_MODE(i))).map(|m| Mode { turn: 0, ..m.0 }).collect();
    all.sort_by_key(|m| std::cmp::Reverse((m.w * m.h, m.w, m.hz)));
    all.dedup();
    all
}

/// Until `keep_mode` this only lasts for now, so a restart brings the old one back.
pub fn try_mode(to: Mode) -> bool {
    ask_mode(to, CDS_TYPE(0))
}

fn ask_mode(to: Mode, how: CDS_TYPE) -> bool {
    let Some((_, mut m)) = mode_at(ENUM_CURRENT_SETTINGS) else { return false };
    (m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency) = (to.w, to.h, to.hz);
    m.Anonymous1.Anonymous2.dmDisplayOrientation = DEVMODE_DISPLAY_ORIENTATION(to.turn);
    m.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY | DM_DISPLAYORIENTATION;
    unsafe { ChangeDisplaySettingsExW(None, Some(&m), None, how, None) == DISP_CHANGE_SUCCESSFUL }
}

pub fn keep_mode() {
    if let Some((_, m)) = mode_at(ENUM_CURRENT_SETTINGS) {
        unsafe { ChangeDisplaySettingsExW(None, Some(&m), None, CDS_UPDATEREGISTRY, None) };
    }
}

pub fn drop_mode() {
    unsafe { ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None) };
}

// ---- power

const VIDEO: (GUID, GUID) = (GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99), GUID::from_u128(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e));
const SLEEP: (GUID, GUID) = (GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20), GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da));

fn with_plan<T>(f: impl FnOnce(&GUID) -> T) -> Option<T> {
    let mut plan = std::ptr::null_mut();
    unsafe {
        PowerGetActiveScheme(None, &mut plan).ok().ok()?;
        let done = f(&*plan);
        LocalFree(Some(HLOCAL(plan as _)));
        Some(done)
    }
}

/// Minutes until the screen goes off, or the computer sleeps. 0 is never.
pub fn timeout(sleep: bool, plugged: bool) -> Option<u32> {
    let (group, what) = if sleep { SLEEP } else { VIDEO };
    let mut v = 0;
    with_plan(|p| unsafe {
        if plugged { PowerReadACValueIndex(None, Some(p), Some(&group), Some(&what), &mut v).is_ok() }
        else { PowerReadDCValueIndex(None, Some(p), Some(&group), Some(&what), &mut v) == 0 }
    })?.then_some(v.div_ceil(60))
}

pub fn set_timeout(sleep: bool, plugged: bool, minutes: u32) {
    let (group, what) = if sleep { SLEEP } else { VIDEO };
    with_plan(|p| unsafe {
        if plugged { _ = PowerWriteACValueIndex(None, p, Some(&group), Some(&what), minutes * 60) }
        else { _ = PowerWriteDCValueIndex(None, p, Some(&group), Some(&what), minutes * 60) }
        _ = PowerSetActiveScheme(None, Some(p)); // takes effect only then
    });
}

// ---- looks

const THEME: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

pub fn theme(name: &str) -> bool {
    reg::number(THEME, name).unwrap_or(1) != 0
}

/// AppsUseLightTheme, SystemUsesLightTheme or EnableTransparency.
pub fn set_theme(name: &str, on: bool) {
    reg::set_number(THEME, name, on as u32);
    tell("ImmersiveColorSet");
}

/// Tells every program that settings of this kind are new.
pub fn tell(what: &'static str) {
    std::thread::spawn(move || unsafe { // some program always answers late
        let what = HSTRING::from(what);
        _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(what.as_ptr() as isize), SMTO_ABORTIFHUNG, 200, None);
    });
}

fn desk() -> windows::core::Result<IDesktopWallpaper> {
    unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
}

pub fn wallpaper_fit() -> usize {
    desk().and_then(|d| unsafe { d.GetPosition() }).map_or(4, |p| p.0 as usize)
}

pub fn set_wallpaper_fit(i: i32) {
    _ = desk().and_then(|d| unsafe { d.SetPosition(DESKTOP_WALLPAPER_POSITION(i)) });
}

pub fn set_wallpaper(path: &str) {
    _ = desk().and_then(|d| unsafe { d.SetWallpaper(None, &HSTRING::from(path)) });
}

/// The last pictures that were on the desktop and still exist.
pub fn recent_wallpapers() -> Vec<String> {
    (0..5).filter_map(|i| reg::words(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Wallpapers", &format!("BackgroundHistoryPath{i}")))
        .filter(|p| std::path::Path::new(p).is_file()).collect()
}

pub fn choose_picture(owner: HWND) -> Option<String> {
    choose(owner, w!("Pictures"), w!("*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.heic;*.jxr"))
}

pub fn choose_sound(owner: HWND) -> Option<String> {
    choose(owner, w!("Sounds"), w!("*.wav;*.mp3;*.m4a;*.aac;*.wma;*.flac;*.ogg;*.opus;*.mp4"))
}

fn choose(owner: HWND, name: PCWSTR, kinds: PCWSTR) -> Option<String> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetFileTypes(&[Common::COMDLG_FILTERSPEC { pszName: name, pszSpec: kinds }]).ok()?;
        d.Show(Some(owner)).ok()?;
        Some(win::take(d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?))
    }
}

// ---- about, storage

pub struct Drive {
    pub root: String,
    pub name: String,
    pub used: u64,
    pub total: u64,
}

/// The disks that stay in the computer.
pub fn drives() -> Vec<Drive> {
    drives_of(&[3])
}

/// 2 can be taken out, 3 stays, 4 is on the network, 5 is a disc.
pub fn drives_of(kinds: &[u32]) -> Vec<Drive> {
    let read = |root: String| unsafe {
        let path = HSTRING::from(&root);
        let (mut free, mut total, mut label) = (0, 0, [0u16; 64]);
        if !kinds.contains(&GetDriveTypeW(&path)) {
            return None;
        }
        GetDiskFreeSpaceExW(&path, None, Some(&mut total), Some(&mut free)).ok()?;
        _ = GetVolumeInformationW(&path, Some(&mut label), None, None, None, None);
        let label = String::from_utf16_lossy(&label).trim_end_matches('\0').to_string();
        let name = format!("{} ({})", if label.is_empty() { "Local Disk" } else { &label }, &root[..2]);
        Some(Drive { root, name, used: total - free, total })
    };
    ('A'..='Z').filter_map(|c| read(format!("{c}:\\"))).collect()
}

pub fn size(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    match gb {
        g if g >= 1024.0 => format!("{:.2} TB", g / 1024.0),
        g if g >= 100.0 => format!("{g:.0} GB"),
        g if g >= 1.0 => format!("{g:.1} GB"),
        g => format!("{:.0} MB", g * 1024.0),
    }
}

/// Device and Windows specifications.
pub fn specs() -> [Vec<(&'static str, String)>; 2] {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { _ = GlobalMemoryStatusEx(&mut m) };
    let cpu = reg::words(r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default();
    let board = r"HKLM\HARDWARE\DESCRIPTION\System\BIOS";
    const NT: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let get = |n: &str| reg::words(NT, n).unwrap_or_default();
    let build = get("CurrentBuild");
    let mut edition = get("ProductName");
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        edition = edition.replace("Windows 10", "Windows 11"); // Windows never corrected this itself
    }
    [vec![("Device name", std::env::var("COMPUTERNAME").unwrap_or_default()), ("Model", reg::words(board, "SystemVersion").or(reg::words(board, "SystemProductName")).unwrap_or_default()),
        ("Processor", cpu.trim().into()), ("Installed RAM", size(m.ullTotalPhys)), ("System type", if cfg!(target_arch = "aarch64") { "64-bit, ARM" } else { "64-bit operating system, x64-based processor" }.into())],
     vec![("Edition", edition), ("Version", get("DisplayVersion")), ("OS build", format!("{build}.{}", reg::number(NT, "UBR").unwrap_or(0)))]]
}

// ---- apps

#[derive(Clone, PartialEq, Debug)]
pub struct App {
    pub name: String,
    pub maker: String,
    pub version: String,
    pub icon: String,
    pub kb: u32,
    pub date: String, // yyyymmdd
    pub remove: String,
    pub modify: Option<String>,
}

pub fn installed() -> Vec<App> {
    let mut all: Vec<App> = vec![];
    for root in [r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall"] {
        for key in reg::keys(root) {
            let path = format!("{root}\\{key}");
            let get = |n: &str| reg::words(&path, n).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            // the same entries that Windows leaves out
            let (Some(name), Some(remove)) = (get("DisplayName"), get("UninstallString")) else { continue };
            if reg::number(&path, "SystemComponent") == Some(1) || get("ParentKeyName").is_some() || get("ReleaseType").is_some() {
                continue;
            }
            let icon = get("DisplayIcon").unwrap_or_default();
            let icon = icon.rsplit_once(',').filter(|i| i.1.trim().parse::<i32>().is_ok()).map_or(icon.as_str(), |i| i.0).trim_matches('"').to_string();
            all.push(App { name, maker: get("Publisher").unwrap_or_default(), version: get("DisplayVersion").unwrap_or_default(), icon,
                kb: reg::number(&path, "EstimatedSize").unwrap_or(0), date: get("InstallDate").unwrap_or_default(), remove,
                modify: get("ModifyPath").filter(|_| reg::number(&path, "NoModify") != Some(1)) });
        }
    }
    all.sort_by_cached_key(|a| (a.name.to_lowercase(), a.version.clone()));
    all.dedup_by(|a, b| a.name == b.name && a.version == b.version);
    all
}

/// Program and arguments. Many uninstall commands have a path with spaces and no quotes.
pub fn split_command(c: &str) -> (String, String) {
    let c = c.trim();
    if let Some((exe, rest)) = c.strip_prefix('"').and_then(|c| c.split_once('"')) {
        return (exe.into(), rest.trim().into());
    }
    let low = c.to_ascii_lowercase();
    let end = low.match_indices(".exe").map(|(i, _)| i + 4).find(|e| low[*e..].is_empty() || low[*e..].starts_with(' '));
    let end = end.unwrap_or_else(|| c.find(' ').unwrap_or(c.len()));
    (c[..end].into(), c[end..].trim().into())
}

/// Starts a command of the kind above. The shell asks for permission if that is needed.
pub fn start(command: &str) {
    let (exe, args) = split_command(command);
    unsafe { ShellExecuteW(None, None, &HSTRING::from(exe), &HSTRING::from(args), None, SW_SHOWNORMAL) };
}

/// An app that starts with Windows. `mine`: for this user only, so it can be switched without permission.
#[derive(Clone, PartialEq, Debug)]
pub struct Startup {
    pub name: String,
    pub exe: String,
    pub on: bool,
    pub mine: bool,
    pub place: &'static str, // where Windows remembers the switch
}

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

pub fn startup() -> Vec<Startup> {
    let mut all = vec![];
    for (root, run, place) in [("HKCU", r"Software\Microsoft\Windows\CurrentVersion\Run", "Run"), ("HKLM", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", "Run"),
        ("HKLM", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32")] {
        for name in reg::names(&format!("{root}\\{run}")) {
            let Some(command) = reg::words(&format!("{root}\\{run}"), &name).filter(|c| !c.is_empty()) else { continue };
            all.push(Startup { on: is_on(root, place, &name), exe: split_command(&command).0, mine: root == "HKCU", place, name });
        }
    }
    let links = win::known_folder(&FOLDERID_Startup).and_then(|d| std::fs::read_dir(d).ok());
    for f in links.into_iter().flatten().flatten().filter(|f| f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
        let name = f.file_name().to_string_lossy().into_owned();
        all.push(Startup { on: is_on("HKCU", "StartupFolder", &name), exe: f.path().to_string_lossy().into_owned(), mine: true, place: "StartupFolder", name });
    }
    all.sort_by_cached_key(|a| a.name.to_lowercase());
    all
}

fn is_on(root: &str, place: &str, name: &str) -> bool {
    reg::bytes(&format!("{root}\\{APPROVED}\\{place}"), name).and_then(|b| b.first().copied()).is_none_or(|b| b & 1 == 0)
}

pub fn set_startup(s: &Startup, on: bool) {
    let mut b = [0u8; 12];
    b[0] = if on { 2 } else { 3 };
    if !on {
        let t = unsafe { GetSystemTimeAsFileTime() };
        b[4..8].copy_from_slice(&t.dwLowDateTime.to_le_bytes());
        b[8..].copy_from_slice(&t.dwHighDateTime.to_le_bytes());
    }
    reg::set_bytes(&format!("HKCU\\{APPROVED}\\{}", s.place), &s.name, &b);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_split_after_the_program() {
        let s = |c: &str| { let (a, b) = split_command(c); format!("{a}|{b}") };
        assert_eq!(s(r#""C:\Program Files\A\un.exe" /S"#), r"C:\Program Files\A\un.exe|/S");
        assert_eq!(s(r"C:\Program Files\A b\unins000.exe"), r"C:\Program Files\A b\unins000.exe|");
        assert_eq!(s(r"C:\Program Files\A\un.exe --x C:\y.exe"), r"C:\Program Files\A\un.exe|--x C:\y.exe");
        assert_eq!(s("MsiExec.exe /X{12-34}"), "MsiExec.exe|/X{12-34}");
        assert_eq!(s("rundll32 x,y"), "rundll32|x,y");
    }

    /// Changes settings of this computer for a moment and puts them back. Prints what did not follow.
    #[test]
    #[ignore]
    fn changes_reach_windows() {
        let mut bad = vec![];
        let mut number = |name: &str, get: &dyn Fn() -> i32, set: &dyn Fn(i32), other: i32| {
            let old = get();
            let new = if old == other { other + 1 } else { other };
            set(new);
            let seen = get();
            set(old);
            if seen != new || get() != old { bad.push(format!("{name}: {old} -> {new} gave {seen}, back to {}", get())) }
        };
        number("mouse speed", &mouse_speed, &set_mouse_speed, 9);
        number("wheel lines", &wheel_lines, &set_wheel_lines, 4);
        let flags: [(&str, fn() -> bool, fn(bool)); 4] = [("wheel hover", wheel_hover, set_wheel_hover), ("snapping", snapping, set_snapping), ("animations", animations, set_animations), ("precision", precision, set_precision)];
        for (name, get, set) in flags {
            number(name, &|| get() as i32, &|v| set(v == 1), !get() as i32);
        }
        for (sleep, plugged) in [(false, true), (false, false), (true, true), (true, false)] {
            number(&format!("timeout {sleep} {plugged}"), &|| timeout(sleep, plugged).unwrap_or(0) as i32, &|v| set_timeout(sleep, plugged, v as u32), 45);
        }
        for m in modes() {
            if !ask_mode(m, CDS_TEST) { bad.push(format!("screen refuses {m:?}")) }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn reads_this_computer() {
        assert!(mode().is_some_and(|m| m.w > 0) && !modes().is_empty() && !drives().is_empty());
        assert!(timeout(false, true).is_some() && (1..=20).contains(&mouse_speed()));
        assert!(!installed().is_empty() && specs().iter().flatten().all(|s| !s.1.is_empty()), "{:?}", specs());
    }
}
