//! Puts Squeegee on a computer and takes it away again. The program is its own installer: started from anywhere else it shows
//! a small window and copies itself below the user's own folders, so nobody needs to be an administrator.
use crate::config::Config;
use crate::glass::Image;
use crate::ink::{self, BEHIND, Ink, LOOK, RED, mix, rect, tell, within};
use crate::pane::Pane;
use crate::system::{self as sys, reg};
use crate::win;
use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};

const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const LISTED: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Squeegee";
const NAME: &str = "Squeegee";
const SIZE: (f32, f32) = (460.0, 452.0);

pub fn me() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

fn home() -> PathBuf {
    win::known_folder(&FOLDERID_LocalAppData).unwrap_or_default().join(r"Programs\Squeegee")
}

fn at_home() -> bool {
    me().parent().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(home().as_os_str()))
}

/// The same program is given away as Squeegee-Setup.exe too. Under such a name it does nothing but install.
fn only_installs(exe: &Path) -> bool {
    exe.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup"))
}

/// True for a fresh download: neither installed nor used from where it is.
pub fn needed() -> bool {
    only_installs(&me()) || !at_home() && !me().with_extension("ini").exists()
}

/// Says so and gives false on a Windows without the fonts, taskbar and window capture this is made for.
pub fn fits() -> bool {
    let build = reg::words(r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild").and_then(|b| b.parse::<u32>().ok());
    let ok = build.is_none_or(|b| b >= 22000);
    if !ok { say(w!("Squeegee needs Windows 11."), MB_ICONINFORMATION); }
    ok
}

fn say(text: PCWSTR, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(None, text, w!("Squeegee"), style | MB_SETFOREGROUND) }
}

// ---- with Windows

pub fn starts() -> bool {
    sys::startup().iter().any(|s| s.mine && s.name == NAME && s.on)
}

pub fn set_starts(on: bool) {
    start_from(&me(), on);
}

fn start_from(exe: &Path, on: bool) {
    if !on {
        reg::remove(RUN, NAME);
    } else if reg::set_words(RUN, NAME, &format!("\"{}\"", exe.display())) && let Some(s) = sys::startup().iter().find(|s| s.mine && s.name == NAME && !s.on) {
        sys::set_startup(s, true); // it was turned off in Task Manager once
    }
}

// ---- there and away

fn link() -> Option<PathBuf> {
    Some(win::known_folder(&FOLDERID_Programs)?.join("Squeegee.lnk"))
}

