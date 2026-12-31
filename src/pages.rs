//! What is in the settings window: the categories and pages of Windows 10 in their old order, and what each page shows.
//! The plain values are in lines.rs, and the pages that Windows 11 hides in its own settings in more.rs.
use crate::bluetooth::{self, Doing};
use crate::config::{Config, ROWS, SWITCH};
use crate::field::Field;
use crate::lines::Line;
use crate::more::{Do, More};
use crate::sound::When;
use crate::system::{self as sys, reg};
use crate::update::{self, Found};
use crate::{CONFIG_CHANGED, dates, quick, sound, win};
use std::time::Instant;

pub struct Category {
    pub name: &'static str,
    pub about: &'static str,
    pub glyph: char,
    pub pages: &'static [Page],
}

#[derive(PartialEq)]
pub struct Page {
    pub id: &'static str, // what comes after ms-settings:
    pub name: &'static str,
    pub glyph: char,
    pub words: &'static str, // to find it by
}

const fn page(id: &'static str, name: &'static str, glyph: char, words: &'static str) -> Page {
    Page { id, name, glyph, words }
}

pub const ALL: [Category; 14] = [
    Category { name: "System", about: "Display, sound, notifications, power", glyph: '\u{E770}', pages: &[
        page("display", "Display", '\u{E7F4}', "screen brightness resolution refresh rate hz orientation monitor"),
        page("sound", "Sound", '\u{E767}', "volume output speakers headphones mixer audio"),
        page("notifications", "Notifications & actions", '\u{E91C}', "banners"),
        page("quiethours", "Focus assist", '\u{E708}', "do not disturb quiet"),
        page("powersleep", "Power & sleep", '\u{E7E8}', "screen off timeout energy performance mode"),
        page("batterysaver", "Battery", '\u{E83F}', "charge percent saver"),
        page("storagesense", "Storage", '\u{EDA2}', "disk drive space clean full"),
        page("multitasking", "Multitasking", '\u{E7C4}', "snap windows virtual desktops"),
        page("project", "Projecting to this PC", '\u{EBC6}', "wireless display"),
        page("clipboard", "Clipboard", '\u{E8C8}', "history copy paste"),
        page("remotedesktop", "Remote Desktop", '\u{E8AF}', ""),
        page("about", "About", '\u{E946}', "name ram processor cpu version build specs edition"),
    ] },
    Category { name: "Devices", about: "Bluetooth, printers, mouse", glyph: '\u{E772}', pages: &[
        page("bluetooth", "Bluetooth & other devices", '\u{E702}', "pair connect headphones"),
        page("printers", "Printers & scanners", '\u{E749}', ""),
        page("mousetouchpad", "Mouse", '\u{E962}', "cursor speed scroll wheel button precision acceleration"),
        page("devices-touchpad", "Touchpad", '\u{EFA5}', "gestures tap"),
        page("typing", "Typing", '\u{E765}', "autocorrect keyboard suggestions"),
        page("pen", "Pen & Windows Ink", '\u{E76D}', ""),
        page("autoplay", "AutoPlay", '\u{E93C}', ""),
        page("usb", "USB", '\u{E88E}', ""),
    ] },
    Category { name: "Phone", about: "Link your Android, iPhone", glyph: '\u{E8EA}', pages: &[
        page("mobile-devices", "Your phone", '\u{E8EA}', "android iphone link"),
    ] },
    Category { name: "Network & Internet", about: "Wi-Fi, airplane mode, VPN", glyph: '\u{E774}', pages: &[
        page("network-status", "Status", '\u{E774}', "internet connection"),
        page("network-wifi", "Wi-Fi", '\u{E701}', "wireless network password join"),
        page("network-ethernet", "Ethernet", '\u{E839}', "cable lan"),
        page("network-dialup", "Dial-up", '\u{E717}', ""),
        page("network-vpn", "VPN", '\u{E705}', ""),
        page("network-airplanemode", "Airplane mode", '\u{E709}', "flight wireless off"),
        page("network-mobilehotspot", "Mobile hotspot", '\u{E88A}', "share internet"),
        page("network-proxy", "Proxy", '\u{E774}', ""),
    ] },
    Category { name: "Personalization", about: "Background, lock screen, colors", glyph: '\u{E771}', pages: &[
        page("personalization-background", "Background", '\u{E91B}', "wallpaper picture desktop"),
        page("colors", "Colors", '\u{E790}', "dark light mode theme transparency accent"),
        page("lockscreen", "Lock screen", '\u{EE3F}', ""),
        page("themes", "Themes", '\u{E771}', "desktop icons cursor"),
        page("fonts", "Fonts", '\u{E8D2}', ""),
        page("personalization-start", "Start", '\u{E8FC}', "menu"),
        page("taskbar", "Taskbar", '\u{E90E}', ""),
    ] },
    Category { name: "Apps", about: "Uninstall, defaults, optional features", glyph: '\u{E71D}', pages: &[
        page("appsfeatures", "Apps & features", '\u{E71D}', "uninstall remove programs installed"),
        page("defaultapps", "Default apps", '\u{E7AC}', "browser open with"),
        page("appsforwebsites", "Apps for websites", '\u{E71B}', ""),
        page("videoplayback", "Video playback", '\u{E714}', "hdr"),
        page("startupapps", "Startup", '\u{E7B5}', "boot autostart start with windows"),
        page("optionalfeatures", "Optional features", '\u{E9F5}', ""),
    ] },
    Category { name: "Accounts", about: "Your accounts, email, sync, work, family", glyph: '\u{E77B}', pages: &[
        page("yourinfo", "Your info", '\u{E77B}', "picture microsoft account"),
        page("emailandaccounts", "Email & accounts", '\u{E715}', ""),
        page("signinoptions", "Sign-in options", '\u{E8D7}', "pin password face fingerprint hello"),
        page("workplace", "Access work or school", '\u{E821}', ""),
        page("otherusers", "Family & other users", '\u{E716}', "add user"),
        page("sync", "Sync your settings", '\u{E895}', "backup"),
    ] },
    Category { name: "Time & Language", about: "Speech, region, date", glyph: '\u{E775}', pages: &[
        page("dateandtime", "Date & time", '\u{E787}', "clock timezone"),
        page("regionformatting", "Region", '\u{E909}', "country format"),
        page("regionlanguage", "Language", '\u{F2B7}', "keyboard layout"),
        page("speech", "Speech", '\u{E720}', "voice"),
    ] },
    Category { name: "Gaming", about: "Xbox Game Bar, captures, Game Mode", glyph: '\u{E7FC}', pages: &[
        page("gaming-gamebar", "Xbox Game Bar", '\u{E990}', "overlay"),
        page("gaming-gamedvr", "Captures", '\u{E722}', "record screen"),
        page("gaming-gamemode", "Game Mode", '\u{E7FC}', "fps performance"),
    ] },
    Category { name: "Ease of Access", about: "Narrator, magnifier, high contrast", glyph: '\u{E776}', pages: &[
        page("easeofaccess-display", "Display", '\u{E7F4}', "text size animations"),
        page("easeofaccess-mousepointer", "Mouse pointer", '\u{E8B0}', "cursor size color"),
        page("easeofaccess-cursor", "Text cursor", '\u{E8AC}', ""),
        page("easeofaccess-magnifier", "Magnifier", '\u{E71E}', "zoom"),
        page("easeofaccess-colorfilter", "Color filters", '\u{E790}', "color blind"),
        page("easeofaccess-highcontrast", "High contrast", '\u{E793}', ""),
        page("easeofaccess-narrator", "Narrator", '\u{E7F3}', "screen reader"),
        page("easeofaccess-audio", "Audio", '\u{E767}', "mono"),
        page("easeofaccess-closedcaptioning", "Closed captions", '\u{E7F0}', "subtitles live"),
        page("easeofaccess-speechrecognition", "Speech", '\u{E720}', "voice access"),
        page("easeofaccess-keyboard", "Keyboard", '\u{E765}', "sticky filter toggle keys on-screen"),
        page("easeofaccess-mouse", "Mouse", '\u{E962}', "mouse keys numpad"),
    ] },
    Category { name: "Search", about: "Find my files, permissions", glyph: '\u{E721}', pages: &[
        page("search-permissions", "Permissions & History", '\u{E72E}', "safesearch"),
        page("cortana-windowssearch", "Searching Windows", '\u{E721}', "index files"),
    ] },
    Category { name: "Privacy", about: "Location, camera, microphone", glyph: '\u{E72E}', pages: &[
        page("privacy", "General", '\u{E72E}', "advertising id"),
        page("privacy-speech", "Speech", '\u{E720}', ""),
        page("privacy-feedback", "Diagnostics & feedback", '\u{E9D9}', "telemetry data"),
        page("privacy-activityhistory", "Activity history", '\u{E81C}', ""),
        page("privacy-location", "Location", '\u{E81D}', "gps"),
        page("privacy-webcam", "Camera", '\u{E722}', "webcam"),
        page("privacy-microphone", "Microphone", '\u{E720}', ""),
        page("privacy-notifications", "Notifications", '\u{E91C}', ""),
        page("privacy-backgroundapps", "Background apps", '\u{E9F5}', ""),
        page("privacy-broadfilesystemaccess", "File system", '\u{E8A5}', ""),
    ] },
    Category { name: "Update & Security", about: "Windows Update, recovery, backup", glyph: '\u{E895}', pages: &[
        page("windowsupdate", "Windows Update", '\u{E895}', "check for updates pause"),
        page("delivery-optimization", "Delivery Optimization", '\u{E896}', ""),
        page("windowsdefender", "Windows Security", '\u{E83D}', "defender antivirus firewall"),
        page("backup", "Backup", '\u{E898}', ""),
        page("troubleshoot", "Troubleshoot", '\u{E90F}', "fix problems"),
        page("recovery", "Recovery", '\u{E81C}', "reset advanced startup"),
        page("activation", "Activation", '\u{E930}', "license key"),
        page("findmydevice", "Find my device", '\u{E81D}', "lost"),
        page("developers", "For developers", '\u{EC7A}', "developer mode"),
        page("windowsinsider", "Windows Insider Program", '\u{F1AD}', "beta preview"),
    ] },
    Category { name: "Squeegee", about: "Dock, glass, colors, widgets", glyph: '\u{E80A}', pages: &[
        // the settings on them are found as well, see `search`
        page("squeegee", "General", '\u{E713}', "update version changelog reset default autostart startup"),
        page("squeegee-dock", "Dock", '\u{E90E}', "taskbar status pill auto autohide animation droplet own mp3 wav clock corner always"),
        page("squeegee-handle", "Small handle", '\u{E76F}', "oval pill bottom edge"),
        page("squeegee-glass", "Glass", '\u{E80A}', "blur shade darkness quality performance"),
        page("squeegee-colors", "Colors", '\u{E790}', "tint purple white black"),
        page("squeegee-popups", "Pop-ups", '\u{E767}', "popup volume own mp3 wav"),
        page("squeegee-widgets", "Widgets", '\u{ECAA}', "desktop memory processor template"),
        page("squeegee-files", "Files and Task Manager", '\u{EC50}', "explorer list pictures zoom cpu"),
    ] },
];

