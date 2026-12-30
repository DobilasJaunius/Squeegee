//! What the Start panel lists and searches: apps, settings, recent and own files. Read on a thread of its own.
use crate::glass::Image;
use crate::win;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub name: String,
    pub target: String, // anything win::launch understands
}

#[derive(Default)]
struct Store {
    apps: Arc<Vec<Entry>>,
    settings: Arc<Vec<Entry>>,
    files: Arc<Vec<Entry>>,
    recent: Arc<Vec<Entry>>,
    icons: HashMap<String, Option<Arc<Image>>>, // None: asked for, or has none
    read: Option<Instant>,
}
static STORE: LazyLock<Mutex<Store>> = LazyLock::new(Default::default);

enum Job {
    Read,
    Icon(String, i32),
}
static JOBS: OnceLock<Sender<Job>> = OnceLock::new();

const MAX_FILES: usize = 20_000;
const DEPTH: u32 = 4; // folders below Documents, Desktop and so on

const SETTINGS: [(&str, &str); 61] = [
    ("Display, resolution and scale", "display"), ("Night light", "nightlight"), ("Graphics", "display-advancedgraphics"),
    ("Sound", "sound"), ("Volume mixer", "apps-volume"), ("Notifications", "notifications"), ("Focus and do not disturb", "quiethours"),
    ("Power, sleep and battery", "powersleep"), ("Battery saver", "batterysaver"), ("Storage", "storagesense"), ("Multitasking and snap", "multitasking"),
    ("Projecting to this PC", "project"), ("Remote Desktop", "remotedesktop"), ("Clipboard", "clipboard"), ("About this PC, name and specs", "about"),
    ("Bluetooth and devices", "bluetooth"), ("Printers and scanners", "printers"), ("Mouse", "mousetouchpad"), ("Touchpad", "devices-touchpad"),
    ("Pen and Windows Ink", "pen"), ("AutoPlay", "autoplay"), ("USB", "usb"), ("Camera", "camera"),
    ("Network and internet", "network-status"), ("Wi-Fi", "network-wifi"), ("Ethernet", "network-ethernet"), ("VPN", "network-vpn"),
    ("Mobile hotspot", "network-mobilehotspot"), ("Airplane mode", "network-airplanemode"), ("Proxy", "network-proxy"), ("Data usage", "datausage"),
    ("Personalization", "personalization"), ("Background and wallpaper", "personalization-background"), ("Colors, dark mode and transparency", "colors"),
    ("Themes", "themes"), ("Lock screen", "lockscreen"), ("Fonts", "fonts"), ("Taskbar", "taskbar"), ("Installed apps, uninstall", "appsfeatures"),
    ("Default apps", "defaultapps"), ("Startup apps", "startupapps"), ("Optional features", "optionalfeatures"), ("Your account", "yourinfo"),
    ("Email and accounts", "emailandaccounts"), ("Sign-in options, PIN and password", "signinoptions"), ("Family and other users", "otherusers"),
    ("Date and time", "dateandtime"), ("Language and region", "regionlanguage"), ("Typing", "typing"), ("Speech", "speech"),
    ("Game bar", "gaming-gamebar"), ("Game mode", "gaming-gamemode"), ("Accessibility", "easeofaccess"), ("Text size", "easeofaccess-display"),
    ("Magnifier", "easeofaccess-magnifier"), ("Privacy and security", "privacy"), ("Microphone privacy", "privacy-microphone"),
    ("Camera privacy", "privacy-webcam"), ("Windows Update, check for updates", "windowsupdate"), ("Recovery and reset", "recovery"),
    ("Troubleshoot", "troubleshoot"),
];

/// Size of the icons to have ready, in pixels. 0 loads none ahead.
pub static ICON: AtomicI32 = AtomicI32::new(0);