/// Ends the bar, wherever it runs from, and waits until its watcher has brought the Windows taskbar back.
pub fn quit() {
    unsafe {
        let from = Instant::now();
        while let Ok(h) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Local\\Squeegee")) {
            _ = CloseHandle(h);
            if from.elapsed() > Duration::from_secs(8) {
                break;
            }
            if let Ok(dock) = FindWindowW(crate::DOCK, None) {
                _ = PostMessageW(Some(dock), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // the widgets and the docks on other screens leave when they see no dock; a new one before that would keep them
        crate::win::tell_bars(WM_TIMER, 1);
        while [crate::SIDE_DOCK, crate::widgets::HOST].into_iter().any(|c| FindWindowW(c, None).is_ok()) && from.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What belongs to us in a folder: settings, pins and the like, and the sounds somebody has chosen.
fn belongings(folder: &Path) -> Vec<PathBuf> {
    let ours = |n: &str| n == "squeegee.ini" || n == "hover.wav" || n == "popup.wav" || n.starts_with("squeegee-") && n.ends_with(".txt");
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(ours)).collect()
}

/// Copies the program to `home`, with the settings of this copy if there are none yet. An older version may still be running.
fn copy_to(home: &Path, from: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(home)?;
    let exe = home.join("squeegee.exe");
    let old = home.join("squeegee-old.exe");
    _ = std::fs::remove_file(&old);
    if exe.exists() {
        std::fs::rename(&exe, &old)?; // allowed while it runs, writing into it is not
    }
    if let Err(e) = std::fs::copy(from, &exe) {
        _ = std::fs::rename(&old, &exe);
        return Err(e);
    }
    _ = std::fs::remove_file(&old); // or next time, if a window of it is still open
    for f in from.parent().map(belongings).unwrap_or_default() {
        let to = home.join(f.file_name().unwrap_or_default());
        if !to.exists() {
            std::fs::copy(&f, to)?;
        }
    }
    Ok(exe)
}

fn install(with_windows: bool) -> std::result::Result<(), String> {
    quit();
    let exe = copy_to(&home(), &me()).map_err(|e| e.to_string())?;
    let shortcut = || -> Result<()> {
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(exe.as_path()))?;
            l.SetDescription(w!("Liquid glass dock for Windows"))?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link().unwrap_or_default().as_path()), true)
        }
    };
    if let Err(e) = shortcut() { win::note(&format!("no shortcut: {e}")) } // everything works without it
    let key = format!(r"HKCU\{LISTED}");
    let path = exe.display();
    for (name, text) in [("DisplayName", NAME.into()), ("DisplayVersion", env!("CARGO_PKG_VERSION").into()), ("Publisher", NAME.into()), ("DisplayIcon", format!("{path}")),
        ("InstallLocation", format!("{}", home().display())), ("UninstallString", format!("\"{path}\" --uninstall"))] {
        reg::set_words(&key, name, &text);
    }
    for (name, n) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", std::fs::metadata(&exe).map_or(0, |m| m.len() / 1024) as u32)] {
        reg::set_number(&key, name, n);
    }
    start_from(&exe, with_windows);
    Command::new(&exe).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// A newer version lies at `exe` now. An installed one is known to Windows by its number.
pub fn replaced(exe: &Path, version: &str) {
    if at_home() {
        let key = format!(r"HKCU\{LISTED}");
        reg::set_words(&key, "DisplayVersion", version);
        reg::set_number(&key, "EstimatedSize", std::fs::metadata(exe).map_or(0, |m| m.len() / 1024) as u32);
    }
}

/// Takes everything away that `install` has made, after asking. The last step is left to cmd, for a program cannot delete itself.
pub fn uninstall() {
    if say(w!("Remove Squeegee and its settings?\n\nThe normal Windows taskbar comes back at once."), MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    quit();
    crate::restore();
    close_windows();
    reg::remove(RUN, NAME);
    unsafe { _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(LISTED)) };
    _ = link().map(std::fs::remove_file);
    if !at_home() {
        return; // a copy somebody keeps elsewhere stays theirs
    }
    let dir = home();
    belongings(&dir).into_iter().for_each(|f| _ = std::fs::remove_file(f));
    // only what is ours, and the folder only if nothing else is in it
    _ = Command::new("cmd.exe").raw_arg(sweep(&dir)).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW.0).spawn();
}