/// Shown at the side of a page, as a name and where it leads.
fn related(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "display" => &[("Night light settings", "ms-settings:nightlight"), ("Size of text and apps", "ms-settings:display"), ("Advanced display settings", "ms-settings:display-advanced"), ("Graphics settings", "ms-settings:display-advancedgraphics")],
        "sound" => &[("Microphone and more devices", "ms-settings:sound"), ("Sound Control Panel", "mmsys.cpl")],
        "powersleep" => &[("Additional power settings", "powercfg.cpl"), ("Battery saver", "ms-settings:batterysaver")],
        "batterysaver" => &[("Battery saver and usage", "ms-settings:batterysaver"), ("Power & sleep", "powersleep")],
        "storagesense" => &[("Storage Sense and cleanup", "ms-settings:storagesense"), ("Disk Cleanup", "cleanmgr.exe"), ("Manage disks", "diskmgmt.msc")],
        "multitasking" => &[("Virtual desktops, Alt + Tab", "ms-settings:multitasking")],
        "clipboard" => &[("Sync across devices", "ms-settings:clipboard")],
        "about" => &[("Rename this PC", "ms-settings:about"), ("Device Manager", "devmgmt.msc"), ("Advanced system settings", "SystemPropertiesAdvanced.exe")],
        "bluetooth" => &[("Devices and printers", "ms-settings:connecteddevices"), ("Sound settings", "sound")],
        "mousetouchpad" => &[("Additional mouse options", "main.cpl"), ("Adjust mouse & cursor size", "easeofaccess-mousepointer")],
        "network-status" | "network-wifi" | "network-airplanemode" => &[("Change adapter options", "ncpa.cpl"), ("Manage known networks", "ms-settings:network-wifisettings"), ("Data usage", "ms-settings:datausage"), ("Advanced network settings", "ms-settings:network-advancedsettings")],
        "personalization-background" => &[("Solid color or slideshow", "ms-settings:personalization-background"), ("Colors", "colors")],
        "colors" => &[("Accent color", "ms-settings:colors"), ("Colors of Squeegee", "squeegee-colors")],
        "squeegee" => &[("Sound and brightness pop-ups", "squeegee-popups")],
        "squeegee-dock" => &[("Small handle", "squeegee-handle"), ("Blur of the dock", "squeegee-glass")],
        "squeegee-handle" => &[("When the dock hides", "squeegee-dock")],
        "squeegee-glass" => &[("Colors", "squeegee-colors"), ("Glass of the small handle", "squeegee-handle")],
        "squeegee-colors" => &[("Color of the small handle", "squeegee-handle"), ("Colors of Windows", "colors")],
        "squeegee-popups" | "squeegee-widgets" => &[("Blur and shade", "squeegee-glass"), ("Colors", "squeegee-colors")],
        "squeegee-files" => &[("Use those of Windows instead", "squeegee")],
        "appsfeatures" => &[("Store apps", "ms-settings:appsfeatures"), ("Programs and Features", "appwiz.cpl"), ("Startup apps", "startupapps")],
        "startupapps" => &[("Startup of Store apps", "ms-settings:startupapps"), ("Task Manager", "taskmgr.exe")],
        "dateandtime" => &[("Change date and time zone", "ms-settings:dateandtime"), ("Region formats", "regionformatting")],
        "notifications" | "quiethours" => &[("Automatic rules", "ms-settings:quiethours"), ("Priority list of senders", "ms-settings:notifications")],
        "remotedesktop" | "project" => &[("Projection settings", "ms-settings:project")],
        "printers" => &[("Print server properties", "printui.exe /s /t2"), ("Scanners and more", "ms-settings:printers")],
        "devices-touchpad" => &[("Three and four finger gestures", "ms-settings:devices-touchpad"), ("Mouse", "mousetouchpad")],
        "typing" => &[("Keyboard repeat and blinking", "control.exe main.cpl,@1"), ("Advanced keyboard settings", "ms-settings:typing"), ("Language", "regionlanguage")],
        "pen" => &[("Pen shortcuts", "ms-settings:pen")],
        "autoplay" => &[("All kinds of media", "control.exe /name Microsoft.AutoPlay")],
        "network-ethernet" | "network-dialup" | "network-vpn" | "network-proxy" | "network-mobilehotspot" => &[("Change adapter options", "ncpa.cpl"), ("Internet options", "inetcpl.cpl"), ("Windows Firewall", "firewall.cpl"), ("Advanced network settings", "ms-settings:network-advancedsettings")],
        "lockscreen" => &[("Screen timeout settings", "powersleep"), ("Screen saver settings", "control.exe desk.cpl,,@screensaver"), ("Slideshow and widgets", "ms-settings:lockscreen")],
        "themes" => &[("Get more themes in the Store", "ms-windows-store://collection/?CollectionId=windowsthemes"), ("Sounds", "mmsys.cpl"), ("Mouse cursor", "control.exe main.cpl,,1"), ("Change desktop icons", "control.exe desk.cpl,,0")],
        "fonts" => &[("Adjust ClearType text", "cttune.exe"), ("Get more fonts in the Store", "ms-windows-store://collection/?CollectionId=windowsfonts"), ("Fonts folder", "control.exe fonts")],
        "defaultapps" => &[("Choose by app or file type", "ms-settings:defaultapps")],
        "optionalfeatures" => &[("Programs and Features", "appwiz.cpl"), ("Apps & features", "appsfeatures")],
        "yourinfo" | "emailandaccounts" | "signinoptions" | "sync" => &[("Manage my Microsoft account", "https://account.microsoft.com"), ("User accounts", "netplwiz.exe")],
        "otherusers" => &[("User accounts", "netplwiz.exe")],
        "regionformatting" | "regionlanguage" => &[("Additional date, time & regional settings", "intl.cpl"), ("Date & time", "dateandtime")],
        "speech" => &[("Microphone privacy", "privacy-microphone"), ("Text to speech", r"control.exe C:\Windows\System32\Speech\SpeechUX\sapi.cpl")],
        "gaming-gamebar" | "gaming-gamedvr" => &[("Game Mode", "gaming-gamemode"), ("Microphone privacy", "privacy-microphone")],
        "easeofaccess-mousepointer" => &[("Pointer color", "ms-settings:easeofaccess-mousepointer"), ("Mouse", "mousetouchpad")],
        "easeofaccess-cursor" => &[("Text cursor indicator", "ms-settings:easeofaccess-cursor")],
        "easeofaccess-highcontrast" => &[("Contrast themes", "ms-settings:easeofaccess-highcontrast")],
        "easeofaccess-audio" => &[("Sound", "sound")],
        "cortana-windowssearch" => &[("Folders to leave out", "ms-settings:cortana-windowssearch")],
        "privacy" | "privacy-feedback" => &[("Privacy dashboard", "https://account.microsoft.com/privacy"), ("Privacy statement", "https://go.microsoft.com/fwlink/?LinkId=521839")],
        "windowsupdate" => &[("Pause updates, advanced options", "ms-settings:windowsupdate"), ("Delivery Optimization", "delivery-optimization"), ("Optional updates", "ms-settings:windowsupdate-optionalupdates")],
        "activation" => &[("Troubleshoot activation", "ms-settings:activation")],
        "developers" => &[("More for developers", "ms-settings:developers"), ("Environment variables", "rundll32.exe sysdm.cpl,EditEnvironmentVariables")],
        "gaming-gamemode" => &[("Graphics settings", "ms-settings:display-advancedgraphics")],
        "easeofaccess-display" => &[("Make text bigger", "ms-settings:easeofaccess-display"), ("Background image", "personalization-background")],
        _ => &[],
    }
}

