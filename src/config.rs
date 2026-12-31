//! User settings, kept in squeegee.ini next to the exe.
use crate::glass::{DARK, LIGHT, Look, Paint};
use std::path::PathBuf;
use std::sync::Mutex;

/// Blue, purple, pink, coral, amber, green, teal, white, black, gray, red, orange, yellow. The file keeps places in this
/// list, so new ones go to the end; pages.rs shows the plain ones first.
const HUES: [[f32; 3]; 13] = [[0.25, 0.55, 1.0], [0.55, 0.38, 1.0], [1.0, 0.42, 0.75], [1.0, 0.45, 0.36], [1.0, 0.72, 0.25], [0.35, 0.88, 0.45], [0.2, 0.85, 0.85],
    [1.0; 3], [0.0; 3], [0.6; 3], [1.0, 0.2, 0.2], [1.0, 0.5, 0.12], [1.0, 0.92, 0.2]];
const WHITE: i32 = 7; // places in HUES
const BLACK: i32 = 8;
/// The main colour of the wallpaper, filled in whenever that is read.
pub static WALLPAPER: Mutex<[f32; 3]> = Mutex::new([0.35, 0.6, 1.0]);

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub live: i32, // 0 = glass shows the wallpaper, 1 = glass shows the windows behind it
    pub frost: i32,
    pub bend: i32,
    pub tint: i32,
    pub hue: i32, // coloured light in the glass: 0 = none, 1 = from the wallpaper, then HUES
    pub glow: i32,
    pub size: i32,
    pub zoom: i32,
    pub panel_live: i32, // 1 = what is behind an open panel keeps moving
    pub panel_frost: i32,
    pub panel_shade: i32,
    pub window_blur: i32, // windows like Settings have more text on them than a panel, so their glass is set apart
    pub window_shade: i32,
    pub text: i32, // colour: 0 = white or dark, 1 = the accent colour of Windows, 2 = from the wallpaper, then HUES
    pub accent: i32, // the same for icons and sliders
    pub winkey: i32, // 1 = the Windows key opens our Start
    pub tasks: i32, // 1 = our Task Manager
    pub folders: i32, // 1 = folders open in our own file browser
    pub previews: i32, // 1 = the windows of an app show above its icon
    pub cores: i32, // 1 = Task Manager draws every core by itself
    pub grid: i32, // 1 = our file browser shows pictures instead of lines
    pub view_zoom: i32, // how large things are in our file browser, in percent
    pub tabs: i32, // Alt+Tab: 0 = of Windows, 1 = glass, 2 = and a small wave
    pub hover: i32, // sound on hover: 0 = off, 1 = dock, 2 = dock and status pill
    pub hover_volume: i32,
    pub droplet: i32, // 1 = a clicked app drops into the middle of the screen like water
    pub menus: i32, // 1 = classic right-click menus are glass
    pub stay: i32, // 1 = what is chosen below stays in the corner while the bar is away
    pub stay_clock: i32,
    pub stay_battery: i32,
    pub stay_network: i32,
    pub stay_sound: i32,
    pub autohide: i32, // 1 = the bar is away until the mouse touches the bottom of the screen, and windows use all of it
    pub handle: i32, // 1 = a small glass oval shows where the bar comes up
    pub handle_width: i32, // the size and place of it, in DIPs
    pub handle_height: i32,
    pub handle_gap: i32,
    pub handle_clear: i32, // how much of the whole thing cannot be seen, in percent
    pub handle_hue: i32, // like `hue`
    pub handle_fill: i32, // 0 = clear glass, 100 = nothing but the colour
    pub handle_blur: i32,
    pub handle_bend: i32,
    pub icon_shadow: i32, // 1 = text and icons in panels get a dark shadow
    pub popups: i32, // 1 = our pop-ups for sound, brightness and airplane mode
    pub popup_place: i32, // see popup.rs
    pub popup_time: i32, // tenths of a second
    pub popup_sound: i32, // 1 = they are heard as well
    pub popup_volume: i32,
    pub widgets: i32, // 1 = there are some on the desktop
    pub widget_layout: i32, // see widgets.rs
    pub widget_back: i32, // 1 = on glass, 0 = only what is on it
    pub widget_size: i32,
    pub clock: i32, // 0 = none, then the faces
    pub load: i32, // 1 = how busy the computer is
    pub hogs: i32, // the programs that use the most: 0 = none, 1 = memory first, 2 = processor first
    pub calendar: i32,
    pub music: i32,
    pub drives: i32,
}

