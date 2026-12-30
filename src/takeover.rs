//! Our file browser in place of File Explorer, whoever opens a folder: the desktop, a browser with "Show in folder",
//! any program. A new window of Explorer is kept out of sight until it knows its folder, then ours opens there and that
//! one closes. Most folders come to us at once, because we are also the program Windows opens them with (`by_default`).
//! Without Squeegee, folders open in Explorer again by themselves.
use crate::config::Config;
use crate::system::reg;
use crate::win;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};

/// Tells our browser to take the place of this window.
pub const WINDOW: &str = "/window,";
const EXPLORER: PCWSTR = w!("CabinetWClass");

fn sight(h: HWND, on: bool) {
    unsafe {
        let style = GetWindowLongW(h, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as i32;
        if on {
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongW(h, GWL_EXSTYLE, style & !layered);
        } else {
            SetWindowLongW(h, GWL_EXSTYLE, style | layered);
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        }
    }
}

/// Brings back windows that are out of sight because of us.
pub fn restore() {
    unsafe {
        let mut last = None;
        while let Ok(h) = FindWindowExW(None, last, EXPLORER, None) {
            let (mut a, mut how) = (255, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_LAYERED.0 as i32 != 0 && GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut how)).is_ok() && how.contains(LWA_ALPHA) && a == 0 {
                sight(h, true);
            }
            last = Some(h);
        }
    }
}

/// A window was made, or comes in sight. Explorer makes some ahead of time and keeps them hidden until a folder is opened,
/// so they are made see-through early, and ours takes over when one is shown.
pub fn seen(h: HWND, shown: bool) {
    let mut class = [0u16; 20];
    let n = unsafe { GetClassNameW(h, &mut class) } as usize;
    if class[..n] == *unsafe { EXPLORER.as_wide() } && Config::load().folders == 1 {
        let h = h.0 as isize;
        if shown { win::files(&format!("{WINDOW}{h}")) }
        std::thread::spawn(move || sight(HWND(h as _), false)); // waits for Explorer, which may be busy
    }
}

/// Those that wait hidden since before we started.
fn prepare() {
    unsafe {
        let mut last = None;
        while let Ok(h) = FindWindowExW(None, last, EXPLORER, None) {
            if !IsWindowVisible(h).as_bool() { sight(h, false) }
            last = Some(h);
        }
    }
}

/// The folder a window of Explorer shows, and the file chosen in it.
fn look(h: HWND) -> Result<(String, Option<String>)> {
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for i in (0..all.Count()?).rev() {
            let Ok(b) = all.Item(&VARIANT::from(i)).and_then(|w| w.cast::<IWebBrowser2>()) else { continue };
            if b.HWND().is_ok_and(|w| w.0 as isize == h.0 as isize) {
                let v: IShellFolderViewDual = b.Document()?.cast()?;
                let path = String::from_utf16_lossy(&v.Folder()?.cast::<Folder2>()?.Self_()?.Path()?);
                let chosen = v.SelectedItems().and_then(|s| if s.Count()? > 0 { s.Item(&VARIANT::from(0))?.Path() } else { Err(E_FAIL.into()) }).ok().map(|p| String::from_utf16_lossy(&p));
                return Ok((path, chosen));
            }
        }
    }
    Err(E_FAIL.into())
}

/// What our browser has to open for it. None: something only Explorer can show, like the Control Panel or a zip file.
fn ours(path: &str, chosen: Option<String>) -> Option<String> {
    let start = ["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}", "::{679F85CB-0220-4080-B29B-5540CC05AAB6}"]; // This PC, Home, Quick access
    if start.iter().any(|s| path.eq_ignore_ascii_case(s)) { return Some(String::new()) }
    if !Path::new(path).is_dir() || path.starts_with("::") { return None }
    Some(match chosen { Some(c) if Path::new(&c).exists() => format!("/select,{c}"), _ => path.into() })
}

/// Waits in the new process of our browser until Explorer knows its folder, which goes on while the window is being made.
/// None: this is not for us, and Explorer is in sight again.
pub fn take(h: isize) -> Option<String> {
    let h = HWND(h as _);
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    let (began, mut known) = (Instant::now(), None::<Instant>);
    while unsafe { IsWindow(Some(h)) }.as_bool() && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(15));
        let Ok((path, chosen)) = look(h) else { continue };
        // the file to be chosen comes a moment after the folder
        if chosen.is_none() && known.get_or_insert_with(Instant::now).elapsed() < Duration::from_millis(150) { continue }
        let Some(what) = ours(&path, chosen) else { break };
        unsafe { _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        return Some(what);
    }
    sight(h, true);
    None
}

/// Makes ours the program that opens folders and drives, for this user. The keys are volatile: Windows itself forgets
/// them when it restarts, and the copy of us that watches over the bar takes them away when that ends.
pub fn by_default(on: bool) {
    std::thread::spawn(move || if on { prepare() } else { restore() });
    let Ok(me) = std::env::current_exe() else { return };
    for class in ["Directory", "Drive"] {
        let key = format!(r"Software\Classes\{class}\shell\open");
        let old = reg::words(&format!(r"HKCU\{key}\command"), "");
        let mine = old.as_ref().is_some_and(|o| o.to_lowercase().contains(r"squeegee.exe") && o.contains("--files"));
        if old.is_some() && !mine { continue } // somebody else's, leave it
        unsafe {
            if on {
                let mut h = HKEY::default();
                if RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(format!(r"{key}\command")), None, None, REG_OPTION_VOLATILE, KEY_WRITE, None, &mut h, None).is_ok() {
                    let t: Vec<u8> = format!("\"{}\" --files \"%1\"\0", me.display()).encode_utf16().flat_map(u16::to_le_bytes).collect();
                    _ = RegSetValueExW(h, None, None, REG_SZ, Some(&t));
                    _ = RegCloseKey(h);
                }
            } else if mine {
                _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_real_folders_are_taken() {
        let win = std::env::var("windir").unwrap();
        assert_eq!(super::ours("::{20d04fe0-3aea-1069-a2d8-08002b30309d}", None), Some(String::new()));
        assert_eq!(super::ours("::{26EE0668-A00A-44D7-9371-BEB064C98683}", None), None);
        assert_eq!(super::ours(&win, None), Some(win.clone()));
        assert_eq!(super::ours(&win, Some(format!("{win}\\explorer.exe"))), Some(format!("/select,{win}\\explorer.exe")));
        assert_eq!(super::ours(&format!("{win}\\explorer.exe"), None), None);
    }
}