/// Category and page of an id.
pub fn find(id: &str) -> Option<(usize, &'static Page)> {
    const NEW: [&Category; 14] = { let mut a = [&ALL[0]; 14]; let mut i = 0; while i < 14 { a[i] = &ALL[i]; i += 1 } a };
    let id = match id { "personalization" => "personalization-background", "easeofaccess" => "easeofaccess-display", i => i };
    NEW.iter().enumerate().find_map(|(c, k)| k.pages.iter().find(|p| p.id == id).map(|p| (c, p)))
}

/// True if our window should answer for this address, so nobody has to see the one of Windows 11.
pub fn answers(target: &str) -> Option<&str> {
    if target.strip_prefix("shell:AppsFolder\\").is_some_and(|t| t.eq_ignore_ascii_case(WINDOWS_SETTINGS)) {
        return Some("");
    }
    target.strip_prefix("ms-settings:").filter(|id| id.is_empty() || find(id).is_some())
}

/// Id of the Settings app of Windows.
pub const WINDOWS_SETTINGS: &str = "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";

pub fn wallpaper_path() -> Option<String> {
    reg::words(r"HKCU\Control Panel\Desktop", "WallPaper").filter(|p| !p.is_empty())
}

pub fn search(query: &str) -> Vec<(&'static Category, &'static Page)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    static KEEP: [Category; 14] = ALL;
    let mut hits = vec![];
    for (c, p) in KEEP.iter().flat_map(|c| c.pages.iter().map(move |p| (c, p))) {
        let (name, more) = (p.name.to_lowercase(), format!("{} {} {}", p.words, c.name, labels(p.id)).to_lowercase());
        let starts = |text: &str, w: &str| text.split([' ', '-']).any(|t| t.starts_with(w));
        if q.split_whitespace().all(|w| starts(&name, w) || starts(&more, w)) {
            hits.push((!name.starts_with(&q), !q.split_whitespace().all(|w| starts(&name, w)), c, p));
        }
    }
    hits.sort_by_key(|h| (h.0, h.1));
    hits.into_iter().take(9).map(|h| (h.2, h.3)).collect()
}