/// The thread that reads names and icons.
fn jobs() -> &'static Sender<Job> {
    JOBS.get_or_init(|| {
        let (send, jobs) = channel();
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) }; // icons come from shell extensions
            // the panel hears about new icons a few times a second, not about each of them
            let mut news: Option<Instant> = None;
            let mut ahead: Vec<Job> = vec![]; // icons nobody has asked for yet, so that scrolling never has to wait for one
            let mut opened = false; // Start, since we run
            loop {
                let job = match news {
                    _ if !ahead.is_empty() => jobs.try_recv().ok().or_else(|| ahead.pop()),
                    None => jobs.recv().ok(),
                    Some(t) => jobs.recv_timeout(Duration::from_millis(150).saturating_sub(t.elapsed())).ok(),
                };
                if news.is_some_and(|t| (job.is_none() && ahead.is_empty()) || t.elapsed().as_millis() >= 150) {
                    news = None;
                    crate::panel::poke();
                }
                let Some(job) = job else { continue }; // the sender is never dropped
                match job {
                    Job::Read => {
                        read();
                        let (size, s) = (ICON.load(Relaxed), STORE.lock().unwrap());
                        if size > 0 {
                            ahead = s.apps.iter().rev().filter(|a| !s.icons.contains_key(&a.target)).map(|a| Job::Icon(a.target.clone(), size)).collect();
                            // Windows keeps every icon above 48 pixels in our memory at 256 x 256: 60 MB on a screen where
                            // Start may never be opened. The first screenful is enough until then.
                            if !std::mem::replace(&mut opened, true) && size > 48 {
                                ahead.drain(..ahead.len().saturating_sub(40));
                            }
                        }
                    }
                    Job::Icon(target, size) => {
                        if let Some(icon) = win::icon(&target, size) {
                            STORE.lock().unwrap().icons.insert(target, Some(Arc::new(icon)));
                            news.get_or_insert_with(Instant::now);
                        }
                    }
                }
            }
        });
        send
    })
}

/// Starts reading in the background, unless that was done a moment ago.
pub fn refresh() {
    let jobs = jobs();
    let mut s = STORE.lock().unwrap();
    if s.read.is_none_or(|t| t.elapsed().as_secs() > 10) {
        s.read = Some(Instant::now());
        _ = jobs.send(Job::Read);
    }
}

fn read() {
    let entry = |(name, target): (String, String)| Entry { name, target };
    let mut apps: Vec<Entry> = win::folder_items("shell:AppsFolder", SIGDN_PARENTRELATIVEPARSING).into_iter()
        .map(|(n, id)| entry((n, format!("shell:AppsFolder\\{id}")))).collect();
    apps.sort_by_cached_key(|a| a.name.to_lowercase());
    STORE.lock().unwrap().apps = Arc::new(apps);
    crate::panel::poke();

    let mut recent = vec![];
    for f in win::known_folder(&FOLDERID_Recent).and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
        let (path, stamp) = (f.path(), f.metadata().and_then(|m| m.modified()));
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        // only files: links to folders and web addresses have no extension left
        if path.extension().is_some_and(|e| e == "lnk") && Path::new(&name).extension().is_some() && let Ok(stamp) = stamp {
            recent.push((stamp, entry((name, path.to_string_lossy().into_owned()))));
        }
    }
    recent.sort_by(|a, b| b.0.cmp(&a.0));
    STORE.lock().unwrap().recent = Arc::new(recent.into_iter().take(6).map(|r| r.1).collect());
    crate::panel::poke();

    let mut settings: Vec<Entry> = SETTINGS.iter().map(|(n, page)| entry((n.to_string(), format!("ms-settings:{page}")))).collect();
    settings.extend(win::folder_items("shell:::{ED7BA470-8E54-465E-825C-99712043E01C}", SIGDN_DESKTOPABSOLUTEPARSING).into_iter().map(entry));
    STORE.lock().unwrap().settings = Arc::new(settings);

    let mut files = vec![];
    for id in [FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures, FOLDERID_Videos, FOLDERID_Music] {
        if let Some(dir) = win::known_folder(&id) {
            walk(&dir, DEPTH, &mut files);
        }
    }
    STORE.lock().unwrap().files = Arc::new(files);
    crate::panel::poke();
}