/// For cmd: tries for 20 seconds to delete the program, which may still be ending. It drops the outermost quotes itself.
fn sweep(dir: &Path) -> String {
    let dir = dir.display();
    format!(r#"/d /c "(for /l %i in (1,1,20) do @if exist "{dir}\squeegee.exe" (del /q "{dir}\squeegee*.exe" "{dir}\squeegee.log" & if exist "{dir}\squeegee.exe" ping -n 2 127.0.0.1)) >nul 2>nul & rd "{dir}" 2>nul""#)
}

/// Settings, Task Manager and Files are processes of their own and would hold on to the program file.
fn close_windows() {
    unsafe extern "system" fn each(h: HWND, _: LPARAM) -> windows::core::BOOL {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != std::process::id() && IsWindowVisible(h).as_bool() && Path::new(&win::exe_of(pid)).parent() == Some(home().as_path()) {
                _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    unsafe { _ = EnumWindows(Some(each), LPARAM(0)) };
}

// ---- the window

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit { Close, Switch, Install, Here }

struct Ui {
    paper: Ink<Hit>,
    icon: Image,
    with_windows: bool,
    turned: f32, // the switch on its way, 0 to 1
    last: Instant,
    there: bool, // an older version, to be replaced
    only: bool,  // see `only_installs`
    said: String,
}

thread_local!(static UI: RefCell<Option<Ui>> = const { RefCell::new(None) });

impl Ui {
    fn new(h: HWND, scale: f32) -> Ui {
        let there = home().join("squeegee.exe").exists();
        let on = !there || starts();
        Ui { paper: Ink::new(h, scale), icon: win::icon(&me().to_string_lossy(), (72.0 * scale) as i32).unwrap_or_default(), with_windows: on, turned: on as u8 as f32, last: Instant::now(), there, only: only_installs(&me()), said: String::new() }
    }

    fn at(&self, x: f32, y: f32) -> Option<Hit> {
        self.paper.hits.iter().rev().find(|h| within(&h.0, x, y)).map(|h| h.1)
    }

    fn button(&mut self, r: ink::Area, text: &str, h: Hit, strong: bool) {
        let p = &mut self.paper;
        let (k, down, lit) = (p.tone, p.hit(r, h).1, p.lit(h));
        p.tile(r, r.h / 2.0, 30.0 + 34.0 * lit + if down { 40.0 } else { 0.0 });
        if strong { p.fill(r, r.h / 2.0, k.accent, 225.0 + 30.0 * lit) }
        let w = p.wide(text, 14.0, 600);
        p.say(text, r.x + (r.w - w) / 2.0, r.y + r.h / 2.0 - 0.5, 14.0, 600, if strong { k.on } else { k.text }, r.w);
    }

    fn draw(&mut self) {
        let (w, mid) = (self.paper.size.0, self.paper.size.0 / 2.0);
        self.paper.clear();
        let (k, s) = (self.paper.tone, self.paper.scale);
        let p = &mut self.paper;
        let x = rect(w - 49.0, 16.0, 30.0, 30.0);
        p.hit(x, Hit::Close);
        let lit = p.lit(Hit::Close);
        p.tile(x, 15.0, 26.0);
        p.fill(x, 15.0, RED, 235.0 * lit);
        p.glyph('\u{E8BB}', x.x + 15.0, x.y + 15.0, 9.5, mix(k.text, [255; 3], lit));
        p.img.draw(&self.icon, mid * s, 76.0 * s, 72.0 * s);
        let big = p.wide(NAME, 28.0, 600);
        p.say(NAME, mid - big / 2.0, 138.0, 28.0, 600, k.text, w);
        let about = if !self.said.is_empty() { &self.said } else {
            "A glass dock, Start, file browser, Settings and Task Manager in place of the Windows taskbar. Close Squeegee and the normal taskbar is back."
        };
        for (i, line) in p.lines(about, 14.0, w - 88.0).iter().enumerate() {
            let wide = p.wide(line, 14.0, 400);
            p.say(line, mid - wide / 2.0, 176.0 + 21.0 * i as f32, 14.0, 400, if self.said.is_empty() { k.grey } else { k.text }, w);
        }
        let row = rect(36.0, 258.0, w - 72.0, 46.0);
        p.hit(row, Hit::Switch);
        let lit = p.lit(Hit::Switch);
        p.tile(row, 16.0, 22.0 + 16.0 * lit);
        p.say("Start with Windows", row.x + 18.0, row.y + 22.5, 14.0, 400, k.text, 260.0);
        let t = self.turned * self.turned * (3.0 - 2.0 * self.turned);
        let r = rect(row.x + row.w - 60.0, row.y + 11.0, 44.0, 24.0);
        p.tile(r, 12.0, 38.0 + 20.0 * lit);
        p.fill(rect(r.x + 1.0, r.y + 1.0, 42.0, 22.0), 11.0, k.accent, 235.0 * t);
        p.fill(rect(r.x + 3.0 + 16.0 * t, r.y + 3.0, 22.0, 18.0), 9.0, mix([255; 3], k.on, t), 255.0);
        self.button(rect(36.0, if self.only { 340.0 } else { 322.0 }, w - 72.0, 40.0), if self.there { "Update" } else { "Install" }, Hit::Install, true);
        if !self.only { self.button(rect(36.0, 372.0, w - 72.0, 36.0), "Use without installing", Hit::Here, false) }
        let p = &mut self.paper;
        let small = "Only for you, no administrator needed. Remove it in Windows Settings, Apps.";
        let wide = p.wide(small, 11.5, 400);
        p.say(small, mid - wide / 2.0, 427.0, 11.5, 400, k.grey, w);
    }

    fn paint(&mut self) {
        let Some(new) = self.paper.measure() else { return };
        let (to, dt) = (self.with_windows as u8 as f32, self.last.elapsed().as_secs_f32().min(0.03));
        self.last = Instant::now();
        let turning = self.turned != to;
        self.turned += (to - self.turned).clamp(-dt / 0.16, dt / 0.16);
        let moving = self.paper.light(turning);
        let draw = new || moving || self.paper.stale;
        if draw { self.draw() }
        self.paper.show(draw, moving);
    }

    /// True when the window has done its work.
    fn click(&mut self, h: Hit) -> bool {
        let done = match h {
            Hit::Close => return true,
            Hit::Switch => { self.with_windows = !self.with_windows; return false }
            Hit::Install => install(self.with_windows),
            // settings beside the program mean that it lives here from now on, see `needed`
            Hit::Here => Config::default().save().map_err(|e| e.to_string()).and_then(|_| Command::new(me()).spawn().map(|_| ()).map_err(|e| e.to_string())),
        };
        if let Err(e) = &done { self.said = format!("That did not work: {e}") }
        done.is_ok()
    }
}

fn with(f: impl FnOnce(&mut Ui)) {
    UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { f(u); u.paper.dirty() });
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let used = |x, y| UI.with(|u| u.try_borrow().ok().and_then(|u| u.as_ref().map(|u| u.at(x, y).is_some())));
    if let Some(done) = ink::frame(h, msg, wp, lp, SIZE, used) {
        return done;
    }
    let mut end = false;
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
                UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() { u.paper.look_behind() });
            }
            WM_TIMER => UI.with(|u| if let Ok(mut u) = u.try_borrow_mut() && let Some(u) = u.as_mut() && wp.0 == LOOK { u.paper.look_behind() }),
            WM_SIZE => with(|_| ()),
            WM_ACTIVATE => with(|u| u.paper.active = wp.0 & 0xFFFF != 0),
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, ..Default::default() };
                _ = TrackMouseEvent(&mut t);
                let (x, y) = ink::mouse_at(h, lp);
                with(|u| {
                    let on = u.at(x, y);
                    u.paper.over = on;
                    match msg {
                        WM_LBUTTONDOWN => u.paper.down = on,
                        WM_LBUTTONUP => if let Some(d) = u.paper.down.take() && on == Some(d) { end = u.click(d) },
                        _ => if wp.0 & 1 == 0 { u.paper.down = None },
                    }
                });
            }
            WM_MOUSELEAVE => with(|u| u.paper.over = None),
            WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
                VK_ESCAPE => end = true,
                VK_RETURN => with(|u| end = u.click(Hit::Install)),
                VK_SPACE => with(|u| end = u.click(Hit::Switch)),
                _ => {}
            },
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => with(|u| { u.paper.colours(); u.paper.pane.as_mut().map(|p| p.new_wallpaper()); }),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        if end { _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }
    }
    LRESULT(0)
}