pub struct Row {
    pub key: &'static str,
    pub label: &'static str,
    pub about: &'static str, // what it does, if the label does not say it all
    pub min: i32,
    pub max: i32,
    pub unit: &'static str, // "s" counts tenths of a second
    pub names: &'static [&'static str], // a list to choose from instead of a slider
    pub field: fn(&mut Config) -> &mut i32,
}

/// The names of what is only on or off.
pub const SWITCH: [&str; 2] = ["Off", "On"];

const COLOURS: [&str; 16] = ["Automatic: white or dark", "Same as Windows", "From the wallpaper", "Blue", "Purple", "Pink", "Coral", "Amber", "Green", "Teal", "White", "Black", "Gray", "Red", "Orange", "Yellow"];

const TINTS: [&str; 15] = ["None", "From the wallpaper", "Blue", "Purple", "Pink", "Coral", "Amber", "Green", "Teal", "White", "Black", "Gray", "Red", "Orange", "Yellow"];

/// Every setting. The file and the settings window are both made from this list.
pub const ROWS: [Row; 58] = [
    Row { key: "live", label: "See through the dock", about: "Shows the windows behind it. Off shows the wallpaper, which takes a little less power.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.live },
    Row { key: "frost", label: "Dock and status", about: "", min: 0, max: 120, unit: "", names: &[], field: |c| &mut c.frost },
    Row { key: "bend", label: "Edge bending", about: "How much the edges bend what is behind them, like a lens.", min: 0, max: 60, unit: "", names: &[], field: |c| &mut c.bend },
    Row { key: "tint", label: "Milkiness", about: "How much white is in the glass.", min: 0, max: 60, unit: "%", names: &[], field: |c| &mut c.tint },
    Row { key: "hue", label: "Color in the glass", about: "", min: 0, max: 14, unit: "", names: &TINTS, field: |c| &mut c.hue },
    Row { key: "glow", label: "Strength of the color", about: "", min: 0, max: 100, unit: "%", names: &[], field: |c| &mut c.glow },
    Row { key: "text", label: "Text", about: "", min: 0, max: 15, unit: "", names: &COLOURS, field: |c| &mut c.text },
    Row { key: "accent", label: "Icons and sliders", about: "", min: 0, max: 15, unit: "", names: &COLOURS, field: |c| &mut c.accent },
    Row { key: "size", label: "Dock and status", about: "Window previews and pop-ups grow with them.", min: 75, max: 140, unit: "%", names: &[], field: |c| &mut c.size },
    Row { key: "zoom", label: "Icon zoom", about: "How much an icon grows under the mouse.", min: 0, max: 60, unit: "%", names: &[], field: |c| &mut c.zoom },
    Row { key: "panel_live", label: "Moving background", about: "What is behind an open panel keeps moving. Off shows a still picture, which is faster.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.panel_live },
    Row { key: "panel_blur", label: "Panels, menus and widgets", about: "Start, sound, network and the like, and pop-ups.", min: 0, max: 120, unit: "", names: &[], field: |c| &mut c.panel_frost },
    Row { key: "panel_shade", label: "Panels, menus and widgets", about: "Start, sound, network and the like, and pop-ups.", min: 0, max: 80, unit: "%", names: &[], field: |c| &mut c.panel_shade },
    Row { key: "window_blur", label: "Windows of Squeegee", about: "Settings, Files, Task Manager and window previews.", min: 0, max: 120, unit: "", names: &[], field: |c| &mut c.window_blur },
    Row { key: "window_shade", label: "Windows of Squeegee", about: "Settings, Files, Task Manager and window previews.", min: 0, max: 100, unit: "%", names: &[], field: |c| &mut c.window_shade },
    Row { key: "autohide", label: "Hide until needed", about: "Windows get the whole screen. The dock comes up when the mouse touches the bottom edge.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.autohide },
    Row { key: "stay", label: "Show the corner bar", about: "Also in the right-click menu of the dock.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.stay },
    Row { key: "stay_clock", label: "Time and date", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.stay_clock },
    Row { key: "stay_battery", label: "Battery", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.stay_battery },
    Row { key: "stay_network", label: "Network", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.stay_network },
    Row { key: "stay_sound", label: "Sound", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.stay_sound },
    Row { key: "handle", label: "Show the handle", about: "A small glass pill at the bottom edge. Hover it, and the dock comes up. Without it, the edge itself still works.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.handle },
    Row { key: "handle_width", label: "Width", about: "", min: 40, max: 600, unit: "px", names: &[], field: |c| &mut c.handle_width },
    Row { key: "handle_height", label: "Height", about: "", min: 3, max: 24, unit: "px", names: &[], field: |c| &mut c.handle_height },
    Row { key: "handle_gap", label: "Distance from the edge", about: "", min: 0, max: 30, unit: "px", names: &[], field: |c| &mut c.handle_gap },
    Row { key: "handle_clear", label: "Transparency", about: "Of the whole handle.", min: 0, max: 90, unit: "%", names: &[], field: |c| &mut c.handle_clear },
    Row { key: "handle_hue", label: "Color", about: "", min: 0, max: 14, unit: "", names: &TINTS, field: |c| &mut c.handle_hue },
    Row { key: "handle_fill", label: "Strength of the color", about: "", min: 0, max: 100, unit: "%", names: &[], field: |c| &mut c.handle_fill },
    Row { key: "handle_blur", label: "Blur", about: "", min: 0, max: 120, unit: "", names: &[], field: |c| &mut c.handle_blur },
    Row { key: "handle_bend", label: "Edge bending", about: "", min: 0, max: 60, unit: "", names: &[], field: |c| &mut c.handle_bend },
    Row { key: "winkey", label: "Start menu", about: "Opens with the Windows key.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.winkey },
    Row { key: "droplet", label: "Water drop", about: "A clicked app falls from the dock into the screen like a drop.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.droplet },
    Row { key: "menus", label: "Right-click menus", about: "Glass in every program that has classic menus.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.menus },
    Row { key: "tasks", label: "Task Manager", about: "Opens with Ctrl+Shift+Esc.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.tasks },
    Row { key: "grid", label: "Show folders as", about: "", min: 0, max: 1, unit: "", names: &["List", "Pictures"], field: |c| &mut c.grid },
    Row { key: "view_zoom", label: "Size of files and folders", about: "", min: 50, max: 340, unit: "%", names: &[], field: |c| &mut c.view_zoom },
    Row { key: "cores", label: "A graph for every core", about: "Off draws one graph for the whole processor.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.cores },
    Row { key: "folders", label: "File browser", about: "Opens folders, also from other programs, and with Windows key + E.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.folders },
    Row { key: "previews", label: "Window previews", about: "Hover an app to see its windows live. Off shows only its name.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.previews },
    Row { key: "tabs", label: "Alt+Tab", about: "Switches between windows.", min: 0, max: 2, unit: "", names: &["Windows", "Squeegee", "With a ripple"], field: |c| &mut c.tabs },
    Row { key: "hover", label: "Sound on hover", about: "", min: 0, max: 2, unit: "", names: &["Off", "App icons", "App and status icons"], field: |c| &mut c.hover },
    Row { key: "hover_volume", label: "Volume of the sound", about: "", min: 0, max: 100, unit: "%", names: &[], field: |c| &mut c.hover_volume },
    Row { key: "icon_shadow", label: "Shadow behind text", about: "For text and icons on panels, pop-ups and widgets.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.icon_shadow },
    Row { key: "popups", label: "Glass pop-ups", about: "For sound, brightness and airplane mode. Off brings back those of Windows.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.popups },
    Row { key: "popup_place", label: "Place", about: "", min: 0, max: 3, unit: "", names: &["Above the dock", "Top middle", "Top left", "Top right"], field: |c| &mut c.popup_place },
    Row { key: "popup_time", label: "Time on screen", about: "", min: 5, max: 60, unit: "s", names: &[], field: |c| &mut c.popup_time },
    Row { key: "popup_sound", label: "Play a sound", about: "Once, when a pop-up comes up.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.popup_sound },
    Row { key: "popup_volume", label: "Volume of the sound", about: "", min: 0, max: 100, unit: "%", names: &[], field: |c| &mut c.popup_volume },
    Row { key: "widgets", label: "Show widgets", about: "They lie on the desktop, behind every window. Drag one to move it, right-click it for more.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.widgets },
    Row { key: "widget_layout", label: "Arrangement", about: "", min: 0, max: 4, unit: "", names: &["Down the right side", "Down the left side", "Across the top", "Clock in the middle", "Where I dragged them"], field: |c| &mut c.widget_layout },
    Row { key: "widget_back", label: "Glass behind them", about: "Off shows only the text and icons.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.widget_back },
    Row { key: "widget_size", label: "Size", about: "", min: 60, max: 180, unit: "%", names: &[], field: |c| &mut c.widget_size },
    Row { key: "clock", label: "Clock", about: "", min: 0, max: 3, unit: "", names: &["Off", "Digital", "Digital, with seconds", "With hands"], field: |c| &mut c.clock },
    Row { key: "load", label: "System", about: "Processor, memory, graphics and disk.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.load },
    Row { key: "hogs", label: "Busiest apps", about: "The ones that use the most.", min: 0, max: 2, unit: "", names: &["Off", "Most memory first", "Most processor first"], field: |c| &mut c.hogs },
    Row { key: "calendar", label: "Calendar", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.calendar },
    Row { key: "music", label: "Music", about: "What is playing, with buttons.", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.music },
    Row { key: "drives", label: "Disk space", about: "", min: 0, max: 1, unit: "", names: &SWITCH, field: |c| &mut c.drives },
];

impl Default for Config {
    fn default() -> Self {
        Config { live: 1, frost: 15, bend: 30, tint: 5, hue: 0, glow: 45, size: 100, zoom: 50, panel_live: 1, panel_frost: 15, panel_shade: 10, window_blur: 20, window_shade: 10, text: 0, accent: 0, winkey: 1, droplet: 1, menus: 1, tasks: 1, folders: 1, previews: 1, cores: 1, grid: 0, view_zoom: 100, tabs: 1, hover: 0, hover_volume: 70, stay: 1, stay_clock: 1, stay_battery: 1, stay_network: 0, stay_sound: 0, autohide: 0, handle: 1, handle_width: 150, handle_height: 6, handle_gap: 5, handle_clear: 0, handle_hue: 9, handle_fill: 25, handle_blur: 10, handle_bend: 30, icon_shadow: 0,
            popups: 1, popup_place: 0, popup_time: 18, popup_sound: 0, popup_volume: 50, widgets: 1, widget_layout: 0, widget_back: 1, widget_size: 100, clock: 1, load: 1, hogs: 1, calendar: 1, music: 1, drives: 0 }
    }
}

impl Config {
    fn path() -> PathBuf {
        std::env::current_exe().unwrap_or_default().with_extension("ini")
    }

    pub fn load() -> Self {
        let c = Self::parse(&std::fs::read_to_string(Self::path()).unwrap_or_default());
        c.paint();
        c
    }

    /// Everything drawn after this has the chosen colours.
    pub fn paint(&self) {
        let pick = |i: i32| match i {
            0 => None,
            1 => Some(Paint::Hue(crate::win::accent())),
            2 => Some(Paint::Hue(*WALLPAPER.lock().unwrap())),
            i if i == WHITE + 3 => Some(Paint::Exact(LIGHT)),
            i if i == BLACK + 3 => Some(Paint::Exact(DARK)),
            i => Some(Paint::Hue(HUES[(i as usize - 3).min(HUES.len() - 1)])),
        };
        *crate::glass::PAINT.lock().unwrap() = [pick(self.text), pick(self.accent)];
    }

    /// Unknown lines are ignored, missing ones keep their default, wild numbers are pulled into range.
    fn parse(text: &str) -> Self {
        let mut c = Config::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            if let (Some(r), Ok(v)) = (ROWS.iter().find(|r| r.key == key.trim()), value.trim().parse::<i32>()) {
                *(r.field)(&mut c) = v.clamp(r.min, r.max);
            }
        }
        c
    }

    fn text(&self) -> String {
        let mut c = self.clone();
        ROWS.iter().map(|r| format!("{} = {}\n", r.key, *(r.field)(&mut c))).collect()
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::write(Self::path(), self.text())
    }

    /// Which keys are ours: the Windows key, Ctrl+Shift+Esc, Alt+Tab, Windows key + E.
    pub fn keys(&self) -> [bool; 4] {
        [self.winkey == 1, self.tasks == 1, self.tabs > 0, self.folders == 1]
    }

    /// The colour of a place in TINTS. Without one it does not matter.
    fn tint(i: i32) -> [f32; 3] {
        if i < 2 { *WALLPAPER.lock().unwrap() } else { HUES[(i as usize - 2).min(HUES.len() - 1)] }
    }

    pub fn look(&self) -> Look {
        Look { frost: self.frost as f32 / 10.0, bend: self.bend as f32, tint: self.tint as f32 / 100.0, hue: Self::tint(self.hue), glow: if self.hue == 0 { 0.0 } else { self.glow as f32 / 100.0 } }
    }

    /// The glass of the small handle, its colour, and how much of that is mixed in.
    pub fn handle_look(&self) -> (Look, [f32; 3], f32) {
        (Look { frost: self.handle_blur as f32 / 10.0, bend: self.handle_bend as f32, ..Default::default() }, Self::tint(self.handle_hue), if self.handle_hue == 0 { 0.0 } else { self.handle_fill as f32 / 100.0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_saving_and_bad_files() {
        let c = Config { live: 1, frost: 50, bend: 3, tint: 40, hue: 3, glow: 9, size: 120, zoom: 0, panel_live: 0, panel_frost: 7, panel_shade: 80, window_blur: 3, window_shade: 99, text: 2, accent: 4, winkey: 0, droplet: 0, menus: 0, tasks: 0, folders: 0, previews: 0, cores: 1, grid: 1, view_zoom: 60, tabs: 1, hover: 2, hover_volume: 15, stay: 0, stay_clock: 0, stay_battery: 0, stay_network: 1, stay_sound: 1, autohide: 1, handle: 0, handle_width: 300, handle_height: 9, handle_gap: 0, handle_clear: 40, handle_hue: 2, handle_fill: 100, handle_blur: 0, handle_bend: 60, icon_shadow: 1,
            popups: 0, popup_place: 3, popup_time: 40, popup_sound: 1, popup_volume: 5, widgets: 0, widget_layout: 2, widget_back: 0, widget_size: 70, clock: 3, load: 0, hogs: 2, calendar: 0, music: 0, drives: 1 };
        assert_eq!(Config::parse(&c.text()), c);
        assert_eq!(Config::parse("nonsense\nlive=\n=3\nfoo = 2"), Config::default());
        assert_eq!(Config::parse("size = 9999\nzoom=-5").size, 140);
        assert_eq!(Config::parse("size = 9999\nzoom=-5").zoom, 0);
    }
}