/// ponytail: own folders only, 4 deep. The Windows index knows more, but needs a database driver; the last search row opens it.
fn walk(dir: &Path, depth: u32, out: &mut Vec<Entry>) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if out.len() >= MAX_FILES {
            return;
        }
        if name.starts_with('.') || name == "node_modules" || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let path = f.path();
        out.push(Entry { name, target: path.to_string_lossy().into_owned() });
        if depth > 0 && f.file_type().is_ok_and(|t| t.is_dir()) { // links are not followed, so this cannot go in circles
            walk(&path, depth - 1, out);
        }
    }
}

pub fn all() -> Arc<Vec<Entry>> {
    STORE.lock().unwrap().apps.clone()
}

pub fn recent() -> Arc<Vec<Entry>> {
    STORE.lock().unwrap().recent.clone()
}

/// The icon if it is there already. Otherwise it is fetched, and the panel hears about it.
pub fn icon(target: &str, size: i32) -> Option<Arc<Image>> {
    let mut s = STORE.lock().unwrap();
    if let Some(i) = s.icons.get(target) {
        return i.clone();
    }
    s.icons.insert(target.into(), None);
    _ = jobs().send(Job::Icon(target.into(), size));
    None
}

/// How well a name fits, lower is better. `q` is lowercase.
fn score(name: &str, q: &str) -> Option<u32> {
    let n = name.to_lowercase();
    let words = || n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    if n == q {
        Some(0)
    } else if n.starts_with(q) {
        Some(1)
    } else if words().any(|w| w.starts_with(q)) {
        Some(2)
    } else if n.contains(q) {
        Some(3)
    } else if q.split_whitespace().all(|t| n.contains(t)) {
        Some(4)
    } else if q.len() > 1 && words().filter_map(|w| w.chars().next()).collect::<String>().starts_with(q) {
        Some(5) // "vsc" finds Visual Studio Code
    } else {
        None
    }
}

/// The best few of each kind; the kind with the best match comes first.
pub fn search(query: &str) -> Vec<(&'static str, Vec<Entry>)> {
    let q = query.trim().to_lowercase();
    let (apps, settings, files) = {
        let s = STORE.lock().unwrap();
        (s.apps.clone(), s.settings.clone(), s.files.clone())
    };
    let mut found: Vec<(u32, &str, Vec<Entry>)> = vec![];
    for (title, list, most) in [("Apps", apps, 5), ("Settings", settings, 6), ("Files", files, 6)] {
        let mut hits: Vec<(u32, usize, &Entry)> = list.iter().filter_map(|e| Some((score(&e.name, &q)?, e.name.len(), e))).collect();
        hits.sort_by_key(|h| (h.0, h.1));
        if let Some(best) = hits.first() {
            found.push((best.0, title, hits.iter().take(most).map(|h| h.2.clone()).collect()));
        }
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| (f.1, f.2)).collect()
}

fn pins_file() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-pins.txt")
}

/// Pinned apps, in the order they were pinned. Settings and Brave until something is changed.
pub fn pinned() -> Vec<Entry> {
    let apps = all();
    match std::fs::read_to_string(pins_file()) {
        Ok(t) => t.lines().filter_map(|l| apps.iter().find(|a| a.target == l).cloned()).collect(),
        Err(_) => ["Settings", "Brave"].iter().filter_map(|n| apps.iter().find(|a| a.name == *n).cloned()).collect(),
    }
}

pub fn toggle_pin(target: &str) {
    let mut pins: Vec<String> = pinned().into_iter().map(|p| p.target).collect();
    match pins.iter().position(|p| p == target) {
        Some(i) => _ = pins.remove(i),
        None => pins.push(target.into()),
    }
    _ = std::fs::write(pins_file(), pins.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn better_matches_score_lower() {
        let s = |n: &str, q: &str| score(n, q).unwrap_or(99);
        assert!(s("Paint", "paint") < s("Paint 3D", "paint"));
        assert!(s("Paint 3D", "paint") < s("Microsoft Paint", "paint"));
        assert!(s("Microsoft Paint", "paint") < s("Repainter", "paint"));
        assert_eq!(s("Visual Studio Code", "vsc"), 5);
        assert_eq!(s("Colors, dark mode and transparency", "mode dark"), 4);
        assert_eq!(s("Brave", "xyz"), 99);
    }
}