pub fn run() {
    unsafe {
        let class = w!("SqueegeeSetup");
        if let Ok(open) = FindWindowW(class, None) {
            return win::come_forward(open);
        }
        let pane = Pane::begin(tell);
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let h = ink::create(class, w!("Squeegee"), Some(wndproc));
        let mut ui = Ui::new(h, GetDpiForWindow(h) as f32 / 96.0);
        ui.paper.colours();
        ui.paper.pane = pane().map_err(|e| win::note(&format!("setup: {e}"))).ok();
        if ui.paper.pane.is_none() {
            // no graphics card that can draw glass; the dock itself does without
            if say(w!("Install Squeegee?"), MB_YESNO | MB_ICONQUESTION) == IDYES && let Err(e) = install(true) {
                say(PCWSTR(HSTRING::from(e).as_ptr()), MB_ICONERROR);
            }
            return;
        }
        UI.set(Some(ui));
        ink::place(h, SIZE);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        drop(UI.take()); // while the threads that capture windows still run
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_itself_over_an_older_one_and_keeps_settings() {
        let dir = std::env::temp_dir().join(format!("squeegee-setup-{}", std::process::id()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        let put = |p: PathBuf, t: &str| std::fs::write(p, t).unwrap();
        for (name, text) in [("squeegee.exe", "new"), ("squeegee.ini", "size = 90"), ("squeegee-pins.txt", "a"), ("diary.txt", "private"), ("squeegee-new.exe", "x")] { put(from.join(name), text) }
        copy_to(&to, &from.join("squeegee.exe")).unwrap();
        let there = |n: &str| std::fs::read_to_string(to.join(n)).ok();
        assert_eq!((there("squeegee.exe").as_deref(), there("squeegee.ini").as_deref(), there("squeegee-pins.txt").as_deref()), (Some("new"), Some("size = 90"), Some("a")));
        assert_eq!((there("diary.txt"), there("squeegee-new.exe")), (None, None));
        // the next version: the program is replaced, what the user has set stays
        put(from.join("squeegee.exe"), "newer");
        put(from.join("squeegee.ini"), "size = 100");
        copy_to(&to, &from.join("squeegee.exe")).unwrap();
        assert_eq!((there("squeegee.exe").as_deref(), there("squeegee.ini").as_deref(), there("squeegee-old.exe")), (Some("newer"), Some("size = 90"), None));
        // away again: a file of somebody else stays, and so does its folder then
        belongings(&to).into_iter().for_each(|f| std::fs::remove_file(f).unwrap());
        put(to.join("mine.txt"), "keep");
        let clean = || assert!(Command::new("cmd.exe").raw_arg(sweep(&to)).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW.0).status().is_ok());
        clean();
        assert_eq!((there("squeegee.exe"), there("mine.txt").as_deref()), (None, Some("keep")));
        std::fs::remove_file(to.join("mine.txt")).unwrap();
        clean();
        assert!(!to.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_setup_is_known_by_its_name() {
        assert!(["Squeegee-Setup.exe", "squeegee-setup (1).exe"].iter().all(|n| only_installs(Path::new(n))));
        assert!(!only_installs(Path::new(r"C:\setup\squeegee.exe")));
    }

    /// The version in the file's properties is written by hand, in app/squeegee.rc.
    #[test]
    fn the_file_says_the_same_version() {
        let wide: Vec<u8> = env!("CARGO_PKG_VERSION").encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(include_bytes!("../app/squeegee.res").windows(wide.len()).any(|w| w == wide), "change app/squeegee.rc and run app/make.ps1");
    }

    /// A picture of the window: SHOTS=folder.
    #[test]
    #[ignore]
    fn pictures() {
        let dir = std::env::var("SHOTS").unwrap();
        let mut glass = Pane::new(|| {}, crate::pane::sky()).unwrap();
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut u = Ui::new(HWND::default(), 1.5);
        u.only = std::env::var("ONLY").is_ok();
        u.icon = win::icon(&std::env::var("EXE").unwrap(), 108).unwrap();
        u.paper.resize((SIZE.0 * 1.5) as i32, (SIZE.1 * 1.5) as i32, 1.5);
        u.paper.colours();
        u.draw();
        let size = (u.paper.img.w + 48, u.paper.img.h + 48);
        let shot = glass.picture(&u.paper.shape((700, 300), size, 24.0), &u.paper.img);
        let mut b: Vec<u8> = [size.0 as u32, size.1 as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
        b.extend(shot.px.iter().flat_map(|p| p.to_le_bytes()));
        std::fs::write(format!("{dir}/page-setup.raw"), b).unwrap();
    }
}