/// What a click does. `Set` comes with the new position of the control.
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Go(&'static str), // a page of ours
    Open(String),
    Set(Key),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Key {
    Bright, Resolution, Hertz, Turn, KeepMode, DropMode,
    Volume, Mute, Output, Voice(String),
    PowerMode, ScreenOff(bool), Sleep(bool), // plugged in
    Snap, Clips, CopySpecs,
    Bluetooth, Device(String), Bt(bluetooth::Job), Pin,
    MouseSpeed, MouseSwap, WheelLines, WheelHover, Precision,
    Wifi, Airplane, Net(String), JoinWith, Leave,
    Browse, Picture(String), Fit, Theme(&'static str), Look,
    App(usize), Remove(usize), Startup(usize),
    GameMode, Animations,
    Check, News, // of versions
    Sound(When), Usual(When), // to choose a file, or go back to ours
    Row(usize), ResetRows, Views, WithWindows, Template,
    Filter,
    Line(&'static Line), Do(Do),
    Fold(String, String), // a row to fold out, and what its text box begins with
}

#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    Head(String),
    Text(String),
    Toggle(String, bool, Act),
    Slider(String, i32, (i32, i32), Act), // from, to
    Choice(String, Vec<String>, usize, Act),
    Button(String, Act),
    Link(String, Act),
    Fact(String, String),
    Bar(String, String, f32, Act),
    /// A row of a list: icon (a glyph, or a file), name, small text, text at the right. The buttons show when it is picked.
    Entry { icon: String, name: String, about: String, right: String, act: Act, more: Vec<(String, Act)> },
    Flip(String, String, String, bool, Act), // a row of a list with a switch: icon, name, small text
    Preview, // of the desktop
    Pictures(Vec<String>),
    Input(String, bool, Act), // hint, secret
    Image(String, f32, f32), // a picture in this size
    Font(String), // a font, shown in itself
    /// Name, small text, and a control at the right that has no name of its own; a slider has its unit there.
    /// Those that follow each other share a piece of glass.
    Card(String, String, Box<Item>),
}

impl Item {
    /// The control, also if it is on a card.
    pub fn core(&self) -> &Item { if let Card(_, _, i) = self { i } else { self } }
    pub fn core_mut(&mut self) -> &mut Item { if let Card(_, _, i) = self { i } else { self } }
}
use Item::*;

/// What a page needs to remember while it is open.
#[derive(Default)]
pub struct Data {
    pub picked: String, // the list entry that is folded out
    pub input: Field,
    pub trial: Option<Instant>, // a new screen mode waits to be confirmed
    modes: Vec<sys::Mode>,
    apps: Vec<sys::App>,
    startup: Vec<sys::Startup>,
    more: More,
}

const TRIAL: u64 = 15; // seconds
const TIMES: [u32; 16] = [1, 2, 3, 5, 10, 15, 20, 25, 30, 45, 60, 120, 180, 240, 300, 0];
const CLIPS: (&str, &str) = (r"HKCU\Software\Microsoft\Clipboard", "EnableClipboardHistory");
const GAME: (&str, &str) = (r"HKCU\Software\Microsoft\GameBar", "AutoGameModeEnabled");
const FITS: [(&str, i32); 6] = [("Fill", 4), ("Fit", 3), ("Stretch", 2), ("Tile", 1), ("Center", 0), ("Span", 5)];
const TURNS: [&str; 4] = ["Landscape", "Portrait", "Landscape (flipped)", "Portrait (flipped)"];

pub fn head(t: &str) -> Item { Head(t.into()) }
pub fn text(t: &str) -> Item { Text(t.into()) }
pub fn toggle(t: &str, on: bool, k: Key) -> Item { Toggle(t.into(), on, Act::Set(k)) }
fn slider(t: &str, v: f32, k: Key) -> Item { Slider(t.into(), (v * 100.0).round() as i32, (0, 100), Act::Set(k)) }
pub fn choice(t: &str, names: Vec<String>, now: usize, k: Key) -> Item { Choice(t.into(), names, now, Act::Set(k)) }
pub fn button(t: &str, k: Key) -> Item { Button(t.into(), Act::Set(k)) }

fn minutes(m: u32) -> String {
    match m {
        0 => "Never".into(),
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        m if m > 60 && m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} minutes"),
    }
}

/// The usual times, and the one that is set now if it is none of them.
fn times(now: u32) -> Vec<u32> {
    let mut t = TIMES.to_vec();
    if !t.contains(&now) {
        t.push(now);
        t.sort_by_key(|m| if *m == 0 { u32::MAX } else { *m });
    }
    t
}

impl Data {
    /// A page opens. Also stops looking for devices when nobody watches.
    pub fn enter(&mut self, id: &str) {
        self.picked.clear();
        self.input.clear();
        bluetooth::watch(id == "bluetooth");
        quick::watch(id.starts_with("network") || id == "bluetooth", false);
        if id == "squeegee" { update::check(false) }
        self.load(id);
    }

    /// Reads what takes a while.
    pub fn load(&mut self, id: &str) {
        match id {
            "display" => self.modes = sys::modes(),
            "appsfeatures" => self.apps = sys::installed(),
            "startupapps" => self.startup = sys::startup(),
            _ => self.more.load(id),
        }
    }

    /// Goes back to the old screen mode if nobody said yes, for they may not see anything.
    pub fn tick(&mut self) {
        if self.trial.is_some_and(|t| t.elapsed().as_secs() >= TRIAL) {
            self.apply(&Key::DropMode, 0);
        }
    }

    pub fn side(&self, id: &str) -> Vec<Item> {
        related(id).iter().map(|(name, to)| Link((*name).into(), find(to).map_or_else(|| Act::Open((*to).into()), |p| Act::Go(p.1.id)))).collect()
    }

    pub fn items(&self, page: &Page) -> Vec<Item> {
        match page.id {
            "display" => self.display(),
            "sound" => {
                let (out, mut v) = (sound::outputs(), vec![head("Output")]);
                if !out.is_empty() {
                    v.push(choice("Choose your output device", out.iter().map(|o| o.name.clone()).collect(), out.iter().position(|o| o.current).unwrap_or(0), Key::Output));
                }
                if let Some((level, mute)) = win::loudness() {
                    v.extend([slider("Master volume", level, Key::Volume), toggle("Mute", mute, Key::Mute)]);
                }
                v.push(head("App volume"));
                let apps = sound::voices();
                v.push(text(if apps.is_empty() { "Apps show up here while they play something." } else { "Only for apps that have sound open now." }));
                v.extend(apps.into_iter().map(|a| slider(&a.name, a.level, Key::Voice(a.exe))));
                v
            }
            "powersleep" => {
                let mut v = vec![];
                let laptop = win::status().battery.is_some();
                for (title, sleep, verb) in [("Screen", false, "turn off after"), ("Sleep", true, "PC goes to sleep after")] {
                    v.push(head(title));
                    for plugged in [false, true] {
                        let Some(now) = sys::timeout(sleep, plugged).filter(|_| plugged || laptop) else { continue };
                        let list = times(now);
                        let at = list.iter().position(|m| *m == now).unwrap_or(0);
                        let k = if sleep { Key::Sleep(plugged) } else { Key::ScreenOff(plugged) };
                        v.push(choice(&format!("{}, {verb}", if plugged { "When plugged in" } else { "On battery power" }), list.into_iter().map(minutes).collect(), at, k));
                    }
                }
                if let Some(now) = win::power_mode() {
                    v.extend([head("Performance and energy"), choice("Power mode", ["Best power efficiency", "Balanced", "Best performance"].map(String::from).into(), now, Key::PowerMode)]);
                }
                v
            }
            "batterysaver" => match win::status().battery {
                Some((_, percent)) => vec![head("Overview"), Bar(format!("{percent}%"), win::battery_text(), percent as f32 / 100.0, Act::Go("powersleep"))],
                None => vec![text("This PC has no battery.")],
            },
            "storagesense" => {
                let mut v = vec![text("How full your drives are. Click one to look inside.")];
                v.extend(sys::drives().into_iter().map(|d| Bar(d.name, format!("{} used, {} free", sys::size(d.used), sys::size(d.total - d.used)), d.used as f32 / d.total.max(1) as f32, Act::Open(d.root))));
                v
            }
            "multitasking" => vec![head("Work with multiple windows"),
                toggle("Snap windows at the sides and corners of the screen", sys::snapping(), Key::Snap),
                text("Apps dragged out of the Squeegee dock snap while you hold Shift, also when this is off.")],
            "clipboard" => vec![head("Clipboard history"), text("Remembers more than the last thing you copied. The Windows logo key + V shows the list to paste from."),
                toggle("Clipboard history", reg::number(CLIPS.0, CLIPS.1) == Some(1), Key::Clips)],
            "about" => {
                let [device, windows] = sys::specs();
                let facts = |v: Vec<(&'static str, String)>| v.into_iter().map(|(a, b)| Fact(a.into(), b));
                let mut v = vec![head("Device specifications")];
                v.extend(facts(device));
                v.push(head("Windows specifications"));
                v.extend(facts(windows));
                v.push(button("Copy", Key::CopySpecs));
                v
            }
            "bluetooth" => self.bluetooth(),
            "mousetouchpad" => vec![
                choice("Select your primary button", ["Left".into(), "Right".into()].into(), sys::swapped() as usize, Key::MouseSwap),
                Slider("Cursor speed".into(), sys::mouse_speed(), (1, 20), Act::Set(Key::MouseSpeed)),
                toggle("Enhance pointer precision", sys::precision(), Key::Precision),
                text("Moves the pointer farther when the mouse moves fast. Most people turn it off for games."),
                Slider("Choose how many lines to scroll each time".into(), sys::wheel_lines(), (1, 30), Act::Set(Key::WheelLines)),
                toggle("Scroll inactive windows when I hover over them", sys::wheel_hover(), Key::WheelHover)],
            "network-status" => {
                let s = quick::state();
                let (name, about) = match &s.online {
                    Some(n) => (n.clone(), "You're connected to the Internet"),
                    None => ("Not connected".into(), "You aren't connected to any networks"),
                };
                let mut v = vec![head("Network status"), Entry { icon: if s.online.is_some() { '\u{E774}' } else { '\u{F384}' }.into(), name, about: about.into(), right: String::new(), act: Act::Go("network-wifi"), more: vec![] }];
                v.push(Link("Show available networks".into(), Act::Go("network-wifi")));
                v
            }
            "network-wifi" => self.wifi(),
            "network-airplanemode" => {
                let s = quick::state();
                let mut v = vec![text("Turn this on to stop all wireless communication")];
                v.extend(s.airplane.map(|on| toggle("Airplane mode", on, Key::Airplane)));
                v.push(head("Wireless devices"));
                v.extend(s.wifi.map(|on| toggle("Wi-Fi", on, Key::Wifi)));
                v.extend(s.bluetooth.map(|on| toggle("Bluetooth", on, Key::Bluetooth)));
                v
            }
            "personalization-background" => {
                let at = sys::wallpaper_fit() as i32;
                vec![Preview, head("Choose your picture"), Pictures(sys::recent_wallpapers()), button("Browse", Key::Browse),
                    choice("Choose a fit", FITS.iter().map(|f| f.0.into()).collect(), FITS.iter().position(|f| f.1 == at).unwrap_or(0), Key::Fit)]
            }
            "colors" => {
                let (apps, windows) = (sys::theme("AppsUseLightTheme"), sys::theme("SystemUsesLightTheme"));
                let now = match (apps, windows) { (true, true) => 0, (false, false) => 1, _ => 2 };
                let pair = || vec!["Light".to_string(), "Dark".into()];
                let mut v = vec![choice("Choose your color", vec!["Light".into(), "Dark".into(), "Custom".into()], now, Key::Look)];
                if now == 2 || self.picked == "custom" {
                    v.extend([choice("Choose your default Windows mode", pair(), !windows as usize, Key::Theme("SystemUsesLightTheme")),
                        choice("Choose your default app mode", pair(), !apps as usize, Key::Theme("AppsUseLightTheme"))]);
                }
                v.push(toggle("Transparency effects", sys::theme("EnableTransparency"), Key::Theme("EnableTransparency")));
                v
            }
            "appsfeatures" => {
                let q = self.input.text.trim().to_lowercase();
                let mut v = vec![text("Search and filter by name. Apps from the Store are not in this list yet; the link at the side leads to them."),
                    Input("Search this list".into(), false, Act::Set(Key::Filter))];
                let hits: Vec<_> = self.apps.iter().enumerate().filter(|(_, a)| a.name.to_lowercase().contains(&q) || a.maker.to_lowercase().contains(&q)).collect();
                v.push(Text(format!("{} apps found", hits.len())));
                v.extend(hits.into_iter().map(|(i, a)| {
                    let mut more = vec![];
                    if a.modify.as_ref().is_some_and(|m| *m != a.remove) {
                        more.push(("Modify".into(), Act::Open(a.modify.clone().unwrap())));
                    }
                    more.push(("Uninstall".into(), Act::Set(Key::Remove(i))));
                    let day = |r| a.date.get(r).and_then(|d: &str| d.parse().ok()).unwrap_or(0);
                    let (y, m, d) = (day(0..4), day(4..6), day(6..8));
                    let when = if y > 1990 && (1..=12).contains(&m) && d > 0 { dates::format(y, m, d, "yyyy-MM-dd") } else { String::new() };
                    let size = if a.kb == 0 { String::new() } else { sys::size(a.kb as u64 * 1024) };
                    Entry { icon: a.icon.clone(), name: a.name.clone(), about: [a.maker.as_str(), a.version.as_str()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join("  |  "),
                        right: [size, when].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("   "), act: Act::Set(Key::App(i)), more }
                }));
                v
            }
            "startupapps" => {
                let mut v = vec![text("These start by themselves when you sign in. Fewer of them means a faster start.")];
                for (i, s) in self.startup.iter().enumerate().filter(|s| s.1.mine) {
                    v.push(toggle(s.name.trim_end_matches(".lnk"), s.on, Key::Startup(i)));
                }
                let rest: Vec<_> = self.startup.iter().filter(|s| !s.mine).collect();
                if !rest.is_empty() {
                    v.extend([head("For every user of this PC"), text("Windows only lets an administrator change these. Use Task Manager at the side.")]);
                    v.extend(rest.into_iter().map(|s| Fact(s.name.clone(), if s.on { "On".into() } else { "Off".into() })));
                }
                v
            }
            "dateandtime" => {
                let t = dates::now();
                let (y, m, d) = (t.wYear as i32, t.wMonth as i32, t.wDay as i32);
                vec![head("Current date and time"), Text(format!("{}, {}", win::status().time, dates::format(y, m, d, "dddd, d MMMM yyyy"))),
                    head("Formats"), Fact("First day of week".into(), dates::format(2023, 1, 1 + dates::week_start(), "dddd")), Fact("Short date".into(), dates::format(y, m, d, "yyyy-MM-dd"))]
            }
            "gaming-gamemode" => vec![text("Holds back other work of the PC while a game runs."), toggle("Game Mode", reg::number(GAME.0, GAME.1) != Some(0), Key::GameMode)],
            "easeofaccess-display" => vec![head("Simplify and personalize Windows"), toggle("Show animations in Windows", sys::animations(), Key::Animations),
                toggle("Show transparency in Windows", sys::theme("EnableTransparency"), Key::Theme("EnableTransparency"))],
            id if id.starts_with("squeegee") => rows(id, &self.picked),
            id => self.more.items(id, &self.picked, &self.input.text),
        }
    }

    fn display(&self) -> Vec<Item> {
        let mut v = vec![];
        if let Some(t) = self.trial {
            v.extend([head("Keep these display settings?"), Text(format!("Reverting to the previous settings in {} seconds.", TRIAL.saturating_sub(t.elapsed().as_secs()))),
                button("Keep changes", Key::KeepMode), button("Revert", Key::DropMode)]);
        }
        if let Some(b) = win::brightness() {
            v.extend([head("Brightness and color"), slider("Change brightness for the built-in display", b, Key::Bright)]);
        }
        let Some(now) = sys::mode() else { return v };
        let sizes = self.sizes();
        let flat = if now.turn % 2 == 1 { (now.h, now.w) } else { (now.w, now.h) };
        v.extend([head("Scale and layout"),
            choice("Display resolution", sizes.iter().enumerate().map(|(i, s)| format!("{} \u{D7} {}{}", s.0, s.1, if i == 0 { " (Recommended)" } else { "" })).collect(), sizes.iter().position(|s| *s == flat).unwrap_or(0), Key::Resolution)]);
        let rates = self.rates(flat);
        if !rates.is_empty() {
            v.push(choice("Refresh rate", rates.iter().map(|r| format!("{r} Hz")).collect(), rates.iter().position(|r| *r == now.hz).unwrap_or(0), Key::Hertz));
        }
        v.push(choice("Display orientation", TURNS.map(String::from).into(), now.turn as usize % 4, Key::Turn));
        v
    }

    fn sizes(&self) -> Vec<(u32, u32)> {
        let mut s: Vec<_> = self.modes.iter().map(|m| (m.w, m.h)).collect();
        s.dedup();
        s
    }

    fn rates(&self, size: (u32, u32)) -> Vec<u32> {
        let mut r: Vec<_> = self.modes.iter().filter(|m| (m.w, m.h) == size).map(|m| m.hz).collect();
        r.dedup();
        r
    }

    fn wifi(&self) -> Vec<Item> {
        let s = quick::state();
        let Some(on) = s.wifi else { return vec![text("This PC has no Wi-Fi.")] };
        let mut v = vec![toggle("Wi-Fi", on, Key::Wifi)];
        if !on {
            return v;
        }
        let Some(list) = s.networks else {
            v.push(text("Windows does not tell which networks there are. Allow location in the privacy settings to see them."));
            return v;
        };
        v.push(head("Networks"));
        for n in list {
            let state = match &s.join {
                Some((name, quick::Joining::Busy)) if *name == n.name => "Connecting",
                Some((name, quick::Joining::Failed)) if *name == n.name => "Could not connect",
                _ if n.connected => "Connected",
                _ if n.secure => "Secured",
                _ => "Open",
            };
            let picked = self.picked == n.name;
            let ask = picked && !n.connected && n.secure && n.profile.is_none();
            let more = if n.connected { vec![("Disconnect".to_string(), Act::Set(Key::Leave))] }
                else if ask && n.can_join() { vec![] }
                else if ask { vec![("Open Windows settings".into(), Act::Open("ms-settings:network-wifi".into()))] }
                else { vec![("Connect".into(), Act::Set(Key::JoinWith))] };
            v.push(Entry { icon: '\u{E701}'.into(), name: n.name.clone(), about: state.into(), right: format!("{}%", n.quality), act: Act::Set(Key::Net(n.name.clone())), more });
            if ask && n.can_join() {
                v.extend([Input("Enter the network security key".into(), true, Act::Set(Key::JoinWith)), button("Next", Key::JoinWith)]);
            }
        }
        v
    }

    fn bluetooth(&self) -> Vec<Item> {
        let Some(on) = quick::state().bluetooth else { return vec![text("This PC has no Bluetooth.")] };
        let mut v = vec![toggle("Bluetooth", on, Key::Bluetooth)];
        if !on {
            return v;
        }
        let (all, doing) = (bluetooth::list(), bluetooth::doing());
        for (title, paired) in [("Your devices", true), ("Add a device", false)] {
            v.push(head(title));
            if !all.iter().any(|d| d.paired == paired) {
                v.push(text(if paired { "Nothing yet." } else if bluetooth::looking() { "Looking for devices nearby. Make sure yours is turned on and discoverable." } else { "Nothing nearby." }));
            }
            for d in all.iter().filter(|d| d.paired == paired) {
                let job = |t: &str, j| (t.to_string(), Act::Set(Key::Bt(j)));
                let mine = doing.as_ref().filter(|j| j.0 == d.address).map(|j| &j.1);
                let mut more = vec![if d.connected { job("Disconnect", bluetooth::Job::Disconnect(d.address.clone())) } else { job(if paired { "Connect" } else { "Pair" }, bluetooth::Job::Connect(d.address.clone())) }];
                if paired {
                    more.push(job("Remove device", bluetooth::Job::Remove(d.address.clone())));
                }
                let about = match mine {
                    Some(Doing::Connecting) => "Connecting".into(),
                    Some(Doing::Disconnecting) => "Disconnecting".into(),
                    Some(Doing::Pairing) => "Pairing".into(),
                    Some(Doing::Removing) => "Removing".into(),
                    Some(Doing::Compare(n)) => {
                        more = vec![job("Yes", bluetooth::Job::Answer(Some(String::new()))), job("No", bluetooth::Job::Answer(None))];
                        format!("Does it show {n} too?")
                    }
                    Some(Doing::Type(n)) => format!("Type {n} on the device"),
                    Some(Doing::WantsPin) => "Enter its PIN below".into(),
                    Some(Doing::Failed(why)) => (*why).into(),
                    None if d.connected => "Connected".to_string(),
                    None => if paired { "Paired".into() } else { "Ready to pair".into() },
                };
                v.push(Entry { icon: d.glyph.into(), name: d.name.clone(), about, right: d.battery.map(|b| format!("{b}%")).unwrap_or_default(), act: Act::Set(Key::Device(d.address.clone())), more });
                if mine == Some(&Doing::WantsPin) {
                    v.extend([Input("PIN".into(), false, Act::Set(Key::Pin)), button("Next", Key::Pin)]);
                }
            }
        }
        v
    }

    /// Carries out a change. `v` is the new position: 0 or 1, a number, or a place in the list.
    pub fn apply(&mut self, k: &Key, v: i32) {
        let (on, at, level) = (v != 0, v.max(0) as usize, v as f32 / 100.0);
        let part = |k: &str| if self.picked == k { String::new() } else { k.to_string() };
        match k {
            Key::Bright => win::set_brightness(level),
            Key::Resolution | Key::Hertz | Key::Turn => self.try_mode(k, at),
            Key::KeepMode => {
                sys::keep_mode();
                self.trial = None;
            }
            Key::DropMode => {
                sys::drop_mode();
                self.trial = None;
            }
            Key::Volume => win::set_loudness(level, false),
            Key::Mute => if let Some((level, _)) = win::loudness() { win::set_loudness(level, on) },
            Key::Output => if let Some(o) = sound::outputs().get(at) { sound::use_output(&o.id) },
            Key::Voice(exe) => sound::voices().iter_mut().filter(|a| a.exe == *exe).for_each(|a| a.set(level)),
            Key::PowerMode => win::set_power_mode(at.min(2)),
            Key::ScreenOff(p) | Key::Sleep(p) => {
                let sleep = matches!(k, Key::Sleep(_));
                if let Some(m) = sys::timeout(sleep, *p).and_then(|now| times(now).get(at).copied()) {
                    sys::set_timeout(sleep, *p, m);
                }
            }
            Key::Snap => sys::set_snapping(on),
            Key::Clips => _ = reg::set_number(CLIPS.0, CLIPS.1, on as u32),
            Key::CopySpecs => win::copy(&sys::specs().iter().flatten().map(|(a, b)| format!("{a}\t{b}\r\n")).collect::<String>()),
            Key::Bluetooth => quick::ask(quick::Job::Bluetooth(on)),
            Key::Device(a) => self.picked = part(a),
            Key::Bt(j) => bluetooth::ask(j.clone()),
            Key::Pin => {
                let pin = std::mem::take(&mut self.input).text;
                if !pin.is_empty() {
                    bluetooth::ask(bluetooth::Job::Answer(Some(pin)));
                }
            }
            Key::MouseSpeed => sys::set_mouse_speed(v),
            Key::MouseSwap => sys::set_swapped(on),
            Key::WheelLines => sys::set_wheel_lines(v),
            Key::WheelHover => sys::set_wheel_hover(on),
            Key::Precision => sys::set_precision(on),
            Key::Wifi => quick::ask(quick::Job::Wifi(on)),
            Key::Airplane => quick::ask(quick::Job::Airplane(on)),
            Key::Net(name) => {
                self.picked = part(name);
                self.input.clear();
            }
            Key::JoinWith => {
                let net = quick::state().networks.into_iter().flatten().find(|n| n.name == self.picked);
                let key = std::mem::take(&mut self.input).text;
                if let Some(n) = net {
                    let free = !n.secure || n.profile.is_some();
                    if free || !key.is_empty() {
                        quick::ask(quick::Job::Join(n, (!free).then_some(key)));
                        self.picked.clear();
                    }
                }
            }
            Key::Leave => quick::ask(quick::Job::Leave),
            Key::Browse => {} // the window asks for a file, then comes back with Picture
            Key::Picture(p) => sys::set_wallpaper(p),
            Key::Fit => sys::set_wallpaper_fit(FITS[at.min(5)].1),
            Key::Theme(name) => sys::set_theme(name, if *name == "EnableTransparency" { on } else { !on }), // the lists begin with Light
            Key::Look => {
                self.picked = if at == 2 { "custom".into() } else { String::new() };
                if at < 2 {
                    sys::set_theme("AppsUseLightTheme", at == 0);
                    sys::set_theme("SystemUsesLightTheme", at == 0);
                }
            }
            Key::App(i) => self.picked = part(&i.to_string()),
            Key::Remove(i) => if let Some(a) = self.apps.get(*i) { sys::start(&a.remove) }, // its own window asks if you are sure
            Key::Startup(i) => if let Some(s) = self.startup.get_mut(*i) {
                sys::set_startup(s, on);
                s.on = on;
            },
            Key::GameMode => _ = reg::set_number(GAME.0, GAME.1, on as u32),
            Key::Animations => sys::set_animations(on),
            Key::Row(i) => {
                let (mut c, r) = (Config::load(), &ROWS[*i]);
                let v = if r.names.is_empty() { v } else { order(r).get(at).copied().unwrap_or(0) };
                *(r.field)(&mut c) = v.clamp(r.min, r.max);
                store(&c);
            }
            Key::Check => update::check(true),
            Key::News => {} // the window shows them
            Key::Sound(_) => {} // the window asks for a file
            Key::Usual(w) => w.forget(),
            Key::Views => crate::files::forget_views(),
            Key::ResetRows => {
                store(&Config::default());
                self.picked.clear();
            }
            Key::Template => if let Some(t) = at.checked_sub(1).and_then(|i| crate::widgets::TEMPLATES.get(i)) { // the first is "Your own"
                let mut c = Config::load();
                for (key, v) in t.1 {
                    if let Some(r) = ROWS.iter().find(|r| r.key == *key) { *(r.field)(&mut c) = *v }
                }
                store(&c);
            }
            Key::WithWindows => crate::setup::set_starts(on),
            Key::Filter => {}
            Key::Line(l) => crate::more::set_line(l, v),
            Key::Do(d) => {
                self.more.act(d, v, &self.input.text);
                if d.ends() {
                    self.picked.clear();
                }
            }
            Key::Fold(id, begin) => {
                self.picked = part(id);
                self.input = Field { text: begin.clone(), ..Default::default() };
                self.input.select_all();
            }
        }
    }

    fn try_mode(&mut self, k: &Key, at: usize) {
        let Some(now) = sys::mode() else { return };
        let flat = if now.turn % 2 == 1 { (now.h, now.w) } else { (now.w, now.h) };
        let mut to = sys::Mode { w: flat.0, h: flat.1, ..now };
        match k {
            Key::Resolution => {
                let Some(s) = self.sizes().get(at).copied() else { return };
                let rates = self.rates(s);
                (to.w, to.h) = s;
                to.hz = if rates.contains(&now.hz) { now.hz } else { rates.first().copied().unwrap_or(now.hz) };
            }
            Key::Hertz => to.hz = self.rates(flat).get(at).copied().unwrap_or(now.hz),
            _ => to.turn = at as u32,
        }
        if to.turn % 2 == 1 {
            (to.w, to.h) = (to.h, to.w);
        }
        if to != now && sys::try_mode(to) {
            self.trial = Some(Instant::now());
        }
    }
}

/// Saves Squeegee's own settings and tells the dock.
fn store(c: &Config) {
    if let Err(e) = c.save() {
        return win::note(&format!("could not save the settings: {e}"));
    }
    win::tell_bars(CONFIG_CHANGED, 0);
}

/// The choices of a list in the order they are shown: the plain colours come right after the automatic one.
fn order(r: &crate::config::Row) -> Vec<i32> {
    let plain = |i: &i32| ["White", "Black", "Gray"].contains(&r.names[*i as usize]);
    let mut all: Vec<i32> = (0..r.names.len() as i32).collect();
    all.sort_by_key(|i| (*i > 0) as u8 + (*i > 0 && !plain(i)) as u8); // keeps the rest as it was
    all
}

/// Where every setting of Squeegee is: page, then its groups with a heading, a line about them, and the settings.
type Group = (&'static str, &'static str, &'static [&'static str]);
const PLACES: [(&str, &[Group]); 8] = [
    ("squeegee", &[("Use Squeegee for", "What is off is left to Windows.", &["winkey", "folders", "tasks", "menus", "tabs"])]),
    ("squeegee-dock", &[("Size", "", &["size", "zoom"]), ("Hiding", "", &["autohide"]), ("Always on the right", "What stays in the corner while the dock is hidden. It makes way when the mouse comes to it.", &["stay", "stay_clock", "stay_battery", "stay_network", "stay_sound"]), ("App icons", "", &["previews", "droplet", "hover", "hover_volume"])]),
    ("squeegee-handle", &[("", "", &["handle"]), ("Size and place", "", &["handle_width", "handle_height", "handle_gap"]),
        ("Look", "", &["handle_hue", "handle_fill", "handle_clear", "handle_blur", "handle_bend"])]),
    ("squeegee-glass", &[("Blur", "More of it hides more of what is behind the glass.", &["frost", "panel_blur", "window_blur"]),
        ("Shade", "More of it makes text easier to read.", &["panel_shade", "window_shade", "icon_shadow"]),
        ("What shows through", "", &["live", "panel_live", "bend"])]),
    ("squeegee-colors", &[("Text and icons", "Everywhere in Squeegee.", &["text", "accent"]), ("Glass", "Everywhere but the small handle, which has its own.", &["hue", "glow", "tint"])]),
    ("squeegee-popups", &[("", "", &["popups"]), ("Where and how long", "", &["popup_place", "popup_time"]), ("Sound", "", &["popup_sound", "popup_volume"])]),
    ("squeegee-widgets", &[("", "", &["widgets"]), ("Layout", "", &["widget_layout", "widget_size", "widget_back"]),
        ("On the desktop", "", &["clock", "load", "hogs", "calendar", "music", "drives"])]),
    ("squeegee-files", &[("Files", "For every folder that has no view of its own.", &["grid", "view_zoom"]), ("Task Manager", "", &["cores"])]),
];

fn groups(id: &str) -> &'static [Group] {
    PLACES.iter().find(|p| p.0 == id).map_or(&[], |p| p.1)
}

/// What the settings on a page are called, to find it by.
fn labels(id: &str) -> String {
    groups(id).iter().flat_map(|g| g.2).filter_map(|k| ROWS.iter().find(|r| r.key == *k)).map(|r| format!("{} {} ", r.label, r.about)).collect()
}

/// Whether a setting does anything now. The others are not shown.
fn matters(key: &str, c: &Config) -> bool {
    match key {
        "hover_volume" => c.hover > 0,
        "glow" => c.hue > 0,
        "handle" => c.autohide == 1,
        "stay" => c.autohide == 1,
        k if k.starts_with("stay_") => c.autohide == 1 && c.stay == 1,
        "handle_fill" => c.autohide == 1 && c.handle == 1 && c.handle_hue > 0,
        "popup_place" | "popup_time" | "popup_sound" => c.popups == 1,
        "popup_volume" => c.popups == 1 && c.popup_sound == 1,
        "widgets" => true,
        k if k.starts_with("handle_") => c.autohide == 1 && c.handle == 1,
        k if groups("squeegee-widgets").iter().any(|g| g.2.contains(&k)) => c.widgets == 1,
        _ => true,
    }
}

fn card(name: &str, about: &str, control: Item) -> Item {
    Card(name.into(), about.into(), Box::new(control))
}

/// A page of Squeegee's own settings.
fn rows(id: &str, picked: &str) -> Vec<Item> {
    let mut c = Config::load();
    let mut v = vec![];
    if id == "squeegee" {
        let name = format!("Squeegee {}", update::VERSION);
        v.push(match update::found() {
            Found::Asking => card(&name, "Looking for a new version", text("")),
            Found::Current => card(&name, "Up to date", text("")),
            Found::New(n) => card(&name, "There is a new version", button(&format!("Update to {}", n.version), Key::News)),
            Found::Failed => card(&name, "Could not reach GitHub", button("Try again", Key::Check)),
        });
        v.push(card("Start with Windows", "", toggle("", crate::setup::starts(), Key::WithWindows)));
    }
    if id == "squeegee-handle" && c.autohide == 0 {
        v.extend([text("The handle brings up a dock that hides. Yours is always there."), Link("Let the dock hide".into(), Act::Go("squeegee-dock"))]);
    }
    for (title, about, keys) in groups(id) {
        let mut cards = vec![];
        for i in keys.iter().filter(|k| matters(k, &c)).filter_map(|k| ROWS.iter().position(|r| r.key == *k)).collect::<Vec<_>>() {
            let (r, act) = (&ROWS[i], Key::Row(i));
            let now = *(r.field)(&mut c);
            cards.push(card(r.label, r.about, if r.names.is_empty() {
                Slider(r.unit.into(), now, (r.min, r.max), Act::Set(act))
            } else if r.names == SWITCH {
                toggle("", now == 1, act)
            } else {
                choice("", order(r).iter().map(|n| r.names[*n as usize].to_string()).collect(), order(r).iter().position(|n| *n == now).unwrap_or(0), act)
            }));
        }
        if keys.contains(&"widget_layout") && !cards.is_empty() {
            let sets = crate::widgets::TEMPLATES;
            let now = sets.iter().position(|t| t.1.iter().all(|(key, v)| ROWS.iter().find(|r| r.key == *key).is_some_and(|r| *(r.field)(&mut c) == *v)));
            let names = ["Your own"].into_iter().chain(sets.iter().map(|t| t.0)).map(String::from).collect();
            cards.insert(0, card("Ready-made set", "Sets everything below at once.", choice("", names, now.map_or(0, |i| i + 1), Key::Template)));
        }
        for (key, w) in [("hover_volume", When::Hover), ("popup_volume", When::Popup)] {
            if !keys.contains(&key) || !matters(key, &c) { continue }
            let about = match (w.told(), w.own()) { ("", true) => "Yours is in use.", ("", false) => "MP3, WAV and others. The first 10 seconds are used.", (t, _) => t };
            cards.push(card("Your own sound", about, button("Choose", Key::Sound(w))));
            if w.own() { cards.push(card("The sound of Squeegee", "Takes yours away.", button("Use this one", Key::Usual(w)))) }
        }
        if *title == "Files" {
            let n = crate::files::own_views();
            cards.push(card("Folders with their own view", "What you change inside a folder stays with that folder.", if n == 0 { text("None") } else { button(&format!("Forget {n}"), Key::Views) }));
        }
        if cards.is_empty() { continue }
        if !title.is_empty() { v.push(head(title)) }
        if !about.is_empty() { v.push(text(about)) }
        v.append(&mut cards);
    }
    if id == "squeegee" {
        let ask = Key::Fold("reset".into(), String::new());
        v.push(head("Start over"));
        if picked == "reset" { // the button that does it is not where the first one was, for those who click twice
            v.extend([card("Reset all settings?", "What you chose on these pages is lost.", button("Cancel", ask)), card("", "", button("Yes, reset", Key::ResetRows))]);
        } else {
            v.push(card("Reset all settings", "On every page of Squeegee.", button("Reset", ask)));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_there_once_and_can_be_built() {
        unsafe { _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let mut seen = std::collections::HashSet::new();
        let mut d = Data::default();
        for p in ALL.iter().flat_map(|c| c.pages) {
            assert!(seen.insert(p.id), "{}", p.id);
            if p.id != "bluetooth" {
                d.enter(p.id);
            }
            assert!(!d.items(p).is_empty(), "{}", p.id);
            for (name, to) in related(p.id) {
                assert!(find(to).is_some() || to.contains([':', '.']), "{name}");
            }
        }
        let mut keys: Vec<&str> = PLACES.iter().flat_map(|p| p.1).flat_map(|g| g.2).copied().collect();
        assert!(PLACES.iter().all(|p| find(p.0).is_some()) && keys.len() == ROWS.len()); // none forgotten, none twice
        keys.sort();
        keys.dedup();
        assert!(keys.len() == ROWS.len() && ROWS.iter().all(|r| keys.contains(&r.key)));
        let off = Config { autohide: 0, widgets: 0, popups: 0, hover: 0, hue: 0, ..Default::default() };
        assert_eq!(ROWS.iter().filter(|r| !matters(r.key, &off)).count(), 9 + 5 + 9 + 4 + 1 + 1); // handle, the corner, widgets, pop-ups, volume, strength
        let on = Config { autohide: 1, hover: 1, hue: 3, popup_sound: 1, ..Default::default() };
        assert!(ROWS.iter().all(|r| matters(r.key, &on)));
        let text = ROWS.iter().find(|r| r.key == "text").unwrap();
        let mut o = order(text);
        assert_eq!(o[..5].iter().map(|i| text.names[*i as usize]).collect::<Vec<_>>(), ["Automatic: white or dark", "White", "Black", "Gray", "Same as Windows"]);
        o.sort();
        assert!(o.into_iter().eq(text.min..=text.max));
    }

    #[test]
    fn finds_pages_by_what_is_on_them() {
        let first = |q: &str| search(q)[0].1.id;
        assert_eq!(first("disp"), "display");
        assert_eq!(first("wallpaper"), "personalization-background");
        assert_eq!(first("dark mode"), "colors");
        assert_eq!((first("milkiness"), first("water drop"), first("alt+tab")), ("squeegee-colors", "squeegee-dock", "squeegee")); // single settings of ours
        assert!(search("zzz").is_empty() && search(" ").is_empty());
        assert_eq!(answers("ms-settings:"), Some(""));
        assert_eq!(answers("ms-settings:sound"), Some("sound"));
        assert!(answers("ms-settings:printers") == Some("printers") && answers("ms-settings:nightlight").is_none() && answers("shell:x").is_none());
    }
}
